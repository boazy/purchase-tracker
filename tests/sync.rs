#![cfg(unix)]
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
};
use tempfile::{TempDir, tempdir};

/// Runs the real binary against a stand-in for Node.js that plays back browser events.
struct App(TempDir);

impl App {
    fn new() -> Self {
        let app = Self(tempdir().unwrap());
        app.script("npm", "/bin/mkdir -p node_modules/playwright-core");
        app.script(
            "node",
            "/bin/cat > \"$HOME/stdin\"; [ -f \"$HOME/events\" ] && /bin/cat \"$HOME/events\"; exit ${BRIDGE_EXIT:-0}",
        );
        app
    }
    fn root(&self) -> &Path {
        self.0.path()
    }
    fn script(&self, name: &str, body: &str) {
        let path = self.root().join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fn run(&self, args: &[&str], exit: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_purchases"))
            .env("HOME", self.root())
            .env("XDG_CONFIG_HOME", self.root())
            .env("XDG_DATA_HOME", self.root())
            .env("PATH", self.root())
            .env("BRIDGE_EXIT", exit)
            .args(args)
            .output()
            .unwrap()
    }
    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args, "0");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        String::from_utf8(output.stdout).unwrap()
    }
    fn login(&self, store: &str) {
        fs::write(self.root().join("cookies.txt"), "x").unwrap();
        let cookies = self.root().join("cookies.txt");
        self.ok(&[
            "account",
            "login",
            store,
            "--cookies",
            cookies.to_str().unwrap(),
        ]);
    }
    fn events(&self, lines: &[String]) {
        fs::write(self.root().join("events"), lines.join("\n") + "\n").unwrap();
    }
    fn stdin(&self) -> String {
        fs::read_to_string(self.root().join("stdin")).unwrap()
    }
}

fn order(key: &str, total: &str) -> String {
    format!(
        r#"{{"type":"order","key":"{key}","date":"2020-01-02","lines":[{{"reference":"{key}#1","title":"Item {key}","purchased":"2020-01-02","currency":"JPY","total":"{total}","quantity":1}}]}}"#
    )
}

fn status(done: usize, resumed: usize) -> String {
    format!(
        r#"{{"type":"status","done":{done},"resumed":{resumed},"found":2,"total":2,"oldest":null,"date":"2020-01-02"}}"#
    )
}

#[test]
fn an_interrupted_sync_keeps_its_orders_and_continues() {
    let app = App::new();
    app.login("rakuten");
    app.events(&[status(0, 0), order("a", "100"), status(1, 0)]);
    let failed = app.run(&["sync", "rakuten"], "15");
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(!failed.status.success());
    assert!(
        stderr.contains("1 order saved; sync again to continue"),
        "{stderr}"
    );
    assert_eq!(app.stdin(), "[]");
    // Receipts are matched against complete syncs only.
    assert!(app.ok(&["search"]).is_empty());
    assert!(app.ok(&["account", "list"]).contains("1 order saved"));

    app.events(&[status(1, 1), order("b", "200"), status(2, 1)]);
    let result = app.ok(&["sync", "rakuten"]);
    assert_eq!(app.stdin(), r##"[["a",["a#1"]]]"##);
    assert_eq!(result, "rakuten: 2 orders read · 2 items new or changed\n");
    assert_eq!(app.ok(&["search"]).lines().count(), 2);
    assert!(!app.ok(&["account", "list"]).contains("saved"));

    // A finished sync starts over, so that changed orders are noticed.
    app.events(&[status(0, 0), order("a", "150"), status(1, 0)]);
    app.ok(&["sync", "rakuten"]);
    assert_eq!(app.stdin(), "[]");
}

#[test]
fn unusable_orders_are_not_kept_and_signing_in_again_starts_over() {
    let app = App::new();
    app.login("rakuten");
    app.events(&[order("a", "100"), order("b", "not a number")]);
    let failed = app.run(&["sync", "rakuten"], "0");
    assert!(String::from_utf8_lossy(&failed.stderr).contains("1 order saved"));
    // An expired session needs a new sign-in, so it must not promise to continue.
    for exit in ["10", "14"] {
        app.events(&[status(1, 1)]);
        let expired = app.run(&["sync", "rakuten"], exit);
        let stderr = String::from_utf8_lossy(&expired.stderr);
        assert!(
            stderr.contains("The next sync then starts over"),
            "{stderr}"
        );
        assert!(!stderr.contains("continue from there"), "{stderr}");
    }
    app.login("rakuten");
    app.events(&[status(0, 0)]);
    app.ok(&["sync", "rakuten"]);
    assert_eq!(app.stdin(), "[]");
}

#[test]
fn a_failed_sync_reports_the_actual_cause() {
    let app = App::new();
    app.login("rakuten");
    let cause = "item has no price (order 1-2-3, order.my.rakuten.co.jp/purchase-history)";
    app.events(&[format!(r#"{{"type":"failure","detail":"{cause}"}}"#)]);
    let failed = app.run(&["sync", "rakuten"], "12");
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(
        stderr.contains(&format!("rakuten: could not read your orders: {cause}")),
        "{stderr}"
    );
}

#[test]
fn one_failing_store_does_not_stop_the_others() {
    let app = App::new();
    app.login("rakuten");
    app.login("yahoo");
    app.events(&[order("a", "100"), status(1, 0)]);
    app.script(
        "node",
        "case \"$*\" in *odhistory.shopping.yahoo.co.jp/order-history/list\\\"*) /bin/cat \"$HOME/events\";; *) exit 10;; esac",
    );
    let output = app.run(&["sync", "--all"], "0");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr.contains("rakuten: the store asked to sign in again"),
        "{stderr}"
    );
    assert!(stderr.contains("1 of 2 sources failed"), "{stderr}");
    assert_eq!(
        output.stdout,
        "yahoo: 1 order read · 1 item new or changed\n".as_bytes()
    );
    // Without a terminal there are no control sequences to clutter a log.
    assert!(!stderr.contains("\u{1b}[2K"));
}
