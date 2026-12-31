use super::*;
use serde_json::{Value, json};

fn ledger() -> Connection {
    let mut db = Connection::open_in_memory().unwrap();
    init(&mut db).unwrap();
    db
}

fn lines(value: Value) -> Vec<Purchase> {
    serde_json::from_value(value).unwrap()
}

fn store(reference: &str, extra: Value) -> Value {
    let mut line = json!({"source":"amazon.co.jp:default","reference":reference,"title":"Anker PowerCore 10000 モバイルバッテリー 大容量","purchased":"2026-11-03","currency":"JPY","total":"2990","quantity":1,"order_id":"250-1234567-7654321","tax":"272","seller":"Anker Japan"});
    line.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    line
}

fn mail(account: &str, reference: &str, extra: Value) -> Value {
    let mut line = json!({"source":format!("gmail:{account}"),"reference":reference,"title":"Anker PowerCore 10000","purchased":"2026-11-04","currency":"JPY","total":"2990.0","quantity":1});
    line.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    line
}

fn rows(db: &Connection) -> Vec<Value> {
    search(db, "", u32::MAX)
        .unwrap()
        .iter()
        .map(|row| serde_json::from_str(row).unwrap())
        .collect()
}

fn pending(db: &Connection, account: &str) -> Vec<Value> {
    db.prepare(PENDING_SQL)
        .unwrap()
        .query_map([account], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|v| serde_json::from_str(&v.unwrap()).unwrap())
        .collect()
}

fn review(db: &Connection, account: &str, message: &str, lines: Value) {
    db.execute(
        "INSERT INTO mail_review(account,message,lines) VALUES(?,?,?)",
        params![account, message, lines.to_string()],
    )
    .unwrap();
}

#[test]
fn inventory_filters_before_paging_and_searches_normalized_text() {
    let mut db = ledger();
    let input = (0..50)
        .map(|n| {
            store(
                &n.to_string(),
                json!({"title":format!("WH-1000XM5 電池 {n}")}),
            )
        })
        .collect::<Vec<_>>();
    import_store(&mut db, lines(json!(input)), None).unwrap();
    let page =
        |filters| serde_json::from_str::<Value>(&inventory::page(&db, filters).unwrap()).unwrap();
    let last = page(inventory::Filters {
        term: "wh1000",
        offset: 48,
        ..Default::default()
    });
    assert_eq!(last["total"], 50);
    assert_eq!(last["items"].as_array().unwrap().len(), 2);
    assert_eq!(last["items"][0]["reference"], "48");
    assert_eq!(
        page(inventory::Filters {
            term: "電池",
            source: "other",
            ..Default::default()
        })["items"],
        json!([])
    );
}

#[test]
fn manual_merge_rejects_stale_selection_and_keeps_both_sources_and_photo() {
    let mut db = ledger();
    let input = json!([
        store("first", json!({"total":"750"})),
        store(
            "second",
            json!({"title":"Alternate listing","photo_url":"https://m.media-amazon.com/images/I/example.jpg"})
        )
    ]);
    import_store(&mut db, lines(input.clone()), None).unwrap();
    db.execute(
        "INSERT INTO photos SELECT source,reference,url,x'0102' FROM photo_sources",
        [],
    )
    .unwrap();
    let page: Value =
        serde_json::from_str(&inventory::page(&db, Default::default()).unwrap()).unwrap();
    let a = &page["items"][0];
    let b = &page["items"][1];
    assert_eq!(b["photo"], true);
    let merge = |db: &mut Connection, a: &Value, b: &Value| {
        let body = json!({"keep":a,"duplicate":b}).to_string();
        inventory::merge(db, serde_json::from_str(&body).unwrap()).unwrap()
    };
    let mut stale = b.clone();
    stale["reference"] = json!("deleted");
    assert!(!merge(&mut db, a, &stale));
    assert!(!merge(&mut db, a, a));
    assert!(merge(&mut db, a, b));
    assert!(!merge(&mut db, a, b));
    assert_eq!(import_store(&mut db, lines(input), None).unwrap(), 0);
    assert_eq!(rows(&db).len(), 1);
    assert_eq!(rows(&db)[0]["total"], "750");
    assert_eq!(search(&db, "alternate", 10).unwrap().len(), 1);
    let id = a["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(inventory::photo(&db, id).unwrap(), Some(vec![1, 2]));
    remove(&mut db, &[id]).unwrap();
    assert!(inventory::photo(&db, id).unwrap().is_none());
    assert_eq!(
        db.query_row("SELECT count(*) FROM photos", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn stats_count_each_purchase_once_and_account_for_the_whole_file() {
    let mut db = ledger();
    let stats = |db: &Connection| serde_json::to_value(stats::load(db).unwrap()).unwrap();
    let empty = stats(&db);
    assert_eq!(empty["purchases"], 0);
    assert_eq!(empty["shops"], json!([]));

    import(
        &mut db,
        lines(json!([
            store(
                "a",
                json!({"purchased":"2025-01-05","category":"Other/Miscellaneous"})
            ),
            store("b", json!({"title":"Lamp"})),
            mail("me", "m:0", json!({"title":"Teapot","total":"5"})),
        ])),
        None,
    )
    .unwrap();
    // Two receipts of one merged purchase both have a photo.
    db.execute_batch(
        "INSERT INTO photos SELECT source,reference,'u',x'01' FROM evidence;
        UPDATE photos SET avif=NULL WHERE reference='b';
        UPDATE evidence SET item=(SELECT item FROM evidence WHERE reference='a') WHERE reference='m:0';
        DELETE FROM items WHERE reference='m:0';
        CREATE TABLE stores(source TEXT PRIMARY KEY,last_scan TEXT);
        INSERT INTO stores VALUES('amazon.co.jp:default','2026-12-31'),('yahoo:default',NULL);",
    )
    .unwrap();
    let full = stats(&db);
    assert_eq!(full["purchases"], 2);
    assert_eq!(full["photos"], 1);
    assert_eq!(
        full["shops"],
        json!([
            {"source":"amazon.co.jp:default","purchases":2,"photos":1,"first":"2025-01-05","last":"2026-11-03","synced":"2026-12-31"},
            {"source":"yahoo:default","purchases":0,"photos":0,"first":null,"last":null,"synced":null},
        ])
    );
    assert_eq!(
        full["years"],
        json!([{"name":"2026","purchases":1},{"name":"2025","purchases":1}])
    );
    assert_eq!(
        full["categories"],
        json!([{"name":"No category","purchases":1},{"name":"Other","purchases":1}])
    );
    let parts: i64 = full["storage"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| part["bytes"].as_i64().unwrap())
        .sum();
    assert_eq!(full["bytes"], parts);
}

#[test]
fn reviewed_mail_then_store_keeps_review_and_original_price() {
    let mut db = ledger();
    review(
        &db,
        "me@example.com",
        "m1",
        json!([{"source":"gmail","reference":"m1:0","title":"Anker PowerCore 10000","purchased":"2026-11-04","currency":"JPY","total":"2990.0","quantity":1}]),
    );
    db.execute(
        "UPDATE mail_review SET thread_id='thread42' WHERE message='m1'",
        [],
    )
    .unwrap();
    let mut reviewed = pending(&db, "me@example.com");
    assert_eq!(reviewed[0]["source"], "gmail:me@example.com");
    assert_eq!(
        reviewed[0]["email_url"],
        "https://mail.google.com/mail/?authuser=me%40example.com#all/thread42"
    );
    assert_eq!(reviewed[0]["reference"], "m1:0");
    reviewed[0]["category"] = json!("Other/Miscellaneous");
    assert_eq!(import(&mut db, lines(json!(reviewed)), None).unwrap(), 1);
    assert_eq!(
        import_store(&mut db, lines(json!([store("o1:0", json!({}))])), None).unwrap(),
        1
    );
    let all = rows(&db);
    assert_eq!(all.len(), 1, "{all:?}");
    let item = &all[0];
    assert_eq!(item["source"], "gmail:me@example.com");
    assert_eq!(item["total"], "2990.0");
    assert_eq!(item["category"], "Other/Miscellaneous");
    assert_eq!(item["classified_by"], "import");
    assert_eq!(item["tax"], "272");
    assert_eq!(item["order_id"], "250-1234567-7654321");
    assert_eq!(item["purchased"], "2026-11-03");
    assert_eq!(item["email_url"], reviewed[0]["email_url"]);
    let linked = store(
        "o1:0",
        json!({"order_url":"https://www.amazon.co.jp/your-orders/order-details?orderID=123"}),
    );
    import_store(&mut db, lines(json!([linked])), None).unwrap();
    let refreshed = rows(&db);
    assert_eq!(refreshed[0]["order_url"], linked["order_url"]);
    assert_eq!(refreshed[0]["email_url"], reviewed[0]["email_url"]);
    assert_eq!(search(&db, "モバイルバッテリー", 10).unwrap().len(), 1);
    assert!(pending(&db, "me@example.com").is_empty());
    assert_eq!(import(&mut db, lines(json!(reviewed)), None).unwrap(), 0);
    assert_eq!(rows(&db).len(), 1);
}

#[test]
fn store_then_mail_merges_and_survives_reimport_of_both() {
    let mut db = ledger();
    let order = json!([store("o1:0", json!({}))]);
    import_store(&mut db, lines(order.clone()), None).unwrap();
    let receipt = json!([mail(
        "me",
        "m1:0",
        json!({"order_id":"２５０-1234567-7654321"})
    )]);
    assert_eq!(import(&mut db, lines(receipt.clone()), None).unwrap(), 1);
    assert_eq!(import(&mut db, lines(receipt), None).unwrap(), 0);
    assert_eq!(import_store(&mut db, lines(order), None).unwrap(), 0);
    let all = rows(&db);
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(all[0]["source"], "amazon.co.jp:default");
    assert_eq!(all[0]["total"], "2990");
    assert_eq!(search(&db, "gmail:me", 10).unwrap().len(), 1);
}

#[test]
fn identical_repeat_purchases_are_not_paired_arbitrarily() {
    let mut db = ledger();
    import_store(
        &mut db,
        lines(json!([
            store("o1:0", json!({"order_id":null})),
            store("o2:0", json!({"order_id":null}))
        ])),
        None,
    )
    .unwrap();
    import(&mut db, lines(json!([mail("me", "m1:0", json!({}))])), None).unwrap();
    assert_eq!(rows(&db).len(), 3);
    // Receipts naming distinct orders pair once store refreshes report order numbers.
    import_store(
        &mut db,
        lines(json!([
            store("o1:0", json!({"order_id":"250-7319462-0458213"})),
            store("o2:0", json!({"order_id":"250-8836104-2297561"}))
        ])),
        None,
    )
    .unwrap();
    assert_eq!(rows(&db).len(), 3);
    import(
        &mut db,
        lines(json!([mail(
            "me",
            "m2:0",
            json!({"order_id":"２５０ ８８３６１０４ ２２９７５６１"})
        )])),
        None,
    )
    .unwrap();
    // The second receipt claims order B, which leaves order A as the first receipt's only match.
    let all = rows(&db);
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(search(&db, "m2:0", 10).unwrap()[0].contains("\"reference\":\"o2:0\""));
    assert!(search(&db, "m1:0", 10).unwrap()[0].contains("\"reference\":\"o1:0\""));
}

#[test]
fn lines_of_one_order_pair_by_title() {
    let mut db = ledger();
    import(
        &mut db,
        lines(json!([
            mail(
                "me",
                "m1:0",
                json!({"title":"単三電池 8本パック","total":"500","order_id":"X9"})
            ),
            mail(
                "me",
                "m1:1",
                json!({"title":"USB-C ケーブル 2m","total":"500","order_id":"X9"})
            )
        ])),
        None,
    )
    .unwrap();
    import_store(
        &mut db,
        lines(json!([
            store(
                "X9:a",
                json!({"title":"USB-C ケーブル 2m 急速充電","total":"500","order_id":"X9"})
            ),
            store(
                "X9:b",
                json!({"title":"単三電池 8本パック アルカリ","total":"500","order_id":"X9"})
            )
        ])),
        None,
    )
    .unwrap();
    let all = rows(&db);
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(search(&db, "アルカリ", 10).unwrap()[0].contains("\"reference\":\"m1:0\""));
}

#[test]
fn short_merchant_order_numbers_need_matching_titles() {
    let mut db = ledger();
    let shop = |title: &str| {
        store(
            "1001:0",
            json!({"source":"shop.example:default","title":title,"order_id":"#1001"}),
        )
    };
    import_store(
        &mut db,
        lines(json!([shop("Organic coffee beans 1kg")])),
        None,
    )
    .unwrap();
    import(
        &mut db,
        lines(json!([mail(
            "me",
            "m1:0",
            json!({"title":"Cotton T-shirt navy L","order_id":"1001"})
        )])),
        None,
    )
    .unwrap();
    assert_eq!(rows(&db).len(), 2);
    import(
        &mut db,
        lines(json!([mail(
            "me",
            "m2:0",
            json!({"title":"Organic coffee beans","order_id":"1001"})
        )])),
        None,
    )
    .unwrap();
    assert_eq!(rows(&db).len(), 2);
    assert!(search(&db, "m2:0", 10).unwrap()[0].contains("\"reference\":\"1001:0\""));
}

#[test]
fn different_amounts_or_orders_never_match() {
    let mut db = ledger();
    import_store(&mut db, lines(json!([store("o1:0", json!({}))])), None).unwrap();
    import(
        &mut db,
        lines(json!([
            mail("me", "m1:0", json!({"total":"2991"})),
            mail("me", "m2:0", json!({"order_id":"999-0000000-0000000"})),
            mail("me", "m3:0", json!({"purchased":"2026-11-08"}))
        ])),
        None,
    )
    .unwrap();
    assert_eq!(rows(&db).len(), 4);
}

#[test]
fn store_refresh_updates_delivery_and_counts_changes() {
    let mut db = ledger();
    import_store(
        &mut db,
        lines(json!([store("o1:0", json!({"status":"発送済み"}))])),
        None,
    )
    .unwrap();
    let delivered = json!([store(
        "o1:0",
        json!({"status":"配達済み","delivered":"2026-11-05","total":"2500"})
    )]);
    assert_eq!(
        import_store(&mut db, lines(delivered.clone()), None).unwrap(),
        1
    );
    assert_eq!(import_store(&mut db, lines(delivered), None).unwrap(), 0);
    let item = &rows(&db)[0];
    assert_eq!(item["status"], "配達済み");
    assert_eq!(item["delivered"], "2026-11-05");
    assert_eq!(item["total"], "2990");
    // Plain imports never rewrite known lines.
    import(
        &mut db,
        lines(json!([store("o1:0", json!({"status":"返品"}))])),
        None,
    )
    .unwrap();
    assert_eq!(rows(&db)[0]["status"], "配達済み");
}

#[test]
fn invalid_batches_change_nothing() {
    let mut db = ledger();
    let duplicate = json!([store("o1:0", json!({})), store("o1:0", json!({}))]);
    assert!(import_store(&mut db, lines(duplicate), None).is_err());
    assert!(import_store(&mut db, lines(json!([mail("me", "m1:0", json!({}))])), None).is_err());
    let blank_order = json!([
        store("o2:0", json!({})),
        store("o3:0", json!({"order_id":" "}))
    ]);
    assert!(import(&mut db, lines(blank_order), None).is_err());
    assert!(rows(&db).is_empty());
}

#[test]
fn receipts_repeating_one_order_count_once_in_any_order() {
    let order = "250-1234567-7654321";
    let receipt = |reference: &str, extra: Value| {
        let mut line = mail("me", reference, json!({"order_id":order}));
        line.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        line
    };
    let first = receipt("m1:0", json!({}));
    // Sent on dispatch, long after the order.
    let second = receipt("m2:0", json!({"purchased":"2026-11-20"}));
    let shop = store("o1:0", json!({}));
    for arrival in [
        [&first, &second, &shop],
        [&shop, &first, &second],
        [&first, &shop, &second],
    ] {
        let mut db = ledger();
        for line in arrival {
            import(&mut db, lines(json!([line])), None).unwrap();
        }
        assert_eq!(rows(&db).len(), 1, "{:?}", rows(&db));
        import(&mut db, lines(json!([first, second])), None).unwrap();
        assert_eq!(rows(&db).len(), 1);
    }

    // The same thing bought again, or twice in one order, is not a repeated receipt.
    let mut db = ledger();
    let twice = |message: &str| {
        json!([
            receipt(&format!("{message}:0"), json!({})),
            receipt(&format!("{message}:1"), json!({}))
        ])
    };
    import(&mut db, lines(twice("m1")), None).unwrap();
    import(&mut db, lines(twice("m2")), None).unwrap();
    assert_eq!(rows(&db).len(), 2);
    let again = receipt("m3:0", json!({"order_id":"250-9999999-1234567"}));
    let unknown = receipt("m4:0", json!({"order_id":null}));
    import(&mut db, lines(json!([again, unknown])), None).unwrap();
    assert_eq!(rows(&db).len(), 4);
}

#[test]
fn receipts_that_may_be_different_purchases_stay_separate() {
    let count = |receipts: &[(&str, &str, &str)]| {
        let mut db = ledger();
        for (reference, title, order) in receipts {
            let line = mail("me", reference, json!({"title":title,"order_id":order}));
            import(&mut db, lines(json!([line])), None).unwrap();
        }
        rows(&db).len()
    };
    let order = "250-1234567-7654321";
    // Two shops can both have an order 1001 for the same item and price.
    assert_eq!(
        count(&[
            ("m1:0", "Coffee beans", "#1001"),
            ("m2:0", "Coffee beans", "#1001")
        ]),
        2
    );
    // Variants of one order, confirmed in separate messages.
    assert_eq!(
        count(&[
            ("m1:0", "Cotton shirt navy L", order),
            ("m2:0", "Cotton shirt navy M", order)
        ]),
        2
    );
    // A cut-off title counts once if it can mean only one item.
    assert_eq!(
        count(&[
            ("m1:0", "Cotton shirt navy L", order),
            ("m2:0", "Cotton shirt", order)
        ]),
        1
    );
    let both = [
        ("m1:0", "Cotton shirt navy L", order),
        ("m1:1", "Cotton shirt navy M", order),
    ];
    assert_eq!(
        count(&[both[0], both[1], ("m2:0", "Cotton shirt", order)]),
        3
    );
    // The equal title wins, whichever item was stored first.
    assert_eq!(
        count(&[
            both[0],
            both[1],
            ("m2:0", both[1].1, order),
            ("m2:1", both[0].1, order)
        ]),
        2
    );
}

#[test]
fn scanned_mail_is_imported_unless_held_for_review() {
    let mut db = ledger();
    let line = |id: &str, title: &str| json!([{"source":"gmail","reference":format!("{id}:0"),"title":title,"purchased":"2026-11-01","currency":"JPY","total":"1200","quantity":1}]);
    review(&db, "me", "held", line("held", "Advert"));
    db.execute("UPDATE mail_review SET held=1", []).unwrap();
    review(&db, "me", "new", line("new", "Book"));
    review(&db, "other", "theirs", line("theirs", "Pen"));
    assert_eq!(import_mail(&mut db, "me").unwrap().added, 1);
    assert_eq!(import_mail(&mut db, "me").unwrap().added, 0);
    let all = rows(&db);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0]["title"], "Book");
    assert_eq!(pending(&db, "me")[0]["title"], "Advert");
}

#[test]
fn removed_purchases_never_come_back() {
    let mut db = ledger();
    let order = json!([
        store("o1:0", json!({})),
        store("o1:1", json!({"title":"Cable","total":"500"}))
    ]);
    import_store(&mut db, lines(order.clone()), None).unwrap();
    review(&db, "me", "m1", json!([mail("me", "m1:0", json!({}))]));
    db.execute("UPDATE mail_review SET held=0", []).unwrap();
    assert_eq!(import_mail(&mut db, "me").unwrap().matched, 1);

    let id = |title: &str| {
        let row = rows(&db);
        let row = row
            .iter()
            .find(|r| r["title"].as_str().unwrap().starts_with(title));
        ItemId(row.unwrap()["id"].as_i64().unwrap())
    };
    let anker = id("Anker");
    // All or nothing.
    assert!(remove(&mut db, &[anker, ItemId(999)]).is_err());
    assert_eq!(rows(&db).len(), 2);
    remove(&mut db, &[anker]).unwrap();

    // Neither the order page nor the receipt that was matched to it.
    assert_eq!(import_store(&mut db, lines(order), None).unwrap(), 0);
    assert!(pending(&db, "me").is_empty());
    assert_eq!(import_mail(&mut db, "me").unwrap().added, 0);
    assert_eq!(rows(&db).len(), 1);
    assert!(search(&db, "PowerCore", 10).unwrap().is_empty());
}

#[test]
fn pending_mail_is_scoped_to_the_account() {
    let mut db = ledger();
    let line = json!([{"source":"gmail","reference":"same:0","title":"Book","purchased":"2026-11-01","currency":"JPY","total":"1200","quantity":1}]);
    review(&db, "a", "same", line.clone());
    review(&db, "b", "same", line);
    let reviewed = lines(json!(pending(&db, "a")));
    import(&mut db, reviewed, None).unwrap();
    assert!(pending(&db, "a").is_empty());
    assert_eq!(pending(&db, "b")[0]["source"], "gmail:b");
    let reviewed = lines(json!(pending(&db, "b")));
    import(&mut db, reviewed, None).unwrap();
    assert_eq!(rows(&db).len(), 2);
}

#[test]
fn store_cutoff_skips_old_store_lines_but_not_mail() {
    let mut db = ledger();
    let cutoff = Some("2026-11-10".parse().unwrap());
    assert_eq!(
        import_store(&mut db, lines(json!([store("o1:0", json!({}))])), cutoff).unwrap(),
        0
    );
    assert_eq!(
        import(
            &mut db,
            lines(json!([mail("me", "m1:0", json!({}))])),
            cutoff
        )
        .unwrap(),
        1
    );
}

#[test]
fn legacy_ledger_gains_evidence_and_scoped_mail_references() {
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE categories(path TEXT PRIMARY KEY);
        CREATE TABLE items(
          id INTEGER PRIMARY KEY, source TEXT NOT NULL, reference TEXT NOT NULL,
          title TEXT NOT NULL, purchased TEXT NOT NULL, currency TEXT NOT NULL, total TEXT NOT NULL,
          quantity INTEGER NOT NULL, seller TEXT, tax TEXT, shipping TEXT, discount TEXT,
          status TEXT, delivered TEXT, english TEXT, maker TEXT, model TEXT,
          category TEXT REFERENCES categories(path), classified_by TEXT,
          UNIQUE(source,reference));
        CREATE TABLE mail_review(account TEXT NOT NULL,message TEXT NOT NULL,lines TEXT NOT NULL,PRIMARY KEY(account,message));
        INSERT INTO mail_review VALUES('me','m1','[{\"source\":\"gmail\",\"reference\":\"m1:0\"}]'),('a','m2','[]'),('b','m2','[]');
        INSERT INTO items(source,reference,title,purchased,currency,total,quantity) VALUES
          ('gmail','m1:0','Old receipt','2015-01-01','JPY','150',1),
          ('gmail','m2:0','Shared receipt','2015-01-02','JPY','300',1),
          ('market','a','単三電池','2015-01-03','JPY','150',1);").unwrap();
    init(&mut db).unwrap();
    init(&mut db).unwrap();
    let sources: Vec<String> = db
        .prepare("SELECT source FROM evidence ORDER BY reference")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(sources, ["market", "gmail:me", "gmail"]);
    // Found before receipts were imported directly, so the user may have left it out.
    let held: i64 = db
        .query_row("SELECT min(held) FROM mail_review", [], |r| r.get(0))
        .unwrap();
    assert_eq!(held, 1);
    assert!(pending(&db, "me").is_empty());
    assert_eq!(search(&db, "電池", 10).unwrap().len(), 1);
    assert_eq!(
        import(&mut db, lines(json!([{"source":"gmail:me","reference":"m1:0","title":"Old receipt","purchased":"2015-01-01","currency":"JPY","total":"150"}])), None).unwrap(),
        0
    );
}
