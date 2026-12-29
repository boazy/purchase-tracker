use crate::{
    browser::{self, Store},
    config::Config,
    ledger, mail,
};
use clap::{Args, Subcommand};
use eyre::{Result, WrapErr, ensure};
use jiff::{Zoned, civil::Date};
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

#[derive(Clone, Debug)]
pub struct ProfileId(String);
impl ProfileId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl FromStr for ProfileId {
    type Err = eyre::Report;
    fn from_str(value: &str) -> Result<Self> {
        ensure!(
            !value.trim().is_empty() && !value.contains(char::is_control),
            "expected a browser profile ID"
        );
        Ok(Self(value.to_owned()))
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
    /// Copy a selected desktop profile into Ego Browser. This may include more than store cookies.
    ImportBrowser {
        /// Source browser (e.g. chrome, firefox, brave, vivaldi or edge)
        #[arg(long)]
        browser: String,
        /// Source directory name from `ego-browser import list`, e.g. Default
        #[arg(long)]
        profile: String,
        /// Consent to a browser-managed profile copy, including unrelated browsing data
        #[arg(long, required = true)]
        allow_profile_import: bool,
    },
    /// Show Ego Browser profile IDs available for store sync
    Profiles,
    /// Bind this store to an imported Ego profile. Sync uses it in place, without a cookie file.
    UseProfile {
        #[command(flatten)]
        target: Target,
        /// ID from `purchases account profiles`
        #[arg(long)]
        profile: ProfileId,
    },
    /// Open a dedicated browser for interactive sign-in, then register this store
    Login {
        #[command(flatten)]
        target: Target,
        /// Optional user-exported Netscape or JSON cookies for this store
        #[arg(long)]
        cookies: Option<PathBuf>,
    },
    /// Include a Gmail account in sync --all. Sends redacted mail excerpts to the configured model
    AddMail { account: String },
    /// Stop scheduled Gmail scans without deleting reviewed purchases
    RemoveMail { account: String },
    /// Unregister a store and remove its local session. Does not delete external Ego profiles.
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
        CREATE TABLE IF NOT EXISTS browser_profiles(source TEXT PRIMARY KEY REFERENCES stores(source) ON DELETE CASCADE,profile TEXT NOT NULL);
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
        Accounts::ImportBrowser {
            browser,
            profile,
            allow_profile_import,
        } => {
            ensure!(
                allow_profile_import,
                "profile import requires explicit consent"
            );
            crate::native::import(&browser, &profile)?;
        }
        Accounts::Profiles => crate::native::profiles()?,
        Accounts::UseProfile { target, profile } => {
            let (_, source, _) = target.resolve(dir)?;
            let tx = db.unchecked_transaction()?;
            tx.execute(
                "INSERT OR REPLACE INTO stores(source,store,account) VALUES(?,?,?)",
                params![source.as_str(), target.store, target.account.0],
            )?;
            tx.execute(
                "INSERT INTO browser_profiles VALUES(?,?)",
                params![source.as_str(), profile.as_str()],
            )?;
            tx.commit()?;
            println!(
                "Registered {} with Ego profile {}. Run sync to check access.",
                source.as_str(),
                profile.as_str()
            );
        }
        Accounts::Login { target, cookies } => {
            let (store, source, profile) = target.resolve(dir)?;
            browser::run(
                dir,
                &store,
                &profile,
                &source,
                None,
                true,
                cookies.as_deref(),
            )?;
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
        Accounts::AddMail { account } => {
            ensure!(!account.trim().is_empty(), "missing Gmail account");
            mail::probe(&account)?;
            db.execute("INSERT OR IGNORE INTO mail_accounts VALUES(?)", [account])?;
        }
        Accounts::RemoveMail { account } => {
            db.execute("DELETE FROM mail_accounts WHERE account=?", [account])?;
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
    let today = Zoned::now().date();
    let (last, history, imported): (Option<String>, Option<String>,Option<String>) = db
        .query_row(
            "SELECT last_scan,history,profile FROM stores LEFT JOIN browser_profiles USING(source) WHERE source=? AND store=?",
            params![source.as_str(), target.store],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .wrap_err("register the store with `purchases account login` first")?;
    let policy = format!("{:?}", cfg.store_history);
    let last = if full || history.as_ref() != Some(&policy) {
        None
    } else {
        last.map(|s| s.parse()).transpose()?
    };
    let since = window(cfg.cutoff(false, today)?, last)?;
    let lines = match imported {
        Some(id) => browser::imported(&store, &source, &id.parse()?, since)?,
        None => browser::run(dir, &store, &profile, &source, since, false, None)?,
    };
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
            Ok(n) => println!("Gmail: {n} new messages processed; run mail --limit 0 to review"),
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
