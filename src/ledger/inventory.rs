use super::{LineReference, PURCHASE_FIELDS, Source, reconcile, search_condition};
use crate::ItemId;
use eyre::Result;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;

#[derive(Default)]
pub struct Filters<'a> {
    pub term: &'a str,
    pub source: &'a str,
    pub category: &'a str,
    pub oldest: bool,
    pub offset: u32,
}

// Page, count and filter choices all come from the same SQLite snapshot.
pub fn page(db: &Connection, filters: Filters<'_>) -> Result<String> {
    let (predicate, value) = search_condition(filters.term);
    let matches = if value.is_empty() {
        "1".to_owned()
    } else {
        format!("id IN (SELECT rowid FROM search WHERE {predicate})")
    };
    let order = if filters.oldest { "ASC" } else { "DESC" };
    let sql = format!(
        "WITH matching AS MATERIALIZED (
            SELECT id,purchased FROM items WHERE {matches}
            AND (?2='' OR source=?2) AND (?3='' OR category=?3)
        ), page AS (
            SELECT id FROM matching ORDER BY purchased {order},id LIMIT 48 OFFSET ?4
        )
        SELECT json_object(
            'total',(SELECT count(*) FROM matching),
            'sources',json((SELECT json_group_array(DISTINCT source ORDER BY source) FROM items)),
            'categories',json((SELECT json_group_array(DISTINCT category ORDER BY category) FROM items WHERE category IS NOT NULL)),
            'items',json((SELECT json_group_array(json_object('id',CAST(id AS TEXT),{PURCHASE_FIELDS},
                'also_seen',json((SELECT json_group_array(json_object('source',e.source,'reference',e.reference,'title',e.title))
                    FROM evidence e WHERE e.item=priced_items.id AND
                    (e.source,e.reference)<>(priced_items.source,priced_items.reference))),
                'photo',json(CASE WHEN EXISTS(SELECT 1 FROM evidence e JOIN photos USING(source,reference)
                WHERE e.item=priced_items.id AND avif IS NOT NULL) THEN 'true' ELSE 'false' END)) ORDER BY purchased {order},id)
                FROM priced_items WHERE id IN page)))"
    );
    Ok(db.prepare_cached(&sql)?.query_row(
        params![value, filters.source, filters.category, filters.offset],
        |r| r.get(0),
    )?)
}

pub fn photo(db: &Connection, id: ItemId) -> Result<Option<Vec<u8>>> {
    Ok(db
        .prepare_cached(
            "SELECT p.avif FROM evidence e JOIN photos p USING(source,reference)
         JOIN items i ON i.id=e.item WHERE e.item=? AND p.avif IS NOT NULL
         ORDER BY (e.source=i.source AND e.reference=i.reference) DESC LIMIT 1",
        )?
        .query_row([id.0], |r| r.get(0))
        .optional()?)
}

#[derive(Deserialize)]
struct Selection {
    #[serde(deserialize_with = "item_id")]
    id: ItemId,
    source: Source,
    reference: LineReference,
}

fn item_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<ItemId, D::Error> {
    <&str>::deserialize(d)?
        .parse()
        .map_err(serde::de::Error::custom)
}

#[derive(Deserialize)]
pub struct Merge {
    keep: Selection,
    duplicate: Selection,
}

// A user can identify duplicates outside the automatic matcher's date and title rules.
// SQLite may reuse a deleted rowid, so check both original identities under the write lock.
pub fn merge(db: &mut Connection, Merge { keep, duplicate }: Merge) -> Result<bool> {
    if keep.id == duplicate.id {
        return Ok(false);
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if !tx
        .prepare_cached(
            "SELECT 1 FROM items a JOIN items b ON a.currency=b.currency
         WHERE (a.id,a.source,a.reference)=(?,?,?) AND (b.id,b.source,b.reference)=(?,?,?)",
        )?
        .exists(params![
            keep.id.0,
            keep.source.0,
            keep.reference.0,
            duplicate.id.0,
            duplicate.source.0,
            duplicate.reference.0
        ])?
    {
        return Ok(false);
    }
    reconcile::merge(&tx, keep.id, duplicate.id, false)?;
    tx.commit()?;
    Ok(true)
}
