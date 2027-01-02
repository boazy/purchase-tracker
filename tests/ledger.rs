use std::fs;
use std::process::{Command, Output};
use tempfile::TempDir;

struct App(TempDir);
impl App {
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_purchases"))
            .current_dir(self.0.path())
            .env("XDG_CONFIG_HOME", self.0.path())
            .env("XDG_DATA_HOME", self.0.path())
            .args(args)
            .output()
            .unwrap()
    }
    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }
    fn write(&self, name: &str, body: &str) {
        fs::write(self.0.path().join(name), body).unwrap();
    }
    fn seed() -> Self {
        let app = Self(tempfile::tempdir().unwrap());
        app.write("lines.json",r#"[
            {"source":"market","reference":"a","title":"単三電池","purchased":"2015-01-01","total":"150","currency":"JPY","category":"Other/Miscellaneous"},
            {"source":"shop","reference":"b","title":"ＳＯＮＹ WH-1000XM5","purchased":"2015-02-01","total":"2.50","currency":"USD","category":"Other/Uncategorized"} ]"#);
        app.ok(&["import", "lines.json"]);
        app
    }
}

#[test]
fn original_amounts_and_normalized_substrings_survive_reimport() {
    let app = App::seed();
    app.ok(&["import", "lines.json"]);
    assert_eq!(app.ok(&["search", "電池"]).lines().count(), 1);
    assert!(app.ok(&["search", "sony wh1000xm5"]).contains("2.50"));
    assert!(!app.run(&["report", "--offline"]).status.success());
    assert!(
        app.ok(&["report", "--rate", "USD=150"])
            .contains("Total: JPY 525")
    );
    app.write("purchases/config.toml", "reporting_currency='USD'");
    assert!(
        app.ok(&["report", "--rate", "JPY=0.01"])
            .contains("Total: USD 4.00")
    );
    assert!(app.ok(&["search", "電池"]).contains("JPY"));
}

#[test]
fn config_is_generated_once_and_shown_even_when_invalid() {
    let app = App(tempfile::tempdir().unwrap());
    let path = app.0.path().join("purchases/config.toml");
    let location = path.to_str().unwrap();

    let missing = app.ok(&["config", "show"]);
    assert!(missing.contains(location) && missing.contains("does not exist"));
    assert!(!path.exists());

    assert!(app.ok(&["config", "generate"]).contains(location));
    let example = fs::read_to_string(&path).unwrap();
    assert_eq!(
        app.ok(&["config", "show"]),
        format!("# {location}\n{example}")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    app.write("purchases/config.toml", "mail.history = 'soon'");
    assert!(!app.run(&["config", "generate"]).status.success());
    assert_eq!(fs::read_to_string(&path).unwrap(), "mail.history = 'soon'");
    let invalid = app.run(&["config", "show"]);
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stdout).ends_with("mail.history = 'soon'\n"));
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("mail.history must be"));
    // Neither command needs the ledger.
    assert!(!app.0.path().join("purchases/purchases.db").exists());
}

#[test]
fn conversion_uses_purchase_day_and_manual_rates_override_cache() {
    let app = App::seed();
    let db = rusqlite::Connection::open(app.0.path().join("purchases/purchases.db")).unwrap();
    assert!(!app.run(&["report", "--offline"]).status.success());
    db.execute_batch(
        "INSERT INTO fx_rates(base,quote,day,observed,rate) VALUES
        ('USD','JPY','2015-02-01','2015-01-30','110.2'),
        ('USD','JPY','2015-02-02','2015-02-02','109.5');",
    )
    .unwrap();
    app.write("more.json",r#"[{"source":"shop","reference":"c","title":"Batteries","purchased":"2015-02-02","total":"2","currency":"USD"}]"#);
    app.ok(&["import", "more.json"]);
    assert!(
        app.ok(&["report", "--offline"])
            .contains("Total: JPY 644.5")
    );
    assert!(
        app.ok(&["report", "--offline", "--rate", "USD=100"])
            .contains("Total: JPY 600")
    );
}

#[test]
fn reviewed_mail_survives_a_short_store_window() {
    let app = App(tempfile::tempdir().unwrap());
    let review = ["mail", "scan", "test", "--limit", "0", "-o", "-"];
    app.ok(&review);
    app.write(
        "purchases/config.toml",
        "mail.history='all'\nstore_history=5",
    );
    let db = rusqlite::Connection::open(app.0.path().join("purchases/purchases.db")).unwrap();
    db.execute(
        "INSERT INTO mail_review(account,message,lines) VALUES('test','receipt',?)",
        [r#"[{"source":"gmail","reference":"receipt:0","title":"Old receipt","purchased":"2015-01-01","currency":"JPY","total":"150","quantity":1}]"#],
    ).unwrap();
    let pending = app.ok(&review);
    // Written out for review, so a plain scan must leave it alone.
    app.ok(&review[..5]);
    assert!(app.ok(&["search", "Old receipt"]).is_empty());
    app.ok(&[
        "mail",
        "scan",
        "test",
        "--limit",
        "0",
        "-o",
        "reviewed.json",
    ]);
    assert_eq!(
        fs::read_to_string(app.0.path().join("reviewed.json")).unwrap(),
        pending
    );
    assert!(
        !app.run(&["mail", "scan", "test", "--limit", "0", "-o", "missing/file"])
            .status
            .success()
    );
    app.write("store.json", &pending.replace("gmail", "store"));
    app.ok(&["import", "store.json"]);
    app.ok(&["import", "reviewed.json"]);
    let found = app.ok(&["search", "Old receipt"]);
    assert_eq!(found.lines().count(), 1);
    assert!(found.contains("gmail"));
    assert!(
        serde_json::from_str::<Vec<serde_json::Value>>(&app.ok(&review))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn cancelled_and_expired_orders_do_not_inflate_merchandise_or_payments() {
    let app = App(tempfile::tempdir().unwrap());
    app.write("orders.json",r#"[
        {"source":"amazon.co.jp:default","reference":"249-3333333-3333333:B0CCCCCCC1","title":"キャンセルした商品","purchased":"2024-01-10","currency":"JPY","total":"1000","status":"cancelled"},
        {"source":"aliexpress:default","reference":"8119433631984035:1","title":"Zigbee plug","purchased":"2020-10-16","currency":"JPY","total":"2544","status":"Expired"},
        {"source":"amazon.co.jp:default","reference":"249-2222222-2222222:B0BBBBBBB1","title":"コーヒー豆 500g","purchased":"2024-03-05","currency":"JPY","total":"2500","shipping":"410","discount":"200","paid":"2610"},
        {"source":"mercari:default","reference":"m10000000001","title":"イヤホン","purchased":"2026-12-20","currency":"JPY","total":"1500","fee":"100","paid":"1400"}
    ]"#);
    app.ok(&["import", "orders.json"]);
    assert!(app.ok(&["search", "キャンセル"]).contains("1000"));
    assert!(app.ok(&["report"]).contains("Total: JPY 4000"));
    assert!(app.ok(&["report", "--paid"]).contains("Total: JPY 4010"));
    assert!(!App::seed().run(&["report", "--paid"]).status.success());
}

#[test]
fn migration_is_atomic_and_matches_original_paths_once() {
    let app = App::seed();
    app.write("tree", "New/Miscellaneous\nNew/Uncategorized\nPower");
    app.write("rules", r#"[{"from":"Other/Miscellaneous","to":"Power"}]"#);
    let cmd = ["reclassify", "rules", "--taxonomy", "tree", "--apply"];
    assert!(!app.run(&cmd).status.success());
    assert_eq!(app.ok(&["search", "Other/"]).lines().count(), 2);
    app.write(
        "rules",
        r#"[{"title":"電池","to":"Power"},{"from":"Other","to":"New","keep_children":true}]"#,
    );
    app.ok(&cmd[..4]);
    assert_eq!(app.ok(&["search", "Other/"]).lines().count(), 2);
    app.ok(&cmd);
    assert!(app.ok(&["search", "Power"]).contains("単三電池"));
    assert!(
        app.ok(&["search", "New/Uncategorized"])
            .contains("WH-1000XM5")
    );
    assert!(app.ok(&["search", "Other/"]).is_empty());
}
