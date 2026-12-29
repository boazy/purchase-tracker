use crate::{
    ItemId,
    config::Currency,
    taxonomy::{self, Category},
};
use eyre::{Result, ensure, eyre};
use jiff::civil::Date;
use rusqlite::{
    Connection, OptionalExtension, Transaction, functions::FunctionFlags, named_params, params,
};
use rust_decimal::Decimal;
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
use unicode_normalization::UnicodeNormalization;

mod reconcile;
#[cfg(test)]
mod tests;

const SCHEMA_VERSION: i64 = 1;

/// Reviewed Gmail lines of one account (`?1`) that are neither imported nor matched to a store
/// line. Each value is a purchase line whose source is scoped to the account.
pub const PENDING_SQL: &str = "SELECT json_set(j.value,'$.source','gmail:'||m.account) AS value
    FROM mail_review m, json_each(m.lines) j
    WHERE m.account=?1 AND NOT EXISTS(SELECT 1 FROM evidence e
      WHERE e.source IN ('gmail','gmail:'||m.account) AND e.reference=json_extract(j.value,'$.reference'))
    ORDER BY m.rowid, j.key";

fn normalize(text: &str) -> String {
    text.nfkc()
        .flat_map(char::to_lowercase)
        .filter(|c| !matches!(c, '-' | '‐' | '‑'))
        .collect()
}

pub fn init(db: &mut Connection) -> Result<()> {
    db.create_scalar_function(
        "normalize",
        1,
        FunctionFlags::SQLITE_DETERMINISTIC | FunctionFlags::SQLITE_UTF8,
        |ctx| Ok(normalize(ctx.get_raw(0).as_str()?)),
    )?;
    db.execute_batch("PRAGMA foreign_keys=ON;")?;
    let tx = db.transaction()?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS categories(path TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS items(
          id INTEGER PRIMARY KEY, source TEXT NOT NULL, reference TEXT NOT NULL,
          title TEXT NOT NULL, purchased TEXT NOT NULL, currency TEXT NOT NULL, total TEXT NOT NULL,
          quantity INTEGER NOT NULL, seller TEXT, tax TEXT, shipping TEXT, discount TEXT,
          status TEXT, delivered TEXT, english TEXT, maker TEXT, model TEXT,
          category TEXT REFERENCES categories(path), classified_by TEXT, order_id TEXT,
          UNIQUE(source,reference));
        CREATE TABLE IF NOT EXISTS mail_review(account TEXT NOT NULL,message TEXT NOT NULL,lines TEXT NOT NULL,PRIMARY KEY(account,message));
        CREATE VIRTUAL TABLE IF NOT EXISTS search USING fts5(body, tokenize='trigram');")?;
    let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    ensure!(
        version <= SCHEMA_VERSION,
        "the purchase ledger was written by a newer version of this program"
    );
    if version < 1 {
        record_evidence(&tx)?;
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS charges(
        source TEXT NOT NULL, reference TEXT NOT NULL, paid TEXT, fee TEXT,
        PRIMARY KEY(source,reference),
        FOREIGN KEY(source,reference) REFERENCES evidence(source,reference)
        ON UPDATE CASCADE ON DELETE CASCADE) WITHOUT ROWID;
        CREATE VIEW IF NOT EXISTS priced_items AS SELECT i.*, c.paid, c.fee
        FROM items i LEFT JOIN charges c ON (c.source,c.reference)=(
            SELECT e.source,e.reference FROM evidence e JOIN charges p USING(source,reference)
            WHERE e.item=i.id AND e.currency=i.currency
            ORDER BY (e.source='gmail' OR substr(e.source,1,6)='gmail:') LIMIT 1);",
    )?;
    if !tx.query_row("SELECT EXISTS(SELECT 1 FROM categories)", [], |r| {
        r.get::<_, bool>(0)
    })? {
        taxonomy::insert(
            &tx,
            &taxonomy::parse(include_str!("../data/categories.txt"))?,
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// Every source observation becomes evidence attached to exactly one item, so a line merged into
/// another source's item keeps its identity across reimports.
fn record_evidence(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "DROP TRIGGER IF EXISTS index_new; DROP TRIGGER IF EXISTS index_change;
        DROP TRIGGER IF EXISTS index_remove; DROP VIEW IF EXISTS documents;",
    )?;
    if !tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('items') WHERE name='order_id')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        tx.execute_batch("ALTER TABLE items ADD COLUMN order_id TEXT;")?;
    }
    tx.execute_batch("CREATE TABLE evidence(
          source TEXT NOT NULL, reference TEXT NOT NULL,
          item INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
          order_id TEXT, title TEXT NOT NULL, purchased TEXT NOT NULL, currency TEXT NOT NULL,
          total TEXT NOT NULL, quantity INTEGER NOT NULL, seller TEXT, tax TEXT, shipping TEXT,
          discount TEXT, status TEXT, delivered TEXT,
          PRIMARY KEY(source,reference)) WITHOUT ROWID;
        CREATE INDEX evidence_item ON evidence(item);
        CREATE INDEX IF NOT EXISTS items_purchased ON items(purchased);
        INSERT INTO evidence(source,reference,item,order_id,title,purchased,currency,total,quantity,seller,tax,shipping,discount,status,delivered)
          SELECT source,reference,id,order_id,title,purchased,currency,total,quantity,seller,tax,shipping,discount,status,delivered FROM items;
        -- Older Gmail references were not scoped to an account; scope those with one known owner.
        CREATE TEMP TABLE rescope AS SELECT e.reference, min(m.account) AS account
          FROM evidence e JOIN mail_review m ON substr(e.reference,1,length(m.message)+1)=m.message||':'
          WHERE e.source='gmail' GROUP BY e.reference HAVING count(DISTINCT m.account)=1;
        DELETE FROM rescope WHERE EXISTS(SELECT 1 FROM evidence e WHERE e.source='gmail:'||rescope.account AND e.reference=rescope.reference);
        UPDATE items SET source='gmail:'||(SELECT account FROM rescope r WHERE r.reference=items.reference)
          WHERE source='gmail' AND reference IN (SELECT reference FROM rescope);
        UPDATE evidence SET source='gmail:'||(SELECT account FROM rescope r WHERE r.reference=evidence.reference)
          WHERE source='gmail' AND reference IN (SELECT reference FROM rescope);
        DROP TABLE rescope;
        CREATE VIEW documents AS SELECT id,normalize(concat_ws(' ',source,reference,order_id,title,purchased,currency,seller,status,delivered,english,maker,model,category,
          (SELECT group_concat(concat_ws(' ',e.source,e.reference,e.order_id,e.title),' ') FROM evidence e WHERE e.item=items.id))) AS body FROM items;
        CREATE TRIGGER index_new AFTER INSERT ON items BEGIN
          INSERT INTO search(rowid,body) SELECT id,body FROM documents WHERE id=new.id; END;
        CREATE TRIGGER index_change AFTER UPDATE ON items BEGIN
          UPDATE search SET body=(SELECT body FROM documents WHERE id=new.id) WHERE rowid=new.id; END;
        CREATE TRIGGER index_remove AFTER DELETE ON items BEGIN
          DELETE FROM search WHERE rowid=old.id; END;
        CREATE TRIGGER evidence_new AFTER INSERT ON evidence BEGIN
          UPDATE search SET body=(SELECT body FROM documents WHERE id=new.item) WHERE rowid=new.item; END;
        CREATE TRIGGER evidence_change AFTER UPDATE ON evidence BEGIN
          UPDATE search SET body=(SELECT body FROM documents WHERE id=old.item) WHERE rowid=old.item;
          UPDATE search SET body=(SELECT body FROM documents WHERE id=new.item) WHERE rowid=new.item; END;
        CREATE TRIGGER evidence_remove AFTER DELETE ON evidence BEGIN
          UPDATE search SET body=(SELECT body FROM documents WHERE id=old.item) WHERE rowid=old.item; END;
        DELETE FROM search;
        INSERT INTO search(rowid,body) SELECT id,body FROM documents;
        PRAGMA user_version=1;")?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(transparent)]
struct LineReference(String);

/// `gmail:<account>` for reviewed mail (bare `gmail` from older reviews), otherwise a store.
#[derive(Deserialize)]
#[serde(transparent)]
struct Source(String);

impl Source {
    fn is_mail(&self) -> bool {
        is_mail(&self.0)
    }
}

fn is_mail(source: &str) -> bool {
    source == "gmail" || source.starts_with("gmail:")
}

#[derive(Deserialize)]
#[serde(transparent)]
struct OrderId(String);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Purchase {
    source: Source,
    reference: LineReference,
    title: String,
    purchased: Date,
    currency: String,
    #[serde(with = "rust_decimal::serde::str")]
    total: Decimal,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    paid: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    fee: Option<Decimal>,
    #[serde(default = "one")]
    quantity: u32,
    seller: Option<String>,
    tax: Option<Decimal>,
    shipping: Option<Decimal>,
    discount: Option<Decimal>,
    status: Option<String>,
    delivered: Option<Date>,
    order_id: Option<OrderId>,
    category: Option<Category>,
}
fn one() -> u32 {
    1
}

/// Column values of one validated line, in the textual form stored by the ledger.
struct Observed<'a> {
    line: &'a Purchase,
    currency: String,
    purchased: String,
    total: String,
    tax: Option<String>,
    shipping: Option<String>,
    discount: Option<String>,
    delivered: Option<String>,
}

impl Purchase {
    fn observe(&self) -> Result<Observed<'_>> {
        ensure!(
            self.quantity > 0
                && !self.title.trim().is_empty()
                && !self.source.0.trim().is_empty()
                && !self.reference.0.trim().is_empty()
                && self
                    .order_id
                    .as_ref()
                    .is_none_or(|o| !o.0.trim().is_empty()),
            "invalid purchase line"
        );
        Ok(Observed {
            line: self,
            currency: self.currency.parse::<Currency>()?.to_string(),
            purchased: self.purchased.to_string(),
            total: self.total.to_string(),
            tax: self.tax.map(|v| v.to_string()),
            shipping: self.shipping.map(|v| v.to_string()),
            discount: self.discount.map(|v| v.to_string()),
            delivered: self.delivered.map(|v| v.to_string()),
        })
    }
}

/// Adds unseen lines; lines seen before, including ones matched to another source, are ignored.
pub fn import(db: &mut Connection, lines: Vec<Purchase>, cutoff: Option<Date>) -> Result<usize> {
    ingest(db, &lines, cutoff, false)
}

/// Adds unseen store lines and refreshes status, delivery, seller, order number and price details
/// of known ones. Returns the number of lines added or changed.
pub fn import_store(
    db: &mut Connection,
    lines: Vec<Purchase>,
    cutoff: Option<Date>,
) -> Result<usize> {
    ingest(db, &lines, cutoff, true)
}

fn ingest(
    db: &mut Connection,
    lines: &[Purchase],
    cutoff: Option<Date>,
    refresh: bool,
) -> Result<usize> {
    let tx = db.transaction()?;
    let mut seen = HashSet::new();
    let mut touched = Vec::new();
    let mut count = 0;
    for line in lines {
        let observed = line.observe()?;
        ensure!(
            !(refresh && line.source.is_mail()),
            "store refresh received a Gmail line"
        );
        ensure!(
            seen.insert((line.source.0.as_str(), line.reference.0.as_str())),
            "duplicate purchase line {} {}",
            line.source.0,
            line.reference.0
        );
        // Gmail has already filtered by message date, not the purchase date.
        if !line.source.is_mail() && cutoff.is_some_and(|c| line.purchased < c) {
            continue;
        }
        let known = tx
            .prepare_cached("SELECT item FROM evidence WHERE source=? AND reference=?")?
            .query_row(params![line.source.0, line.reference.0], |r| r.get(0))
            .optional()?
            .map(ItemId);
        let charges_changed = if known.is_some() && refresh {
            record_charges(&tx, line)?
        } else {
            false
        };
        match known {
            None => {
                touched.push(insert(&tx, &observed)?);
                count += 1;
            }
            Some(item) if refresh => {
                if update(&tx, item, &observed)? || charges_changed {
                    touched.push(item);
                    count += 1;
                }
            }
            Some(_) => {}
        }
    }
    reconcile::run(&tx, &touched)?;
    tx.commit()?;
    Ok(count)
}

fn insert(tx: &Transaction, o: &Observed) -> Result<ItemId> {
    let line = o.line;
    let category = line.category.as_ref().map(Category::path);
    let order_id = line.order_id.as_ref().map(|v| v.0.as_str());
    tx.prepare_cached("INSERT INTO items(source,reference,order_id,title,purchased,currency,total,quantity,seller,tax,shipping,discount,status,delivered,category,classified_by)
        VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)")?
        .execute(params![line.source.0,line.reference.0,order_id,line.title,o.purchased,o.currency,o.total,line.quantity,line.seller,o.tax,o.shipping,o.discount,line.status,o.delivered,category,category.map(|_|"import")])?;
    let item = ItemId(tx.last_insert_rowid());
    tx.prepare_cached("INSERT INTO evidence(source,reference,item,order_id,title,purchased,currency,total,quantity,seller,tax,shipping,discount,status,delivered)
        VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)")?
        .execute(params![line.source.0,line.reference.0,item.0,order_id,line.title,o.purchased,o.currency,o.total,line.quantity,line.seller,o.tax,o.shipping,o.discount,line.status,o.delivered])?;
    record_charges(tx, line)?;
    Ok(item)
}

// Never infer a payment from listed price components: tax may be inclusive,
// and an order may be partly paid with points or gift credit.
fn record_charges(tx: &Transaction, line: &Purchase) -> Result<bool> {
    if line.paid.is_none() && line.fee.is_none() {
        return Ok(false);
    }
    Ok(tx
        .prepare_cached(
            "INSERT INTO charges(source,reference,paid,fee) VALUES(?,?,?,?)
        ON CONFLICT(source,reference) DO UPDATE SET
          paid=coalesce(excluded.paid,paid),fee=coalesce(excluded.fee,fee)
        WHERE (paid,fee) IS NOT (coalesce(excluded.paid,paid),coalesce(excluded.fee,fee))",
        )?
        .execute(params![
            line.source.0,
            line.reference.0,
            line.paid.map(|a| a.to_string()),
            line.fee.map(|a| a.to_string())
        ])?
        > 0)
}

/// Records the latest store observation. The item keeps its title, date, original price and
/// classification; status and price details follow the store when it reports them.
fn update(tx: &Transaction, item: ItemId, o: &Observed) -> Result<bool> {
    let line = o.line;
    let order_id = line.order_id.as_ref().map(|v| v.0.as_str());
    let evidence = tx.prepare_cached("UPDATE evidence SET order_id=:order_id,title=:title,purchased=:purchased,currency=:currency,total=:total,quantity=:quantity,seller=:seller,tax=:tax,shipping=:shipping,discount=:discount,status=:status,delivered=:delivered
        WHERE source=:source AND reference=:reference
          AND (order_id,title,purchased,currency,total,quantity,seller,tax,shipping,discount,status,delivered)
          IS NOT (:order_id,:title,:purchased,:currency,:total,:quantity,:seller,:tax,:shipping,:discount,:status,:delivered)")?
        .execute(named_params!{":order_id":order_id,":title":line.title,":purchased":o.purchased,":currency":o.currency,":total":o.total,":quantity":line.quantity,":seller":line.seller,":tax":o.tax,":shipping":o.shipping,":discount":o.discount,":status":line.status,":delivered":o.delivered,":source":line.source.0,":reference":line.reference.0})?;
    let fields = "coalesce(:status,status),coalesce(:delivered,delivered),coalesce(:seller,seller),coalesce(:tax,tax),coalesce(:shipping,shipping),coalesce(:discount,discount),coalesce(order_id,:order_id)";
    let changed = tx.prepare_cached(&format!("UPDATE items SET (status,delivered,seller,tax,shipping,discount,order_id)=({fields})
        WHERE id=:item AND (status,delivered,seller,tax,shipping,discount,order_id) IS NOT ({fields})"))?
        .execute(named_params!{":status":line.status,":delivered":o.delivered,":seller":line.seller,":tax":o.tax,":shipping":o.shipping,":discount":o.discount,":order_id":order_id,":item":item.0})?;
    Ok(evidence + changed > 0)
}

pub fn search(db: &Connection, term: &str, limit: u32) -> Result<Vec<String>> {
    let text = normalize(term);
    let (predicate, value) = if text.chars().take(3).count() < 3 {
        ("instr(body,?) > 0", text)
    } else {
        (
            "search MATCH ?",
            format!("\"{}\"", text.replace('"', "\"\"")),
        )
    };
    let mut stmt = db.prepare(&format!("SELECT json_object('id',id,'title',title,'source',source,'reference',reference,'order_id',order_id,'purchased',purchased,'quantity',quantity,'total',total,'paid',paid,'fee',fee,'currency',currency,'tax',tax,'shipping',shipping,'discount',discount,'seller',seller,'status',status,'delivered',delivered,'english',english,'maker',maker,'model',model,'category',category,'classified_by',classified_by) FROM priced_items JOIN search ON search.rowid=priced_items.id WHERE {predicate} ORDER BY purchased DESC,id LIMIT ?"))?;
    Ok(stmt
        .query_map(params![value, limit], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn report(
    db: &Connection,
    reporting: &Currency,
    rates: &[(Currency, Decimal)],
    paid: bool,
) -> Result<Decimal> {
    let mut totals = BTreeMap::<String, Decimal>::new();
    let mut stmt = db.prepare("SELECT currency,total,paid FROM priced_items
        WHERE lower(trim(coalesce(status,''))) NOT IN
        ('cancelled','canceled','refunded','returned','unpaid','awaiting payment','キャンセル済み','キャンセル','返金済み')")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let subtotal = totals.entry(row.get(0)?).or_default();
        let amount: String = if paid {
            row.get::<_,Option<String>>(2)?.ok_or_else(||eyre!("payment amounts are missing for some items; use report without --paid for merchandise totals"))?
        } else {
            row.get(1)?
        };
        *subtotal = subtotal
            .checked_add(amount.parse()?)
            .ok_or_else(|| eyre!("subtotal overflow"))?;
    }
    let mut sum = Decimal::ZERO;
    let target = reporting.to_string();
    for (code, subtotal) in totals {
        println!("{code} {subtotal}");
        let rate = if code == target {
            Decimal::ONE
        } else {
            rates
                .iter()
                .find(|(c, _)| c.to_string() == code)
                .ok_or_else(|| eyre!("supply --rate {code}=<units of {target}>"))?
                .1
        };
        sum = subtotal
            .checked_mul(rate)
            .and_then(|v| sum.checked_add(v))
            .ok_or_else(|| eyre!("report overflow"))?;
    }
    Ok(sum)
}
