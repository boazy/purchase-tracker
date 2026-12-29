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
    assert!(!app.run(&["report"]).status.success());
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
fn reviewed_mail_survives_a_short_store_window() {
    let app = App(tempfile::tempdir().unwrap());
    let review = ["mail", "--account", "test", "--limit", "0"];
    app.ok(&review);
    app.write(
        "purchases/config.toml",
        "mail_history='all'\nstore_history=5",
    );
    let db = rusqlite::Connection::open(app.0.path().join("purchases/purchases.db")).unwrap();
    db.execute(
        "INSERT INTO mail_review(account,message,lines) VALUES('test','receipt',?)",
        [r#"[{"source":"gmail","reference":"receipt:0","title":"Old receipt","purchased":"2015-01-01","currency":"JPY","total":"150","quantity":1}]"#],
    ).unwrap();
    let pending = app.ok(&review);
    app.write("reviewed.json", &pending);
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
