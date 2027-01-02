mod browser;
mod config;
mod cookies;
mod dedup;
mod enrich;
mod gateway;
mod ledger;
mod mail;
mod photos;
mod progress;
mod rates;
mod rpc;
mod schedule;
mod skills;
mod sync;
mod taxonomy;
mod web;

use clap::{Parser, Subcommand};
use config::{Config, Currency};
use eyre::{Result, ensure, eyre};
use rusqlite::Connection;
use rust_decimal::Decimal;
use std::{fs, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct ItemId(i64);

impl std::str::FromStr for ItemId {
    type Err = std::num::ParseIntError;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse().map(Self)
    }
}

#[derive(Parser)]
#[command(version, about = "Search and classify a local purchase ledger")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Browse, search and merge purchases in a local web app
    Web {
        /// Loopback port. Use 0 to choose a free port
        #[arg(long, default_value_t = 8787)]
        port: u16,
    },
    /// Refresh local data
    #[command(subcommand)]
    Update(UpdateAction),
    /// Inspect the ledger database
    #[command(subcommand)]
    Db(DbAction),
    /// Manage store profiles and list registered sources
    #[command(subcommand)]
    Account(sync::Accounts),
    /// Refresh one store or all registered sources
    Sync(sync::Sync),
    /// Manage daily sync via launchd or systemd
    Schedule(schedule::Schedule),
    /// Create or show the config file
    #[command(subcommand)]
    Config(config::ConfigAction),
    /// Install skills that teach coding agents to use this tool
    #[command(subcommand)]
    Skills(skills::Skills),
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
        /// Maximum number of items to enrich in this run
        #[arg(long, default_value_t = 500)]
        limit: u32,
        /// Batches of 20 items to work on at a time, with omp only [default: 8]
        #[arg(long, short, value_parser = clap::value_parser!(u8).range(1..=32))]
        jobs: Option<u8>,
    },
    /// Manage Gmail accounts and scan them for purchases
    #[command(subcommand)]
    Mail(MailAction),
    /// Import a JSON array of purchase lines, ignoring previously seen references
    Import { file: PathBuf },
    /// Print matching purchases as JSON lines (omit term to list all)
    Search {
        #[arg(default_value = "")]
        term: String,
    },
    /// Delete purchases for good. Later syncs and scans do not add them again
    Remove {
        /// IDs as shown by search
        #[arg(required = true, value_name = "ID")]
        ids: Vec<ItemId>,
    },
    /// Find purchases recorded twice and remove the extra ones, as judged by the configured LLM
    Dedup {
        /// Show what would be removed without changing any purchases
        #[arg(long)]
        dry_run: bool,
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
enum DbAction {
    /// Show the database size and how many purchases each shop, year and category has
    Stats,
}

#[derive(Subcommand)]
enum UpdateAction {
    /// Download product thumbnails and store them locally as AVIF
    Photos(photos::Options),
}

#[derive(Subcommand)]
enum MailAction {
    /// List the messages a scan would read, newest first. Sends nothing to a model
    Search {
        account: String,
        #[command(flatten)]
        filters: mail::Filters,
        /// Maximum messages to list
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Find purchases with gog and the configured LLM, and add them to the ledger
    Scan {
        account: String,
        #[command(flatten)]
        filters: mail::Filters,
        /// Maximum new messages to check; 0 checks none and handles only purchases already found
        #[arg(long, default_value_t = mail::LIMIT)]
        limit: usize,
        /// Write the purchases to this file for review instead of adding them; - for stdout
        #[arg(short, long, value_name = "FILE")]
        output_file: Option<PathBuf>,
    },
    /// Include this account in sync --all, sending redacted excerpts to the configured model
    Add { account: String },
    /// Stop scheduled scans without deleting purchases
    Remove { account: String },
    /// Check gog access without sending mail to a model or saving messages
    Probe { account: String },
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
        Command::Skills(action) => return skills::run(action),
        // Before loading the config, so `show` can still print an invalid file.
        Command::Config(action) => return config::run(action),
        Command::Mail(MailAction::Probe { account }) => return mail::probe(&account),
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
    let mut db = Connection::open(dir.join("purchases.db"))?;
    ledger::init(&mut db)?;
    match cli.command {
        Command::Web { port } => web::run(&mut db, port)?,
        Command::Update(UpdateAction::Photos(options)) => photos::run(&db, options)?,
        Command::Db(DbAction::Stats) => print!("{}", ledger::stats::load(&db)?),
        Command::Account(action) => sync::accounts(&db, &dir, action)?,
        Command::Sync(args) => sync::run(&mut db, &cfg, &dir, args)?,
        Command::Schedule(_) | Command::Skills(_) | Command::Config(_) => unreachable!(),
        Command::Ask {
            question,
            search,
            limit,
        } => enrich::analyze(&db, &cfg, &question, &search, limit)?,
        Command::Enrich { limit, jobs } => enrich::run(&db, &cfg, limit, jobs)?,
        Command::Mail(action) => match action {
            MailAction::Search {
                account,
                filters,
                limit,
            } => mail::search(&db, &cfg, &account, &filters, limit)?,
            MailAction::Scan {
                account,
                filters,
                limit,
                output_file,
            } => mail::scan(
                &mut db,
                &cfg,
                &account,
                &filters,
                limit,
                output_file.as_deref(),
            )?,
            MailAction::Add { account } => sync::add_mail(&db, &dir, &account)?,
            MailAction::Remove { account } => sync::remove_mail(&db, &dir, &account)?,
            MailAction::Probe { .. } => unreachable!(),
        },
        Command::Import { file } => {
            let lines: Vec<ledger::Purchase> = serde_json::from_reader(fs::File::open(file)?)?;
            let cutoff = cfg.cutoff(false, jiff::ZonedDateTime::now().date())?;
            let removed = ledger::count_removed(&db, &lines)?;
            println!("{} lines imported", ledger::import(&mut db, lines, cutoff)?);
            if removed > 0 {
                println!("{removed} left out because you removed them before");
            }
        }
        Command::Remove { mut ids } => {
            ids.sort_unstable();
            ids.dedup();
            for purchase in ledger::remove(&mut db, &ids)? {
                println!("Removed {purchase}");
            }
        }
        Command::Dedup { dry_run } => dedup::run(&mut db, &cfg, dry_run)?,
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
