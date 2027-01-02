use crate::{ledger::Purchase, progress::Status};
use eyre::{Result, WrapErr, ensure};
use jiff::civil::Date;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, BufRead, BufReader, Write},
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
    order_senders: Vec<String>,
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
    /// Domains or addresses that send this store's order emails, which a mail scan can leave out
    /// because a sync reads the orders.
    pub fn order_senders(&self) -> &[String] {
        &self.order_senders
    }
    pub fn account(&self, label: &crate::sync::Account) -> StoreAccount {
        StoreAccount(format!("{}:{}", self.key.0, label.as_str()))
    }
    pub fn parse(value: &str) -> Result<Self> {
        // The last part lists who sends the store's order emails. Name a whole domain unless it
        // also sends receipts for purchases that the store's order history does not show.
        let (key, start, adapter, script, order_senders) = match value {
            "rakuten" => (
                value.to_owned(),
                "https://order.my.rakuten.co.jp/purchase-history/order-list".to_owned(),
                "rakuten",
                include_str!("rakuten.js"),
                // Rakuten's other services, such as Travel and Pay, use other subdomains.
                vec!["order@rakuten.co.jp".into(), "shop.rakuten.co.jp".into()],
            ),
            "yahoo" => (
                value.to_owned(),
                "https://odhistory.shopping.yahoo.co.jp/order-history/list".to_owned(),
                "yahoo",
                include_str!("yahoo.js"),
                // The rest of the domain belongs to Yahoo! Mail users and other services.
                vec!["shopping-proorder-master@mail.yahoo.co.jp".into()],
            ),
            "mercari" => (
                value.to_owned(),
                "https://jp.mercari.com/mypage/purchases".to_owned(),
                "mercari",
                include_str!("mercari.js"),
                vec!["mercari.jp".into(), "mercari.com".into()],
            ),
            "aliexpress" => (
                value.to_owned(),
                "https://www.aliexpress.com/p/order/index.html".to_owned(),
                "aliexpress",
                include_str!("aliexpress.js"),
                vec!["aliexpress.com".into()],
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
                    // Other addresses send receipts for Kindle books and Amazon Pay.
                    vec![
                        format!("auto-confirm@{domain}"),
                        format!("order-update@{domain}"),
                    ],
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
                // An address on shopify.com does not tell the shop's own domain.
                let senders = if domain == "shopify.com" {
                    Vec::new()
                } else {
                    let shop = domain.trim_start_matches("www.");
                    vec![shop.trim_start_matches("account.").to_owned()]
                };
                (
                    key,
                    url.to_owned(),
                    "shopify",
                    include_str!("shopify.js"),
                    senders,
                )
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
            order_senders,
        })
    }
}

/// Returns the directory holding Playwright, installing the pinned version when it is missing
/// or differs from the one this build expects.
pub fn runtime(dir: &Path) -> Result<PathBuf> {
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

/// Identifies an order in a store's list, before its details are read.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OrderKey(String);
impl OrderKey {
    pub fn new(key: String) -> Self {
        Self(key)
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Identifies a part of a store's order list, such as one year.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ListKey(String);
impl ListKey {
    pub fn new(key: String) -> Self {
        Self(key)
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Parts of the order list an interrupted sync finished, in the store adapter's own format.
pub type SavedLists = BTreeMap<ListKey, serde_json::Value>;

/// A purchase line as the store adapter reported it.
#[derive(Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RawLine(serde_json::Map<String, serde_json::Value>);
impl RawLine {
    pub fn purchase(&self, source: &StoreAccount) -> Result<Purchase> {
        let mut fields = self.0.clone();
        fields.insert("source".into(), source.as_str().into());
        serde_json::from_value(fields.into()).wrap_err("invalid purchase line from store")
    }
    fn reference(&self) -> Option<&serde_json::Value> {
        self.0.get("reference")
    }
}

/// An order an interrupted sync already read.
pub struct SavedOrder {
    pub key: OrderKey,
    pub lines: Vec<RawLine>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Event {
    Status(Status),
    /// An order that was read completely.
    Order {
        key: OrderKey,
        date: Option<Date>,
        lines: Vec<RawLine>,
    },
    /// A saved order that is also in the list of the account being read.
    Resumed {
        key: OrderKey,
    },
    /// A finished part of the order list.
    List {
        key: ListKey,
        value: serde_json::Value,
    },
    /// The cause of a failure, sent last. `run` reports it and never passes it on.
    Failure {
        detail: String,
    },
}

/// Why the browser bridge stopped.
#[derive(Debug)]
pub struct Failure {
    message: String,
    /// The user has to register the store again before another sync can work.
    pub sign_in: bool,
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Failure {}

pub enum Access<'a> {
    /// Reuse the saved session to read orders, except those already saved.
    Sync {
        since: Option<Date>,
        saved: &'a [SavedOrder],
        lists: &'a SavedLists,
    },
    /// Open Chrome for the user to sign in, then save the session.
    SignIn,
    /// Save a session from copied cookies if the store accepts them.
    Cookies(&'a str),
}

pub fn run(
    dir: &Path,
    store: &Store,
    profile: &Path,
    access: Access,
    mut on_event: impl FnMut(Event) -> Result<()>,
) -> Result<()> {
    let cwd = runtime(dir)?;
    let copied = matches!(access, Access::Cookies(_));
    let (since, login, input) = match access {
        Access::Sync {
            since,
            saved,
            lists,
        } => {
            let orders: Vec<_> = saved
                .iter()
                .map(|order| {
                    let references: Vec<_> =
                        order.lines.iter().filter_map(RawLine::reference).collect();
                    (&order.key, references)
                })
                .collect();
            let input = json!({"saved": orders, "lists": lists});
            (since, false, Some(input.to_string()))
        }
        Access::SignIn => (None, true, None),
        Access::Cookies(text) => (None, true, Some(text.to_owned())),
    };
    // Cookies and order numbers follow on stdin, because arguments are visible to other processes.
    let options = json!({"login":login,"cookies":copied,"profile":profile,"browser":dir.join("sign-in-browser"),"start":store.start.as_str(),"hosts":store.hosts,"since":since});
    // Only trusted bundled code is evaluated. Never interpolate URLs or account input.
    let code = format!(
        "{}\n{}\n{}\nconst options=JSON.parse(process.argv[1]);\nif(options.cookies) options.cookies=fs.readFileSync(0,'utf8');\nelse if(!options.login) Object.assign(options,JSON.parse(fs.readFileSync(0,'utf8')));\nsession(options,{},orderLink).catch(failSession);",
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
        .stdin(match input {
            Some(_) => Stdio::piped(),
            None => Stdio::null(),
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    let mut child = command.spawn().wrap_err("starting browser bridge")?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        match stdin.write_all(text.as_bytes()) {
            // The exit status explains why the bridge stopped reading.
            Err(e) if e.kind() != io::ErrorKind::BrokenPipe => return Err(e.into()),
            _ => {}
        }
    }
    let stdout = child.stdout.take().expect("stdout is piped");
    let mut detail = String::new();
    for line in BufReader::new(stdout).lines() {
        let handled = line
            .map_err(eyre::Report::from)
            .and_then(|line| serde_json::from_str(&line).wrap_err("invalid browser event"))
            .and_then(|event| match event {
                Event::Failure { detail: cause } => {
                    detail = cause;
                    Ok(())
                }
                event => on_event(event),
            });
        if let Err(error) = handled {
            // Dropping stdout ends the bridge, which closes Chrome.
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    }
    let status = child.wait()?;
    if !status.success() {
        let reason = match status.code() {
            Some(10) if copied => {
                "the store asked to sign in, so it did not accept the copied cookies; open your order history in that browser, profile and container to refresh the session, then retry, or sign in with `purchases account login` without --from or --cookies"
            }
            Some(10) => "the store asked to sign in again; run `purchases account login`",
            Some(11) => "cannot import cookies for this store",
            Some(12) => "could not read your orders",
            Some(13) => "an order page is outside the permitted store domains",
            Some(14) => {
                "the store asked for human verification; sign in with `purchases account login` without --from or --cookies"
            }
            Some(15) => "the store returned an error page; try again later",
            Some(16) => "the sign-in window was closed before your order history appeared",
            _ => "the browser failed",
        };
        let detail = if detail.is_empty() {
            detail
        } else {
            format!(": {detail}")
        };
        return Err(Failure {
            message: format!("{}: {reason}{detail}", store.key.0),
            sign_in: matches!(status.code(), Some(10 | 14)),
        }
        .into());
    }
    Ok(())
}
