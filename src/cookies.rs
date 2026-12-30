//! Copies one store's cookies out of a desktop browser, for `account login --from` only.
//! Error messages name browsers, profiles and paths, never cookie names or values.
use aes::Aes128;
use cbc::cipher::{BlockModeDecrypt, KeyIvInit, block_padding::Pkcs7};
use eyre::{Result, WrapErr, bail, ensure, eyre};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    env, fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Browser {
    Chrome,
    Brave,
    Vivaldi,
    Edge,
    Firefox,
    Safari,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Cookie {
    /// A leading dot marks a cookie shared with subdomains.
    domain: String,
    name: String,
    value: String,
    path: String,
    /// Unix seconds, or -1 for a session cookie.
    expires: i64,
    http_only: bool,
    same_site: Option<&'static str>,
}

/// Returns the cookies `browser` would send to `hosts`, as a JSON array.
pub fn read(
    browser: Browser,
    profile: Option<&str>,
    container: Option<&str>,
    hosts: &[String],
) -> Result<String> {
    ensure!(
        container.is_none() || browser == Browser::Firefox,
        "--container only applies to Firefox"
    );
    let home = PathBuf::from(env::var_os("HOME").ok_or_else(|| eyre!("HOME is not set"))?);
    let cookies = match browser {
        Browser::Safari => {
            ensure!(profile.is_none(), "--profile does not apply to Safari");
            let data = safari_file(&home)?;
            safari(&data, hosts)?
        }
        Browser::Firefox => {
            let root = home.join(if cfg!(target_os = "macos") {
                "Library/Application Support/Firefox/Profiles"
            } else {
                ".mozilla/firefox"
            });
            let db = select(
                browser,
                &root,
                &["cookies.sqlite"],
                "moz_cookies",
                "host",
                profile,
                hosts,
            )?;
            firefox(&db, container, hosts)?
        }
        _ => {
            let root = home.join(chromium_root(browser));
            let files = ["Network/Cookies", "Cookies"];
            let db = select(
                browser, &root, &files, "cookies", "host_key", profile, hosts,
            )?;
            chromium(&db, hosts, |version| key(browser, version))?
        }
    };
    ensure!(
        !cookies.is_empty(),
        "{browser:?} has no cookies for this store; sign in there first"
    );
    Ok(serde_json::to_string(&cookies)?)
}

fn applies(domain: &str, hosts: &[String]) -> bool {
    match domain.strip_prefix('.') {
        Some(parent) => hosts.iter().any(|host| {
            host.strip_suffix(parent)
                .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
        }),
        None => hosts.iter().any(|host| host == domain),
    }
}

/// A running browser keeps its database locked, so read a private copy that is deleted on drop.
struct Snapshot {
    db: Connection,
    /// Directory the original database lives in.
    origin: PathBuf,
    _dir: tempfile::TempDir,
}

impl Snapshot {
    fn open(file: &Path) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let copy = dir.path().join("cookies");
        fs::copy(file, &copy).wrap_err_with(|| format!("reading {}", file.display()))?;
        let mut wal = file.as_os_str().to_owned();
        wal.push("-wal");
        match fs::copy(&wal, dir.path().join("cookies-wal")) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        Ok(Self {
            db: Connection::open(copy)?,
            origin: file.parent().unwrap_or(file).to_owned(),
            _dir: dir,
        })
    }
}

/// Picks the only profile holding cookies for this store, or the one the user named.
fn select(
    browser: Browser,
    root: &Path,
    files: &[&str],
    table: &str,
    column: &str,
    profile: Option<&str>,
    hosts: &[String],
) -> Result<Snapshot> {
    let mut found = Vec::new();
    let entries = fs::read_dir(root)
        .wrap_err_with(|| format!("{browser:?} has no profiles in {}", root.display()))?;
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if profile.is_some_and(|wanted| wanted != name) {
            continue;
        }
        let Some(file) = files
            .iter()
            .map(|f| entry.path().join(f))
            .find(|f| f.is_file())
        else {
            continue;
        };
        let snapshot = Snapshot::open(&file)?;
        let matches = snapshot
            .db
            .prepare(&format!("SELECT DISTINCT {column} FROM {table}"))?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .iter()
            .any(|domain| applies(domain, hosts));
        if matches {
            found.push((name, snapshot));
        }
    }
    if found.len() > 1 {
        let mut names: Vec<_> = found.iter().map(|(name, _)| format!("{name:?}")).collect();
        names.sort();
        bail!(
            "several {browser:?} profiles have cookies for this store; add --profile with one of {}",
            names.join(", ")
        );
    }
    let (_, snapshot) = found.pop().ok_or_else(|| match profile {
        Some(name) => eyre!("{browser:?} profile {name:?} has no cookies for this store"),
        None => eyre!("{browser:?} has no cookies for this store; sign in there first"),
    })?;
    Ok(snapshot)
}

/// Firefox's `userContextId`. Zero means outside any container.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(transparent)]
struct ContainerId(u32);

impl ContainerId {
    /// Returns `None` for partitioned cookies, which a store never receives as a top-level site.
    fn from_attributes(attributes: &str) -> Option<Self> {
        if attributes.is_empty() {
            return Some(Self(0));
        }
        let id = attributes.strip_prefix("^userContextId=")?;
        id.parse().ok().map(Self)
    }
}

fn container_names(profile: &Path) -> Result<HashMap<ContainerId, String>> {
    #[derive(Deserialize)]
    struct File {
        identities: Vec<Identity>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Identity {
        user_context_id: ContainerId,
        name: Option<String>,
    }
    // Firefox stores no name for its built-in containers until the user renames them.
    let mut names: HashMap<_, _> = ["none", "Personal", "Work", "Banking", "Shopping"]
        .into_iter()
        .zip(0..)
        .map(|(name, id)| (ContainerId(id), name.to_owned()))
        .collect();
    let file = profile.join("containers.json");
    match fs::read(&file) {
        Ok(data) => {
            let file: File = serde_json::from_slice(&data)
                .wrap_err_with(|| format!("reading {}", file.display()))?;
            names.extend(
                file.identities
                    .into_iter()
                    .filter_map(|i| Some((i.user_context_id, i.name?))),
            );
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).wrap_err_with(|| format!("reading {}", file.display())),
    }
    Ok(names)
}

/// Reads the only container holding cookies for this store, or the one the user named.
fn firefox(snapshot: &Snapshot, container: Option<&str>, hosts: &[String]) -> Result<Vec<Cookie>> {
    let mut stmt = snapshot.db.prepare(
        "SELECT host,name,value,path,expiry,isHttpOnly,sameSite,originAttributes FROM moz_cookies",
    )?;
    let mut rows = stmt.query([])?;
    let mut jars = BTreeMap::<ContainerId, Vec<Cookie>>::new();
    while let Some(row) = rows.next()? {
        let domain: String = row.get(0)?;
        if !applies(&domain, hosts) {
            continue;
        }
        let Some(id) = ContainerId::from_attributes(row.get_ref(7)?.as_str()?) else {
            continue;
        };
        let expiry: i64 = row.get(4)?;
        jars.entry(id).or_default().push(Cookie {
            domain,
            name: row.get(1)?,
            value: row.get(2)?,
            path: row.get(3)?,
            // Newer Firefox schemas store milliseconds.
            expires: if expiry > 100_000_000_000 {
                expiry / 1000
            } else {
                expiry
            },
            http_only: row.get(5)?,
            same_site: match row.get(6)? {
                1 => Some("lax"),
                2 => Some("strict"),
                _ => None,
            },
        });
    }
    let names = container_names(&snapshot.origin)?;
    let describe = |jars: &BTreeMap<ContainerId, _>| {
        jars.keys()
            .map(|id| match names.get(id) {
                Some(name) => format!("{name:?} ({})", id.0),
                None => id.0.to_string(),
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    if let Some(wanted) = container {
        let available = describe(&jars);
        jars.retain(|id, _| {
            wanted == id.0.to_string()
                || names
                    .get(id)
                    .is_some_and(|name| name.to_lowercase() == wanted.to_lowercase())
        });
        ensure!(
            !jars.is_empty(),
            "Firefox container {wanted:?} has no cookies for this store; found: {}",
            if available.is_empty() {
                "nothing"
            } else {
                &available
            }
        );
    }
    ensure!(
        jars.len() < 2,
        "several Firefox containers have cookies for this store; add --container with the name or number you are signed in with: {}",
        describe(&jars)
    );
    Ok(jars
        .pop_first()
        .map(|(_, cookies)| cookies)
        .unwrap_or_default())
}

type Key = [u8; 16];

fn chromium(
    snapshot: &Snapshot,
    hosts: &[String],
    key: impl Fn(&[u8]) -> Result<Key>,
) -> Result<Vec<Cookie>> {
    let version: i64 = snapshot.db.query_row(
        "SELECT CAST(value AS INTEGER) FROM meta WHERE key='version'",
        [],
        |row| row.get(0),
    )?;
    let mut keys = HashMap::<Vec<u8>, Key>::new();
    let mut stmt = snapshot.db.prepare(
        "SELECT host_key,name,value,encrypted_value,path,expires_utc,is_httponly,samesite FROM cookies WHERE top_frame_site_key=''",
    )?;
    let mut rows = stmt.query([])?;
    let mut cookies = Vec::new();
    while let Some(row) = rows.next()? {
        let domain: String = row.get(0)?;
        if !applies(&domain, hosts) {
            continue;
        }
        let encrypted: Vec<u8> = row.get(3)?;
        let value = if encrypted.is_empty() {
            row.get(2)?
        } else {
            let (prefix, data) = encrypted
                .split_at_checked(3)
                .ok_or_else(|| eyre!("unexpected cookie encryption"))?;
            let key = match keys.get(prefix) {
                Some(key) => *key,
                None => *keys.entry(prefix.to_vec()).or_insert(key(prefix)?),
            };
            decrypt(data, &key, version, &domain)?
        };
        let expires: i64 = row.get(5)?;
        cookies.push(Cookie {
            domain,
            name: row.get(1)?,
            value,
            path: row.get(4)?,
            // Microseconds since 1601.
            expires: if expires == 0 {
                -1
            } else {
                expires / 1_000_000 - 11_644_473_600
            },
            http_only: row.get(6)?,
            same_site: match row.get(7)? {
                0 => Some("none"),
                1 => Some("lax"),
                2 => Some("strict"),
                _ => None,
            },
        });
    }
    Ok(cookies)
}

fn decrypt(data: &[u8], key: &Key, version: i64, domain: &str) -> Result<String> {
    let mut plain = cbc::Decryptor::<Aes128>::new(key.into(), &[b' '; 16].into())
        .decrypt_padded_vec::<Pkcs7>(data)
        .map_err(|_| eyre!("could not decrypt this browser's cookies"))?;
    if version >= 24 {
        // Chromium binds each value to its domain with a SHA-256 prefix.
        ensure!(
            plain.starts_with(&Sha256::digest(domain)),
            "this browser's cookies failed their integrity check"
        );
        plain.drain(..32);
    }
    // Drop the source error: it owns the decrypted bytes.
    String::from_utf8(plain).map_err(|_| eyre!("could not decrypt this browser's cookies"))
}

fn derive(password: &[u8], rounds: u32) -> Key {
    let mut key = Key::default();
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password, b"saltysalt", rounds, &mut key);
    key
}

#[cfg(target_os = "macos")]
fn chromium_root(browser: Browser) -> &'static str {
    match browser {
        Browser::Brave => "Library/Application Support/BraveSoftware/Brave-Browser",
        Browser::Vivaldi => "Library/Application Support/Vivaldi",
        Browser::Edge => "Library/Application Support/Microsoft Edge",
        _ => "Library/Application Support/Google/Chrome",
    }
}

/// Asks the Keychain directly, so its prompt names and authorizes `purchases` alone.
#[cfg(target_os = "macos")]
fn key(browser: Browser, version: &[u8]) -> Result<Key> {
    ensure!(
        version == b"v10",
        "unsupported {browser:?} cookie encryption"
    );
    let name = match browser {
        Browser::Brave => "Brave",
        Browser::Vivaldi => "Vivaldi",
        Browser::Edge => "Microsoft Edge",
        _ => "Chrome",
    };
    let password =
        security_framework::passwords::get_generic_password(&format!("{name} Safe Storage"), name)
            .wrap_err_with(|| format!("Keychain access to {name}'s cookie key was not granted"))?;
    Ok(derive(&password, 1003))
}

#[cfg(not(target_os = "macos"))]
fn chromium_root(browser: Browser) -> &'static str {
    match browser {
        Browser::Brave => ".config/BraveSoftware/Brave-Browser",
        Browser::Vivaldi => ".config/vivaldi",
        Browser::Edge => ".config/microsoft-edge",
        _ => ".config/google-chrome",
    }
}

#[cfg(not(target_os = "macos"))]
fn key(browser: Browser, version: &[u8]) -> Result<Key> {
    match version {
        // Chromium's fixed key when no desktop keyring is available.
        b"v10" => Ok(derive(b"peanuts", 1)),
        b"v11" => {
            let application = match browser {
                Browser::Brave => "brave",
                Browser::Vivaldi => "vivaldi",
                Browser::Edge => "msedge",
                _ => "chrome",
            };
            let output = std::process::Command::new("secret-tool")
                .args(["lookup", "application", application])
                .output()
                .wrap_err("install secret-tool (libsecret) to read this browser's cookie key")?;
            ensure!(
                output.status.success() && !output.stdout.is_empty(),
                "the desktop keyring did not return {browser:?}'s cookie key"
            );
            Ok(derive(output.stdout.trim_ascii_end(), 1))
        }
        _ => bail!("unsupported {browser:?} cookie encryption"),
    }
}

fn safari_file(home: &Path) -> Result<Vec<u8>> {
    ensure!(
        cfg!(target_os = "macos"),
        "Safari is only available on macOS"
    );
    let file =
        home.join("Library/Containers/com.apple.Safari/Data/Library/Cookies/Cookies.binarycookies");
    fs::read(&file).map_err(|e| match e.kind() {
        io::ErrorKind::PermissionDenied => eyre!(
            "macOS blocked Safari's cookies; grant your terminal Full Disk Access in System Settings > Privacy & Security, then restart it"
        ),
        _ => eyre!("reading {}: {e}", file.display()),
    })
}

/// Parses `Cookies.binarycookies`: a big-endian page table, then little-endian pages.
fn safari(data: &[u8], hosts: &[String]) -> Result<Vec<Cookie>> {
    parse_safari(data, hosts).ok_or_else(|| eyre!("unexpected Safari cookie file format"))
}

fn parse_safari(data: &[u8], hosts: &[String]) -> Option<Vec<Cookie>> {
    let bytes = |data: &[u8], at: usize| -> Option<[u8; 4]> {
        data.get(at..at.checked_add(4)?)?.try_into().ok()
    };
    let le = |data: &[u8], at| Some(u32::from_le_bytes(bytes(data, at)?) as usize);
    let be = |at| Some(u32::from_be_bytes(bytes(data, at)?) as usize);
    if data.get(..4)? != b"cook" {
        return None;
    }
    let pages = be(4)?;
    let mut start = pages.checked_mul(4)?.checked_add(8)?;
    let mut cookies = Vec::new();
    for index in 0..pages {
        let end = start.checked_add(be(8 + index * 4)?)?;
        let page = data.get(start..end)?;
        start = end;
        for entry in 0..le(page, 4)? {
            let record = page.get(le(page, 8 + entry * 4)?..)?;
            let record = record.get(..le(record, 0)?)?;
            let text = |field| {
                let tail = record.get(le(record, field)?..)?;
                let end = tail.iter().position(|b| *b == 0)?;
                String::from_utf8(tail[..end].to_vec()).ok()
            };
            let domain = text(16)?;
            if !applies(&domain, hosts) {
                continue;
            }
            // Seconds since 2001.
            let expires = f64::from_le_bytes(record.get(40..48)?.try_into().ok()?);
            cookies.push(Cookie {
                domain,
                name: text(20)?,
                path: text(24)?,
                value: text(28)?,
                expires: if expires > 0.0 {
                    expires as i64 + 978_307_200
                } else {
                    -1
                },
                http_only: le(record, 8)? & 4 != 0,
                same_site: None,
            });
        }
    }
    Some(cookies)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cbc::cipher::BlockModeEncrypt;

    fn hosts() -> Vec<String> {
        vec![
            "order.my.rakuten.co.jp".into(),
            "books.rakuten.co.jp".into(),
        ]
    }

    fn summary(cookies: &[Cookie]) -> Vec<(&str, &str, i64)> {
        cookies
            .iter()
            .map(|c| (c.domain.as_str(), c.value.as_str(), c.expires))
            .collect()
    }

    #[test]
    fn only_cookies_the_store_would_receive_apply() {
        for domain in [
            ".rakuten.co.jp",
            "books.rakuten.co.jp",
            ".order.my.rakuten.co.jp",
        ] {
            assert!(applies(domain, &hosts()), "{domain}");
        }
        for domain in [
            "rakuten.co.jp",
            ".uten.co.jp",
            "mail.rakuten.co.jp",
            ".example.com",
        ] {
            assert!(!applies(domain, &hosts()), "{domain}");
        }
    }

    fn chromium_profile(root: &Path, name: &str, version: i64, key: &Key) {
        chromium_fixture(root, name, version, key, None);
    }

    /// `moved` encrypts every value for that domain instead of the one it is stored under.
    fn chromium_fixture(root: &Path, name: &str, version: i64, key: &Key, moved: Option<&str>) {
        fs::create_dir_all(root.join(name)).unwrap();
        let db = Connection::open(root.join(name).join("Cookies")).unwrap();
        db.execute_batch("CREATE TABLE meta(key TEXT,value TEXT);
            CREATE TABLE cookies(host_key TEXT,top_frame_site_key TEXT,name TEXT,value TEXT,encrypted_value BLOB,path TEXT,expires_utc INTEGER,is_httponly INTEGER,samesite INTEGER);").unwrap();
        db.execute(
            "INSERT INTO meta VALUES('version',?)",
            [version.to_string()],
        )
        .unwrap();
        for (host, partition, value, expires) in [
            (
                ".rakuten.co.jp",
                "",
                "session-値",
                13_444_473_600_000_000_i64,
            ),
            ("order.my.rakuten.co.jp", "", "", 0),
            (".rakuten.co.jp", "https://ads.example", "partitioned", 0),
            (".example.com", "", "unrelated", 0),
        ] {
            let bound = moved.unwrap_or(host);
            let mut plain = if version >= 24 {
                Sha256::digest(bound).to_vec()
            } else {
                vec![]
            };
            plain.extend(value.as_bytes());
            let mut data = b"v10".to_vec();
            data.extend(
                cbc::Encryptor::<Aes128>::new(key.into(), &[b' '; 16].into())
                    .encrypt_padded_vec::<Pkcs7>(&plain),
            );
            db.execute(
                "INSERT INTO cookies VALUES(?,?,'n','',?,'/',?,1,1)",
                rusqlite::params![host, partition, data, expires],
            )
            .unwrap();
        }
    }

    fn pick(root: &Path, profile: Option<&str>) -> Result<Snapshot> {
        let files = ["Network/Cookies", "Cookies"];
        select(
            Browser::Chrome,
            root,
            &files,
            "cookies",
            "host_key",
            profile,
            &hosts(),
        )
    }

    #[test]
    fn chromium_values_decrypt_before_and_after_domain_binding() {
        let key = derive(b"synthetic", 1003);
        for version in [23, 24] {
            let root = tempfile::tempdir().unwrap();
            chromium_profile(root.path(), "Default", version, &key);
            let snapshot = pick(root.path(), None).unwrap();
            let cookies = chromium(&snapshot, &hosts(), |_| Ok(key)).unwrap();
            assert_eq!(
                summary(&cookies),
                [
                    (".rakuten.co.jp", "session-値", 1_800_000_000),
                    ("order.my.rakuten.co.jp", "", -1)
                ]
            );
            assert!(chromium(&snapshot, &hosts(), |_| Ok(derive(b"wrong", 1003))).is_err());
        }
    }

    #[test]
    fn values_moved_between_domains_are_rejected() {
        let root = tempfile::tempdir().unwrap();
        let key = derive(b"synthetic", 1003);
        chromium_fixture(root.path(), "Default", 24, &key, Some(".example.com"));
        let snapshot = pick(root.path(), None).unwrap();
        let error = chromium(&snapshot, &hosts(), |_| Ok(key)).unwrap_err();
        assert!(error.to_string().contains("integrity check"));
    }

    #[test]
    fn ambiguous_profiles_must_be_named() {
        let root = tempfile::tempdir().unwrap();
        for name in ["Default", "Profile 1"] {
            chromium_profile(root.path(), name, 24, &Key::default());
        }
        let error = pick(root.path(), None).err().unwrap().to_string();
        assert!(error.contains(r#""Default", "Profile 1""#), "{error}");
        assert!(pick(root.path(), Some("Profile 1")).is_ok());
        assert!(pick(root.path(), Some("Profile 2")).is_err());
    }

    #[test]
    fn firefox_reads_uncheckpointed_rows_while_locked() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("a.default")).unwrap();
        let live = Connection::open(root.path().join("a.default/cookies.sqlite")).unwrap();
        live.execute_batch("PRAGMA journal_mode=WAL; PRAGMA locking_mode=EXCLUSIVE;
            CREATE TABLE moz_cookies(originAttributes TEXT,name TEXT,value TEXT,host TEXT,path TEXT,expiry INTEGER,isHttpOnly INTEGER,sameSite INTEGER);
            INSERT INTO moz_cookies VALUES('','a','ms','.rakuten.co.jp','/',1800000000000,1,256),
              ('','b','s','books.rakuten.co.jp','/',1800000000,0,2),
              ('^userContextId=2','c','container','.rakuten.co.jp','/',1800000000,0,0);").unwrap();
        let snapshot = select(
            Browser::Firefox,
            root.path(),
            &["cookies.sqlite"],
            "moz_cookies",
            "host",
            None,
            &hosts(),
        )
        .unwrap();
        let cookies = firefox(&snapshot, Some("none"), &hosts()).unwrap();
        assert_eq!(
            summary(&cookies),
            [
                (".rakuten.co.jp", "ms", 1_800_000_000),
                ("books.rakuten.co.jp", "s", 1_800_000_000)
            ]
        );
        assert_eq!(
            (cookies[0].same_site, cookies[1].same_site),
            (None, Some("strict"))
        );
    }

    #[test]
    fn firefox_containers_are_selected_by_name_or_number() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("cookies.sqlite");
        let live = Connection::open(&file).unwrap();
        live.execute_batch("CREATE TABLE moz_cookies(originAttributes TEXT,name TEXT,value TEXT,host TEXT,path TEXT,expiry INTEGER,isHttpOnly INTEGER,sameSite INTEGER);
            INSERT INTO moz_cookies VALUES('^userContextId=4','a','shopping','.rakuten.co.jp','/',1800000000,1,0),
              ('^userContextId=4&partitionKey=%28https%2Cads.example%29','a','partitioned','.rakuten.co.jp','/',1800000000,1,0),
              ('^userContextId=9','a','elsewhere','.example.com','/',1800000000,1,0);").unwrap();
        let read = |container| {
            let cookies = firefox(&Snapshot::open(&file)?, container, &hosts())?;
            Ok::<_, eyre::Report>(cookies.into_iter().map(|c| c.value).collect::<Vec<_>>())
        };
        // The only candidate needs no flag, even inside a container.
        assert_eq!(read(None).unwrap(), ["shopping"]);

        live.execute_batch(
            "INSERT INTO moz_cookies VALUES('','a','default','.rakuten.co.jp','/',1800000000,1,0),
              ('^userContextId=7','a','seven','.rakuten.co.jp','/',1800000000,1,0),
              ('^userContextId=8','a','eight','.rakuten.co.jp','/',1800000000,1,0);",
        )
        .unwrap();
        fs::write(
            root.path().join("containers.json"),
            r#"{"version":9,"identities":[{"userContextId":4,"public":true},{"userContextId":7,"name":"買い物"},{"userContextId":8,"name":"買い物"}]}"#,
        )
        .unwrap();
        let error = read(None).unwrap_err().to_string();
        assert!(
            error.ends_with(r#""none" (0), "Shopping" (4), "買い物" (7), "買い物" (8)"#),
            "{error}"
        );
        assert_eq!(read(Some("shopping")).unwrap(), ["shopping"]);
        assert_eq!(read(Some("none")).unwrap(), ["default"]);
        assert_eq!(read(Some("8")).unwrap(), ["eight"]);
        let duplicate = read(Some("買い物")).unwrap_err().to_string();
        assert!(
            duplicate.ends_with(r#""買い物" (7), "買い物" (8)"#),
            "{duplicate}"
        );
        assert!(read(Some("Work")).is_err());
    }

    #[test]
    fn safari_pages_parse_and_truncation_is_an_error() {
        let record = |domain: &str, value: &str| {
            let mut text = Vec::new();
            let mut offsets = Vec::new();
            for field in [domain, "n", "/", value] {
                offsets.push(56 + text.len() as u32);
                text.extend(field.as_bytes());
                text.push(0);
            }
            let mut out = Vec::new();
            for word in [56 + text.len() as u32, 0, 5, 0] {
                out.extend(word.to_le_bytes());
            }
            offsets.iter().for_each(|o| out.extend(o.to_le_bytes()));
            out.extend([0; 8]);
            out.extend(821_692_800_f64.to_le_bytes());
            out.extend(0_f64.to_le_bytes());
            out.extend(text);
            out
        };
        let page = |records: &[Vec<u8>]| {
            let mut out = vec![0, 0, 1, 0];
            out.extend((records.len() as u32).to_le_bytes());
            let mut at = 12 + 4 * records.len() as u32;
            for r in records {
                out.extend(at.to_le_bytes());
                at += r.len() as u32;
            }
            out.extend([0; 4]);
            records.iter().for_each(|r| out.extend(r));
            out
        };
        let pages = [
            page(&[
                record(".example.com", "other"),
                record(".rakuten.co.jp", "one"),
            ]),
            page(&[record("books.rakuten.co.jp", "two")]),
        ];
        let mut data = b"cook".to_vec();
        data.extend(2_u32.to_be_bytes());
        pages
            .iter()
            .for_each(|p| data.extend((p.len() as u32).to_be_bytes()));
        pages.iter().for_each(|p| data.extend(p));
        let cookies = safari(&data, &hosts()).unwrap();
        assert_eq!(
            summary(&cookies),
            [
                (".rakuten.co.jp", "one", 1_800_000_000),
                ("books.rakuten.co.jp", "two", 1_800_000_000)
            ]
        );
        assert!(cookies[0].http_only);
        for end in 0..data.len() {
            assert!(safari(&data[..end], &hosts()).is_err(), "{end}");
        }
    }
}
