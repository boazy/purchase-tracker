mod browser;
mod config;
mod enrich;
mod ledger;
mod mail;
mod native;
mod rates;
mod rpc;
mod schedule;
mod sync;
mod taxonomy;

use clap::{Parser, Subcommand};
use config::{Config, Currency};
use eyre::{Result, ensure, eyre};
use rusqlite::Connection;
use rust_decimal::Decimal;
use std::{fs, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct ItemId(i64);

#[derive(Parser)]
#[command(version, about = "Search and classify a local purchase ledger")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Install the pinned Playwright runtime under XDG data (requires npm and Google Chrome)
    BrowserInstall,
    /// Manage store profiles and list registered sources
    #[command(subcommand)]
    Account(sync::Accounts),
    /// Refresh one store or all registered sources
    Sync(sync::Sync),
    /// Manage daily sync via launchd or systemd
    Schedule(schedule::Schedule),
    /// Analyze a bounded search result with the configured LLM
    Ask {
        question: String,
        #[arg(long)]
        search: String,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    /// Normalize English names and classify unprocessed items with the configured LLM
    Enrich {
        #[arg(long, default_value_t = 25)]
        limit: u32,
    },
    /// Manage Gmail accounts or scan for purchases using gog and the configured LLM
    #[command(args_conflicts_with_subcommands = true)]
    Mail {
        #[command(subcommand)]
        action: Option<MailAction>,
        /// Gmail account to scan
        #[arg(long, required = true)]
        account: Option<String>,
        #[arg(long, default_value_t = 25)]
        limit: usize,
    },
    /// Import a JSON array of purchase lines, ignoring previously seen references
    Import { file: PathBuf },
    /// Print matching purchases as JSON lines (omit term to list all)
    Search {
        #[arg(default_value = "")]
        term: String,
    },
    /// Convert active purchases using historical ECB rates via Frankfurter
    Report {
        /// Use cached rates and explicit overrides only
        #[arg(long)]
        offline: bool,
        /// Use recorded payments instead; fail if any line lacks an explicit amount
        #[arg(long)]
        paid: bool,
        /// Override historical rates for a currency, e.g. USD=150 (JPY per USD)
        #[arg(long,value_parser=parse_rate)]
        rate: Vec<(Currency, Decimal)>,
    },
    /// Export the active hierarchy, one path per line
    Categories,
    /// Preview first-match JSON rules and optionally replace the hierarchy
    Reclassify {
        rules: PathBuf,
        #[arg(long)]
        taxonomy: Option<PathBuf>,
        /// Commit changes in one transaction instead of previewing
        #[arg(long)]
        apply: bool,
    },
}

#[derive(Subcommand)]
enum MailAction {
    /// Include this account in sync --all, sending redacted excerpts to the configured model
    Add { account: String },
    /// Stop scheduled scans without deleting reviewed purchases
    Remove { account: String },
    /// Check gog access without sending mail to a model or saving messages
    Probe {
        #[arg(long)]
        account: String,
    },
}

fn parse_rate(input: &str) -> Result<(Currency, Decimal)> {
    let (code, rate) = input
        .split_once('=')
        .ok_or_else(|| eyre!("expected CODE=RATE"))?;
    let value = rate.parse()?;
    ensure!(value > Decimal::ZERO, "rate must be positive");
    Ok((code.parse()?, value))
}

fn main() -> Result<()> {
    color_eyre::install()?;
    let cli = Cli::parse();
    match cli.command {
        Command::Schedule(args) => return schedule::run(args),
        Command::Mail {
            action: Some(MailAction::Probe { account }),
            ..
        } => return mail::probe(&account),
        _ => {}
    }
    let cfg = Config::load()?;
    let dir = config::data_dir()?;
    fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    }
    if matches!(cli.command, Command::BrowserInstall) {
        return browser::install(&dir);
    }
    let mut db = Connection::open(dir.join("purchases.db"))?;
    ledger::init(&mut db)?;
    match cli.command {
        Command::Account(action) => sync::accounts(&db, &dir, action)?,
        Command::Sync(args) => sync::run(&mut db, &cfg, &dir, args)?,
        Command::BrowserInstall | Command::Schedule(_) => unreachable!(),
        Command::Ask {
            question,
            search,
            limit,
        } => enrich::analyze(&db, &cfg, &question, &search, limit)?,
        Command::Enrich { limit } => enrich::run(&db, &cfg, limit)?,
        Command::Mail {
            action,
            account,
            limit,
        } => match action {
            Some(MailAction::Add { account }) => sync::add_mail(&db, &dir, &account)?,
            Some(MailAction::Remove { account }) => sync::remove_mail(&db, &dir, &account)?,
            Some(MailAction::Probe { .. }) => unreachable!(),
            None => mail::scan(&db, &cfg, &account.expect("required for scans"), limit)?,
        },
        Command::Import { file } => {
            let lines = serde_json::from_reader(fs::File::open(file)?)?;
            let cutoff = cfg.cutoff(false, jiff::ZonedDateTime::now().date())?;
            println!("{} lines imported", ledger::import(&mut db, lines, cutoff)?);
        }
        Command::Search { term } => {
            for row in ledger::search(&db, &term, u32::MAX)? {
                println!("{row}");
            }
        }
        Command::Report {
            rate,
            paid,
            offline,
        } => {
            let total = ledger::report(&db, &cfg.reporting_currency, &rate, paid, offline)?;
            println!("Total: {} {total}", cfg.reporting_currency);
        }
        Command::Categories => {
            for node in taxonomy::load(&db)? {
                println!("{}", node.path());
            }
        }
        Command::Reclassify {
            rules,
            taxonomy,
            apply,
        } => {
            let tree = taxonomy
                .map(fs::read_to_string)
                .transpose()?
                .as_deref()
                .map(taxonomy::parse)
                .transpose()?;
            let count = taxonomy::reclassify(&mut db, &fs::read_to_string(rules)?, tree, apply)?;
            println!(
                "{count} items {}",
                if apply {
                    "changed"
                } else {
                    "would change (preview)"
                }
            );
        }
    }
    Ok(())
}
