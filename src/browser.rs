use crate::ledger::Purchase;
use eyre::{Result, WrapErr, ensure, eyre};
use jiff::civil::Date;
use serde_json::json;
use std::{
    fs,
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

fn runtime(dir: &Path) -> PathBuf {
    dir.join("browser-runtime")
}

pub fn install(dir: &Path) -> Result<()> {
    let runtime = runtime(dir);
    fs::create_dir_all(&runtime)?;
    fs::write(
        runtime.join("package.json"),
        include_bytes!("../package.json"),
    )?;
    fs::write(
        runtime.join("package-lock.json"),
        include_bytes!("../package-lock.json"),
    )?;
    let status = Command::new("npm")
        .current_dir(runtime)
        .args(["ci", "--ignore-scripts", "--no-audit", "--no-fund"])
        .status()
        .wrap_err("install Node.js 20+ and npm")?;
    ensure!(status.success(), "browser runtime installation failed");
    Ok(())
}

pub fn run(
    dir: &Path,
    store: &Store,
    profile: &Path,
    source: &StoreAccount,
    since: Option<Date>,
    login: bool,
    file: Option<&Path>,
) -> Result<Vec<Purchase>> {
    let cwd = runtime(dir);
    ensure!(
        cwd.join("node_modules/playwright-core").is_dir(),
        "run `purchases browser-install` first (requires Chrome and Node.js 20+)"
    );
    let file = file.map(fs::canonicalize).transpose()?;
    let options = json!({"login":login,"file":file,"profile":profile,"start":store.start.as_str(),"hosts":store.hosts,"since":since});
    // Only trusted bundled code is evaluated. Never interpolate URLs or account input.
    let code = format!(
        "{}\n{}\n{}\nsession(JSON.parse(process.argv[1]),{},orderLink).catch(failSession);",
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
        .stderr(Stdio::inherit());
    if login {
        command.stdin(Stdio::inherit());
    }
    let output = command.output().wrap_err("starting browser bridge")?;
    if !output.status.success() {
        let reason = match output.status.code() {
            Some(10) => "session expired or login required; run account login again",
            Some(11) => "cannot import cookies for this store",
            Some(12) => "order page could not be parsed; check store layout and login",
            Some(13) => "order page redirected outside the permitted store domains",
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

pub fn imported(
    store: &Store,
    source: &StoreAccount,
    profile: &crate::sync::ProfileId,
    since: Option<Date>,
) -> Result<Vec<Purchase>> {
    let options = json!({"start":store.start.as_str(),"hosts":store.hosts,"since":since});
    crate::native::run(profile.as_str(), &options, store.script, store.adapter)?
        .into_iter()
        .map(|row| purchase(row, source))
        .collect()
}

fn purchase(mut record: serde_json::Value, source: &StoreAccount) -> Result<Purchase> {
    let fields = record
        .as_object_mut()
        .ok_or_else(|| eyre!("invalid order record"))?;
    fields.insert("source".into(), source.as_str().into());
    serde_json::from_value(record).wrap_err("invalid purchase line from store")
}
