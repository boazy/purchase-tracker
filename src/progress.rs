//! Live progress on the terminal: one line per source, drawn on stderr.
//!
//! Nothing is drawn when stderr is not a terminal, such as in the scheduled job.

use console::{Alignment, Term, pad_str, style};
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
use jiff::civil::Date;
use serde::Deserialize;
use std::time::{Duration, Instant};

const STEPS: u64 = 1000;
/// Orders to read before estimating the remaining time.
const WARM_UP: usize = 3;

/// How far a store sync has come, as reported by the browser bridge.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Status {
    pub done: usize,
    /// Orders in `done` that an earlier, interrupted sync had already read.
    pub resumed: usize,
    pub found: usize,
    pub total: Option<usize>,
    pub oldest: Option<Date>,
    pub date: Option<Date>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fraction {
    Exact(f64),
    /// Judged by how far back the orders read so far reach.
    Estimated(f64),
}

impl Fraction {
    fn value(self) -> f64 {
        match self {
            Self::Exact(value) | Self::Estimated(value) => value,
        }
    }
}

impl Status {
    /// `None` while the store is still being searched for orders, or when the end is unknown.
    fn fraction(&self, since: Option<Date>, today: Date) -> Option<Fraction> {
        if let Some(total) = self.total {
            return Some(Fraction::Exact(if total == 0 {
                1.0
            } else {
                (self.done as f64 / total as f64).min(1.0)
            }));
        }
        if self.done == 0 {
            return None;
        }
        let (floor, date) = (since.max(self.oldest)?, self.date?);
        let days = |from: Date, to: Date| from.duration_until(to).as_secs_f64();
        let span = days(floor, today);
        (span > 0.0).then(|| Fraction::Estimated((days(date, today) / span).clamp(0.0, 0.99)))
    }
}

pub struct Display {
    bars: MultiProgress,
    width: usize,
    visible: bool,
}

impl Display {
    /// Lines up the names of all `sources` that will be shown.
    pub fn new<'a>(sources: impl Iterator<Item = &'a str>) -> Self {
        Self {
            bars: MultiProgress::new(),
            width: sources.map(console::measure_text_width).max().unwrap_or(0),
            visible: Term::stderr().is_term(),
        }
    }

    /// Whether the user already sees each source's result, so that it need not be printed again.
    pub fn shows_results(&self) -> bool {
        self.visible && Term::stdout().is_term()
    }

    pub fn add(&self, source: &str) -> Row {
        let bar = self.bars.add(ProgressBar::new(STEPS));
        bar.set_prefix(pad_str(source, self.width, Alignment::Left, None).into_owned());
        bar.set_style(template("  {prefix:.dim}  {wide_msg:.dim}"));
        bar.set_message("waiting");
        bar.tick();
        Row {
            bar,
            started: Instant::now(),
            baseline: None,
        }
    }
}

/// One source. Shows as waiting until it starts.
pub struct Row {
    bar: ProgressBar,
    started: Instant,
    /// Time, fraction and count when this run began reading, excluding resumed orders.
    baseline: Option<(Instant, f64, usize)>,
}

impl Row {
    pub fn start(&mut self, message: &'static str) {
        self.started = Instant::now();
        self.step(message);
        self.bar.enable_steady_tick(Duration::from_millis(100));
    }

    /// Shows work that has no measurable progress.
    pub fn step(&self, message: &'static str) {
        self.bar.set_style(template(
            "{spinner:.cyan} {prefix:.cyan.bold}  {wide_msg:.dim}",
        ));
        self.bar.set_message(message);
    }

    /// Shows the state of a store sync.
    pub fn store(&mut self, status: &Status, since: Option<Date>, today: Date) {
        let Some(fraction) = status.fraction(since, today) else {
            let count = if status.done > 0 {
                format!("{} read", orders(status.done))
            } else {
                format!("finding orders · {} so far", status.found)
            };
            self.bar.set_message(join([
                Some(count),
                resumed(status),
                status.date.map(back_to),
            ]));
            return;
        };
        let count = match status.total {
            Some(total) => format!("{} of {}", status.done, orders(total)),
            None => format!("{} read", orders(status.done)),
        };
        let left = self.remaining(fraction.value(), status.done, status.resumed);
        let place = (status.done > 0).then_some(status.date).flatten();
        self.measured(
            fraction,
            join([
                Some(count),
                left.map(|left| format!("{} left", approximate(left))),
                resumed(status),
                place.map(back_to),
            ]),
        );
    }

    /// Shows a mail scan, which stops after `limit` messages or when there are no more.
    pub fn mail(&mut self, read: usize, limit: usize) {
        let fraction = read as f64 / limit as f64;
        let left = self.remaining(fraction, read, 0);
        self.measured(
            Fraction::Estimated(fraction),
            join([
                Some(format!("{read} of up to {limit} new messages")),
                left.map(|left| format!("{} left at most", approximate(left))),
            ]),
        );
    }

    fn measured(&self, fraction: Fraction, message: String) {
        let width = if Term::stderr().size().1 < 80 { 10 } else { 24 };
        self.bar.set_style(
            template(&format!(
                "{{spinner:.cyan}} {{prefix:.cyan.bold}}  {{bar:{width}.cyan/dim}} {{wide_msg}}"
            ))
            .progress_chars("━╸─"),
        );
        self.bar
            .set_position((fraction.value() * STEPS as f64) as u64);
        let percent = (fraction.value() * 100.0) as u64;
        let percent = match fraction {
            Fraction::Exact(_) => format!("{percent:>3}%"),
            Fraction::Estimated(_) => format!("{:>4}", format!("~{percent}%")),
        };
        self.bar.set_message(format!(
            "{} {}",
            style(percent).for_stderr().bold(),
            style(message).for_stderr().dim()
        ));
    }

    fn remaining(&mut self, fraction: f64, done: usize, resumed: usize) -> Option<Duration> {
        let read = done - resumed;
        match self.baseline {
            // Resumed orders take no time, so they must not make the rest look faster.
            Some((began, from, skipped)) if skipped == resumed => {
                let gained = fraction - from;
                (read >= WARM_UP && gained > 0.0 && fraction < 1.0)
                    .then(|| began.elapsed().mul_f64((1.0 - fraction) / gained))
            }
            _ => {
                self.baseline = Some((Instant::now(), fraction, resumed));
                None
            }
        }
    }

    pub fn succeed(self, message: String) {
        let elapsed = approximate(self.started.elapsed());
        self.finish(
            style("✓").for_stderr().green().bold().to_string(),
            join([Some(message), Some(elapsed)]),
        );
    }

    pub fn fail(self, message: String) {
        let message = style(message).for_stderr().red().to_string();
        self.finish(style("✗").for_stderr().red().bold().to_string(), message);
    }

    fn finish(self, mark: String, message: String) {
        self.bar
            .set_style(template(&format!("{mark} {{prefix:.bold}}  {{wide_msg}}")));
        self.bar.finish_with_message(message);
    }
}

fn template(text: &str) -> ProgressStyle {
    ProgressStyle::with_template(text).expect("built-in progress template")
}

fn join<const N: usize>(parts: [Option<String>; N]) -> String {
    parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

pub fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

pub fn orders(count: usize) -> String {
    plural(count, "order")
}

fn back_to(date: Date) -> String {
    format!("back to {}", date.strftime("%b %Y"))
}

fn resumed(status: &Status) -> Option<String> {
    (status.resumed > 0).then(|| format!("{} already saved", status.resumed))
}

fn approximate(time: Duration) -> String {
    match time.as_secs() {
        seconds @ ..60 => format!("{seconds}s"),
        seconds @ 60..3600 => format!("{}m {:02}s", seconds / 60, seconds % 60),
        seconds => format!("{}h {:02}m", seconds / 3600, seconds / 60 % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(text: &str) -> Date {
        text.parse().unwrap()
    }

    #[test]
    fn fraction_is_exact_with_a_total_and_judged_by_date_without() {
        let today = date("2026-12-31");
        let mut status = Status {
            found: 40,
            date: Some(date("2026-12-01")),
            ..Status::default()
        };
        // Still searching: a bar would run to the end and start over.
        assert_eq!(status.fraction(Some(date("2026-01-01")), today), None);
        status.done = 10;
        assert_eq!(status.fraction(None, today), None);
        status.oldest = Some(date("2026-12-11"));
        status.date = Some(date("2026-12-26"));
        assert_eq!(
            status.fraction(None, today),
            Some(Fraction::Estimated(0.25))
        );
        // The history limit ends the sync before the store's oldest order does.
        assert_eq!(
            status.fraction(Some(date("2026-12-21")), today),
            Some(Fraction::Estimated(0.5))
        );
        assert_eq!(
            status.fraction(Some(date("2026-12-28")), today),
            Some(Fraction::Estimated(0.99))
        );
        assert_eq!(status.fraction(Some(today), today), None);
        status.total = Some(40);
        assert_eq!(status.fraction(None, today), Some(Fraction::Exact(0.25)));
        status.total = Some(0);
        assert_eq!(status.fraction(None, today), Some(Fraction::Exact(1.0)));
    }

    #[test]
    fn resumed_orders_do_not_shorten_the_estimate() {
        let display = Display::new(["a"].into_iter());
        let mut row = display.add("a");
        assert_eq!(row.remaining(0.5, 50, 50), None);
        let (began, ..) = row.baseline.unwrap();
        row.baseline = Some((began - Duration::from_secs(100), 0.5, 50));
        assert_eq!(row.remaining(0.51, 51, 50), None);
        // A tenth of the work took 100 seconds, and four tenths are left.
        let left = row.remaining(0.6, 60, 50).unwrap().as_secs();
        assert!((399..=402).contains(&left), "{left}");
        assert_eq!(row.remaining(1.0, 100, 50), None);
    }

    #[test]
    fn durations_stay_short() {
        for (seconds, text) in [(5, "5s"), (65, "1m 05s"), (3725, "1h 02m")] {
            assert_eq!(approximate(Duration::from_secs(seconds)), text);
        }
    }
}
