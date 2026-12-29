use std::collections::BTreeMap;

use eyre::Result;
use jiff::civil::{Date, date};
use rusqlite::Connection;
use rust_decimal::Decimal;

use super::*;
use crate::config::Currency;

fn usd() -> Currency {
    "USD".parse().unwrap()
}

fn dec(s: &str) -> Decimal {
    s.parse().unwrap()
}

fn amounts(entries: &[(Date, &str)]) -> BTreeMap<Date, Decimal> {
    entries
        .iter()
        .map(|(day, amount)| (*day, dec(amount)))
        .collect()
}

fn aed() -> Currency {
    "AED".parse().unwrap()
}

fn v1(start: Date, end: Date) -> String {
    v1_url(usd(), Currency::JPY, start, end)
}

/// Serves canned Frankfurter responses keyed by URL (`None` answers HTTP
/// 404/422) and records the requested URLs.
struct Server {
    base: Currency,
    responses: BTreeMap<String, Option<String>>,
    calls: Vec<String>,
}

impl Server {
    fn new(responses: &[(String, Option<&str>)]) -> Self {
        Self {
            base: usd(),
            responses: responses
                .iter()
                .map(|(url, body)| (url.clone(), body.map(str::to_owned)))
                .collect(),
            calls: Vec::new(),
        }
    }

    fn v1(responses: &[((Date, Date), &str)]) -> Self {
        let responses: Vec<_> = responses
            .iter()
            .map(|((start, end), body)| (v1(*start, *end), Some(*body)))
            .collect();
        Self::new(&responses)
    }

    fn convert(
        &mut self,
        db: &Connection,
        amounts: &BTreeMap<Date, Decimal>,
        today: Date,
    ) -> Result<Decimal> {
        let mut fetch = |url: &str| -> Result<Reply> {
            self.calls.push(url.to_owned());
            match self.responses.get(url) {
                Some(Some(body)) => Ok(Reply::Body(body.clone())),
                Some(None) => Ok(Reply::Unsupported),
                None => Err(eyre::eyre!("unexpected request {url}")),
            }
        };
        convert_with(
            db,
            self.base,
            Currency::JPY,
            amounts,
            today,
            Some(&mut fetch),
        )
    }
}

fn offline(db: &Connection, amounts: &BTreeMap<Date, Decimal>, today: Date) -> Result<Decimal> {
    convert_with(db, usd(), Currency::JPY, amounts, today, None)
}

const MARCH_2024: &str = r#"{"amount":1.0,"base":"USD","start_date":"2024-03-01","end_date":"2024-03-04","rates":{"2024-03-01":{"JPY":150.58},"2024-03-04":{"JPY":150.49}}}"#;

#[test]
fn converts_exactly_using_previous_business_day_and_caches() {
    let db = Connection::open_in_memory().unwrap();
    let spent = amounts(&[
        (date(2024, 3, 1), "10"),
        (date(2024, 3, 2), "1.5"),
        (date(2024, 3, 4), "2"),
    ]);
    let mut server = Server::v1(&[((date(2024, 3, 1), date(2024, 3, 4)), MARCH_2024)]);
    let today = date(2026, 12, 30);

    let total = server.convert(&db, &spent, today).unwrap();
    assert_eq!(total, dec("2032.65"));
    assert_eq!(
        server.calls,
        ["https://api.frankfurter.dev/v1/2024-03-01..2024-03-04?base=USD&symbols=JPY"]
    );

    // Sunday between fetched observations is cached too, at Friday's rate.
    let sunday = amounts(&[(date(2024, 3, 3), "0.01")]);
    assert_eq!(offline(&db, &sunday, today).unwrap(), dec("1.5058"));
    assert_eq!(offline(&db, &spent, today).unwrap(), total);
    assert_eq!(
        convert(&db, usd(), Currency::JPY, &spent, true).unwrap(),
        total
    );
}

#[test]
fn batches_requests_by_year() {
    let db = Connection::open_in_memory().unwrap();
    let spent = amounts(&[
        (date(2023, 12, 29), "1"),
        (date(2023, 12, 31), "1"),
        (date(2024, 1, 1), "1"),
    ]);
    let mut server = Server::v1(&[
        (
            (date(2023, 12, 29), date(2023, 12, 31)),
            r#"{"base":"USD","rates":{"2023-12-29":{"JPY":141.48}}}"#,
        ),
        (
            (date(2024, 1, 1), date(2024, 1, 1)),
            r#"{"base":"USD","rates":{"2023-12-29":{"JPY":141.48}}}"#,
        ),
    ]);
    let total = server.convert(&db, &spent, date(2026, 12, 30)).unwrap();
    assert_eq!(total, dec("424.44"));
    assert_eq!(
        server.calls,
        [
            v1(date(2023, 12, 29), date(2023, 12, 31)),
            v1(date(2024, 1, 1), date(2024, 1, 1)),
        ]
    );
}

#[test]
fn recent_unpublished_days_are_not_cached() {
    let db = Connection::open_in_memory().unwrap();
    let today = date(2024, 3, 6);
    let body =
        r#"{"base":"USD","rates":{"2024-03-04":{"JPY":150.49},"2024-03-05":{"JPY":150.25}}}"#;
    let spent = amounts(&[(date(2024, 3, 5), "1"), (today, "1")]);
    let mut server = Server::v1(&[((date(2024, 3, 5), today), body)]);

    // Today's rate is not yet published: the latest rate is used but not kept.
    assert_eq!(server.convert(&db, &spent, today).unwrap(), dec("300.50"));
    assert_eq!(
        offline(&db, &amounts(&[(date(2024, 3, 5), "1")]), today).unwrap(),
        dec("150.25")
    );
    let err = offline(&db, &amounts(&[(today, "1")]), today).unwrap_err();
    assert!(err.to_string().contains("2024-03-06"), "{err}");

    // Once published, the day's own rate replaces the provisional one.
    let mut server = Server::v1(&[(
        (today, today),
        r#"{"base":"USD","rates":{"2024-03-06":{"JPY":149.6}}}"#,
    )]);
    assert_eq!(
        server
            .convert(&db, &amounts(&[(today, "1")]), today)
            .unwrap(),
        dec("149.6")
    );
    assert_eq!(
        offline(&db, &amounts(&[(today, "1")]), today).unwrap(),
        dec("149.6")
    );
}

#[test]
fn offline_without_cache_fails_without_fetching() {
    let db = Connection::open_in_memory().unwrap();
    let err = offline(
        &db,
        &amounts(&[(date(2024, 3, 1), "1")]),
        date(2026, 12, 30),
    )
    .unwrap_err();
    assert!(err.to_string().contains("2024-03-01"), "{err}");
}

#[test]
fn rejects_future_dates_and_dates_before_first_publication() {
    let db = Connection::open_in_memory().unwrap();
    let today = date(2024, 3, 6);
    let mut server = Server::new(&[]);
    assert!(
        server
            .convert(&db, &amounts(&[(date(2024, 3, 7), "1")]), today)
            .is_err()
    );
    assert!(server.calls.is_empty());

    let mut server = Server::v1(&[(
        (date(1998, 12, 31), date(1998, 12, 31)),
        r#"{"base":"USD","rates":{"1999-01-04":{"JPY":113.44}}}"#,
    )]);
    assert!(
        server
            .convert(&db, &amounts(&[(date(1998, 12, 31), "1")]), today)
            .is_err()
    );
}

#[test]
fn rejects_mismatched_or_malformed_responses() {
    let today = date(2026, 12, 30);
    let day = date(2024, 3, 1);
    for body in [
        r#"{"base":"EUR","rates":{"2024-03-01":{"JPY":163.22}}}"#,
        r#"{"base":"USD","rates":{"2024-03-01":{"EUR":0.92}}}"#,
        r#"{"base":"USD","rates":{"2024-03-01":{"JPY":"150.58"}}}"#,
        r#"{"base":"USD","rates":{"2024-03-01":{"JPY":0}}}"#,
    ] {
        let db = Connection::open_in_memory().unwrap();
        let mut server = Server::v1(&[((day, day), body)]);
        assert!(
            server.convert(&db, &amounts(&[(day, "1")]), today).is_err(),
            "{body}"
        );
    }
}

#[test]
fn unsupported_ecb_pairs_fall_back_to_v2_with_lookback() {
    let db = Connection::open_in_memory().unwrap();
    let today = date(2024, 3, 4);
    let v1 = "https://api.frankfurter.dev/v1/2024-03-02..2024-03-04?base=AED&symbols=JPY";
    let v2 =
        "https://api.frankfurter.dev/v2/rates?from=2024-02-24&to=2024-03-04&base=AED&quotes=JPY";
    let body = r#"[{"date":"2024-03-01","base":"AED","quote":"JPY","rate":40.923},{"date":"2024-03-04","base":"AED","quote":"JPY","rate":40.952}]"#;
    let mut server = Server::new(&[(v1.to_owned(), None), (v2.to_owned(), Some(body))]);
    server.base = aed();
    let spent = amounts(&[(date(2024, 3, 2), "2"), (today, "1")]);

    assert_eq!(server.convert(&db, &spent, today).unwrap(), dec("122.798"));
    assert_eq!(server.calls, [v1, v2]);

    // Saturday is settled; today's multi-source rate may still move, so it is not cached.
    let cached = |day| {
        convert_with(
            &db,
            aed(),
            Currency::JPY,
            &amounts(&[(day, "1")]),
            today,
            None,
        )
    };
    assert_eq!(cached(date(2024, 3, 2)).unwrap(), dec("40.923"));
    assert!(cached(today).is_err());
}

#[test]
fn pairs_unknown_to_both_series_and_http_failures_are_errors() {
    let db = Connection::open_in_memory().unwrap();
    let day = date(2024, 3, 1);
    let v2 =
        "https://api.frankfurter.dev/v2/rates?from=2024-02-23&to=2024-03-01&base=USD&quotes=JPY";
    let mut server = Server::new(&[(v1(day, day), None), (v2.to_owned(), None)]);
    assert!(
        server
            .convert(&db, &amounts(&[(day, "1")]), date(2026, 12, 30))
            .is_err()
    );

    // A transport failure on v1 is not mistaken for an unsupported pair.
    let mut server = Server::new(&[]);
    assert!(
        server
            .convert(&db, &amounts(&[(day, "1")]), date(2026, 12, 30))
            .is_err()
    );
    assert_eq!(server.calls, [v1(day, day)]);
}

#[test]
fn same_currency_sums_without_rates() {
    let db = Connection::open_in_memory().unwrap();
    let spent = amounts(&[(date(2030, 1, 1), "1.25"), (date(2024, 3, 1), "2")]);
    let total = convert_with(&db, usd(), usd(), &spent, date(2024, 3, 1), None).unwrap();
    assert_eq!(total, dec("3.25"));
}
