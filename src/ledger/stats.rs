//! What the ledger holds and how much space it takes, for `db stats` and the web dashboard.

use eyre::Result;
use indicatif::{HumanBytes, HumanCount};
use rusqlite::{Connection, Row};
use serde::Serialize;
use std::fmt;

#[derive(Serialize)]
pub struct Stats {
    /// Size of the database file.
    bytes: i64,
    purchases: u32,
    photos: u32,
    /// Purchases that have an English name.
    named: u32,
    shops: Vec<Shop>,
    years: Vec<Count>,
    categories: Vec<Count>,
    storage: Vec<Storage>,
}

/// A store or mail account. A merged purchase counts only where its kept record came from.
#[derive(Serialize)]
struct Shop {
    source: String,
    purchases: u32,
    photos: u32,
    first: Option<String>,
    last: Option<String>,
    synced: Option<String>,
}

#[derive(Serialize)]
struct Count {
    name: String,
    purchases: u32,
}

#[derive(Serialize)]
struct Storage {
    name: String,
    bytes: i64,
}

fn rows<T>(
    db: &Connection,
    sql: &str,
    read: fn(&Row) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    db.prepare(sql)?.query_map([], read)?.collect()
}

fn count(row: &Row) -> rusqlite::Result<Count> {
    Ok(Count {
        name: row.get(0)?,
        purchases: row.get(1)?,
    })
}

pub fn load(db: &Connection) -> Result<Stats> {
    // All numbers come from one snapshot, even while a sync is writing.
    let tx = db.unchecked_transaction()?;
    // Only account commands and syncs create this table.
    let stores = if tx.table_exists(None, "stores")? {
        "SELECT source,last_scan FROM stores"
    } else {
        "SELECT NULL AS source,NULL AS last_scan WHERE 0"
    };
    let shops = rows(
        &tx,
        &format!(
            "WITH registered AS ({stores}), pictured AS (
                SELECT DISTINCT e.item FROM photos p JOIN evidence e USING(source,reference)
                WHERE p.avif IS NOT NULL
            ), held AS (
                SELECT source,count(*) AS purchases,count(pictured.item) AS photos,
                    min(purchased) AS first,max(purchased) AS last
                FROM items LEFT JOIN pictured ON pictured.item=items.id GROUP BY source
            )
            SELECT source,coalesce(purchases,0) AS purchases,coalesce(photos,0),first,last,last_scan
            FROM held FULL JOIN registered USING(source) ORDER BY purchases DESC,source"
        ),
        |r| {
            Ok(Shop {
                source: r.get(0)?,
                purchases: r.get(1)?,
                photos: r.get(2)?,
                first: r.get(3)?,
                last: r.get(4)?,
                synced: r.get(5)?,
            })
        },
    )?;
    Ok(Stats {
        bytes: tx.query_row(
            "SELECT page_count*page_size FROM pragma_page_count,pragma_page_size",
            [],
            |r| r.get(0),
        )?,
        purchases: shops.iter().map(|shop| shop.purchases).sum(),
        photos: shops.iter().map(|shop| shop.photos).sum(),
        named: tx.query_row("SELECT count(english) FROM items", [], |r| r.get(0))?,
        shops,
        years: rows(
            &tx,
            "SELECT substr(purchased,1,4) AS year,count(*) FROM items GROUP BY year ORDER BY year DESC",
            count,
        )?,
        categories: rows(
            &tx,
            "SELECT coalesce(substr(category,1,instr(category||'/','/')-1),'No category') AS name,count(*) AS n
            FROM items GROUP BY 1 ORDER BY n DESC,name",
            count,
        )?,
        // Indexes count towards their table. Free pages belong to no table.
        storage: rows(
            &tx,
            "SELECT CASE
                WHEN t.tbl_name='photos' THEN 'Photos'
                WHEN t.tbl_name GLOB 'search*' THEN 'Search index'
                WHEN t.tbl_name IN ('items','evidence','evidence_links','charges','photo_sources') THEN 'Purchases'
                ELSE 'Other data' END AS name, sum(s.pgsize) AS bytes
            FROM dbstat s LEFT JOIN sqlite_schema t ON t.name=s.name
            WHERE s.aggregate=1 GROUP BY 1
            UNION ALL SELECT 'Free space',freelist_count*page_size
            FROM pragma_freelist_count,pragma_page_size WHERE freelist_count>0
            ORDER BY bytes DESC",
            |r| {
                Ok(Storage {
                    name: r.get(0)?,
                    bytes: r.get(1)?,
                })
            },
        )?,
    })
}

fn size(bytes: i64) -> String {
    HumanBytes(bytes.cast_unsigned()).to_string()
}

fn number(count: u32) -> String {
    HumanCount(count.into()).to_string()
}

impl fmt::Display for Stats {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        writeln!(f, "Database size      {}", size(self.bytes))?;
        for part in &self.storage {
            writeln!(f, "  {:<17}{}", part.name, size(part.bytes))?;
        }
        writeln!(f, "Purchases          {}", number(self.purchases))?;
        writeln!(f, "With a photo       {}", number(self.photos))?;
        writeln!(f, "With English name  {}", number(self.named))?;

        if self.shops.is_empty() {
            return Ok(());
        }
        let name = |shop: &Shop| {
            let source = &shop.source;
            source.strip_suffix(":default").unwrap_or(source).to_owned()
        };
        let width = self
            .shops
            .iter()
            .map(|shop| name(shop).chars().count())
            .fold(4, usize::max);
        writeln!(
            f,
            "\n{:<width$}  {:>9}  {:>7}  {:<10}  {:<10}  Last sync",
            "Shop", "Purchases", "Photos", "First", "Latest"
        )?;
        let date = |date: &Option<String>| date.clone().unwrap_or_else(|| "-".into());
        for shop in &self.shops {
            writeln!(
                f,
                "{:<width$}  {:>9}  {:>7}  {:<10}  {:<10}  {}",
                name(shop),
                number(shop.purchases),
                number(shop.photos),
                date(&shop.first),
                date(&shop.last),
                date(&shop.synced),
            )?;
        }
        for (title, counts) in [("Year", &self.years), ("Category", &self.categories)] {
            if counts.is_empty() {
                continue;
            }
            let width = counts
                .iter()
                .map(|count| count.name.chars().count())
                .fold(title.len(), usize::max);
            writeln!(f, "\n{title:<width$}  {:>9}", "Purchases")?;
            for count in counts {
                writeln!(f, "{:<width$}  {:>9}", count.name, number(count.purchases))?;
            }
        }
        Ok(())
    }
}
