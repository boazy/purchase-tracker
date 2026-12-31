//! Pairs a Gmail line with the store line describing the same purchase, after joining receipts
//! that repeat one order.
//!
//! Only items known from one kind of source take part, and a pair is merged only when each side
//! is the other's sole best candidate, so identical repeat purchases stay separate rather than
//! being paired arbitrarily. Matching depends on the stored set, not on arrival order.

use super::normalize;
use crate::ItemId;
use eyre::Result;
use rusqlite::{OptionalExtension, Row, Transaction, params};
use rust_decimal::Decimal;
use unicode_normalization::UnicodeNormalization;

/// Days a receipt date may differ from the store's order date (time zones, late receipts).
const DATE_WINDOW: &str = "2 days";

const UNMERGED: &str = "SELECT i.id, max(e.source='gmail' OR substr(e.source,1,6)='gmail:'), i.title, i.total, i.order_id
    FROM items i JOIN evidence e ON e.item=i.id";

const ONE_KIND: &str = "min(e.source='gmail' OR substr(e.source,1,6)='gmail:')=max(e.source='gmail' OR substr(e.source,1,6)='gmail:')";

struct Line {
    id: ItemId,
    mail: bool,
    title: Title,
    total: Decimal,
    order: Option<OrderKey>,
}

/// Normalized order number. Only long, varied numbers identify an order across sources;
/// short merchant-local ones such as `#1001` repeat across shops.
pub(super) struct OrderKey {
    pub(super) key: String,
    strong: bool,
}

impl OrderKey {
    pub(super) fn new(order: &str) -> Option<Self> {
        let key: String = order
            .nfkc()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_uppercase)
            .collect();
        if key.is_empty() {
            return None;
        }
        let mut distinct: Vec<char> = key.chars().collect();
        distinct.sort_unstable();
        distinct.dedup();
        let strong = key.chars().count() >= 8
            && distinct.len() >= 4
            && key.chars().any(|c| c.is_ascii_digit());
        Some(Self { key, strong })
    }
}

impl Line {
    fn read(row: &Row) -> rusqlite::Result<(i64, bool, String, String, Option<String>)> {
        Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
        ))
    }

    fn new(
        (id, mail, title, total, order): (i64, bool, String, String, Option<String>),
    ) -> Result<Self> {
        Ok(Self {
            id: ItemId(id),
            mail,
            title: Title::new(&title),
            total: total.parse()?,
            order: order.as_deref().and_then(OrderKey::new),
        })
    }

    /// An item known only from mail or only from a store.
    fn load(tx: &Transaction, id: ItemId) -> Result<Option<Self>> {
        tx.prepare_cached(&format!(
            "{UNMERGED} WHERE i.id=? GROUP BY i.id HAVING {ONE_KIND}"
        ))?
        .query_row([id.0], Self::read)
        .optional()?
        .map(Self::new)
        .transpose()
    }

    /// Strength of the evidence that both lines describe one purchase; currency, quantity and the
    /// date window are already required by the candidate query.
    fn tier(&self, other: &Self) -> Option<Tier> {
        if self.total != other.total {
            return None;
        }
        // Differing numbers rule a pair out; equal ones count only when distinctive.
        let same_order = match (&self.order, &other.order) {
            (Some(a), Some(b)) if a.key != b.key => return None,
            (Some(a), Some(_)) => a.strong,
            _ => false,
        };
        match (self.title.similar(&other.title), same_order) {
            (true, true) => Some(Tier::TitleAndOrder),
            (true, false) => Some(Tier::Title),
            (false, true) => Some(Tier::Order),
            (false, false) => None,
        }
    }

    /// Unmerged lines of the other kind that may describe the same purchase.
    fn candidates(&self, tx: &Transaction) -> Result<Vec<(Tier, Self)>> {
        let mut stmt = tx.prepare_cached(&format!(
            "{UNMERGED} WHERE i.id<>?1 AND (i.currency,i.quantity)=(SELECT currency,quantity FROM items WHERE id=?1)
              AND i.purchased BETWEEN (SELECT date(purchased,'-'||?3) FROM items WHERE id=?1) AND (SELECT date(purchased,'+'||?3) FROM items WHERE id=?1)
            GROUP BY i.id HAVING {ONE_KIND} AND max(e.source='gmail' OR substr(e.source,1,6)='gmail:')=?2 ORDER BY i.id"
        ))?;
        let mut found = Vec::new();
        for row in stmt.query_map(params![self.id.0, !self.mail, DATE_WINDOW], Self::read)? {
            let other = Self::new(row?)?;
            if let Some(tier) = self.tier(&other) {
                found.push((tier, other));
            }
        }
        Ok(found)
    }

    /// Candidates that share the strongest tier with this line.
    fn best(&self, tx: &Transaction) -> Result<Option<(Tier, Vec<Self>)>> {
        let mut best = None::<(Tier, Vec<Self>)>;
        for (tier, other) in self.candidates(tx)? {
            match &mut best {
                Some((top, lines)) if *top == tier => lines.push(other),
                Some((top, _)) if *top > tier => {}
                _ => best = Some((tier, vec![other])),
            }
        }
        Ok(best)
    }

    /// The counterpart when each line is the other's only best candidate.
    fn partner(&self, tx: &Transaction) -> Result<Option<Self>> {
        let Some((tier, mut lines)) = self.best(tx)? else {
            return Ok(None);
        };
        if lines.len() != 1 {
            return Ok(None);
        }
        let other = lines.pop().expect("one candidate");
        Ok(match other.best(tx)? {
            Some((back, lines))
                if back == tier && lines.len() == 1 && lines[0].id.0 == self.id.0 =>
            {
                Some(other)
            }
            _ => None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tier {
    Order,
    Title,
    TitleAndOrder,
}

/// Title reduced to letters and digits, with its sorted distinct character bigrams.
pub(super) struct Title {
    compact: String,
    grams: Vec<(char, char)>,
}

impl Title {
    pub(super) fn new(title: &str) -> Self {
        let compact: String = normalize(title)
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect();
        let chars: Vec<char> = compact.chars().collect();
        let mut grams: Vec<_> = chars.windows(2).map(|w| (w[0], w[1])).collect();
        grams.sort_unstable();
        grams.dedup();
        Self { compact, grams }
    }

    /// Whether one title is the beginning of the other and long enough to mean something.
    fn cut_off(&self, other: &Self) -> bool {
        self.grams.len().min(other.grams.len()) >= 3
            && (self.compact.starts_with(&other.compact)
                || other.compact.starts_with(&self.compact))
    }

    /// Equal, or the shorter title's bigrams mostly occur in the longer one, which accepts
    /// truncated or lightly reworded receipt titles but rejects short generic ones.
    pub(super) fn similar(&self, other: &Self) -> bool {
        if self.compact == other.compact {
            return !self.compact.is_empty();
        }
        let (small, large) = if self.grams.len() <= other.grams.len() {
            (self, other)
        } else {
            (other, self)
        };
        if small.grams.len() < 3 {
            return false;
        }
        let shared = small
            .grams
            .iter()
            .filter(|g| large.grams.binary_search(g).is_ok())
            .count();
        shared * 5 >= small.grams.len() * 4
    }
}

/// Joins a receipt line to the item that another message already reported for the same order,
/// such as an order confirmation followed by a payment receipt. Mail does not identify the
/// shop, so only a distinctive order number shows that it is the same order. The titles must
/// be equal, or one a cut-off form of the other with no second item it could mean; variants
/// such as sizes stay separate. An item takes at most one line per message, which keeps
/// identical lines of one order apart.
fn join_repeated_receipt(tx: &Transaction, line: &Line) -> Result<bool> {
    let Some(order) = line.order.as_ref().filter(|order| order.strong) else {
        return Ok(false);
    };
    let mut stmt = tx.prepare_cached(
        "SELECT e.item,1,e.title,e.total,e.order_id
        FROM evidence own JOIN evidence e ON (e.currency,e.quantity)=(own.currency,own.quantity)
        WHERE own.item=?1 AND e.item<>?1 AND e.order_id IS NOT NULL
          AND (e.source='gmail' OR substr(e.source,1,6)='gmail:')
          AND NOT EXISTS(SELECT 1 FROM evidence s WHERE s.item=e.item AND s.source=own.source
            AND substr(s.reference,1,instr(s.reference,':'))=substr(own.reference,1,instr(own.reference,':')))
        ORDER BY e.item",
    )?;
    let mut equal = None;
    let mut cut_off = Vec::new();
    for row in stmt.query_map([line.id.0], Line::read)? {
        let known = Line::new(row?)?;
        if known.order.as_ref().is_none_or(|o| o.key != order.key) || known.total != line.total {
            continue;
        }
        if known.title.compact == line.title.compact {
            // Any further equal ones are identical lines of the order, so either will do.
            equal = Some(known.id.0);
            break;
        }
        if known.title.cut_off(&line.title) && !cut_off.contains(&known.id.0) {
            cut_off.push(known.id.0);
        }
    }
    let Some(item) = equal.or(match cut_off[..] {
        [only] => Some(only),
        _ => None,
    }) else {
        return Ok(false);
    };
    tx.prepare_cached("UPDATE evidence SET item=? WHERE item=?")?
        .execute([item, line.id.0])?;
    tx.prepare_cached("DELETE FROM items WHERE id=?")?
        .execute([line.id.0])?;
    Ok(true)
}

/// Merges unambiguous Gmail/store pairs involving `seeds`, repeating while merges remove
/// competing candidates. Returns the number of merges.
pub(super) fn run(tx: &Transaction, seeds: &[ItemId]) -> Result<usize> {
    let mut pending: Vec<i64> = seeds.iter().map(|s| s.0).collect();
    pending.sort_unstable();
    pending.dedup();
    let mut merged = 0;
    for &id in &pending {
        if let Some(line) = Line::load(tx, ItemId(id))?
            && line.mail
            && join_repeated_receipt(tx, &line)?
        {
            merged += 1;
        }
    }
    loop {
        let before = merged;
        let mut index = 0;
        while index < pending.len() {
            let Some(line) = Line::load(tx, ItemId(pending[index]))? else {
                pending.swap_remove(index);
                continue;
            };
            if let Some(other) = line.partner(tx)? {
                // Lines that competed for either side may become unambiguous after this merge.
                let mut rivals = line.candidates(tx)?;
                rivals.extend(other.candidates(tx)?);
                let (keep, drop) = if line.id < other.id {
                    (&line, &other)
                } else {
                    (&other, &line)
                };
                merge(tx, keep.id, drop.id, keep.mail)?;
                merged += 1;
                pending.swap_remove(index);
                for (_, rival) in rivals {
                    if rival.id.0 != line.id.0
                        && rival.id.0 != other.id.0
                        && !pending.contains(&rival.id.0)
                    {
                        pending.push(rival.id.0);
                    }
                }
            } else {
                index += 1;
            }
        }
        if merged == before {
            return Ok(merged);
        }
    }
}

struct Details {
    purchased: String,
    order_id: Option<String>,
    seller: Option<String>,
    tax: Option<String>,
    shipping: Option<String>,
    discount: Option<String>,
    status: Option<String>,
    delivered: Option<String>,
    english: Option<String>,
    maker: Option<String>,
    model: Option<String>,
    category: Option<String>,
    classified_by: Option<String>,
}

impl Details {
    fn load(tx: &Transaction, id: ItemId) -> Result<Self> {
        Ok(tx.prepare_cached("SELECT purchased,order_id,seller,tax,shipping,discount,status,delivered,english,maker,model,category,classified_by FROM items WHERE id=?")?
            .query_row([id.0], |r| Ok(Self {
                purchased: r.get(0)?, order_id: r.get(1)?, seller: r.get(2)?, tax: r.get(3)?,
                shipping: r.get(4)?, discount: r.get(5)?, status: r.get(6)?, delivered: r.get(7)?,
                english: r.get(8)?, maker: r.get(9)?, model: r.get(10)?, category: r.get(11)?,
                classified_by: r.get(12)?,
            }))?)
    }

    /// Reviewed (imported or rule-based) categories outrank model guesses.
    fn review_rank(&self) -> u8 {
        match (&self.category, self.classified_by.as_deref()) {
            (None, _) => 0,
            (Some(_), Some("llm")) => 1,
            (Some(_), _) => 2,
        }
    }
}

/// Joins `drop` into `keep`, which retains its title, original price and quantity. The order date
/// and order details come from `keep`, or from `drop` if `prefer_dropped`; the better
/// classification and existing enrichment survive.
pub(super) fn merge(
    tx: &Transaction,
    keep: ItemId,
    drop: ItemId,
    prefer_dropped: bool,
) -> Result<()> {
    let kept = Details::load(tx, keep)?;
    let dropped = Details::load(tx, drop)?;
    let (first, second) = if prefer_dropped {
        (&dropped, &kept)
    } else {
        (&kept, &dropped)
    };
    let enriched = if kept.english.is_some() {
        &kept
    } else {
        &dropped
    };
    let classified = if dropped.review_rank() > kept.review_rank() {
        &dropped
    } else {
        &kept
    };
    let pick = |f: fn(&Details) -> &Option<String>| f(first).as_ref().or(f(second).as_ref());
    tx.prepare_cached("UPDATE evidence SET item=? WHERE item=?")?
        .execute([keep.0, drop.0])?;
    tx.prepare_cached("DELETE FROM items WHERE id=?")?
        .execute([drop.0])?;
    tx.prepare_cached("UPDATE items SET purchased=?,order_id=?,seller=?,tax=?,shipping=?,discount=?,status=?,delivered=?,english=?,maker=?,model=?,category=?,classified_by=? WHERE id=?")?
        .execute(params![
            first.purchased,
            pick(|d| &d.order_id),
            pick(|d| &d.seller),
            pick(|d| &d.tax),
            pick(|d| &d.shipping),
            pick(|d| &d.discount),
            pick(|d| &d.status),
            pick(|d| &d.delivered),
            enriched.english,
            enriched.maker,
            enriched.model,
            classified.category,
            classified.classified_by,
            keep.0,
        ])?;
    Ok(())
}
