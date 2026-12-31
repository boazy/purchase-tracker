//! Finds pairs of items that may be one purchase, for a model to decide on, and joins those that
//! are. What the ledger already knows to be different is never offered.

use super::{
    is_mail,
    reconcile::{self, OrderKey, Title},
};
use crate::ItemId;
use eyre::{Result, ensure, eyre};
use jiff::civil::Date;
use rusqlite::{Connection, TransactionBehavior, params};
use rust_decimal::Decimal;
use std::collections::{HashMap, HashSet};

/// Days between the dates of two records of one purchase, such as an order confirmation and a
/// receipt sent on dispatch.
const WINDOW_DAYS: i32 = 7;

pub struct Item {
    pub id: ItemId,
    pub title: String,
    pub english: Option<String>,
    pub maker: Option<String>,
    pub model: Option<String>,
    pub purchased: Date,
    pub currency: String,
    pub total: Decimal,
    pub quantity: u32,
    order: Option<OrderKey>,
    words: Title,
    seen: Vec<Seen>,
}

/// Where a purchase was reported.
#[derive(PartialEq)]
pub enum Seen {
    /// A store account, as `store:label`.
    Store(String),
    Mail {
        /// Unknown for receipts imported before accounts were recorded.
        account: Option<String>,
        message: String,
    },
}

impl Seen {
    fn new(source: String, reference: &str) -> Self {
        if !is_mail(&source) {
            return Self::Store(source);
        }
        let message = reference.rsplit_once(':').map_or(reference, |(m, _)| m);
        Self::Mail {
            account: source.strip_prefix("gmail:").map(str::to_owned),
            message: message.to_owned(),
        }
    }
}

/// The store without its account label.
pub fn store_name(source: &str) -> &str {
    source.rsplit_once(':').map_or(source, |(store, _)| store)
}

impl Item {
    pub fn seen(&self) -> &[Seen] {
        &self.seen
    }

    fn store(&self) -> Option<&str> {
        self.seen.iter().find_map(|seen| match seen {
            Seen::Store(source) => Some(source.as_str()),
            Seen::Mail { .. } => None,
        })
    }

    pub fn same_order(&self, other: &Self) -> bool {
        matches!((&self.order, &other.order), (Some(a), Some(b)) if a.key == b.key)
    }

    fn may_repeat(&self, other: &Self) -> bool {
        // One store account or one message listing two lines means two items.
        if self.currency != other.currency || self.seen.iter().any(|s| other.seen.contains(s)) {
            return false;
        }
        let same_order = self.same_order(other);
        if self.order.is_some() && other.order.is_some() && !same_order {
            return false;
        }
        if let (Some(a), Some(b)) = (self.store(), other.store())
            && !(store_name(a) == store_name(b) && same_order)
        {
            return false;
        }
        self.total == other.total || self.words.similar(&other.words)
    }

    /// Whether to keep this one of two duplicates: a store knows more than a receipt, and
    /// otherwise the older record wins.
    pub fn outranks(&self, other: &Self) -> bool {
        match (self.store().is_some(), other.store().is_some()) {
            (true, false) => true,
            (false, true) => false,
            _ => self.id < other.id,
        }
    }
}

/// All items as the ledger has them, or would have them after the joins recorded here.
pub struct Records {
    items: Vec<Item>,
    different: HashSet<(i64, i64)>,
}

impl Records {
    /// The pairs that may be duplicates and were not yet judged to be different.
    pub fn pairs(&self) -> Vec<(&Item, &Item)> {
        let mut pairs = Vec::new();
        for (i, a) in self.items.iter().enumerate() {
            for b in &self.items[i + 1..] {
                if (b.purchased - a.purchased).get_days() > WINDOW_DAYS {
                    break;
                }
                let key = (a.id.0.min(b.id.0), a.id.0.max(b.id.0));
                if a.may_repeat(b) && !self.different.contains(&key) {
                    pairs.push((a, b));
                }
            }
        }
        pairs
    }

    /// Applies the effect of `join` here. What `keep` takes over can rule out further pairs,
    /// such as another line of the same message.
    pub fn join(&mut self, keep: ItemId, duplicate: ItemId) -> Result<()> {
        let dropped = self.items.remove(self.position(duplicate)?);
        let keep = self.position(keep)?;
        let kept = &mut self.items[keep];
        kept.seen.extend(dropped.seen);
        kept.order = kept.order.take().or(dropped.order);
        Ok(())
    }

    fn position(&self, id: ItemId) -> Result<usize> {
        self.items
            .iter()
            .position(|item| item.id == id)
            .ok_or_else(|| eyre!("purchase {} no longer exists", id.0))
    }
}

pub fn load(db: &Connection) -> Result<Records> {
    let mut seen = HashMap::<i64, Vec<Seen>>::new();
    let mut stmt = db.prepare("SELECT item,source,reference FROM evidence")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        seen.entry(row.get(0)?)
            .or_default()
            .push(Seen::new(row.get(1)?, row.get_ref(2)?.as_str()?));
    }
    let different = db
        .prepare("SELECT a,b FROM different_items")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<HashSet<(i64, i64)>>>()?;
    let mut items = Vec::new();
    let mut stmt = db.prepare("SELECT id,title,english,maker,model,purchased,currency,total,quantity,order_id FROM items ORDER BY purchased,id")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let title: String = row.get(1)?;
        items.push(Item {
            id: ItemId(id),
            words: Title::new(&title),
            title,
            english: row.get(2)?,
            maker: row.get(3)?,
            model: row.get(4)?,
            purchased: row.get_ref(5)?.as_str()?.parse()?,
            currency: row.get(6)?,
            total: row.get_ref(7)?.as_str()?.parse()?,
            quantity: row.get(8)?,
            order: row
                .get::<_, Option<String>>(9)?
                .as_deref()
                .and_then(OrderKey::new),
            seen: seen.remove(&id).unwrap_or_default(),
        });
    }
    Ok(Records { items, different })
}

/// Remembers that two items are different purchases, so they are not compared again.
pub fn set_different(db: &Connection, a: ItemId, b: ItemId) -> Result<()> {
    db.execute(
        "INSERT OR IGNORE INTO different_items VALUES(?,?)",
        params![a.min(b).0, a.max(b).0],
    )?;
    Ok(())
}

/// Removes `duplicate`, attaching its order lines and receipts to `keep` so that later scans
/// recognize them. Refuses if the ledger now shows that they are separate purchases.
pub fn join(db: &mut Connection, keep: ItemId, duplicate: ItemId) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let records = load(&tx)?;
    let (a, b) = (records.position(keep)?, records.position(duplicate)?);
    ensure!(
        records.items[a].may_repeat(&records.items[b]),
        "purchases {} and {} are recorded as separate",
        keep.0,
        duplicate.0
    );
    reconcile::merge(&tx, keep, duplicate, false)?;
    tx.commit()?;
    Ok(())
}
