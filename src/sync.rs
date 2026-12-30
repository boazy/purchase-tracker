use crate::{
    browser::{self, Access, Store},
    config::Config,
    cookies::{self, Browser},
    ledger, mail,
};
use clap::{Args, Subcommand};
use eyre::{Result, WrapErr, ensure};
use jiff::{ZonedDateTime, civil::Date};
use rusqlite::{Connection, params};
use std::{
    fs,
    path::{Path, PathBuf},
    str::FromStr,
};

#[derive(Clone, Debug)]
pub struct Account(String);
impl Account {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl FromStr for Account {
    type Err = eyre::Report;
    fn from_str(value: &str) -> Result<Self> {
        ensure!(
            (1..=64).contains(&value.len())
                && value
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c)),
            "use an account label with letters, digits, underscores or hyphens"
        );
        Ok(Self(value.to_ascii_lowercase()))
    }
}

#[derive(Args)]
pub struct Target {
    /// amazon.co.jp, amazon.com, rakuten, yahoo, mercari, aliexpress, or a Shopify account URL
    store: String,
    /// Local label, not your email address
    #[arg(long, default_value = "default")]
    account: Account,
}

#[derive(Subcommand)]
pub enum Accounts {
    /// Register a store by signing in with Google Chrome, or by copying a browser's session
    Login {
        #[command(flatten)]
        target: Target,
        /// Copy this store's cookies from a browser where you are already signed in
        #[arg(long, value_enum)]
        from: Option<Browser>,
        /// Browser profile directory for --from, e.g. "Profile 1"
        #[arg(long, requires = "from")]
        profile: Option<String>,
        /// Firefox container name or number for --from, e.g. Shopping ("none" for no container)
        #[arg(long, requires = "from")]
        container: Option<String>,
        /// Use an exported Netscape or JSON cookie file instead
        #[arg(long, conflicts_with = "from")]
        cookies: Option<PathBuf>,
    },
    /// Unregister a store and remove its saved session, preserving purchases
    Logout {
        #[command(flatten)]
        target: Target,
    },
    /// Show registered sources and last successful store scans
    List,
}

#[derive(Args)]
pub struct Sync {
    /// Registered store or Shopify URL
    #[arg(required_unless_present = "all", conflicts_with = "all")]
    store: Option<String>,
    #[arg(long, default_value = "default")]
    account: Account,
    /// Scan all registered stores and opted-in Gmail accounts
    #[arg(long)]
    all: bool,
    /// Ignore checkpoints, retaining configured history cutoffs
    #[arg(long)]
    full: bool,
    /// Maximum new messages per registered Gmail account
    #[arg(long, default_value_t = 25)]
    mail_limit: usize,
}

fn lock(db: &Connection, dir: &Path) -> Result<fs::File> {
    let file = fs::File::create(dir.join("sync.lock"))?;
    file.try_lock()
        .wrap_err("another account operation or sync is running")?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS stores(source TEXT PRIMARY KEY,store TEXT NOT NULL,account TEXT NOT NULL,last_scan TEXT,history TEXT);
        DROP TABLE IF EXISTS browser_profiles;
        CREATE TABLE IF NOT EXISTS mail_accounts(account TEXT PRIMARY KEY);")?;
    Ok(file)
}

impl Target {
    fn resolve(&self, dir: &Path) -> Result<(Store, browser::StoreAccount, PathBuf)> {
        let store = Store::parse(&self.store)?;
        let source = store.account(&self.account);
        let profile = dir.join("profiles").join(source.as_str());
        Ok((store, source, profile))
    }
}

pub fn accounts(db: &Connection, dir: &Path, action: Accounts) -> Result<()> {
    let _guard = lock(db, dir)?;
    match action {
        Accounts::Login {
            target,
            from,
            profile: browser_profile,
            container,
            cookies,
        } => {
            let (store, source, profile) = target.resolve(dir)?;
            let copied = match (from, cookies) {
                (Some(browser), _) => Some(cookies::read(
                    browser,
                    browser_profile.as_deref(),
                    container.as_deref(),
                    store.hosts(),
                )?),
                (None, Some(file)) => Some(
                    fs::read_to_string(&file)
                        .wrap_err_with(|| format!("reading {}", file.display()))?,
                ),
                (None, None) => None,
            };
            let access = copied.as_deref().map_or(Access::SignIn, Access::Cookies);
            browser::run(dir, &store, &profile, &source, access)?;
            db.execute(
                "INSERT OR REPLACE INTO stores(source,store,account) VALUES(?,?,?)",
                params![source.as_str(), target.store, target.account.0],
            )?;
            println!("Registered {}", source.as_str());
        }
        Accounts::Logout { target } => {
            let (_, source, profile) = target.resolve(dir)?;
            if profile.try_exists()? {
                fs::remove_dir_all(profile)?;
            }
            db.execute("DELETE FROM stores WHERE source=?", [source.as_str()])?;
        }
        Accounts::List => {
            let mut stmt=db.prepare("SELECT source,coalesce(last_scan,'never') FROM stores UNION ALL SELECT 'gmail:'||account,'review only' FROM mail_accounts ORDER BY 1")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                println!("{}\t{}", row.get::<_, String>(0)?, row.get::<_, String>(1)?);
            }
        }
    }
    Ok(())
}

pub fn add_mail(db: &Connection, dir: &Path, account: &str) -> Result<()> {
    let _guard = lock(db, dir)?;
    ensure!(!account.trim().is_empty(), "missing Gmail account");
    mail::probe(account)?;
    db.execute("INSERT OR IGNORE INTO mail_accounts VALUES(?)", [account])?;
    Ok(())
}

pub fn remove_mail(db: &Connection, dir: &Path, account: &str) -> Result<()> {
    let _guard = lock(db, dir)?;
    db.execute("DELETE FROM mail_accounts WHERE account=?", [account])?;
    Ok(())
}

fn window(cutoff: Option<Date>, last: Option<Date>) -> Result<Option<Date>> {
    // Revisit recent purchases to pick up changing delivery and refund states.
    Ok(cutoff.max(
        last.map(|date| date.checked_sub(jiff::Span::new().days(30)))
            .transpose()?,
    ))
}

fn store_sync(
    db: &mut Connection,
    cfg: &Config,
    dir: &Path,
    target: Target,
    full: bool,
) -> Result<()> {
    let (store, source, profile) = target.resolve(dir)?;
    let today = ZonedDateTime::now().date();
    let (last, history): (Option<String>, Option<String>) = db
        .query_row(
            "SELECT last_scan,history FROM stores WHERE source=? AND store=?",
            params![source.as_str(), target.store],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .wrap_err("register the store with `purchases account login` first")?;
    let policy = format!("{:?}", cfg.store_history);
    let last = if full || history.as_ref() != Some(&policy) {
        None
    } else {
        last.map(|s| s.parse()).transpose()?
    };
    let since = window(cfg.cutoff(false, today)?, last)?;
    let lines = browser::run(dir, &store, &profile, &source, Access::Sync { since })?;
    let changed = ledger::import_store(db, lines, since)?;
    // A crash here only replays idempotent evidence. Never move the checkpoint ahead of the ledger.
    db.execute(
        "UPDATE stores SET last_scan=?,history=? WHERE source=?",
        params![today.to_string(), policy, source.as_str()],
    )?;
    println!("{}: {changed} lines changed", source.as_str());
    Ok(())
}

pub fn run(db: &mut Connection, cfg: &Config, dir: &Path, args: Sync) -> Result<()> {
    let _guard = lock(db, dir)?;
    if let Some(store) = args.store {
        return store_sync(
            db,
            cfg,
            dir,
            Target {
                store,
                account: args.account,
            },
            args.full,
        );
    }
    let stores = db
        .prepare("SELECT store,account FROM stores ORDER BY source")?
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let accounts = db
        .prepare("SELECT account FROM mail_accounts ORDER BY account")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ensure!(
        !stores.is_empty() || !accounts.is_empty(),
        "register a store or Gmail account first"
    );
    let mut errors = 0;
    for (store, label) in stores {
        if let Err(e) = store_sync(
            db,
            cfg,
            dir,
            Target {
                store,
                account: label.parse()?,
            },
            args.full,
        ) {
            eprintln!("{e}");
            errors += 1;
        }
    }
    for account in accounts {
        match mail::discover(db, cfg, &account, args.mail_limit, args.full) {
            Ok(n) => println!(
                "Gmail: {n} new messages processed; run `purchases mail scan {account} --limit 0` to review"
            ),
            Err(_) => {
                eprintln!("Gmail scan failed; check gog and harness authentication");
                errors += 1;
            }
        }
    }
    ensure!(
        errors == 0,
        "{errors} sources failed; other sources retained their progress"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlap_never_widens_history() {
        let last = Some("2026-12-30".parse().unwrap());
        assert_eq!(
            window(None, last).unwrap().unwrap().to_string(),
            "2026-11-30"
        );
        assert_eq!(window(last, last).unwrap(), last);
        assert_eq!(window(None, None).unwrap(), None);
    }
    #[test]
    fn profiles_cannot_escape_data_directory() {
        assert!("../foo".parse::<Account>().is_err());
        assert!(Store::parse("amazon.com.example.com").is_err());
        assert!(Store::parse("https://user:pass@shop.example/account").is_err());
        let account = "default".parse().unwrap();
        let a = Store::parse("https://shopify.com/123/account/orders").unwrap();
        let b = Store::parse("https://shopify.com/456/account/orders").unwrap();
        assert_ne!(a.account(&account).as_str(), b.account(&account).as_str());
    }
}
