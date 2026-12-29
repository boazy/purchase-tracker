//! Store sync through ego lite profiles. Import copies a desktop browser profile into ego lite
//! through its own browser-authorized importer, and sync drives that profile in place, so cookies
//! and site storage never pass through this program.
use eyre::{Result, WrapErr, bail, ensure, eyre};
use jiff::civil::Date;
use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Stdio},
    thread,
};
use url::Url;

const EGO: &str = "ego-browser";
const INSTALL: &str = "install ego lite and its `ego-browser` command first";
const BROWSERS: &[&str] = &[
    "chrome", "edge", "brave", "comet", "opera", "vivaldi", "yandex", "firefox", "zen", "arc",
    "dia",
];
const ADAPTERS: &[&str] = &[
    "amazon",
    "rakuten",
    "yahoo",
    "mercari",
    "aliexpress",
    "shopify",
];

/// Imports one desktop browser profile into ego lite. Ego copies the whole profile (cookies,
/// history, bookmarks, saved passwords and more), so callers must obtain explicit consent first.
pub fn import(browser: &str, profile: &str) -> Result<()> {
    ensure!(
        BROWSERS.contains(&browser),
        "unsupported browser {browser:?}; use one of {}",
        BROWSERS.join(", ")
    );
    ensure!(
        profile_dir(profile),
        "use the source profile directory name, such as Default or \"Profile 1\""
    );
    let status = Command::new(EGO)
        .args([
            "import",
            "--browser",
            browser,
            "--profile",
            profile,
            "--no-default",
        ])
        .stdin(Stdio::null())
        .status()
        .wrap_err(INSTALL)?;
    ensure!(
        status.success(),
        "ego lite did not import the profile; existing ego profiles are unchanged"
    );
    Ok(())
}

/// Prints the ego lite profiles a store account can sync from.
pub fn profiles() -> Result<()> {
    let nonce = nonce()?;
    let code = format!(
        "{}\nawait nativeProfiles({{profiles, write: line => console.log(line)}}, {});\n",
        include_str!("native.js"),
        serde_json::to_string(&nonce)?
    );
    let frames = execute(&code, &nonce)?;
    let listing = frames
        .iter()
        .find_map(|frame| frame.strip_prefix("profiles "))
        .ok_or_else(|| eyre!("ego lite did not list its profiles; check that it is running"))?;
    let choices: Vec<Value> = serde_json::from_str(listing)?;
    ensure!(!choices.is_empty(), "ego lite has no profiles");
    for choice in choices {
        let id = choice["id"].as_str().unwrap_or_default();
        match choice["name"].as_str() {
            Some(name) => println!("{id}\t{name}"),
            None => println!("{id}"),
        }
    }
    Ok(())
}

/// Runs one bundled store adapter in an ego lite profile and returns its order lines.
pub fn run(profile_id: &str, options: &Value, script: &str, adapter: &str) -> Result<Vec<Value>> {
    ensure!(ADAPTERS.contains(&adapter), "unknown store adapter");
    ensure!(
        script.contains(&format!("async function {adapter}(")),
        "store script does not define its adapter"
    );
    ensure!(
        !profile_id.is_empty()
            && profile_id.len() <= 256
            && !profile_id.chars().any(char::is_control),
        "invalid ego profile id; choose one from the listed ego profiles"
    );
    let nonce = nonce()?;
    let mut config = session_options(options)?;
    config["nonce"] = nonce.clone().into();
    config["profileId"] = profile_id.into();
    // Account data travels only as a JSON string literal; the adapter name is from a fixed list.
    let code = format!(
        "const nativeConfig = JSON.parse({});\n{}\n{}\n{}\nawait nativeSession({{profiles, createTaskSpace, write: line => console.log(line)}}, nativeConfig, {adapter});\n",
        serde_json::to_string(&config.to_string())?,
        include_str!("links.js"),
        include_str!("native.js"),
        script,
    );
    lines(&execute(&code, &nonce)?)
}

fn lines(frames: &[String]) -> Result<Vec<Value>> {
    let mut records = Vec::new();
    for frame in frames {
        if let Some(line) = frame.strip_prefix("line ") {
            let record: Value = serde_json::from_str(line).wrap_err("invalid order record")?;
            ensure!(record.is_object(), "invalid order record");
            records.push(record);
        } else if frame == "done" {
            return Ok(records);
        } else if let Some(code) = frame.strip_prefix("fail ") {
            let reason = match code {
                "10" => {
                    "session expired or login required; sign in to the store in this ego profile"
                }
                "12" => "order page could not be parsed; check store layout and login",
                "13" => "order page redirected outside the permitted store domains",
                "14" => "ego profile not found; choose one from the listed ego profiles",
                _ => "ego lite failed while reading orders",
            };
            bail!("{reason}. No purchases or checkpoint committed");
        }
    }
    bail!("ego lite stopped before finishing. No purchases or checkpoint committed")
}

// Ego profile directory names are passed as a single argument, never as an option.
fn profile_dir(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('-')
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
}

// Forwards only the fields the bridge needs, after checking them.
fn session_options(options: &Value) -> Result<Value> {
    let hosts: Vec<&str> = options["hosts"]
        .as_array()
        .ok_or_else(|| eyre!("store hosts missing"))?
        .iter()
        .map(|host| host.as_str().ok_or_else(|| eyre!("invalid store host")))
        .collect::<Result<_>>()?;
    for host in &hosts {
        let url = Url::parse(&format!("https://{host}/")).wrap_err("invalid store host")?;
        ensure!(
            url.host_str() == Some(host) && host.contains('.'),
            "invalid store host"
        );
    }
    let start = Url::parse(
        options["start"]
            .as_str()
            .ok_or_else(|| eyre!("store start URL missing"))?,
    )?;
    ensure!(
        start.scheme() == "https"
            && start.username().is_empty()
            && start.password().is_none()
            && start.port().is_none()
            && start.host_str().is_some_and(|h| hosts.contains(&h)),
        "store start URL outside the permitted store domains"
    );
    let since = match &options["since"] {
        Value::Null => Value::Null,
        Value::String(day) => day.parse::<Date>()?.to_string().into(),
        _ => bail!("invalid since date"),
    };
    Ok(json!({"start": start.as_str(), "hosts": hosts, "since": since}))
}

fn nonce() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).wrap_err("generating bridge nonce")?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

// Runs a script in ego lite's Node runtime and returns the frames tagged with this run's nonce.
// The runtime prints script output on stderr; untagged output (page titles, status) is dropped.
fn execute(code: &str, nonce: &str) -> Result<Vec<String>> {
    let mut child = Command::new(EGO)
        .arg("nodejs")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .wrap_err(INSTALL)?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let code = code.to_owned();
    let writer = thread::spawn(move || stdin.write_all(code.as_bytes()));
    let output = child.wait_with_output()?;
    writer
        .join()
        .map_err(|_| eyre!("writing to ego lite failed"))?
        .wrap_err("sending script to ego lite")?;
    let tag = format!("{nonce} ");
    let mut frames = Vec::new();
    for stream in [&output.stderr, &output.stdout] {
        for line in String::from_utf8_lossy(stream).lines() {
            if let Some(frame) = line.strip_prefix(&tag) {
                frames.push(frame.to_owned());
            } else if line.starts_with("[ego-browser:") {
                eprintln!("{line}");
            }
        }
    }
    Ok(frames)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_directories_cannot_become_options_or_paths() {
        for ok in ["Default", "Profile 1", "abcd1234.default-release"] {
            assert!(profile_dir(ok), "{ok}");
        }
        for bad in [
            "",
            "--clear-existing-profiles",
            "-x",
            "..",
            "a/b",
            "a\\b",
            "a\nb",
        ] {
            assert!(!profile_dir(bad), "{bad:?}");
        }
    }

    #[test]
    fn session_options_keep_only_checked_fields() {
        let hosts = json!(["jp.mercari.com"]);
        let options = json!({"start": "https://jp.mercari.com/mypage/purchases", "hosts": hosts, "since": "2026-01-05", "file": "/tmp/x"});
        assert_eq!(
            session_options(&options).unwrap(),
            json!({"start": "https://jp.mercari.com/mypage/purchases", "hosts": hosts, "since": "2026-01-05"})
        );
        for start in [
            "http://jp.mercari.com/",
            "https://evil.example/",
            "https://user@jp.mercari.com/",
            "https://jp.mercari.com:8443/",
        ] {
            assert!(
                session_options(&json!({"start": start, "hosts": hosts, "since": null})).is_err(),
                "{start}"
            );
        }
        assert!(
            session_options(
                &json!({"start": "https://a.example/", "hosts": ["a.example/x"], "since": null})
            )
            .is_err()
        );
        assert!(
            session_options(
                &json!({"start": "https://jp.mercari.com/", "hosts": hosts, "since": "yesterday"})
            )
            .is_err()
        );
    }

    #[test]
    fn frames_require_completion() {
        let frames = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let records = lines(&frames(&[r#"line {"reference":"a"}"#, "done"])).unwrap();
        assert_eq!(records, vec![json!({"reference": "a"})]);
        assert!(lines(&frames(&[r#"line {"reference":"a"}"#])).is_err());
        let error = lines(&frames(&["fail 10"])).unwrap_err().to_string();
        assert!(error.contains("login required"), "{error}");
    }
}
