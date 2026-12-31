//! Thumbnails for purchase lines: fetched from trusted store CDNs with curl, converted to small
//! AVIF images with ImageMagick and kept in the ledger.
//!
//! A row in `photos` with no image records that its URL gave no usable picture, so later runs
//! skip it until the URL changes or `--force` is given. Network trouble and server errors are
//! never recorded; those lines are simply tried again on the next run.

use eyre::{Result, eyre};
use indicatif::{ProgressBar, ProgressStyle};
use rusqlite::{Connection, params};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::Read,
    path::Path,
    process::{Command, ExitStatus, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use url::{Host, Url};

/// Largest side of a stored thumbnail, in pixels.
const SIDE: u32 = 256;
/// Pictures smaller than this on either side are store placeholders, not product photos.
const MIN_SIDE: u32 = 16;
/// Largest download accepted, in bytes.
const MAX_DOWNLOAD: u64 = 8 << 20;
/// Largest thumbnail accepted from the encoder, in bytes.
const MAX_THUMBNAIL: u64 = 512 << 10;
const MAX_URL: usize = 2048;
const CURL_TIMEOUT: Duration = Duration::from_secs(45);
const MAGICK_TIMEOUT: Duration = Duration::from_secs(60);
/// Network failures in a row after which the run stops, as the network is likely down.
const GIVE_UP: usize = 8;
const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36";

/// Image hosts of the stores. `*.` matches any subdomain, but not the domain itself.
const HOSTS: &[&str] = &[
    "m.media-amazon.com",
    "*.ssl-images-amazon.com",
    "thumbnail.image.rakuten.co.jp",
    "image.rakuten.co.jp",
    "*.r10s.jp",
    "*.c.yimg.jp",
    "static.mercdn.net",
    "assets.mercari-shops-static.com",
    "*.alicdn.com",
    "*.aliexpress-media.com",
    "cdn.shopify.com",
];

#[derive(clap::Args)]
pub struct Options {
    /// Fetch every photo again, including ones already stored or found unusable
    #[arg(long)]
    force: bool,
    /// Maximum number of images to download in this run
    #[arg(long, default_value_t = 500)]
    limit: usize,
    /// Downloads to run at a time
    #[arg(long, short, default_value_t = 4, value_parser = clap::value_parser!(u8).range(1..=16))]
    jobs: u8,
}

/// Whether a photo URL points at a store image CDN that this tool will download from.
pub fn trusted(url: &Url) -> bool {
    url.scheme() == "https"
        && url.as_str().len() <= MAX_URL
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && matches!(url.host(), Some(Host::Domain(host)) if HOSTS.iter().any(|pattern| match pattern.strip_prefix("*.") {
            Some(domain) => host
                .strip_suffix(domain)
                .and_then(|rest| rest.strip_suffix('.'))
                .is_some_and(|label| !label.is_empty()),
            None => host == *pattern,
        }))
}

/// The catalogue image for an Amazon line, whose reference is `ORDER:ASIN` or `ORDER:ASIN:N`.
fn amazon_image(source: &str, reference: &str) -> Option<Url> {
    if !source.starts_with("amazon.") {
        return None;
    }
    let asin = reference.split(':').nth(1)?;
    let valid = asin.len() == 10
        && asin
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
    valid.then(|| {
        Url::parse(&format!(
            "https://m.media-amazon.com/images/P/{asin}.01._SL{SIDE}_.jpg"
        ))
        .expect("valid Amazon image URL")
    })
}

/// A purchase line, as keyed in the ledger.
struct Line {
    source: String,
    reference: String,
}

/// One download, shared by every line with the same photo URL.
struct Job {
    url: Url,
    targets: Vec<Line>,
    /// 0 for lines without any stored photo, 1 for changed URLs, 2 for forced refreshes.
    rank: u8,
}

#[derive(Debug, PartialEq)]
enum Outcome {
    Saved(Vec<u8>),
    /// The URL gives no usable picture and will keep giving none.
    Unusable(String),
    /// Possibly temporary trouble, such as the network or the server.
    Failed(String),
}

/// Lines needing a download, grouped by URL, those never tried first and the rest after,
/// each group in random order so lines that keep failing do not hold back the others.
fn pending(db: &Connection, force: bool) -> Result<Vec<Job>> {
    let mut stmt = db.prepare(
        "SELECT e.source,e.reference,s.url,p.url FROM evidence e
         LEFT JOIN photo_sources s ON s.source=e.source AND s.reference=e.reference
         LEFT JOIN photos p ON p.source=e.source AND p.reference=e.reference
         WHERE s.url IS NOT NULL OR e.source LIKE 'amazon.%'
         ORDER BY random()",
    )?;
    let mut rows = stmt.query([])?;
    let mut jobs: Vec<Job> = Vec::new();
    let mut by_url = HashMap::new();
    while let Some(row) = rows.next()? {
        let line = Line {
            source: row.get(0)?,
            reference: row.get(1)?,
        };
        let listed = row
            .get::<_, Option<String>>(2)?
            .and_then(|raw| Url::parse(&raw).ok())
            .filter(trusted);
        let Some(url) = listed.or_else(|| amazon_image(&line.source, &line.reference)) else {
            continue;
        };
        let rank = match row.get_ref(3)?.as_str_or_null()? {
            None => 0,
            Some(stored) if stored != url.as_str() => 1,
            Some(_) if force => 2,
            Some(_) => continue,
        };
        let index = *by_url.entry(url.to_string()).or_insert_with(|| {
            jobs.push(Job {
                url,
                targets: Vec::new(),
                rank,
            });
            jobs.len() - 1
        });
        let job = &mut jobs[index];
        job.rank = job.rank.min(rank);
        job.targets.push(line);
    }
    jobs.sort_by_key(|job| job.rank);
    Ok(jobs)
}

/// Stores the result for every line of a job. A failed refresh keeps a good stored image.
fn save(db: &Connection, job: &Job, outcome: &Outcome) -> Result<()> {
    let avif = match outcome {
        Outcome::Saved(avif) => Some(avif.as_slice()),
        Outcome::Unusable(_) => None,
        Outcome::Failed(_) => return Ok(()),
    };
    let tx = db.unchecked_transaction()?;
    {
        let mut upsert = tx.prepare_cached(
            "INSERT INTO photos(source,reference,url,avif)
             SELECT source,reference,?1,?2 FROM evidence WHERE source=?3 AND reference=?4
             ON CONFLICT(source,reference) DO UPDATE SET url=excluded.url,
                avif=coalesce(excluded.avif,photos.avif)",
        )?;
        for line in &job.targets {
            upsert.execute(params![job.url.as_str(), avif, line.source, line.reference])?;
        }
    }
    tx.commit()?;
    Ok(())
}

pub fn run(db: &Connection, options: Options) -> Result<()> {
    let mut jobs = pending(db, options.force)?;
    let waiting = jobs.len();
    jobs.truncate(options.limit);
    if jobs.is_empty() {
        println!("No downloads requested or available. {waiting} pending.");
        return Ok(());
    }
    // Check the local encoder before marking any remote images unusable.
    let probe = Command::new("magick")
        .args(["-size", "1x1", "xc:white", "avif:-"])
        .output()
        .map_err(|e| eyre!("Cannot run magick: {e}. Install ImageMagick 7 with AVIF support."))?;
    if !probe.status.success() || coder(&probe.stdout) != Some("avif") {
        return Err(eyre!(
            "ImageMagick cannot encode AVIF. Install it with AVIF support."
        ));
    }
    let bar = ProgressBar::new(jobs.len() as u64).with_style(
        ProgressStyle::with_template("{bar:30} {pos}/{len} photos {msg}")
            .expect("valid progress template"),
    );
    let next = Mutex::new(jobs.iter().enumerate());
    let stop = AtomicBool::new(false);
    let (send, receive) = mpsc::channel();
    let (mut saved, mut unusable, mut failed, mut in_a_row) = (0, 0, 0, 0);
    let mut last_error = None;
    thread::scope(|scope| -> Result<()> {
        for _ in 0..jobs.len().min(usize::from(options.jobs)) {
            let send = send.clone();
            let (next, stop) = (&next, &stop);
            scope.spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let Some((index, job)) = next.lock().expect("job queue").next() else {
                        break;
                    };
                    if send.send((index, fetch(&job.url))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(send);
        for (index, outcome) in receive {
            let job = &jobs[index];
            let result = save(db, job, &outcome);
            if let Err(error) = result {
                stop.store(true, Ordering::Relaxed);
                return Err(error);
            }
            match outcome {
                Outcome::Saved(_) => (saved, in_a_row) = (saved + 1, 0),
                Outcome::Unusable(_) => (unusable, in_a_row) = (unusable + 1, 0),
                Outcome::Failed(reason) => {
                    failed += 1;
                    in_a_row += 1;
                    bar.suspend(|| {
                        eprintln!("{}: {reason}", job.url.origin().ascii_serialization())
                    });
                    if in_a_row >= GIVE_UP {
                        stop.store(true, Ordering::Relaxed);
                    }
                    last_error = Some(reason);
                }
            }
            bar.inc(1);
        }
        Ok(())
    })?;
    bar.finish_and_clear();
    let attempted = saved + unusable + failed;
    println!(
        "Saved {saved} photos; {unusable} had no usable image; {failed} failed and will be tried again; {} still waiting.",
        waiting - attempted
    );
    if stop.load(Ordering::Relaxed) {
        return Err(eyre!(
            "stopped after {GIVE_UP} failed downloads in a row; last error: {}",
            last_error.unwrap_or_default()
        ));
    }
    Ok(())
}

/// Downloads and converts one image. Only HTTPS is spoken and no redirect is followed.
fn fetch(url: &Url) -> Outcome {
    if !trusted(url) {
        return Outcome::Unusable("not a trusted image host".into());
    }
    let dir = match tempfile::tempdir() {
        Ok(dir) => dir,
        Err(error) => return Outcome::Failed(format!("temporary directory: {error}")),
    };
    match download(url, dir.path()) {
        Ok(()) => convert(dir.path()),
        Err(outcome) => outcome,
    }
}

fn download(url: &Url, dir: &Path) -> Result<(), Outcome> {
    let failed = |error: std::io::Error| Outcome::Failed(format!("curl: {error}"));
    let mut curl = Command::new("curl");
    curl.current_dir(dir)
        // Must come first: ignores ~/.curlrc.
        .arg("-q")
        .args(["--silent", "--show-error", "--globoff", "--no-netrc"])
        .args(["--proto", "=https", "--max-redirs", "0"])
        .args(["--connect-timeout", "15", "--max-time", "40"])
        .args(["--max-filesize", &MAX_DOWNLOAD.to_string()])
        .args(["--user-agent", USER_AGENT])
        .args(["--output", "image", "--write-out", "%{http_code}"])
        .arg("--url")
        .arg(url.as_str());
    let (status, status_line) = finish(curl, dir, CURL_TIMEOUT).map_err(failed)?;
    match status.code() {
        Some(0) => {}
        // Unsupported protocol, malformed URL, or larger than allowed.
        Some(1 | 3 | 63) => return Err(Outcome::Unusable(curl_error(dir, status))),
        _ => return Err(Outcome::Failed(curl_error(dir, status))),
    }
    let code: u16 = status_line.trim().parse().unwrap_or(0);
    match code {
        200 => {}
        408 | 429 | 500.. => return Err(Outcome::Failed(format!("HTTP {code}"))),
        _ => return Err(Outcome::Unusable(format!("HTTP {code}"))),
    }
    let size = fs::metadata(dir.join("image")).map_err(failed)?.len();
    if size > MAX_DOWNLOAD {
        return Err(Outcome::Unusable(format!(
            "image of {size} bytes is too large"
        )));
    }
    Ok(())
}

fn curl_error(dir: &Path, status: ExitStatus) -> String {
    let message = fs::read_to_string(dir.join("stderr")).unwrap_or_default();
    match message.trim() {
        "" => format!("curl {status}"),
        message => message.to_owned(),
    }
}

/// The ImageMagick coder for a picture, judged from its leading bytes only, so no other
/// coder or delegate ever sees the input.
fn coder(head: &[u8]) -> Option<&'static str> {
    match head {
        [0xFF, 0xD8, 0xFF, ..] => Some("jpeg"),
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => Some("png"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("gif"),
        _ if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP") => Some("webp"),
        _ if matches!(head.get(4..12), Some(b"ftypavif" | b"ftypavis")) => Some("avif"),
        _ => None,
    }
}

fn convert(dir: &Path) -> Outcome {
    let mut head = [0; 16];
    let read = File::open(dir.join("image")).and_then(|mut file| {
        let mut filled = 0;
        while filled < head.len() {
            match file.read(&mut head[filled..])? {
                0 => break,
                n => filled += n,
            }
        }
        Ok(filled)
    });
    let filled = match read {
        Ok(filled) => filled,
        Err(error) => return Outcome::Failed(format!("reading download: {error}")),
    };
    let Some(format) = coder(&head[..filled]) else {
        return Outcome::Unusable("not a JPEG, PNG, GIF, WebP or AVIF image".into());
    };
    let mut magick = Command::new("magick");
    magick
        .current_dir(dir)
        .env("MAGICK_TEMPORARY_PATH", dir)
        .args(["-limit", "memory", "256MiB", "-limit", "map", "256MiB"])
        .args(["-limit", "disk", "0", "-limit", "area", "64MP"])
        .args(["-limit", "width", "16KP", "-limit", "height", "16KP"])
        .args(["-limit", "time", "45", "-limit", "thread", "1"])
        .arg(format!("{format}:image[0]"))
        .args(["-print", "%w %h\\n", "-auto-orient", "-strip"])
        .args(["-thumbnail", &format!("{SIDE}x{SIDE}>")])
        .args(["-quality", "50", "avif:thumbnail"]);
    let (status, size) = match finish(magick, dir, MAGICK_TIMEOUT) {
        Ok(result) => result,
        Err(error) => return Outcome::Failed(format!("magick: {error}")),
    };
    if !status.success() {
        let message = fs::read_to_string(dir.join("stderr")).unwrap_or_default();
        return Outcome::Unusable(format!("magick {status}: {}", message.trim()));
    }
    let mut sides = size.split_whitespace().map(str::parse::<u32>);
    match (sides.next(), sides.next()) {
        (Some(Ok(width)), Some(Ok(height))) if width >= MIN_SIDE && height >= MIN_SIDE => {}
        (Some(Ok(width)), Some(Ok(height))) => {
            return Outcome::Unusable(format!("{width}x{height} placeholder"));
        }
        _ => return Outcome::Unusable(format!("unexpected magick output {size:?}")),
    }
    let mut avif = Vec::new();
    let read = File::open(dir.join("thumbnail"))
        .and_then(|file| file.take(MAX_THUMBNAIL + 1).read_to_end(&mut avif));
    match read {
        Err(error) => Outcome::Failed(format!("reading thumbnail: {error}")),
        Ok(_) if avif.len() as u64 > MAX_THUMBNAIL => {
            Outcome::Unusable("thumbnail too large".into())
        }
        Ok(_) if coder(&avif) != Some("avif") => Outcome::Unusable("encoder gave no AVIF".into()),
        Ok(_) => Outcome::Saved(avif),
    }
}

/// Runs a command with no input and stderr in `dir/stderr`, killing it after `timeout`.
/// Returns its status and its standard output, which must be short.
fn finish(
    mut command: Command,
    dir: &Path,
    timeout: Duration,
) -> std::io::Result<(ExitStatus, String)> {
    let stdout = dir.join("stdout");
    command
        .stdin(Stdio::null())
        .stdout(File::create(&stdout)?)
        .stderr(File::create(dir.join("stderr"))?);
    let mut child = command.spawn()?;
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("timed out after {}s", timeout.as_secs()),
            ));
        }
        thread::sleep(Duration::from_millis(20));
    };
    let mut output = String::new();
    File::open(stdout)?.take(4096).read_to_string(&mut output)?;
    Ok((status, output))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::OptionalExtension;
    use serde_json::json;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn trusts_only_store_image_hosts_over_https() {
        for good in [
            "https://m.media-amazon.com/images/I/71abc.jpg",
            "https://images-fe.ssl-images-amazon.com/images/P/B001WHBDMY.09.jpg",
            "https://tshop.r10s.jp/shop/item.jpg?_ex=128x128",
            "https://item-shopping.c.yimg.jp/i/j/shop_item",
            "https://static.mercdn.net/item/detail/orig/photos/m1_1.jpg",
            "https://ae01.alicdn.com/kf/S1.jpg",
            "https://cdn.shopify.com/s/files/1/0/products/a.jpg",
            "https://M.MEDIA-AMAZON.COM:443/images/I/a.jpg",
        ] {
            assert!(trusted(&url(good)), "{good}");
        }
        for bad in [
            "http://m.media-amazon.com/images/I/a.jpg",
            "https://m.media-amazon.com:8443/images/I/a.jpg",
            "https://user:pass@m.media-amazon.com/a.jpg",
            "https://m.media-amazon.com.evil.com/a.jpg",
            "https://evilm.media-amazon.com/a.jpg",
            "https://evil-alicdn.com/a.jpg",
            "https://alicdn.com/a.jpg",
            "https://ssl-images-amazon.com/a.jpg",
            "https://m.media-amazon.com./a.jpg",
            "https://127.0.0.1/a.jpg",
            "https://[::1]/a.jpg",
            "file:///etc/passwd",
            "ftp://m.media-amazon.com/a.jpg",
            "https://shop.example.com/cdn/shop/files/a.jpg",
        ] {
            assert!(!trusted(&url(bad)), "{bad}");
        }
        let long = format!("https://m.media-amazon.com/{}", "a".repeat(MAX_URL));
        assert!(!trusted(&url(&long)));
    }

    #[test]
    fn derives_amazon_images_from_asins_only() {
        assert_eq!(
            amazon_image("amazon.co.jp:default", "250-0808285-7192605:B0DY64NHDR:2"),
            Some(url(
                "https://m.media-amazon.com/images/P/B0DY64NHDR.01._SL256_.jpg"
            ))
        );
        assert_eq!(amazon_image("amazon.com:default", "111-1:line-1"), None);
        assert_eq!(amazon_image("amazon.com:default", "111-1:b0dy64nhdr"), None);
        assert_eq!(
            amazon_image("amazon.com:default", "111-1:B0DY64NHDR/../x"),
            None
        );
        assert_eq!(amazon_image("rakuten:default", "1:B0DY64NHDR"), None);
    }

    #[test]
    fn sniffs_only_raster_formats() {
        assert_eq!(coder(b"\xFF\xD8\xFF\xE0rest"), Some("jpeg"));
        assert_eq!(coder(b"\x89PNG\r\n\x1a\nrest"), Some("png"));
        assert_eq!(coder(b"GIF89a\x01\x00"), Some("gif"));
        assert_eq!(coder(b"RIFF\0\0\0\0WEBPVP8 "), Some("webp"));
        assert_eq!(coder(b"\0\0\0\x1cftypavif"), Some("avif"));
        for hostile in [
            &b"<svg xmlns='http://www.w3.org/2000/svg'/>"[..],
            b"push graphic-context\nimage over 0,0 0,0 'https://x'",
            b"<?xml version=\"1.0\"?><image>",
            b"%!PS-Adobe-3.0",
            b"%PDF-1.7",
            b"",
            b"\xFF\xD8",
        ] {
            assert_eq!(coder(hostile), None);
        }
    }

    fn ledger(lines: serde_json::Value) -> Connection {
        let mut db = Connection::open_in_memory().unwrap();
        crate::ledger::init(&mut db).unwrap();
        crate::ledger::import(&mut db, serde_json::from_value(lines).unwrap(), None).unwrap();
        db
    }

    fn line(source: &str, reference: &str) -> serde_json::Value {
        json!({"source":source,"reference":reference,"title":reference,"purchased":"2026-01-01","currency":"JPY","total":"1"})
    }

    fn photo(db: &Connection, reference: &str) -> Option<(String, Option<Vec<u8>>)> {
        db.query_row(
            "SELECT url,avif FROM photos WHERE reference=?",
            [reference],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .unwrap()
    }

    #[test]
    fn queues_new_then_changed_and_keeps_good_images_on_failure() {
        let db = ledger(json!([
            line("amazon.co.jp:default", "1:B000000001"),
            line("amazon.co.jp:default", "2:B000000001"),
            line("amazon.co.jp:default", "3:B000000002"),
            line("amazon.co.jp:default", "4:line-1"),
        ]));
        let jobs = pending(&db, false).unwrap();
        assert_eq!(jobs.len(), 2, "lines sharing an ASIN share one download");
        let shared = jobs.iter().find(|job| job.targets.len() == 2).unwrap();
        save(&db, shared, &Outcome::Saved(b"avif".to_vec())).unwrap();
        let other = jobs.iter().find(|job| job.targets.len() == 1).unwrap();
        save(&db, other, &Outcome::Failed("timeout".into())).unwrap();
        assert_eq!(
            photo(&db, "3:B000000002"),
            None,
            "network failures are not recorded"
        );
        save(&db, other, &Outcome::Unusable("1x1 placeholder".into())).unwrap();
        assert_eq!(photo(&db, "3:B000000002").unwrap().1, None);

        assert!(pending(&db, false).unwrap().is_empty());

        db.execute(
            "INSERT INTO photo_sources VALUES('amazon.co.jp:default','2:B000000001','https://m.media-amazon.com/images/I/new.jpg')",
            [],
        )
        .unwrap();
        let jobs = pending(&db, false).unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(
            jobs[0].url.as_str(),
            "https://m.media-amazon.com/images/I/new.jpg"
        );
        assert_eq!(jobs[0].rank, 1);

        let forced = pending(&db, true).unwrap();
        assert_eq!(forced.len(), 3);
        assert_eq!(
            forced[0].rank, 1,
            "changed URLs come before forced refreshes"
        );
        let refresh = forced
            .iter()
            .find(|job| job.targets.iter().any(|t| t.reference == "1:B000000001"))
            .unwrap();
        save(&db, refresh, &Outcome::Unusable("HTTP 404".into())).unwrap();
        assert_eq!(
            photo(&db, "1:B000000001").unwrap().1.as_deref(),
            Some(&b"avif"[..]),
            "a failed refresh keeps the good image"
        );
    }

    #[test]
    #[ignore = "requires ImageMagick 7 with AVIF support"]
    fn converts_to_small_avif_and_rejects_placeholders() {
        let dir = tempfile::tempdir().unwrap();
        let status = Command::new("magick")
            .current_dir(dir.path())
            .args(["-size", "600x300", "gradient:red-blue", "png:image"])
            .status()
            .unwrap();
        assert!(status.success());
        let Outcome::Saved(avif) = convert(dir.path()) else {
            panic!("conversion failed")
        };
        assert_eq!(coder(&avif), Some("avif"));
        fs::write(dir.path().join("in.avif"), &avif).unwrap();
        let size = Command::new("magick")
            .current_dir(dir.path())
            .args(["identify", "-format", "%w %h", "avif:in.avif"])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8(size.stdout).unwrap(), "256 128");

        let status = Command::new("magick")
            .current_dir(dir.path())
            .args(["-size", "1x1", "xc:white", "gif:image"])
            .status()
            .unwrap();
        assert!(status.success());
        assert!(matches!(convert(dir.path()), Outcome::Unusable(_)));

        fs::write(
            dir.path().join("image"),
            "<svg xmlns='http://www.w3.org/2000/svg' width='300' height='300'/>",
        )
        .unwrap();
        assert!(matches!(convert(dir.path()), Outcome::Unusable(_)));
    }
}
