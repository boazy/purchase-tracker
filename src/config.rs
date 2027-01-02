//! User configuration: `$XDG_CONFIG_HOME/purchases/config.toml`.
//!
//! Every key is optional; a missing file yields the defaults.
//! `config.example.toml` documents each key.

use std::borrow::Cow;
use std::ffi::OsString;
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use eyre::{Result, WrapErr, bail, eyre};
use jiff::Span;
use jiff::civil::Date;
use regex::{Captures, Regex};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

const APP_DIR: &str = "purchases";
const CONFIG_FILE: &str = "config.toml";
const DEFAULT_MAIL_HISTORY_DAYS: u32 = 30;
const EXAMPLE: &str = include_str!("config.example.toml");
const DEFAULT_MAIL_FILTER: &str = "-category:promotions";
/// Subject words of purchase mail. Gmail matches Western words whole, so variants are listed.
const DEFAULT_MAIL_KEYWORDS: &[&str] = &[
    "order",
    "orders",
    "ordered",
    "preorder",
    "pre-order",
    "purchase",
    "purchases",
    "purchased",
    "you bought",
    "checkout",
    "receipt",
    "receipts",
    "e-receipt",
    "invoice",
    "invoices",
    "payment",
    "paid",
    "you paid",
    "billed",
    "subscription",
    "renewal",
    "renewed",
    "thank you for shopping",
    "thanks for shopping",
    "thank you for buying",
    "booking confirmation",
    "booking confirmed",
    "itinerary",
    "reservation confirmation",
    "reservation confirmed",
    "your ticket",
    "your tickets",
    "e-ticket",
    "注文",
    "ご注文",
    "オーダー",
    "受注",
    "購入",
    "ご購入",
    "購入明細",
    "お買い上げ",
    "お買上げ",
    "お買上",
    "お買い物",
    "買い物",
    "落札",
    "領収",
    "領収書",
    "領収証",
    "レシート",
    "明細",
    "納品書",
    "決済",
    "支払",
    "お支払",
    "支払い",
    "お支払い",
    "支払完了",
    "支払い完了",
    "請求書",
    "ご請求",
    "定期便",
    "定期購入",
    "自動更新",
    "予約確定",
    "予約完了",
    "申込完了",
    "お申し込み",
    "チケット",
    "Bestellung",
    "Bestellbestätigung",
    "Kaufbestätigung",
    "Rechnung",
    "Quittung",
    "commande",
    "achat",
    "facture",
    "reçu",
    "pedido",
    "compra",
    "factura",
    "recibo",
    "ordine",
    "acquisto",
    "fattura",
    "ricevuta",
];

#[derive(clap::Subcommand)]
pub enum ConfigAction {
    /// Create an example config file and print its location. Never overwrites an existing file
    Generate,
    /// Print the config file and its location, and check that it is valid
    Show,
}

pub fn run(action: ConfigAction) -> Result<()> {
    let path = config_path()?;
    match action {
        ConfigAction::Generate => {
            generate(&path)?;
            println!("Created {}", path.display());
        }
        ConfigAction::Show => match std::fs::read_to_string(&path) {
            // The location is a comment, so the output is still a valid config file.
            Ok(text) => {
                println!("# {}", path.display());
                print!("{text}");
                if !text.is_empty() && !text.ends_with('\n') {
                    println!();
                }
                Config::from_toml(&text)
                    .wrap_err_with(|| format!("invalid config {}", path.display()))?;
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                println!(
                    "# {} does not exist, so the defaults apply.",
                    path.display()
                );
                println!("# Create it with `purchases config generate`. It would contain:\n");
                print!("{EXAMPLE}");
            }
            Err(err) => {
                return Err(err).wrap_err_with(|| format!("reading {}", path.display()));
            }
        },
    }
    Ok(())
}

fn generate(path: &Path) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).wrap_err_with(|| format!("creating {}", dir.display()))?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    // redact.terms can hold names and addresses.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = match options.open(path) {
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => bail!(
            "{} already exists and was not changed; see it with `purchases config show`",
            path.display()
        ),
        result => result.wrap_err_with(|| format!("creating {}", path.display()))?,
    };
    file.write_all(EXAMPLE.as_bytes())
        .wrap_err_with(|| format!("writing {}", path.display()))
}

/// ISO 4217 currency code: exactly three ASCII letters, stored uppercase.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Currency([u8; 3]);

impl Currency {
    pub const JPY: Self = Self(*b"JPY");

    pub fn as_str(&self) -> &str {
        // Construction guarantees three ASCII uppercase letters.
        std::str::from_utf8(&self.0).expect("currency code is ASCII")
    }
}

impl Default for Currency {
    fn default() -> Self {
        Self::JPY
    }
}

impl FromStr for Currency {
    type Err = eyre::Report;

    fn from_str(s: &str) -> Result<Self> {
        let bytes = s.trim().as_bytes();
        let Ok(code) = <[u8; 3]>::try_from(bytes) else {
            bail!("currency code must be three letters, got {s:?}");
        };
        if !code.iter().all(u8::is_ascii_alphabetic) {
            bail!("currency code must be three ASCII letters, got {s:?}");
        }
        Ok(Self(code.map(|b| b.to_ascii_uppercase())))
    }
}

impl fmt::Display for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Currency({})", self.as_str())
    }
}

impl Serialize for Currency {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Currency {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// Agent harness used to run the extraction model.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum Harness {
    #[default]
    Omp,
    Pi,
    #[value(name = "opencode")]
    OpenCode,
}

impl Harness {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Omp => "omp",
            Self::Pi => "pi",
            Self::OpenCode => "opencode",
        }
    }
}

impl fmt::Display for Harness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How far back to look when importing history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lookback {
    All,
    Days(u32),
}

impl Lookback {
    fn cutoff(self, today: Date) -> Result<Option<Date>> {
        match self {
            Self::All => Ok(None),
            Self::Days(days) => {
                let span = Span::new()
                    .try_days(i64::from(days))
                    .wrap_err_with(|| format!("history of {days} days is out of range"))?;
                let date = today
                    .checked_sub(span)
                    .wrap_err_with(|| format!("{days} days before {today} is out of range"))?;
                Ok(Some(date))
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawLookback {
    Days(i64),
    Keyword(String),
}

impl RawLookback {
    fn into_lookback(self, key: &str) -> Result<Lookback> {
        match self {
            Self::Keyword(word) if word.trim().eq_ignore_ascii_case("all") => Ok(Lookback::All),
            Self::Keyword(word) => {
                bail!("{key} must be a number of days or \"all\", got {word:?}")
            }
            Self::Days(days) => u32::try_from(days)
                .map(Lookback::Days)
                .map_err(|_| eyre!("{key} must be a non-negative number of days, got {days}")),
        }
    }
}

/// A word or phrase to look for in email subjects.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct Keyword(String);

impl Keyword {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Keyword {
    type Err = eyre::Report;
    fn from_str(text: &str) -> Result<Self> {
        let text = text.trim();
        // It is quoted in the Gmail query, which has no escape for quotes.
        if text.is_empty() || text.contains(|c: char| c == '"' || c.is_control()) {
            bail!("a mail keyword must be a word or phrase without double quotes, got {text:?}");
        }
        Ok(Self(text.to_owned()))
    }
}

impl TryFrom<String> for Keyword {
    type Error = eyre::Report;
    fn try_from(text: String) -> Result<Self> {
        text.parse()
    }
}

/// Domain of an email sender, such as `mail.example.com`, stored lowercase.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct SenderDomain(String);

impl SenderDomain {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for SenderDomain {
    type Err = eyre::Report;
    fn from_str(text: &str) -> Result<Self> {
        let domain = text.trim();
        // It goes into the Gmail query as is, so nothing with a meaning there may pass.
        let valid = domain.contains('.')
            && domain.split('.').all(|label| {
                !label.is_empty()
                    && !label.starts_with('-')
                    && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            });
        if !valid {
            bail!("a sender domain must look like \"example.com\", got {text:?}");
        }
        Ok(Self(domain.to_ascii_lowercase()))
    }
}

impl TryFrom<String> for SenderDomain {
    type Error = eyre::Report;
    fn try_from(text: String) -> Result<Self> {
        text.parse()
    }
}

/// Built-in redaction categories.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Redaction {
    Email,
    Phone,
    Url,
    Address,
    Card,
}

impl Redaction {
    const ALL: [Self; 5] = [
        Self::Email,
        Self::Phone,
        Self::Url,
        Self::Address,
        Self::Card,
    ];
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    reporting_currency: Option<Currency>,
    harness: Option<Harness>,
    model: Option<String>,
    store_history: Option<RawLookback>,
    #[serde(default)]
    enrich: RawEnrichConfig,
    #[serde(default)]
    redact: RawRedactConfig,
    #[serde(default)]
    mail: RawMailConfig,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawEnrichConfig {
    name_model: Option<String>,
    category_model: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawRedactConfig {
    builtin: Option<Vec<Redaction>>,
    #[serde(default)]
    patterns: Vec<String>,
    #[serde(default)]
    terms: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawMailConfig {
    history: Option<RawLookback>,
    keywords: Option<Vec<Keyword>>,
    filter: Option<String>,
    #[serde(default)]
    exclude_domains: Vec<SenderDomain>,
    #[serde(default)]
    exclude_keywords: Vec<Keyword>,
    skip_synced_stores: Option<bool>,
    judge_model: Option<String>,
}

#[derive(Clone, Debug)]
enum Replacement {
    Token(&'static str),
    /// Replace only digit runs that pass the Luhn check.
    Card,
}

#[derive(Clone, Debug)]
struct Rule {
    regex: Regex,
    replacement: Replacement,
}

const REDACTED: &str = "[redacted]";

#[derive(Clone, Debug)]
pub struct Config {
    pub reporting_currency: Currency,
    pub harness: Harness,
    pub model: Option<String>,
    pub store_history: Lookback,
    pub enrich: EnrichConfig,
    pub mail: MailConfig,
    rules: Vec<Rule>,
}

/// The `[enrich]` table.
#[derive(Clone, Debug, PartialEq)]
pub struct EnrichConfig {
    /// OMP model that names products.
    pub name_model: String,
    /// OMP judge that picks categories.
    pub category_model: String,
}

impl EnrichConfig {
    fn from_raw(raw: RawEnrichConfig, harness: Harness, model: Option<&str>) -> Result<Self> {
        let name_model = non_blank(raw.name_model);
        let category_model = non_blank(raw.category_model);
        if harness != Harness::Omp && (name_model.is_some() || category_model.is_some()) {
            bail!(
                "enrich.name_model and enrich.category_model work only with harness \"omp\"; {harness} uses model for everything"
            );
        }
        Ok(Self {
            name_model: name_model.unwrap_or_else(|| model.unwrap_or("@default").to_owned()),
            category_model: category_model.unwrap_or_else(|| "@judge".to_owned()),
        })
    }
}

/// The `[mail]` table: which Gmail messages a scan reads.
#[derive(Clone, Debug, PartialEq)]
pub struct MailConfig {
    pub history: Lookback,
    pub keywords: Vec<Keyword>,
    /// Extra Gmail search conditions; may be empty.
    pub filter: String,
    /// Senders to leave out, in addition to `filter`.
    pub exclude_domains: Vec<SenderDomain>,
    /// Subject words to leave out, in addition to `filter`.
    pub exclude_keywords: Vec<Keyword>,
    /// Leave out order emails from stores that `sync` reads directly.
    pub skip_synced_stores: bool,
    /// OMP judge that picks the messages worth reading; `None` reads them all.
    pub judge_model: Option<String>,
}

impl MailConfig {
    fn from_raw(raw: RawMailConfig, harness: Harness) -> Result<Self> {
        let judge_model = match raw.judge_model {
            None => (harness == Harness::Omp).then(|| "@judge".to_owned()),
            judge => non_blank(judge),
        };
        if harness != Harness::Omp && judge_model.is_some() {
            bail!("mail.judge_model works only with harness \"omp\"");
        }
        let history = match raw.history {
            Some(raw) => raw.into_lookback("mail.history")?,
            None => Lookback::Days(DEFAULT_MAIL_HISTORY_DAYS),
        };
        let keywords = match raw.keywords {
            Some(words) => words,
            None => DEFAULT_MAIL_KEYWORDS
                .iter()
                .map(|word| word.parse())
                .collect::<Result<_>>()?,
        };
        if keywords.is_empty() && raw.filter.as_deref().unwrap_or("").trim().is_empty() {
            bail!(
                "mail.keywords is empty, so set mail.filter too; otherwise nearly all of your mail would be sent to the model"
            );
        }
        Ok(Self {
            history,
            keywords,
            filter: raw
                .filter
                .as_deref()
                .unwrap_or(DEFAULT_MAIL_FILTER)
                .trim()
                .to_owned(),
            exclude_domains: raw.exclude_domains,
            exclude_keywords: raw.exclude_keywords,
            skip_synced_stores: raw.skip_synced_stores.unwrap_or(true),
            judge_model,
        })
    }
}

fn non_blank(model: Option<String>) -> Option<String> {
    model.map(|m| m.trim().to_owned()).filter(|m| !m.is_empty())
}

impl Default for Config {
    fn default() -> Self {
        Self::from_raw(RawConfig::default()).expect("built-in redaction patterns compile")
    }
}

impl Config {
    /// Loads `$XDG_CONFIG_HOME/purchases/config.toml` (default `~/.config`).
    pub fn load() -> Result<Self> {
        Self::load_from(&config_path()?)
    }

    /// Loads a config file; a missing file yields the defaults.
    pub fn load_from(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::from_toml(&text)
                .wrap_err_with(|| format!("invalid config {}", path.display())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err).wrap_err_with(|| format!("reading {}", path.display())),
        }
    }

    pub fn from_toml(text: &str) -> Result<Self> {
        Self::from_raw(toml::from_str(text)?)
    }

    fn from_raw(raw: RawConfig) -> Result<Self> {
        let harness = raw.harness.unwrap_or_default();
        let model = non_blank(raw.model);
        let store_history = match raw.store_history {
            Some(raw) => raw.into_lookback("store_history")?,
            None => Lookback::All,
        };
        let builtin = raw.redact.builtin.as_deref().unwrap_or(&Redaction::ALL);
        let rules = build_rules(builtin, &raw.redact.patterns, &raw.redact.terms)?;
        Ok(Self {
            reporting_currency: raw.reporting_currency.unwrap_or_default(),
            harness,
            enrich: EnrichConfig::from_raw(raw.enrich, harness, model.as_deref())?,
            model,
            store_history,
            mail: MailConfig::from_raw(raw.mail, harness)?,
            rules,
        })
    }

    /// Earliest date to import (inclusive), or `None` for all history.
    pub fn cutoff(&self, mail: bool, today: Date) -> Result<Option<Date>> {
        let lookback = if mail {
            self.mail.history
        } else {
            self.store_history
        };
        lookback.cutoff(today)
    }

    /// Removes personal data per the configured redaction rules.
    pub fn redact(&self, input: &str) -> String {
        let mut text = Cow::Borrowed(input);
        for rule in &self.rules {
            let replaced = match &rule.replacement {
                Replacement::Token(token) => rule.regex.replace_all(&text, *token),
                Replacement::Card => rule.regex.replace_all(&text, |caps: &Captures<'_>| {
                    let candidate = &caps[0];
                    if luhn_valid(candidate) {
                        "[card]".to_owned()
                    } else {
                        candidate.to_owned()
                    }
                }),
            };
            let owned = match replaced {
                Cow::Owned(owned) => Some(owned),
                Cow::Borrowed(_) => None,
            };
            if let Some(owned) = owned {
                text = Cow::Owned(owned);
            }
        }
        text.into_owned()
    }
}

fn config_path() -> Result<PathBuf> {
    Ok(config_home()?.join(APP_DIR).join(CONFIG_FILE))
}

/// `$XDG_CONFIG_HOME` (default `~/.config`).
pub fn config_home() -> Result<PathBuf> {
    xdg_dir(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
        ".config",
    )
}

/// `$XDG_DATA_HOME/purchases` (default `~/.local/share/purchases`).
pub fn data_dir() -> Result<PathBuf> {
    let base = xdg_dir(
        std::env::var_os("XDG_DATA_HOME"),
        std::env::var_os("HOME"),
        ".local/share",
    )?;
    Ok(base.join(APP_DIR))
}

/// Resolves an XDG base directory; relative values are ignored per the spec.
fn xdg_dir(xdg: Option<OsString>, home: Option<OsString>, fallback: &str) -> Result<PathBuf> {
    if let Some(dir) = xdg.map(PathBuf::from).filter(|p| p.is_absolute()) {
        return Ok(dir);
    }
    let home = home
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| eyre!("cannot locate home directory: HOME is unset or relative"))?;
    Ok(home.join(fallback))
}

/// ASCII word boundary: CJK text adjacent to digits still counts as a boundary.
const B: &str = r"(?-u:\b)";
/// Hyphen-like separators seen in Japanese and Western text.
const DASH: &str = r"[-‐‑–—−－ー]";

const PREFECTURES: &str = "北海道|青森県|岩手県|宮城県|秋田県|山形県|福島県|茨城県|栃木県|群馬県|埼玉県|千葉県|東京都|神奈川県|新潟県|富山県|石川県|福井県|山梨県|長野県|岐阜県|静岡県|愛知県|三重県|滋賀県|京都府|大阪府|兵庫県|奈良県|和歌山県|鳥取県|島根県|岡山県|広島県|山口県|徳島県|香川県|愛媛県|高知県|福岡県|佐賀県|長崎県|熊本県|大分県|宮崎県|鹿児島県|沖縄県";

fn builtin_patterns(category: Redaction) -> (Vec<String>, Replacement) {
    match category {
        Redaction::Url => (
            vec![
                r"(?i)(?:https?://|www\.)[A-Za-z0-9\-._~:/?#\[\]@!$&()*+,;=%]*[A-Za-z0-9\-_~/#=&%+]"
                    .to_owned(),
            ],
            Replacement::Token("[url]"),
        ),
        Redaction::Email => (
            vec![
                r"[A-Za-z0-9._%+\-]+@[A-Za-z0-9\-]+(?:\.[A-Za-z0-9\-]+)*\.[A-Za-z]{2,}".to_owned(),
            ],
            Replacement::Token("[email]"),
        ),
        Redaction::Card => (
            vec![format!(
                r"{B}\d{{4}}(?:[ \-]?\d{{4}}){{2}}[ \-]?\d{{1,7}}{B}"
            )],
            Replacement::Card,
        ),
        Redaction::Phone => (
            vec![
                // International: +81 3-1234-5678, +1 (555) 123-4567.
                format!(
                    r"\+\d{{1,3}}[\s.\-]?(?:\(\d{{1,4}}\)[\s.\-]?)?\d{{1,4}}(?:[\s.\-]?\d{{2,4}}){{1,4}}{B}"
                ),
                // Japanese domestic: 03-1234-5678, 0120-123-456, 03(1234)5678.
                format!(r"{B}0\d{{1,4}}{DASH}\d{{1,4}}{DASH}\d{{3,4}}{B}"),
                format!(r"{B}0\d{{1,4}}\(\d{{1,4}}\)\d{{3,4}}{B}"),
                // Japanese undelimited: 09012345678, 0312345678.
                format!(r"{B}0[1-9]\d{{8,9}}{B}"),
                // North American: (555) 123-4567, 555-123-4567.
                format!(r"(?:\(\d{{3}}\)\s?|{B}\d{{3}}[\-.\s])\d{{3}}[\-.]\d{{4}}{B}"),
            ],
            Replacement::Token("[phone]"),
        ),
        Redaction::Address => (
            vec![
                // Labelled postal codes: 〒150-0001, 郵便番号: 1500001, ZIP: 94105-1234.
                format!(
                    r"(?:〒|郵便番号[:：]?|(?i:zip(?:\s*code)?|postal\s*code|postcode)[:：]?)\s*(?:\d{{3}}{DASH}?\d{{4}}|\d{{5}}(?:-\d{{4}})?){B}"
                ),
                // Japanese address starting at a prefecture, up to whitespace or punctuation.
                format!(r"(?:{PREFECTURES})[^\s、，,。]*"),
                // Japanese address without a prefecture: 渋谷区神南1-2-3.
                format!(
                    r"[\p{{Han}}\p{{Katakana}}ー]{{1,8}}[市区町村郡][\p{{Han}}\p{{Hiragana}}\p{{Katakana}}ー]*[0-9０-９]+(?:丁目|{DASH})[0-9０-９]+(?:(?:番地?|号|{DASH})[0-9０-９]+)*号?"
                ),
                // Western street address: 123 Main Street, 4 W. Elm Ave.
                format!(
                    r"{B}\d{{1,6}}(?:\s+[A-Z][A-Za-z]*\.?){{1,4}}\s+(?:Street|St|Avenue|Ave|Road|Rd|Boulevard|Blvd|Lane|Ln|Drive|Dr|Court|Ct|Way|Place|Pl|Terrace|Highway|Hwy){B}\.?"
                ),
            ],
            Replacement::Token("[address]"),
        ),
    }
}

fn build_rules(
    categories: &[Redaction],
    patterns: &[String],
    terms: &[String],
) -> Result<Vec<Rule>> {
    let mut rules = Vec::new();
    // User rules first, so they see the original text.
    for pattern in patterns {
        let regex = Regex::new(pattern)
            .wrap_err_with(|| format!("invalid redact.patterns entry {pattern:?}"))?;
        rules.push(Rule {
            regex,
            replacement: Replacement::Token(REDACTED),
        });
    }
    for term in terms.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
        let regex = Regex::new(&format!("(?i){}", regex::escape(term)))?;
        rules.push(Rule {
            regex,
            replacement: Replacement::Token(REDACTED),
        });
    }
    // URLs before emails so `user@host` inside a URL is one redaction.
    // Cards before phones so card numbers are never partially matched as phones.
    for category in [
        Redaction::Url,
        Redaction::Email,
        Redaction::Card,
        Redaction::Phone,
        Redaction::Address,
    ] {
        if !categories.contains(&category) {
            continue;
        }
        let (patterns, replacement) = builtin_patterns(category);
        for pattern in patterns {
            rules.push(Rule {
                regex: Regex::new(&pattern)?,
                replacement: replacement.clone(),
            });
        }
    }
    Ok(rules)
}

fn luhn_valid(candidate: &str) -> bool {
    let digits: Vec<u32> = candidate.chars().filter_map(|c| c.to_digit(10)).collect();
    if !(13..=19).contains(&digits.len()) {
        return false;
    }
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(i, &d)| {
            if i % 2 == 1 {
                let doubled = d * 2;
                if doubled > 9 { doubled - 9 } else { doubled }
            } else {
                d
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn today() -> Date {
        date(2026, 12, 30)
    }

    #[test]
    fn currency_normalizes_and_validates() {
        assert_eq!("jpy".parse::<Currency>().unwrap(), Currency::JPY);
        assert_eq!(" usd ".parse::<Currency>().unwrap().to_string(), "USD");
        for bad in ["", "JP", "JPYY", "JP1", "ＪＰＹ", "¥¥¥"] {
            assert!(
                bad.parse::<Currency>().is_err(),
                "{bad:?} should be rejected"
            );
        }
    }

    #[test]
    fn example_covers_every_setting_with_its_default() {
        // Settings are "#key" and may continue on "#  value" and "#]"; prose is "# text".
        // Table headers are not commented out.
        let text: String = EXAMPLE
            .lines()
            .filter_map(|line| {
                if line.starts_with('[') {
                    return Some(line);
                }
                line.strip_prefix('#').filter(|line| {
                    line.starts_with(|c: char| c.is_ascii_lowercase() || c == ']')
                        || line.starts_with("  ")
                })
            })
            .map(|line| format!("{line}\n"))
            .collect();
        // Naming every field makes a new setting fail to compile until it is added here.
        let RawConfig {
            reporting_currency: Some(_),
            harness: Some(_),
            model: Some(_),
            store_history: Some(_),
            enrich:
                RawEnrichConfig {
                    name_model: Some(_),
                    category_model: Some(_),
                },
            redact:
                RawRedactConfig {
                    builtin: Some(builtin),
                    patterns: _,
                    terms: _,
                },
            mail:
                RawMailConfig {
                    history: Some(_),
                    keywords: Some(_),
                    filter: Some(_),
                    exclude_domains: _,
                    exclude_keywords: _,
                    skip_synced_stores: Some(_),
                    judge_model: Some(_),
                },
        } = toml::from_str(&text).unwrap()
        else {
            panic!("a setting is missing from the example:\n{text}");
        };
        assert_eq!(builtin, Redaction::ALL);
        assert!(text.contains("patterns = []\nterms = []\n"));
        assert!(text.contains("exclude_domains = []\nexclude_keywords = []\n"));
        let (example, default) = (Config::from_toml(&text).unwrap(), Config::default());
        assert_eq!(example.reporting_currency, default.reporting_currency);
        assert_eq!(example.harness, default.harness);
        assert_eq!(example.store_history, default.store_history);
        assert_eq!(example.enrich, default.enrich);
        assert_eq!(example.mail, default.mail);
    }

    #[test]
    fn enrich_models_are_refused_where_they_would_be_ignored() {
        let names = |text| Config::from_toml(text).unwrap().enrich.name_model;
        assert_eq!(names("model = 'm'"), "m");
        assert_eq!(names("model = 'm'\nenrich.name_model = 'n'"), "n");
        for harness in ["pi", "opencode"] {
            for setting in [
                "enrich.name_model",
                "enrich.category_model",
                "mail.judge_model",
            ] {
                let text = format!("harness = '{harness}'\n{setting} = 'x'");
                assert!(Config::from_toml(&text).is_err());
            }
        }
        let judge = |text| Config::from_toml(text).unwrap().mail.judge_model;
        assert_eq!(judge("").as_deref(), Some("@judge"));
        assert_eq!(judge("mail.judge_model = ''"), None);
        assert_eq!(judge("harness = 'pi'"), None);
    }

    #[test]
    fn mail_keywords_cannot_break_the_query_or_match_everything() {
        let mail = |text: &str| Config::from_toml(&format!("[mail]\n{text}")).map(|c| c.mail);
        for bad in [
            r#"keywords = ['a" OR "b']"#,
            r#"keywords = [" "]"#,
            "keywords = []",
            "keywords = []\nfilter = ' '",
            "keywords = []\nexclude_domains = ['shop.com']",
            r#"exclude_keywords = ['a" OR "b']"#,
            "exclude_keywords = ['']",
            "exclude_domains = ['']",
            "exclude_domains = ['com']",
            "exclude_domains = ['a.com OR b.com']",
            "exclude_domains = ['me@shop.com']",
            "exclude_domains = ['-shop.com']",
            "exclude_domains = ['shop.com.']",
        ] {
            assert!(mail(bad).is_err(), "{bad}");
        }
        let filter = |text| mail(text).unwrap().filter;
        assert_eq!(filter("keywords = []\nfilter = 'from:shop'"), "from:shop");
        assert_eq!(filter("filter = ''"), "");
    }

    #[test]
    fn empty_config_uses_defaults() {
        let config = Config::from_toml("").unwrap();
        assert_eq!(config.reporting_currency, Currency::JPY);
        assert_eq!(config.harness, Harness::Omp);
        assert_eq!(config.model, None);
        assert_eq!(config.cutoff(false, today()).unwrap(), None);
        assert_eq!(
            config.cutoff(true, today()).unwrap(),
            Some(date(2026, 11, 30))
        );
    }

    #[test]
    fn full_config_parses() {
        let config = Config::from_toml(
            r#"
            reporting_currency = "eur"
            harness = "opencode"
            model = "openai/gpt-5"
            store_history = 365
            [mail]
            history = "ALL"
            "#,
        )
        .unwrap();
        assert_eq!(config.reporting_currency.to_string(), "EUR");
        assert_eq!(config.harness, Harness::OpenCode);
        assert_eq!(config.model.as_deref(), Some("openai/gpt-5"));
        assert_eq!(
            config.cutoff(false, today()).unwrap(),
            Some(date(2025, 12, 30))
        );
        assert_eq!(config.cutoff(true, today()).unwrap(), None);
    }

    #[test]
    fn blank_model_means_harness_default() {
        let config = Config::from_toml(r#"model = "  ""#).unwrap();
        assert_eq!(config.model, None);
    }

    #[test]
    fn zero_days_cuts_off_at_today() {
        let config = Config::from_toml("mail.history = 0").unwrap();
        assert_eq!(config.cutoff(true, today()).unwrap(), Some(today()));
    }

    #[test]
    fn cutoff_crosses_leap_day() {
        let config = Config::from_toml("store_history = 1").unwrap();
        assert_eq!(
            config.cutoff(false, date(2028, 3, 1)).unwrap(),
            Some(date(2028, 2, 29))
        );
    }

    #[test]
    fn out_of_range_history_errors_at_cutoff() {
        let config = Config::from_toml("store_history = 4000000000").unwrap();
        assert!(config.cutoff(false, today()).is_err());
        let config = Config::from_toml("store_history = 7000000").unwrap();
        assert!(config.cutoff(false, today()).is_err());
    }

    #[test]
    fn invalid_values_are_rejected() {
        for text in [
            "store_history = -1",
            r#"mail.history = "forever""#,
            "mail.history = 1.5",
            "mail.unknown_key = 1",
            r#"harness = "claude""#,
            r#"reporting_currency = "YEN!""#,
            r#"redact.builtin = ["names"]"#,
            r#"redact.patterns = ["(unclosed"]"#,
            // Settings of 0.2 must not be ignored silently.
            "redact = []",
            r#"redact = ["email"]"#,
            r#"redact_terms = ["Jane Doe"]"#,
            "unknown_key = 1",
            "store_history = 5000000000",
        ] {
            assert!(
                Config::from_toml(text).is_err(),
                "{text:?} should be rejected"
            );
        }
    }

    #[test]
    fn missing_file_yields_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(&dir.path().join("absent.toml")).unwrap();
        assert_eq!(config.reporting_currency, Currency::JPY);
    }

    #[test]
    fn load_from_reports_path_on_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "harness = 3").unwrap();
        let err = Config::load_from(&path).unwrap_err();
        assert!(format!("{err}").contains("config.toml"));
    }

    #[test]
    fn xdg_resolution() {
        let abs = |s: &str| Some(OsString::from(s));
        assert_eq!(
            xdg_dir(abs("/xdg"), abs("/home/u"), ".config").unwrap(),
            PathBuf::from("/xdg")
        );
        assert_eq!(
            xdg_dir(abs("relative"), abs("/home/u"), ".config").unwrap(),
            PathBuf::from("/home/u/.config")
        );
        assert_eq!(
            xdg_dir(None, abs("/home/u"), ".local/share").unwrap(),
            PathBuf::from("/home/u/.local/share")
        );
        assert!(xdg_dir(None, None, ".config").is_err());
        assert!(xdg_dir(abs(""), abs("rel"), ".config").is_err());
    }

    #[test]
    fn redacts_emails_and_urls() {
        let config = Config::default();
        assert_eq!(
            config.redact("Contact jane.doe+shop@mail.example.co.jp now."),
            "Contact [email] now."
        );
        assert_eq!(
            config.redact("注文はtaro@example.com宛に送信"),
            "注文は[email]宛に送信"
        );
        assert_eq!(
            config
                .redact("Track (https://track.example.com/p?id=1&u=a@b.com). Or www.example.com."),
            "Track ([url]). Or [url]."
        );
        assert_eq!(
            config.redact("詳細はhttps://example.jp/order/123をご覧ください"),
            "詳細は[url]をご覧ください"
        );
    }

    #[test]
    fn redacts_phone_numbers() {
        let config = Config::default();
        for (input, expected) in [
            ("電話03-1234-5678まで", "電話[phone]まで"),
            ("TEL: 0120-123-456", "TEL: [phone]"),
            ("携帯 090ー1234ー5678", "携帯 [phone]"),
            ("09012345678", "[phone]"),
            ("03(1234)5678", "[phone]"),
            ("Call +81 3-1234-5678.", "Call [phone]."),
            ("Call +1 (555) 123-4567", "Call [phone]"),
            ("Call (555) 123-4567", "Call [phone]"),
            ("Call 555-123-4567", "Call [phone]"),
        ] {
            assert_eq!(config.redact(input), expected, "input {input:?}");
        }
    }

    #[test]
    fn keeps_purchase_details() {
        let config = Config::default();
        for input in [
            "Order # 250-1234567-1234567",
            "注文番号: 1234567890123456789",
            "Total ¥12,345 (tax 10%) on 2026-12-30",
            "楽天市場で1000円分のポイント",
            "Qty 2 × $19.99, SKU B0ABCDEF12",
            "Card ending in 1234",
            "Order 4111 1111 1111 1112",
        ] {
            assert_eq!(config.redact(input), input);
        }
    }

    #[test]
    fn redacts_luhn_valid_cards() {
        let config = Config::default();
        assert_eq!(
            config.redact("Card 4111 1111 1111 1111 charged"),
            "Card [card] charged"
        );
        assert_eq!(config.redact("4111-1111-1111-1111"), "[card]");
        assert_eq!(config.redact("4111111111111111"), "[card]");
    }

    #[test]
    fn redacts_addresses() {
        let config = Config::default();
        for (input, expected) in [
            (
                "〒150-0001 東京都渋谷区神宮前1-2-3 ビル5F",
                "[address] [address] ビル5F",
            ),
            ("お届け先：渋谷区神南1丁目2番3号", "お届け先：[address]"),
            ("郵便番号: 1500001", "[address]"),
            (
                "Ship to 123 Main Street, Springfield",
                "Ship to [address], Springfield",
            ),
            ("4 W. Elm Ave. Apt 2", "[address] Apt 2"),
            ("ZIP: 94105-1234", "[address]"),
        ] {
            assert_eq!(config.redact(input), expected, "input {input:?}");
        }
    }

    #[test]
    fn categories_can_be_selected_or_disabled() {
        let text = "a@b.com 03-1234-5678 https://x.com";
        let none = Config::from_toml("redact.builtin = []").unwrap();
        assert_eq!(none.redact(text), text);
        let only_email = Config::from_toml(r#"redact.builtin = ["email"]"#).unwrap();
        assert_eq!(
            only_email.redact(text),
            "[email] 03-1234-5678 https://x.com"
        );
    }

    #[test]
    fn custom_patterns_and_terms() {
        let config = Config::from_toml(
            r#"
            [redact]
            builtin = []
            patterns = ['(?i)member\s*id:\s*\S+']
            terms = ["Jane Doe", "  ", "a.b"]
            "#,
        )
        .unwrap();
        assert_eq!(
            config.redact("Hi JANE DOE, Member ID: X-99 axb a.b"),
            "Hi [redacted], [redacted] axb [redacted]"
        );
    }

    #[test]
    fn redact_without_matches_returns_input() {
        let config = Config::default();
        assert_eq!(config.redact(""), "");
        assert_eq!(
            config.redact("ありがとうございました"),
            "ありがとうございました"
        );
    }
}
