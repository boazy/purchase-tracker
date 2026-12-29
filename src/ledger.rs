use crate::{
    config::Currency,
    taxonomy::{self, Category},
};
use eyre::{Result, ensure, eyre};
use jiff::civil::Date;
use rusqlite::{Connection, functions::FunctionFlags, params};
use rust_decimal::Decimal;
use serde::Deserialize;
use std::collections::BTreeMap;
use unicode_normalization::UnicodeNormalization;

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
          category TEXT REFERENCES categories(path), classified_by TEXT,
          UNIQUE(source,reference));
        CREATE VIRTUAL TABLE IF NOT EXISTS search USING fts5(body, tokenize='trigram');
        CREATE VIEW IF NOT EXISTS documents AS SELECT id,normalize(concat_ws(' ',source,reference,title,purchased,currency,seller,status,delivered,english,maker,model,category)) AS body FROM items;
        CREATE TRIGGER IF NOT EXISTS index_new AFTER INSERT ON items BEGIN
          INSERT INTO search(rowid,body) SELECT id,body FROM documents WHERE id=new.id; END;
        CREATE TRIGGER IF NOT EXISTS index_change AFTER UPDATE ON items BEGIN
          UPDATE search SET body=(SELECT body FROM documents WHERE id=new.id) WHERE rowid=new.id; END;
        CREATE TRIGGER IF NOT EXISTS index_remove AFTER DELETE ON items BEGIN
          DELETE FROM search WHERE rowid=old.id; END;")?;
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

#[derive(Deserialize)]
#[serde(transparent)]
struct LineReference(String);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Purchase {
    source: String,
    reference: LineReference,
    title: String,
    purchased: Date,
    currency: String,
    #[serde(with = "rust_decimal::serde::str")]
    total: Decimal,
    #[serde(default = "one")]
    quantity: u32,
    seller: Option<String>,
    tax: Option<Decimal>,
    shipping: Option<Decimal>,
    discount: Option<Decimal>,
    status: Option<String>,
    delivered: Option<Date>,
    category: Option<Category>,
}
fn one() -> u32 {
    1
}

pub fn import(db: &mut Connection, lines: Vec<Purchase>, cutoff: Option<Date>) -> Result<usize> {
    let tx = db.transaction()?;
    let mut count = 0;
    for line in lines {
        // Gmail has already filtered by message date, not the purchase date.
        if line.source != "gmail" && cutoff.is_some_and(|c| line.purchased < c) {
            continue;
        }
        ensure!(
            line.quantity > 0
                && !line.title.trim().is_empty()
                && !line.source.trim().is_empty()
                && !line.reference.0.trim().is_empty(),
            "invalid purchase line"
        );
        let currency = line.currency.parse::<Currency>()?;
        count += tx.execute("INSERT INTO items(source,reference,title,purchased,currency,total,quantity,seller,tax,shipping,discount,status,delivered,category,classified_by)
        VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(source,reference) DO NOTHING",params![line.source,line.reference.0,line.title,line.purchased.to_string(),currency.to_string(),line.total.to_string(),line.quantity,line.seller,line.tax.map(|v|v.to_string()),line.shipping.map(|v|v.to_string()),line.discount.map(|v|v.to_string()),line.status,line.delivered.map(|v|v.to_string()),line.category.as_ref().map(Category::path),line.category.as_ref().map(|_|"import")])?;
    }
    tx.commit()?;
    Ok(count)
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
    let mut stmt = db.prepare(&format!("SELECT json_object('id',id,'title',title,'source',source,'reference',reference,'purchased',purchased,'quantity',quantity,'total',total,'currency',currency,'tax',tax,'shipping',shipping,'discount',discount,'seller',seller,'status',status,'delivered',delivered,'english',english,'maker',maker,'model',model,'category',category,'classified_by',classified_by) FROM items JOIN search ON search.rowid=items.id WHERE {predicate} ORDER BY purchased DESC,id LIMIT ?"))?;
    Ok(stmt
        .query_map(params![value, limit], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn report(
    db: &Connection,
    reporting: &Currency,
    rates: &[(Currency, Decimal)],
) -> Result<Decimal> {
    let mut totals = BTreeMap::<String, Decimal>::new();
    let mut stmt = db.prepare("SELECT currency,total FROM items")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let subtotal = totals.entry(row.get(0)?).or_default();
        *subtotal = subtotal
            .checked_add(row.get::<_, String>(1)?.parse()?)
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
