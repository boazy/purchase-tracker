//! Historical exchange rates from the European Central Bank reference series,
//! served by Frankfurter and cached in the ledger database.
//!
//! A purchase on a day without an ECB publication (weekend, TARGET holiday)
//! uses the previous business day's rate. Pairs the ECB does not publish fall
//! back to Frankfurter's multi-source v2 series. Resolved rates are cached only
//! once they can no longer change, so a purchase made today is re-resolved
//! until the day's reference rate exists.

use std::collections::BTreeMap;
use std::process::Command;

use eyre::{Result, WrapErr, bail, ensure, eyre};
use jiff::ToSpan;
use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::value::RawValue;

use crate::config::Currency;

#[cfg(test)]
mod tests;

const ENDPOINT: &str = "https://api.frankfurter.dev";
const FETCH_TIMEOUT_SECS: &str = "30";
/// Days requested ahead of a v2 range so its first day has a preceding rate.
const V2_LOOKBACK_DAYS: i32 = 7;

/// Outcome of a successful HTTP exchange with Frankfurter.
enum Reply {
    Body(String),
    /// HTTP 404 or 422: the series does not cover the pair or range.
    Unsupported,
}

/// Performs a GET for a Frankfurter URL; transport failures are errors.
type Fetch<'a> = &'a mut dyn FnMut(&str) -> Result<Reply>;

/// Converts dated amounts in `base` into `target` at each date's reference
/// rate (ECB, or Frankfurter's v2 series for pairs the ECB lacks) and returns
/// the exact, unrounded sum.
///
/// With `offline`, only cached rates are used and any missing date is an error.
pub fn convert(
    db: &Connection,
    base: Currency,
    target: Currency,
    amounts: &BTreeMap<Date, Decimal>,
    offline: bool,
) -> Result<Decimal> {
    // The local date bounds which purchases can be dated "today"; the API
    // clamps a range ending ahead of the ECB's own calendar.
    let today = jiff::ZonedDateTime::now().date();
    let mut online = |url: &str| get(url);
    let source: Option<Fetch> = if offline { None } else { Some(&mut online) };
    convert_with(db, base, target, amounts, today, source)
}

/// [`convert`] with an explicit current date and rate source; `None` means offline.
fn convert_with(
    db: &Connection,
    base: Currency,
    target: Currency,
    amounts: &BTreeMap<Date, Decimal>,
    today: Date,
    fetch: Option<Fetch>,
) -> Result<Decimal> {
    let mut amounts = amounts.iter().filter(|(_, amount)| !amount.is_zero());
    if base == target {
        return amounts.try_fold(Decimal::ZERO, |sum, (_, amount)| {
            sum.checked_add(*amount)
                .ok_or_else(|| eyre!("{target} total overflows"))
        });
    }
    let amounts: Vec<(Date, Decimal)> = amounts.map(|(day, amount)| (*day, *amount)).collect();
    if let Some((day, _)) = amounts.iter().find(|(day, _)| *day > today) {
        bail!("no {base}→{target} exchange rate exists yet for the future date {day}");
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS fx_rates(
          base TEXT NOT NULL, quote TEXT NOT NULL, day TEXT NOT NULL,
          observed TEXT NOT NULL, rate TEXT NOT NULL,
          PRIMARY KEY(base,quote,day)) WITHOUT ROWID;",
    )?;

    let mut rates = cached(db, base, target, amounts.iter().map(|(day, _)| *day))?;
    let missing: Vec<Date> = amounts
        .iter()
        .map(|(day, _)| *day)
        .filter(|day| !rates.contains_key(day))
        .collect();
    if !missing.is_empty() {
        let Some(fetch) = fetch else {
            bail!(
                "no cached {base}→{target} exchange rate for {} date(s): {}; rerun without --offline",
                missing.len(),
                list(&missing),
            );
        };
        for year in missing.chunk_by(|a, b| a.year() == b.year()) {
            let (start, end) = (year[0], year[year.len() - 1]);
            let (observations, exact_is_final) = series(fetch, base, target, start, end)
                .wrap_err_with(|| format!("fetching {base}→{target} rates for {start}..{end}"))?;
            store(
                db,
                base,
                target,
                start,
                end,
                today,
                exact_is_final,
                &observations,
            )?;
            for day in year {
                let (_, rate) = observations.range(..=*day).next_back().ok_or_else(|| {
                    eyre!("Frankfurter has no {base}→{target} rate on or before {day}")
                })?;
                rates.insert(*day, *rate);
            }
        }
    }

    amounts
        .iter()
        .try_fold(Decimal::ZERO, |sum, (day, amount)| {
            amount
                .checked_mul(rates[day])
                .and_then(|converted| sum.checked_add(converted))
                .ok_or_else(|| eyre!("{base}→{target} total overflows at {day}"))
        })
}

fn cached(
    db: &Connection,
    base: Currency,
    target: Currency,
    days: impl Iterator<Item = Date>,
) -> Result<BTreeMap<Date, Decimal>> {
    let mut query =
        db.prepare_cached("SELECT rate FROM fx_rates WHERE base=?1 AND quote=?2 AND day=?3")?;
    let mut rates = BTreeMap::new();
    for day in days {
        let rate: Option<String> = query
            .query_row(
                params![base.as_str(), target.as_str(), day.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(rate) = rate {
            let rate = rate
                .parse()
                .wrap_err_with(|| format!("cached {base}→{target} rate for {day} is corrupt"))?;
            rates.insert(day, rate);
        }
    }
    Ok(rates)
}

/// Observations covering `start..=end`, from the ECB series when it has the
/// pair and from the v2 multi-source series otherwise. The flag reports
/// whether a same-day observation is already final (true only for the ECB).
fn series(
    fetch: Fetch,
    base: Currency,
    target: Currency,
    start: Date,
    end: Date,
) -> Result<(BTreeMap<Date, Decimal>, bool)> {
    if let Reply::Body(body) = fetch(&v1_url(base, target, start, end))? {
        return Ok((parse_v1(&body, base, target)?, true));
    }
    match fetch(&v2_url(base, target, start, end)?)? {
        Reply::Body(body) => Ok((parse_v2(&body, base, target)?, false)),
        Reply::Unsupported => bail!("Frankfurter publishes no {base}→{target} rates"),
    }
}

fn v1_url(base: Currency, target: Currency, start: Date, end: Date) -> String {
    format!("{ENDPOINT}/v1/{start}..{end}?base={base}&symbols={target}")
}

fn v2_url(base: Currency, target: Currency, start: Date, end: Date) -> Result<String> {
    let from = start.checked_sub(V2_LOOKBACK_DAYS.days())?;
    Ok(format!(
        "{ENDPOINT}/v2/rates?from={from}&to={end}&base={base}&quotes={target}"
    ))
}

/// Caches each calendar day in `start..=end` whose resolved rate is final:
/// either the series is final for its own days and has that exact day, or the
/// day is old enough that a later publication for it can no longer appear.
#[allow(clippy::too_many_arguments)]
fn store(
    db: &Connection,
    base: Currency,
    target: Currency,
    start: Date,
    end: Date,
    today: Date,
    exact_is_final: bool,
    observations: &BTreeMap<Date, Decimal>,
) -> Result<()> {
    let settled = today.checked_sub(1.day())?;
    let tx = db.unchecked_transaction()?;
    {
        let mut insert = tx.prepare_cached(
            "INSERT OR REPLACE INTO fx_rates(base,quote,day,observed,rate) VALUES(?1,?2,?3,?4,?5)",
        )?;
        for day in start.series(1.day()).take_while(|day| *day <= end) {
            let Some((observed, rate)) = observations.range(..=day).next_back() else {
                continue;
            };
            if (exact_is_final && *observed == day) || day < settled {
                insert.execute(params![
                    base.as_str(),
                    target.as_str(),
                    day.to_string(),
                    observed.to_string(),
                    rate.to_string(),
                ])?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

#[derive(Deserialize)]
struct SeriesV1<'a> {
    #[serde(borrow)]
    base: &'a str,
    #[serde(borrow)]
    rates: BTreeMap<&'a str, BTreeMap<&'a str, &'a RawValue>>,
}

#[derive(Deserialize)]
struct RateV2<'a> {
    #[serde(borrow)]
    date: &'a str,
    #[serde(borrow)]
    base: &'a str,
    #[serde(borrow)]
    quote: &'a str,
    #[serde(borrow)]
    rate: &'a RawValue,
}

fn parse_v1(body: &str, base: Currency, target: Currency) -> Result<BTreeMap<Date, Decimal>> {
    let series: SeriesV1 = serde_json::from_str(body)?;
    ensure!(
        series.base == base.as_str(),
        "response is based on {:?}, expected {base}",
        series.base
    );
    series
        .rates
        .into_iter()
        .map(|(day, quotes)| {
            let raw = quotes
                .get(target.as_str())
                .ok_or_else(|| eyre!("no {target} rate on {day}"))?;
            observation(day, raw, target)
        })
        .collect()
}

fn parse_v2(body: &str, base: Currency, target: Currency) -> Result<BTreeMap<Date, Decimal>> {
    let rates: Vec<RateV2> = serde_json::from_str(body)?;
    rates
        .into_iter()
        .map(|entry| {
            ensure!(
                entry.base == base.as_str() && entry.quote == target.as_str(),
                "response has a {}→{} rate, expected {base}→{target}",
                entry.base,
                entry.quote
            );
            observation(entry.date, entry.rate, target)
        })
        .collect()
}

fn observation(day: &str, raw: &RawValue, target: Currency) -> Result<(Date, Decimal)> {
    let day: Date = day.parse().wrap_err_with(|| format!("bad date {day:?}"))?;
    let raw = raw.get();
    let rate = if raw.contains(['e', 'E']) {
        Decimal::from_scientific(raw)
    } else {
        raw.parse()
    }
    .wrap_err_with(|| format!("bad {target} rate {raw:?} on {day}"))?;
    ensure!(
        rate > Decimal::ZERO,
        "non-positive {target} rate {rate} on {day}"
    );
    Ok((day, rate))
}

/// GETs `url`. Network and transport failures and unexpected HTTP statuses are
/// errors; 404 and 422 report an unsupported pair or range.
fn get(url: &str) -> Result<Reply> {
    let output = Command::new("curl")
        .args([
            "-q",
            "-sS",
            "--proto",
            "=https",
            "--max-time",
            FETCH_TIMEOUT_SECS,
        ])
        .args(["--write-out", "\n%{http_code}"])
        .arg(url)
        .output()
        .wrap_err("running curl to fetch exchange rates")?;
    ensure!(
        output.status.success(),
        "requesting {url} failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let mut text =
        String::from_utf8(output.stdout).wrap_err("exchange rate response is not UTF-8")?;
    let split = text
        .rfind('\n')
        .ok_or_else(|| eyre!("curl reported no HTTP status for {url}"))?;
    let status = text.split_off(split + 1);
    text.truncate(split);
    match status.as_str() {
        "200" => Ok(Reply::Body(text)),
        "404" | "422" => Ok(Reply::Unsupported),
        _ => bail!("requesting {url} returned HTTP {status}: {}", text.trim()),
    }
}

fn list(days: &[Date]) -> String {
    const SHOWN: usize = 5;
    let mut text = days
        .iter()
        .take(SHOWN)
        .map(Date::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    if days.len() > SHOWN {
        text.push_str(&format!(", … {} more", days.len() - SHOWN));
    }
    text
}
