use rusqlite::Connection;
use std::process::Command;
use tempfile::tempdir;

#[test]
fn native_profile_binding_is_per_account_and_removed_on_logout() {
    let home = tempdir().unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_purchases"))
            .env("XDG_CONFIG_HOME", home.path())
            .env("XDG_DATA_HOME", home.path())
            .env("PATH", home.path())
            .arg("account")
            .args(args)
            .output()
            .unwrap()
    };
    // Missing opt-in must fail at argument parsing, before invoking a browser.
    assert_eq!(
        run(&[
            "import-browser",
            "--browser",
            "chrome",
            "--profile",
            "Default"
        ])
        .status
        .code(),
        Some(2)
    );
    for (account, id) in [
        ("work", "Profile 1"),
        ("home", "Default"),
        ("work", "Profile 2"),
    ] {
        let result = run(&[
            "use-profile",
            "amazon.co.jp",
            "--account",
            account,
            "--profile",
            id,
        ]);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let db = Connection::open(home.path().join("purchases/purchases.db")).unwrap();
    let profiles = || {
        db.prepare("SELECT profile FROM browser_profiles ORDER BY source")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    assert_eq!(profiles(), ["Default", "Profile 2"]);
    assert!(
        run(&["logout", "amazon.co.jp", "--account", "work"])
            .status
            .success()
    );
    assert_eq!(profiles(), ["Default"]);
}
