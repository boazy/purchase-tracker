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

pub mod duplicates;
pub mod inventory;
mod reconcile;
pub mod stats;
#[cfg(test)]
mod tests;

const SCHEMA_VERSION: i64 = 6;

/// Gmail lines of one account (`?1`) that are not in the ledger yet, and whether they are held
/// for review. Each value is a purchase line whose source is scoped to the account.
pub const PENDING_SQL: &str = "SELECT json_set(j.value,'$.source','gmail:'||m.account,'$.email_url',gmail_url(m.account,m.thread_id)) AS value, m.held
    FROM mail_review m, json_each(m.lines) j
    WHERE m.account=?1 AND NOT EXISTS(SELECT 1 FROM evidence e
      WHERE e.source IN ('gmail','gmail:'||m.account) AND e.reference=json_extract(j.value,'$.reference'))
      AND NOT EXISTS(SELECT 1 FROM removed r
      WHERE r.source IN ('gmail','gmail:'||m.account) AND r.reference=json_extract(j.value,'$.reference'))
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
    db.create_scalar_function(
        "gmail_url",
        2,
        FunctionFlags::SQLITE_DETERMINISTIC | FunctionFlags::SQLITE_UTF8,
        |ctx| {
            let account = ctx.get_raw(0).as_str()?;
            let Some(thread) = ctx.get_raw(1).as_str_or_null()? else {
                return Ok(None);
            };
            let mut url = url::Url::parse("https://mail.google.com/mail/").unwrap();
            url.query_pairs_mut().append_pair("authuser", account);
            url.set_fragment(Some(&format!("all/{thread}")));
            Ok(Some(url.to_string()))
        },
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
    if version < 2 {
        tx.execute_batch(
            "ALTER TABLE mail_review ADD COLUMN thread_id TEXT;
            PRAGMA user_version=2;",
        )?;
    }
    if version < 3 {
        // Everything found so far was offered for review, and what the user left out of an
        // import is not marked, so none of it may be imported without asking.
        tx.execute_batch(
            "ALTER TABLE mail_review ADD COLUMN held INTEGER NOT NULL DEFAULT 0;
            UPDATE mail_review SET held=1;
            PRAGMA user_version=3;",
        )?;
    }
    if version < 4 {
        // `removed` keeps deleted purchases from returning with the next sync or scan.
        tx.execute_batch(
            "ALTER TABLE mail_review ADD COLUMN sender TEXT;
            CREATE TABLE removed(source TEXT NOT NULL,reference TEXT NOT NULL,PRIMARY KEY(source,reference)) WITHOUT ROWID;
            CREATE TABLE different_items(
              a INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
              b INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
              PRIMARY KEY(a,b)) WITHOUT ROWID;
            CREATE INDEX different_items_b ON different_items(b);
            PRAGMA user_version=4;",
        )?;
    }
    if version < 5 {
        // Until now models got the styling of HTML mail instead of its text, so messages without
        // a purchase have to be scanned again.
        tx.execute_batch(
            "DELETE FROM mail_review WHERE lines='[]';
            DROP TABLE IF EXISTS mail_progress;
            PRAGMA user_version=5;",
        )?;
    }
    if version < 6 {
        // Set for messages that were not read because the judge saw no purchase in them.
        tx.execute_batch(
            "ALTER TABLE mail_review ADD COLUMN judged REAL;
            PRAGMA user_version=6;",
        )?;
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS photo_sources(
        source TEXT NOT NULL, reference TEXT NOT NULL, url TEXT NOT NULL,
        PRIMARY KEY(source,reference),
        FOREIGN KEY(source,reference) REFERENCES evidence(source,reference)
        ON UPDATE CASCADE ON DELETE CASCADE) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS photos(
        source TEXT NOT NULL, reference TEXT NOT NULL, url TEXT NOT NULL, avif BLOB,
        PRIMARY KEY(source,reference),
        FOREIGN KEY(source,reference) REFERENCES evidence(source,reference)
        ON UPDATE CASCADE ON DELETE CASCADE) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS evidence_links(
        source TEXT NOT NULL, reference TEXT NOT NULL, url TEXT NOT NULL,
        PRIMARY KEY(source,reference),
        FOREIGN KEY(source,reference) REFERENCES evidence(source,reference)
        ON UPDATE CASCADE ON DELETE CASCADE) WITHOUT ROWID;",
    )?;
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
    order_url: Option<String>,
    photo_url: Option<String>,
    email_url: Option<String>,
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

/// How many of these lines belong to purchases the user removed, which an import leaves out.
pub fn count_removed(db: &Connection, lines: &[Purchase]) -> Result<usize> {
    let mut count = 0;
    for line in lines {
        count += usize::from(is_removed(db, line)?);
    }
    Ok(count)
}

fn is_removed(db: &Connection, line: &Purchase) -> Result<bool> {
    Ok(db
        .prepare_cached("SELECT 1 FROM removed WHERE source=? AND reference=?")?
        .exists(params![line.source.0, line.reference.0])?)
}

/// Deletes purchases for good and returns a description of each. Changes nothing if any of them
/// does not exist.
pub fn remove(db: &mut Connection, items: &[ItemId]) -> Result<Vec<String>> {
    let tx = db.transaction()?;
    let mut removed = Vec::new();
    for item in items {
        let label = tx
            .query_row(
                "SELECT id||': '||title||' ('||purchased||', '||total||' '||currency||')' FROM items WHERE id=?",
                [item.0],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| eyre!("there is no purchase with ID {}; nothing was removed", item.0))?;
        tx.execute(
            "INSERT OR IGNORE INTO removed SELECT source,reference FROM evidence WHERE item=?",
            [item.0],
        )?;
        tx.execute("DELETE FROM items WHERE id=?", [item.0])?;
        removed.push(label);
    }
    tx.commit()?;
    Ok(removed)
}

pub struct ImportedMail {
    pub added: usize,
    /// Lines that belong to a purchase already in the ledger.
    pub matched: usize,
}

/// Adds the account's scanned receipts, except those held for review.
pub fn import_mail(db: &mut Connection, account: &str) -> Result<ImportedMail> {
    let pending = db
        .prepare(PENDING_SQL)?
        .query_map([account], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let lines = pending
        .iter()
        .filter(|(_, held)| !held)
        .map(|(line, _)| Ok(serde_json::from_str(line)?))
        .collect::<Result<Vec<Purchase>>>()?;
    let items =
        |db: &Connection| db.query_row("SELECT count(*) FROM items", [], |r| r.get::<_, i64>(0));
    let before = items(db)?;
    let imported = import(db, lines, None)?;
    let added = usize::try_from(items(db)? - before).unwrap_or(0);
    Ok(ImportedMail {
        added,
        matched: imported.saturating_sub(added),
    })
}

/// Reports a line the ledger would refuse, before it is kept for a later import.
pub fn check(line: &Purchase) -> Result<()> {
    line.observe().map(drop)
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
        if is_removed(&tx, line)? {
            continue;
        }
        let known = tx
            .prepare_cached("SELECT item FROM evidence WHERE source=? AND reference=?")?
            .query_row(params![line.source.0, line.reference.0], |r| r.get(0))
            .optional()?
            .map(ItemId);
        let link_changed = if known.is_some() {
            record_link(&tx, line)?
        } else {
            false
        };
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
                if update(&tx, item, &observed)? || charges_changed || link_changed {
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
    record_link(tx, line)?;
    Ok(item)
}

fn record_link(tx: &Transaction, line: &Purchase) -> Result<bool> {
    let mail = line.source.is_mail();
    // A missing or unfamiliar CDN must not prevent an order from syncing.
    let mut changed = false;
    if !mail
        && let Some(raw) = &line.photo_url
        && let Ok(url) = url::Url::parse(raw)
        && crate::photos::trusted(&url)
    {
        changed = tx
            .prepare_cached(
                "INSERT INTO photo_sources(source,reference,url) VALUES(?,?,?)
              ON CONFLICT(source,reference) DO UPDATE SET url=excluded.url WHERE url<>excluded.url",
            )?
            .execute(params![line.source.0, line.reference.0, url.as_str()])?
            > 0;
    }
    let raw = match (&line.order_url, &line.email_url, mail) {
        (None, None, _) => return Ok(changed),
        (Some(url), None, false) | (None, Some(url), true) => url,
        _ => eyre::bail!("link type does not match purchase source"),
    };
    let url = url::Url::parse(raw)?;
    ensure!(
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && (!mail || url.host_str() == Some("mail.google.com")),
        "invalid purchase link"
    );
    Ok(tx
        .prepare_cached(
            "INSERT INTO evidence_links(source,reference,url) VALUES(?,?,?)
        ON CONFLICT(source,reference) DO UPDATE SET url=excluded.url WHERE url<>excluded.url",
        )?
        .execute(params![line.source.0, line.reference.0, url.as_str()])?
        > 0
        || changed)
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

fn search_condition(term: &str) -> (&'static str, String) {
    let text = normalize(term);
    if text.chars().take(3).count() < 3 {
        ("instr(body,?) > 0", text)
    } else {
        (
            "search MATCH ?",
            format!("\"{}\"", text.replace('"', "\"\"")),
        )
    }
}

const PURCHASE_FIELDS: &str = "'title',title,'source',source,'reference',reference,'order_id',order_id,
        'order_url',(SELECT l.url FROM evidence e JOIN evidence_links l USING(source,reference)
            WHERE e.item=priced_items.id AND e.source<>'gmail' AND substr(e.source,1,6)<>'gmail:' LIMIT 1),
        'email_url',(SELECT CASE WHEN m.thread_id IS NOT NULL THEN gmail_url(m.account,m.thread_id)
            WHEN l.url NOT LIKE 'https://mail.google.com/mail/u/?authuser=%#all/%' THEN l.url END FROM evidence e
            LEFT JOIN evidence_links l USING(source,reference)
            LEFT JOIN mail_review m ON e.source='gmail:'||m.account AND m.message=substr(e.reference,1,instr(e.reference,':')-1)
            WHERE e.item=priced_items.id AND (e.source='gmail' OR substr(e.source,1,6)='gmail:') AND (l.url IS NOT NULL OR m.message IS NOT NULL) LIMIT 1),
         'purchased',purchased,'quantity',quantity,'total',total,'paid',paid,'fee',fee,'currency',currency,'tax',tax,'shipping',shipping,'discount',discount,'seller',seller,'status',status,'delivered',delivered,'english',english,'maker',maker,'model',model,'category',category,'classified_by',classified_by";

pub fn search(db: &Connection, term: &str, limit: u32) -> Result<Vec<String>> {
    let (predicate, value) = search_condition(term);
    let mut stmt = db.prepare(&format!("SELECT json_object('id',id,{PURCHASE_FIELDS}) FROM priced_items JOIN search ON search.rowid=priced_items.id WHERE {predicate} ORDER BY purchased DESC,id LIMIT ?"))?;
    Ok(stmt
        .query_map(params![value, limit], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn report(
    db: &Connection,
    reporting: &Currency,
    rates: &[(Currency, Decimal)],
    paid: bool,
    offline: bool,
) -> Result<Decimal> {
    let mut totals = BTreeMap::<Currency, BTreeMap<Date, Decimal>>::new();
    let mut stmt = db.prepare("SELECT currency,total,paid,purchased FROM priced_items
        WHERE lower(trim(coalesce(status,''))) NOT IN
        ('cancelled','canceled','refunded','returned','unpaid','awaiting payment','expired','キャンセル済み','キャンセル','返金済み')")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let currency = row.get_ref(0)?.as_str()?.parse()?;
        let day = row.get_ref(3)?.as_str()?.parse()?;
        let subtotal = totals.entry(currency).or_default().entry(day).or_default();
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
    drop(rows);
    drop(stmt);
    for (code, amounts) in totals {
        let subtotal = amounts
            .values()
            .try_fold(Decimal::ZERO, |sum, value| sum.checked_add(*value))
            .ok_or_else(|| eyre!("subtotal overflow"))?;
        println!("{code} {subtotal}");
        let converted = if code == *reporting {
            subtotal
        } else if let Some((_, rate)) = rates.iter().find(|(c, _)| *c == code) {
            subtotal
                .checked_mul(*rate)
                .ok_or_else(|| eyre!("report overflow"))?
        } else {
            crate::rates::convert(db, code, *reporting, &amounts, offline)?
        };
        sum = sum
            .checked_add(converted)
            .ok_or_else(|| eyre!("report overflow"))?;
    }
    Ok(sum)
}
