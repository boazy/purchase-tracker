use crate::{
    browser::{
        self, Access, Event, ListKey, OrderKey, SavedLists, SavedOrder, Store, StoreAccount,
    },
    config::Config,
    cookies::{self, Browser},
    ledger, mail,
    progress::{Display, Row, Status, orders, plural},
};
use clap::{Args, Subcommand};
use eyre::{Result, WrapErr, ensure, eyre};
use jiff::{ZonedDateTime, civil::Date};
use rusqlite::{Connection, params};
use std::{
    collections::HashSet,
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
    /// Read the whole configured history again, not only recent orders
    #[arg(long)]
    full: bool,
    /// Maximum new messages per registered Gmail account
    #[arg(long, default_value_t = mail::LIMIT)]
    mail_limit: usize,
}

fn lock(db: &Connection, dir: &Path) -> Result<fs::File> {
    let file = fs::File::create(dir.join("sync.lock"))?;
    file.try_lock()
        .wrap_err("another account operation or sync is running")?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS stores(source TEXT PRIMARY KEY,store TEXT NOT NULL,account TEXT NOT NULL,last_scan TEXT,history TEXT);
        DROP TABLE IF EXISTS browser_profiles;
        CREATE TABLE IF NOT EXISTS mail_accounts(account TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS sync_orders(source TEXT NOT NULL,key TEXT NOT NULL,scope TEXT NOT NULL,purchased TEXT,lines TEXT NOT NULL,read_at INTEGER NOT NULL,PRIMARY KEY(source,key));
        CREATE TABLE IF NOT EXISTS sync_lists(source TEXT NOT NULL,key TEXT NOT NULL,scope TEXT NOT NULL,list TEXT NOT NULL,read_at INTEGER NOT NULL,PRIMARY KEY(source,key));")?;
    Ok(file)
}

impl Target {
    fn resolve(&self, dir: &Path) -> Result<(Store, StoreAccount, PathBuf)> {
        let store = Store::parse(&self.store)?;
        let source = store.account(&self.account);
        let profile = dir.join("profiles").join(source.as_str());
        Ok((store, source, profile))
    }

    /// The account label matters only when it is not the default one.
    fn name(&self) -> Result<String> {
        let source = Store::parse(&self.store)?.account(&self.account);
        let name = source.as_str();
        Ok(name.strip_suffix(":default").unwrap_or(name).to_owned())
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
            browser::run(dir, &store, &profile, access, |_| Ok(()))?;
            // The new session may belong to a different customer, so the next sync lists the orders
            // again. Saved orders stay, because a sync uses only those it finds in that list.
            db.execute("DELETE FROM sync_lists WHERE source=?", [source.as_str()])?;
            db.execute(
                "INSERT INTO stores(source,store,account) VALUES(?,?,?) ON CONFLICT(source) DO UPDATE SET store=excluded.store,account=excluded.account",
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
            forget_saved(db, &source)?;
        }
        Accounts::List => {
            let mut stmt=db.prepare("SELECT source,coalesce(last_scan,'never')||coalesce((SELECT ' (interrupted, '||count(*)||iif(count(*)=1,' order',' orders')||' saved)' FROM sync_orders o WHERE o.source=stores.source HAVING count(*)>0),'') FROM stores UNION ALL SELECT 'gmail:'||account,'included in sync --all' FROM mail_accounts ORDER BY 1")?;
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

/// Forgets everything an interrupted sync saved.
fn forget_saved(db: &Connection, source: &StoreAccount) -> Result<()> {
    db.execute("DELETE FROM sync_orders WHERE source=?", [source.as_str()])?;
    db.execute("DELETE FROM sync_lists WHERE source=?", [source.as_str()])?;
    Ok(())
}

/// Forgets what an interrupted sync saved if it no longer holds for the period `scope`.
fn expire_saved(db: &Connection, source: &StoreAccount, scope: &str) -> Result<()> {
    db.execute(
        "DELETE FROM sync_lists WHERE source=? AND (scope<>? OR read_at<unixepoch()-86400)",
        params![source.as_str(), scope],
    )?;
    // A regular sync revisits orders of the last 30 days because they still change. For the same
    // reason, saved orders that were that recent are read again after a day. Other orders stay valid
    // when the period changes, which signing in again does. Only an order without items is read
    // again then, because its items may have been too old for the earlier period.
    db.execute(
        "DELETE FROM sync_orders WHERE source=?1 AND ((scope<>?2 AND lines='[]') OR (read_at<unixepoch()-86400
           AND (purchased IS NULL OR purchased>=date(read_at,'unixepoch','-30 days'))))",
        params![source.as_str(), scope],
    )?;
    Ok(())
}

fn saved_orders(db: &Connection, source: &StoreAccount) -> Result<Vec<SavedOrder>> {
    let mut stmt = db.prepare("SELECT key,lines FROM sync_orders WHERE source=? ORDER BY rowid")?;
    let mut rows = stmt.query([source.as_str()])?;
    let mut saved = Vec::new();
    while let Some(row) = rows.next()? {
        saved.push(SavedOrder {
            key: OrderKey::new(row.get(0)?),
            lines: serde_json::from_str(row.get_ref(1)?.as_str()?)?,
        });
    }
    Ok(saved)
}

fn saved_lists(db: &Connection, source: &StoreAccount) -> Result<SavedLists> {
    let mut stmt = db.prepare("SELECT key,list FROM sync_lists WHERE source=?")?;
    let mut rows = stmt.query([source.as_str()])?;
    let mut lists = SavedLists::new();
    while let Some(row) = rows.next()? {
        let list = serde_json::from_str(row.get_ref(1)?.as_str()?)?;
        lists.insert(ListKey::new(row.get(0)?), list);
    }
    Ok(lists)
}

struct Synced {
    read: usize,
    /// Only the time since shortly before the last sync was read.
    recent: bool,
    changed: usize,
}

fn store_sync(
    db: &mut Connection,
    cfg: &Config,
    dir: &Path,
    target: &Target,
    full: bool,
    row: &mut Row,
) -> Result<Synced> {
    row.start("opening the store");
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
    if full {
        // If this sync is interrupted, the next one has to continue with the whole history too.
        db.execute(
            "UPDATE stores SET history=NULL WHERE source=?",
            [source.as_str()],
        )?;
    }
    let last = if full || history.as_ref() != Some(&policy) {
        None
    } else {
        last.map(|s| s.parse()).transpose()?
    };
    let since = window(cfg.cutoff(false, today)?, last)?;
    let scope = format!("{policy} after {last:?}");
    expire_saved(db, &source, &scope)?;
    let saved = saved_orders(db, &source)?;
    let lists = saved_lists(db, &source)?;
    // Orders the store listed for the account that is signed in now.
    let mut listed = HashSet::new();
    let mut latest = Status::default();
    let access = Access::Sync {
        since,
        saved: &saved,
        lists: &lists,
    };
    let read = browser::run(dir, &store, &profile, access, |event| {
        match event {
            Event::Status(status) => {
                row.store(&status, since, today);
                latest = status;
            }
            Event::Order { key, date, lines } => {
                for line in &lines {
                    ledger::check(&line.purchase(&source)?)?;
                }
                db.prepare_cached(
                    "INSERT OR REPLACE INTO sync_orders VALUES(?,?,?,?,?,unixepoch())",
                )?
                .execute(params![
                    source.as_str(),
                    key.as_str(),
                    scope,
                    date.map(|date| date.to_string()),
                    serde_json::to_string(&lines)?
                ])?;
                listed.insert(key);
            }
            Event::Resumed { key } => {
                listed.insert(key);
            }
            Event::List { key, value } => {
                db.execute(
                    "INSERT OR REPLACE INTO sync_lists VALUES(?,?,?,?,unixepoch())",
                    params![source.as_str(), key.as_str(), scope, value.to_string()],
                )?;
            }
            Event::Failure { .. } => unreachable!("reported by browser::run"),
        }
        Ok(())
    });
    if let Err(error) = read {
        let kept = saved_orders(db, &source)?.len();
        let sign_in = error
            .downcast_ref::<browser::Failure>()
            .is_some_and(|failure| failure.sign_in);
        return Err(match (kept, sign_in) {
            (0, _) => error,
            (_, true) => eyre!(
                "{error}. {} saved; after signing in, sync again to continue from there",
                orders(kept)
            ),
            (_, false) => eyre!(
                "{error}. {} saved; sync again to continue from there",
                orders(kept)
            ),
        });
    }
    // The ledger changes only now, because matching receipts needs all orders at once.
    row.step("updating the ledger");
    let mut lines = Vec::new();
    for order in saved_orders(db, &source)? {
        if !listed.contains(&order.key) {
            continue;
        }
        for line in &order.lines {
            lines.push(line.purchase(&source)?);
        }
    }
    let changed = ledger::import_store(db, lines, since)?;
    // A crash here only replays idempotent evidence. Never move the checkpoint ahead of the ledger.
    let tx = db.transaction()?;
    tx.execute(
        "UPDATE stores SET last_scan=?,history=? WHERE source=?",
        params![today.to_string(), policy, source.as_str()],
    )?;
    forget_saved(&tx, &source)?;
    tx.commit()?;
    Ok(Synced {
        read: latest.done,
        recent: last.is_some(),
        changed,
    })
}

/// Syncs one store and shows its result.
fn show_store(
    db: &mut Connection,
    cfg: &Config,
    dir: &Path,
    target: &Target,
    full: bool,
    display: &Display,
    mut row: Row,
) -> Result<()> {
    match store_sync(db, cfg, dir, target, full, &mut row) {
        Ok(Synced {
            read,
            recent,
            changed,
        }) => {
            let result = format!(
                "{} checked · {} new or changed",
                plural(read, if recent { "recent order" } else { "order" }),
                plural(changed, "item")
            );
            if !display.shows_results() {
                println!("{}: {result}", target.name()?);
            }
            row.succeed(result);
            Ok(())
        }
        Err(error) => {
            row.fail("failed".into());
            Err(error)
        }
    }
}

pub fn run(db: &mut Connection, cfg: &Config, dir: &Path, args: Sync) -> Result<()> {
    let _guard = lock(db, dir)?;
    if let Some(store) = args.store {
        let target = Target {
            store,
            account: args.account,
        };
        let name = target.name()?;
        // Playwright's installer writes to the terminal, so it must finish before anything is drawn.
        browser::runtime(dir)?;
        let display = Display::new([name.as_str()].into_iter());
        let row = display.add(&name);
        return show_store(db, cfg, dir, &target, args.full, &display, row);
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
    let mut targets = Vec::new();
    for (store, label) in stores {
        let target = Target {
            store,
            account: label.parse()?,
        };
        targets.push((target.name()?, target));
    }
    let accounts: Vec<_> = accounts
        .into_iter()
        .map(|account| (format!("gmail:{account}"), account))
        .collect();
    if !targets.is_empty() {
        browser::runtime(dir)?;
    }
    let names = targets.iter().map(|(name, _)| name.as_str());
    let display = Display::new(names.chain(accounts.iter().map(|(name, _)| name.as_str())));
    // Every source is listed from the start, so it is clear what is still to come.
    let targets: Vec<_> = targets
        .into_iter()
        .map(|(name, target)| (display.add(&name), target))
        .collect();
    let accounts: Vec<_> = accounts
        .into_iter()
        .map(|(name, account)| (display.add(&name), name, account))
        .collect();
    let sources = targets.len() + accounts.len();
    let mut errors = Vec::new();
    for (row, target) in targets {
        if let Err(error) = show_store(db, cfg, dir, &target, args.full, &display, row) {
            errors.push(error.to_string());
        }
    }
    for (mut row, name, account) in accounts {
        row.start("searching mail");
        let limit = args.mail_limit;
        let filters = mail::Filters::default();
        match mail::collect(db, cfg, &account, &filters, limit, args.full, |n| {
            row.mail(n, limit)
        }) {
            Ok(scan) => {
                let result = scan.summary();
                if !display.shows_results() {
                    println!("{name}: {result}");
                }
                if let Some(problem) = scan.problem() {
                    row.fail(result);
                    errors.push(format!("{name}: {problem}"));
                } else {
                    row.succeed(result);
                }
            }
            Err(error) => {
                row.fail("failed".into());
                errors.push(format!("{name}: {error:#}"));
            }
        }
    }
    for error in &errors {
        eprintln!("{} {error}", console::style("✗").for_stderr().red().bold());
    }
    ensure!(
        errors.is_empty(),
        "{} of {} failed",
        errors.len(),
        plural(sources, "source")
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_orders_expire_only_while_they_can_still_change() {
        let dir = tempfile::tempdir().unwrap();
        let db = Connection::open_in_memory().unwrap();
        let _guard = lock(&db, dir.path()).unwrap();
        let account = |label: &str| {
            Store::parse("rakuten")
                .unwrap()
                .account(&label.parse().unwrap())
        };
        let source = account("default");
        for (key, scope, purchased, read) in [
            ("recent, read today", "a", Some("-3 days"), "-1 hours"),
            ("recent, read long ago", "a", Some("-9 days"), "-2 days"),
            ("settled, read long ago", "a", Some("-90 days"), "-9 days"),
            ("undated, read long ago", "a", None, "-2 days"),
            ("other period", "b", Some("-90 days"), "-1 hours"),
            ("other period, no items", "b", Some("-90 days"), "-1 hours"),
        ] {
            let lines = if key.ends_with("no items") {
                "[]"
            } else {
                "[{}]"
            };
            db.execute(
                "INSERT INTO sync_orders VALUES(?,?,?,date('now',?),?,unixepoch('now',?))",
                params![source.as_str(), key, scope, purchased, lines, read],
            )
            .unwrap();
        }
        for (key, scope, read) in [
            ("year-2024", "a", "-1 hours"),
            ("year-2023", "a", "-2 days"),
            ("year-2022", "b", "-1 hours"),
        ] {
            db.execute(
                "INSERT INTO sync_lists VALUES(?,?,?,'[]',unixepoch('now',?))",
                params![source.as_str(), key, scope, read],
            )
            .unwrap();
        }
        expire_saved(&db, &account("other"), "a").unwrap();
        assert_eq!(saved_orders(&db, &source).unwrap().len(), 6);
        expire_saved(&db, &source, "a").unwrap();
        let lists = saved_lists(&db, &source).unwrap();
        assert!(lists.keys().map(ListKey::as_str).eq(["year-2024"]));
        let kept: Vec<_> = saved_orders(&db, &source)
            .unwrap()
            .into_iter()
            .map(|order| order.key.as_str().to_owned())
            .collect();
        assert_eq!(
            kept,
            [
                "recent, read today",
                "settled, read long ago",
                "other period"
            ]
        );
    }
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
