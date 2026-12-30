use crate::ledger::Purchase;
use eyre::{Result, WrapErr, ensure, eyre};
use jiff::civil::Date;
use serde_json::json;
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use url::Url;

#[derive(Debug, Clone)]
pub struct Store {
    key: StoreKey,
    start: Url,
    hosts: Vec<String>,
    adapter: &'static str,
    script: &'static str,
}

#[derive(Debug, Clone)]
struct StoreKey(String);

pub struct StoreAccount(String);
impl StoreAccount {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Store {
    pub fn hosts(&self) -> &[String] {
        &self.hosts
    }
    pub fn account(&self, label: &crate::sync::Account) -> StoreAccount {
        StoreAccount(format!("{}:{}", self.key.0, label.as_str()))
    }
    pub fn parse(value: &str) -> Result<Self> {
        let (key, start, adapter, script) = match value {
            "rakuten" => (
                value.to_owned(),
                "https://order.my.rakuten.co.jp/purchase-history/order-list".to_owned(),
                "rakuten",
                include_str!("rakuten.js"),
            ),
            "yahoo" => (
                value.to_owned(),
                "https://odhistory.shopping.yahoo.co.jp/order-history/list".to_owned(),
                "yahoo",
                include_str!("yahoo.js"),
            ),
            "mercari" => (
                value.to_owned(),
                "https://jp.mercari.com/mypage/purchases".to_owned(),
                "mercari",
                include_str!("mercari.js"),
            ),
            "aliexpress" => (
                value.to_owned(),
                "https://www.aliexpress.com/p/order/index.html".to_owned(),
                "aliexpress",
                include_str!("aliexpress.js"),
            ),
            domain if domain.starts_with("amazon.") => {
                ensure!(
                    matches!(
                        &domain[7..],
                        "com"
                            | "co.jp"
                            | "co.uk"
                            | "com.au"
                            | "com.mx"
                            | "com.br"
                            | "ca"
                            | "de"
                            | "it"
                            | "fr"
                            | "es"
                            | "in"
                            | "nl"
                            | "se"
                            | "pl"
                            | "com.tr"
                            | "ae"
                            | "sa"
                            | "sg"
                            | "eg"
                            | "com.be"
                            | "co.za"
                            | "ie"
                    ),
                    "unsupported Amazon domain"
                );
                (
                    domain.to_owned(),
                    format!("https://www.{domain}/your-orders/orders"),
                    "amazon",
                    include_str!("amazon.js"),
                )
            }
            url if url.starts_with("https://") => {
                let u = Url::parse(url)?;
                ensure!(
                    u.domain().is_some_and(|d| d.contains('.'))
                        && u.username().is_empty()
                        && u.password().is_none()
                        && u.port().is_none()
                        && u.query().is_none()
                        && u.fragment().is_none(),
                    "use a public Shopify account URL without credentials or query parameters"
                );
                let domain = u.domain().unwrap();
                let key = if domain == "shopify.com" {
                    let shop = u
                        .path_segments()
                        .and_then(|mut parts| parts.next())
                        .unwrap_or_default();
                    ensure!(
                        !shop.is_empty() && shop.bytes().all(|b| b.is_ascii_digit()),
                        "expected https://shopify.com/<shop_id>/account/orders"
                    );
                    format!("shopify:{domain}:{shop}")
                } else {
                    format!("shopify:{domain}")
                };
                (key, url.to_owned(), "shopify", include_str!("shopify.js"))
            }
            _ => eyre::bail!(
                "use amazon.co.jp, amazon.com, another Amazon domain, rakuten, yahoo, mercari, aliexpress or an HTTPS Shopify account URL"
            ),
        };
        let start = Url::parse(&start)?;
        let mut hosts = vec![start.host_str().unwrap().to_owned()];
        match adapter {
            "rakuten" => hosts.extend([
                "books.rakuten.co.jp".into(),
                "biccamera.rakuten.co.jp".into(),
            ]),
            "aliexpress" => {
                hosts.extend(["trade.aliexpress.com".into(), "www.aliexpress.us".into()])
            }
            "shopify" if hosts[0] != "shopify.com" => {
                let domain = hosts[0].trim_start_matches("www.").to_owned();
                hosts.extend([
                    "shopify.com".to_owned(),
                    format!("account.{domain}"),
                    domain,
                ]);
            }
            "amazon" => hosts.push(key.clone()),
            _ => {}
        }
        Ok(Self {
            key: StoreKey(key),
            start,
            hosts,
            adapter,
            script,
        })
    }
}

/// Returns the directory holding Playwright, installing the pinned version when it is missing
/// or differs from the one this build expects.
fn runtime(dir: &Path) -> Result<PathBuf> {
    let lock = include_bytes!("../package-lock.json");
    let runtime = dir.join("browser-runtime");
    let locked = runtime.join("package-lock.json");
    if runtime.join("node_modules/playwright-core").is_dir()
        && fs::read(&locked).is_ok_and(|found| found == lock)
    {
        return Ok(runtime);
    }
    eprintln!("Setting up Playwright to control Google Chrome...");
    fs::create_dir_all(&runtime)?;
    fs::write(
        runtime.join("package.json"),
        include_bytes!("../package.json"),
    )?;
    fs::write(&locked, lock)?;
    let status = Command::new("npm")
        .current_dir(&runtime)
        .args(["ci", "--ignore-scripts", "--no-audit", "--no-fund"])
        .stdin(Stdio::null())
        .stdout(io::stderr())
        .status()
        .wrap_err("install Node.js 20+ and npm")?;
    ensure!(status.success(), "Playwright setup failed");
    Ok(runtime)
}

pub enum Access<'a> {
    /// Reuse the saved session to read orders.
    Sync { since: Option<Date> },
    /// Open Chrome for the user to sign in, then save the session.
    SignIn,
    /// Save a session from copied cookies if the store accepts them.
    Cookies(&'a str),
}

pub fn run(
    dir: &Path,
    store: &Store,
    profile: &Path,
    source: &StoreAccount,
    access: Access,
) -> Result<Vec<Purchase>> {
    let cwd = runtime(dir)?;
    let (since, login, cookies) = match access {
        Access::Sync { since } => (since, false, None),
        Access::SignIn => (None, true, None),
        Access::Cookies(text) => (None, true, Some(text)),
    };
    // `cookies` only announces that they follow on stdin; arguments are visible to other processes.
    let options = json!({"login":login,"cookies":cookies.is_some(),"profile":profile,"browser":dir.join("sign-in-browser"),"start":store.start.as_str(),"hosts":store.hosts,"since":since});
    // Only trusted bundled code is evaluated. Never interpolate URLs or account input.
    let code = format!(
        "{}\n{}\n{}\nconst options=JSON.parse(process.argv[1]);\nif(options.cookies) options.cookies=fs.readFileSync(0,'utf8');\nsession(options,{},orderLink).catch(failSession);",
        include_str!("browser.cjs"),
        include_str!("links.js"),
        store.script,
        store.adapter
    );
    let mut command = Command::new("node");
    command
        .current_dir(cwd)
        .arg("-e")
        .arg(code)
        .arg(options.to_string())
        .stdin(match cookies {
            Some(_) => Stdio::piped(),
            None => Stdio::null(),
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    let mut child = command.spawn().wrap_err("starting browser bridge")?;
    if let (Some(text), Some(mut stdin)) = (cookies, child.stdin.take()) {
        match stdin.write_all(text.as_bytes()) {
            // The exit status explains why the bridge stopped reading.
            Err(e) if e.kind() != io::ErrorKind::BrokenPipe => return Err(e.into()),
            _ => {}
        }
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        let reason = match output.status.code() {
            Some(10) if cookies.is_some() => {
                "the store asked to sign in, so it did not accept the copied cookies; open your order history in that browser, profile and container to refresh the session, then retry, or sign in with `purchases account login` without --from or --cookies"
            }
            Some(10) => "session expired or login required; run account login again",
            Some(11) => "cannot import cookies for this store",
            Some(12) => "order page could not be parsed; check store layout and login",
            Some(13) => "order page redirected outside the permitted store domains",
            Some(14) => {
                "the store asked for human verification; sign in with `purchases account login` without --from or --cookies"
            }
            Some(15) => "the store returned an error page; try again later",
            Some(16) => "the sign-in window was closed before your order history appeared",
            _ => "browser failed; check Chrome and the saved profile",
        };
        eyre::bail!(
            "{}: {reason}. No purchases or checkpoint committed",
            store.key.0
        );
    }
    output
        .stdout
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|line| purchase(serde_json::from_slice(line)?, source))
        .collect()
}

fn purchase(mut record: serde_json::Value, source: &StoreAccount) -> Result<Purchase> {
    let fields = record
        .as_object_mut()
        .ok_or_else(|| eyre!("invalid order record"))?;
    fields.insert("source".into(), source.as_str().into());
    serde_json::from_value(record).wrap_err("invalid purchase line from store")
}
