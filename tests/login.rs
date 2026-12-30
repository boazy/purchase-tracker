#![cfg(unix)]
use rusqlite::Connection;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};
use tempfile::tempdir;

fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn copied_cookies_reach_the_browser_bridge_only_through_stdin() {
    let home = tempdir().unwrap();
    let root = home.path();
    let profile = root
        .join(if cfg!(target_os = "macos") {
            "Library/Application Support/Firefox/Profiles"
        } else {
            ".mozilla/firefox"
        })
        .join("a.default");
    fs::create_dir_all(&profile).unwrap();
    Connection::open(profile.join("cookies.sqlite")).unwrap().execute_batch(
        "CREATE TABLE moz_cookies(originAttributes TEXT,name TEXT,value TEXT,host TEXT,path TEXT,expiry INTEGER,isHttpOnly INTEGER,sameSite INTEGER);
         INSERT INTO moz_cookies VALUES('','a','store-secret','.rakuten.co.jp','/',4000000000,1,1),
           ('','b','unrelated-secret','.example.com','/',4000000000,1,1);",
    ).unwrap();
    script(
        &root.join("npm"),
        "echo x >> \"$HOME/npm-runs\"; /bin/mkdir -p node_modules/playwright-core; echo npm-output",
    );
    script(
        &root.join("node"),
        "printf '%s' \"$*\" > \"$HOME/args\"; /bin/cat > \"$HOME/stdin\"; exit ${BRIDGE_EXIT:-0}",
    );
    let run = |args: &[&str], exit: &str| {
        Command::new(env!("CARGO_BIN_EXE_purchases"))
            .env("HOME", root)
            .env("XDG_CONFIG_HOME", root)
            .env("XDG_DATA_HOME", root)
            .env("PATH", root)
            .env("BRIDGE_EXIT", exit)
            .arg("account")
            .args(args)
            .output()
            .unwrap()
    };
    let login = ["login", "rakuten", "--from", "firefox"];

    let rejected = run(&login, "10");
    assert!(!rejected.status.success());
    assert!(
        String::from_utf8_lossy(&rejected.stderr).contains("did not accept the copied cookies")
    );
    assert!(run(&["list"], "0").stdout.is_empty());

    let accepted = run(&login, "0");
    let stderr = String::from_utf8_lossy(&accepted.stderr);
    assert!(accepted.status.success(), "{stderr}");
    assert_eq!(accepted.stdout, b"Registered rakuten:default\n");
    let stdin = fs::read_to_string(root.join("stdin")).unwrap();
    assert!(stdin.contains("store-secret") && !stdin.contains("unrelated-secret"));
    assert!(
        !fs::read_to_string(root.join("args"))
            .unwrap()
            .contains("store-secret")
    );
    assert!(
        fs::read_to_string(root.join("args"))
            .unwrap()
            .contains("purchases/sign-in-browser")
    );
    assert!(!stderr.contains("secret"));
    assert_eq!(fs::read_to_string(root.join("npm-runs")).unwrap(), "x\n");

    let missing = run(&["login", "mercari", "--from", "firefox"], "0");
    assert!(String::from_utf8_lossy(&missing.stderr).contains("sign in there first"));
    assert_eq!(
        run(&["login", "rakuten", "--profile", "x"], "0")
            .status
            .code(),
        Some(2)
    );
}
