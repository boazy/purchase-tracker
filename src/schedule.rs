//! Daily `purchases sync --all` scheduling with systemd user timers (Linux) or
//! launchd user agents (macOS).
//!
//! The scheduled job runs the current executable with an allow-listed
//! environment (PATH, HOME and XDG base directories); nothing else from the
//! installing shell, in particular no tokens or API keys, is copied into the
//! unit files.

use clap::Subcommand;
use eyre::{Result, WrapErr, bail, ensure, eyre};
use std::{
    ffi::OsString,
    fmt, fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    str::FromStr,
};

const SYSTEMD_UNIT: &str = "purchases-sync";
const LAUNCHD_LABEL: &str = "local.purchases.sync";
/// XDG base directories forwarded when set to absolute paths.
/// `XDG_RUNTIME_DIR` is session-scoped, so the scheduler supplies its own.
const XDG_VARS: [&str; 4] = [
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
];
const DEFAULT_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

/// Manage the scheduled background sync of registered store sources
#[derive(clap::Args)]
pub struct Schedule {
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Install or replace a daily `sync --all` job for the current executable
    Install {
        /// Local time of day to run, HH:MM (24-hour)
        #[arg(long, default_value = "09:00")]
        at: DailyTime,
    },
    /// Show whether the job is installed and what the scheduler reports
    Status,
    /// Stop and delete the scheduled job
    Remove,
}

/// Local wall-clock time for a daily run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DailyTime {
    hour: u8,
    minute: u8,
}

impl FromStr for DailyTime {
    type Err = eyre::Report;

    fn from_str(input: &str) -> Result<Self> {
        let (h, m) = input
            .split_once(':')
            .ok_or_else(|| eyre!("expected HH:MM"))?;
        ensure!(
            (1..=2).contains(&h.len())
                && m.len() == 2
                && h.bytes().chain(m.bytes()).all(|b| b.is_ascii_digit()),
            "expected HH:MM"
        );
        let (hour, minute) = (h.parse()?, m.parse()?);
        ensure!(hour < 24 && minute < 60, "time out of range: {input}");
        Ok(Self { hour, minute })
    }
}

impl fmt::Display for DailyTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)
    }
}

/// Everything a scheduler needs to run the sync job.
struct Job {
    exe: String,
    env: Vec<(&'static str, String)>,
    at: DailyTime,
    log: String,
}

impl Job {
    fn args(&self) -> [&str; 3] {
        [self.exe.as_str(), "sync", "--all"]
    }
}

#[derive(Clone, Copy)]
enum Platform {
    Systemd,
    Launchd,
}

impl Platform {
    fn current() -> Result<Self> {
        if cfg!(target_os = "macos") {
            Ok(Self::Launchd)
        } else if cfg!(target_os = "linux") {
            Ok(Self::Systemd)
        } else {
            bail!("scheduling is supported on Linux (systemd) and macOS (launchd) only")
        }
    }
}

pub fn run(args: Schedule) -> Result<()> {
    let platform = Platform::current()?;
    let env = scheduled_env(|key| std::env::var_os(key))?;
    let home = PathBuf::from(&env.iter().find(|(k, _)| *k == "HOME").expect("HOME").1);
    match args.action {
        Action::Install { at } => {
            let exe = std::env::current_exe()
                .and_then(fs::canonicalize)
                .wrap_err("cannot locate the current executable")?;
            let data = crate::config::data_dir()?;
            create_private_dir(&data)?;
            let job = Job {
                exe: unit_text(exe.as_os_str().to_owned(), "executable path")?,
                log: unit_text(data.join("sync.log").into_os_string(), "log path")?,
                env,
                at,
            };
            match platform {
                Platform::Systemd => systemd_install(&home, &job),
                Platform::Launchd => launchd_install(&home, &job),
            }
        }
        Action::Status => match platform {
            Platform::Systemd => systemd_status(&home),
            Platform::Launchd => launchd_status(&home),
        },
        Action::Remove => match platform {
            Platform::Systemd => systemd_remove(&home),
            Platform::Launchd => launchd_remove(&home),
        },
    }
}

/// Builds the allow-listed environment for the scheduled run.
fn scheduled_env(var: impl Fn(&str) -> Option<OsString>) -> Result<Vec<(&'static str, String)>> {
    let home = var("HOME")
        .filter(|h| Path::new(h).is_absolute())
        .ok_or_else(|| eyre!("HOME must be set to an absolute path"))?;
    // Relative or empty PATH entries would resolve against the job's working
    // directory, so only absolute entries are kept.
    let path = var("PATH")
        .map(|p| unit_text(p, "PATH"))
        .transpose()?
        .map(|p| {
            p.split(':')
                .filter(|dir| dir.starts_with('/'))
                .collect::<Vec<_>>()
                .join(":")
        })
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| DEFAULT_PATH.to_owned());
    let mut env = vec![("PATH", path), ("HOME", unit_text(home, "HOME")?)];
    for key in XDG_VARS {
        if let Some(value) = var(key).filter(|v| Path::new(v).is_absolute()) {
            env.push((key, unit_text(value, key)?));
        }
    }
    Ok(env)
}

/// Requires UTF-8 without control characters, which neither unit format can
/// carry safely.
fn unit_text(value: OsString, what: &str) -> Result<String> {
    let text = value
        .into_string()
        .map_err(|_| eyre!("{what} is not valid UTF-8"))?;
    ensure!(
        !text.chars().any(char::is_control),
        "{what} contains control characters"
    );
    Ok(text)
}

/// `$XDG_CONFIG_HOME` when absolute, otherwise `~/.config`.
fn config_home(home: &Path) -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
}

fn create_private_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).wrap_err_with(|| format!("creating {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Atomically replaces `path` with owner-only (0600) contents.
fn write_private(path: &Path, contents: &str) -> Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| eyre!("{} has no parent directory", path.display()))?;
    fs::create_dir_all(dir).wrap_err_with(|| format!("creating {}", dir.display()))?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(contents.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(path)
        .wrap_err_with(|| format!("writing {}", path.display()))?;
    Ok(())
}

fn remove_if_exists(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).wrap_err_with(|| format!("removing {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Runs a scheduler command, failing on a non-zero exit.
fn exec(program: &str, args: &[&str]) -> Result<()> {
    let status = Command::new(program)
        .args(args)
        .status()
        .wrap_err_with(|| format!("running {program}"))?;
    ensure!(
        status.success(),
        "{program} {} failed: {status}",
        args.join(" ")
    );
    Ok(())
}

/// Runs a status command whose non-zero exit only means "not running".
fn show(program: &str, args: &[&str]) -> Result<()> {
    Command::new(program)
        .args(args)
        .status()
        .wrap_err_with(|| format!("running {program}"))?;
    Ok(())
}

// ---------------------------------------------------------------- systemd

fn systemd_paths(home: &Path) -> (PathBuf, PathBuf) {
    let dir = config_home(home).join("systemd/user");
    (
        dir.join(format!("{SYSTEMD_UNIT}.service")),
        dir.join(format!("{SYSTEMD_UNIT}.timer")),
    )
}

/// Quotes one systemd word: backslash escapes, `%%` for specifiers and, in
/// command lines, `$$` against variable expansion.
fn systemd_quote(value: &str, exec: bool) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            '$' if exec => out.push_str("$$"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

fn systemd_service(job: &Job) -> String {
    let exec = job
        .args()
        .iter()
        .map(|arg| systemd_quote(arg, true))
        .collect::<Vec<_>>()
        .join(" ");
    let mut unit = format!(
        "[Unit]\nDescription=Sync purchase history from registered stores\n\
         After=network-online.target\nWants=network-online.target\n\n\
         [Service]\nType=oneshot\nUMask=0077\nNoNewPrivileges=true\nExecStart={exec}\n"
    );
    for (key, value) in &job.env {
        unit.push_str("Environment=");
        unit.push_str(&systemd_quote(&format!("{key}={value}"), false));
        unit.push('\n');
    }
    unit
}

fn systemd_timer(job: &Job) -> String {
    format!(
        "[Unit]\nDescription=Daily purchase history sync\n\n\
         [Timer]\nOnCalendar=*-*-* {}:00\nPersistent=true\nUnit={SYSTEMD_UNIT}.service\n\n\
         [Install]\nWantedBy=timers.target\n",
        job.at
    )
}

fn systemctl(args: &[&str]) -> Result<()> {
    exec("systemctl", &[&["--user"][..], args].concat())
}

fn systemd_install(home: &Path, job: &Job) -> Result<()> {
    let (service, timer) = systemd_paths(home);
    write_private(&service, &systemd_service(job))?;
    write_private(&timer, &systemd_timer(job))?;
    let timer_unit = format!("{SYSTEMD_UNIT}.timer");
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", &timer_unit])?;
    // Restart so a changed OnCalendar takes effect immediately.
    systemctl(&["restart", &timer_unit])?;
    println!(
        "Installed {} daily at {} (logs: journalctl --user -u {SYSTEMD_UNIT}.service)",
        timer.display(),
        job.at
    );
    Ok(())
}

fn systemd_status(home: &Path) -> Result<()> {
    let (service, timer) = systemd_paths(home);
    if !timer.exists() && !service.exists() {
        println!("Not installed");
        return Ok(());
    }
    println!("Installed: {}", timer.display());
    show(
        "systemctl",
        &[
            "--user",
            "--no-pager",
            "status",
            &format!("{SYSTEMD_UNIT}.timer"),
            &format!("{SYSTEMD_UNIT}.service"),
        ],
    )
}

fn systemd_remove(home: &Path) -> Result<()> {
    let (service, timer) = systemd_paths(home);
    if !timer.exists() && !service.exists() {
        println!("Not installed");
        return Ok(());
    }
    if timer.exists() {
        systemctl(&["disable", "--now", &format!("{SYSTEMD_UNIT}.timer")])?;
    }
    remove_if_exists(&timer)?;
    remove_if_exists(&service)?;
    systemctl(&["daemon-reload"])?;
    println!("Removed {SYSTEMD_UNIT} timer and service");
    Ok(())
}

// ---------------------------------------------------------------- launchd

fn launchd_plist_path(home: &Path) -> PathBuf {
    home.join("Library/LaunchAgents")
        .join(format!("{LAUNCHD_LABEL}.plist"))
}

fn xml_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

fn launchd_plist(job: &Job) -> String {
    let mut plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\
         \t<key>Label</key>\n\t<string>{LAUNCHD_LABEL}</string>\n\
         \t<key>ProgramArguments</key>\n\t<array>\n"
    );
    for arg in job.args() {
        plist.push_str(&format!("\t\t<string>{}</string>\n", xml_escape(arg)));
    }
    plist.push_str("\t</array>\n\t<key>EnvironmentVariables</key>\n\t<dict>\n");
    for (key, value) in &job.env {
        plist.push_str(&format!(
            "\t\t<key>{key}</key>\n\t\t<string>{}</string>\n",
            xml_escape(value)
        ));
    }
    let log = xml_escape(&job.log);
    plist.push_str(&format!(
        "\t</dict>\n\
         \t<key>StartCalendarInterval</key>\n\t<dict>\n\
         \t\t<key>Hour</key>\n\t\t<integer>{}</integer>\n\
         \t\t<key>Minute</key>\n\t\t<integer>{}</integer>\n\t</dict>\n\
         \t<key>RunAtLoad</key>\n\t<false/>\n\
         \t<key>ProcessType</key>\n\t<string>Background</string>\n\
         \t<key>Umask</key>\n\t<integer>63</integer>\n\
         \t<key>StandardOutPath</key>\n\t<string>{log}</string>\n\
         \t<key>StandardErrorPath</key>\n\t<string>{log}</string>\n\
         </dict>\n</plist>\n",
        job.at.hour, job.at.minute
    ));
    plist
}

/// `gui/<uid>`, the per-user launchd domain.
fn launchd_domain() -> Result<String> {
    let out = Command::new("id")
        .arg("-u")
        .output()
        .wrap_err("running id -u")?;
    ensure!(out.status.success(), "id -u failed: {}", out.status);
    let uid: u32 = String::from_utf8(out.stdout)?.trim().parse()?;
    Ok(format!("gui/{uid}"))
}

/// Unloads the agent; an absent agent is not an error.
fn launchd_bootout(domain: &str) -> Result<()> {
    Command::new("launchctl")
        .args(["bootout", &format!("{domain}/{LAUNCHD_LABEL}")])
        .stderr(std::process::Stdio::null())
        .status()
        .wrap_err("running launchctl")?;
    Ok(())
}

fn launchd_install(home: &Path, job: &Job) -> Result<()> {
    let path = launchd_plist_path(home);
    let domain = launchd_domain()?;
    launchd_bootout(&domain)?;
    write_private(&path, &launchd_plist(job))?;
    let plist = path
        .to_str()
        .ok_or_else(|| eyre!("{} is not valid UTF-8", path.display()))?;
    exec("launchctl", &["bootstrap", &domain, plist])?;
    println!(
        "Installed {} daily at {} (logs: {})",
        path.display(),
        job.at,
        job.log
    );
    Ok(())
}

fn launchd_status(home: &Path) -> Result<()> {
    let path = launchd_plist_path(home);
    if !path.exists() {
        println!("Not installed");
        return Ok(());
    }
    println!("Installed: {}", path.display());
    show(
        "launchctl",
        &["print", &format!("{}/{LAUNCHD_LABEL}", launchd_domain()?)],
    )
}

fn launchd_remove(home: &Path) -> Result<()> {
    let path = launchd_plist_path(home);
    if !path.exists() {
        println!("Not installed");
        return Ok(());
    }
    launchd_bootout(&launchd_domain()?)?;
    remove_if_exists(&path)?;
    println!("Removed {LAUNCHD_LABEL}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env_from(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let map: HashMap<String, OsString> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), OsString::from(v)))
            .collect();
        move |key| map.get(key).cloned()
    }

    fn job(exe: &str, env: Vec<(&'static str, String)>) -> Job {
        Job {
            exe: exe.into(),
            env,
            at: DailyTime { hour: 7, minute: 5 },
            log: "/home/a&b/sync.log".into(),
        }
    }

    #[test]
    fn parses_daily_time() {
        assert_eq!(
            "7:05".parse::<DailyTime>().unwrap(),
            DailyTime { hour: 7, minute: 5 }
        );
        assert_eq!("23:59".parse::<DailyTime>().unwrap().to_string(), "23:59");
        for bad in [
            "24:00", "12:60", "12", "12:5", "+1:00", "12:00:00", "", "aa:bb",
        ] {
            assert!(bad.parse::<DailyTime>().is_err(), "{bad}");
        }
    }

    #[test]
    fn env_is_allow_listed() {
        let env = scheduled_env(env_from(&[
            ("HOME", "/home/u"),
            ("PATH", "/usr/bin:.::bin:/opt/x/bin"),
            ("XDG_DATA_HOME", "/data"),
            ("XDG_CONFIG_HOME", "relative/cfg"),
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
            ("OPENAI_API_KEY", "sk-secret"),
            ("GITHUB_TOKEN", "ghp_secret"),
        ]))
        .unwrap();
        assert_eq!(
            env,
            vec![
                ("PATH", "/usr/bin:/opt/x/bin".to_owned()),
                ("HOME", "/home/u".to_owned()),
                ("XDG_DATA_HOME", "/data".to_owned()),
            ]
        );
    }

    #[test]
    fn env_requires_absolute_home_and_defaults_path() {
        assert!(scheduled_env(env_from(&[("HOME", "home")])).is_err());
        assert!(scheduled_env(env_from(&[])).is_err());
        let env = scheduled_env(env_from(&[("HOME", "/h"), ("PATH", "bin")])).unwrap();
        assert_eq!(env[0], ("PATH", DEFAULT_PATH.to_owned()));
    }

    #[test]
    fn env_rejects_control_characters() {
        let err = scheduled_env(env_from(&[("HOME", "/h\nExecStart=/bin/sh")])).unwrap_err();
        assert!(err.to_string().contains("control"), "{err}");
    }

    #[test]
    fn systemd_units_escape_specials() {
        let unit = systemd_service(&job(
            "/opt/my apps/100%\"$x\\purchases",
            vec![("HOME", "/home/50% $USER \"q\"".into())],
        ));
        assert!(
            unit.contains(
                "ExecStart=\"/opt/my apps/100%%\\\"$$x\\\\purchases\" \"sync\" \"--all\"\n"
            ),
            "{unit}"
        );
        assert!(
            unit.contains("Environment=\"HOME=/home/50%% $USER \\\"q\\\"\"\n"),
            "{unit}"
        );
        assert!(unit.contains("UMask=0077"));
        let timer = systemd_timer(&job("/x", vec![]));
        assert!(timer.contains("OnCalendar=*-*-* 07:05:00\n"), "{timer}");
        assert!(timer.contains("Persistent=true"));
    }

    #[test]
    fn launchd_plist_escapes_xml() {
        let plist = launchd_plist(&job(
            "/Apps/<A&B>/purchases",
            vec![("PATH", "/usr/bin".into()), ("HOME", "/Users/o'\"x".into())],
        ));
        assert!(plist.contains("<string>/Apps/&lt;A&amp;B&gt;/purchases</string>\n\t\t<string>sync</string>\n\t\t<string>--all</string>"));
        assert!(plist.contains("<key>HOME</key>\n\t\t<string>/Users/o&apos;&quot;x</string>"));
        assert!(plist.contains("<string>/home/a&amp;b/sync.log</string>"));
        assert!(plist.contains("<key>Hour</key>\n\t\t<integer>7</integer>"));
        assert!(plist.contains("<key>Minute</key>\n\t\t<integer>5</integer>"));
        assert!(!plist.contains("A&B"));
    }

    #[test]
    fn unit_files_are_owner_only_and_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/unit.timer");
        write_private(&path, "old").unwrap();
        write_private(&path, "new").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        remove_if_exists(&path).unwrap();
        remove_if_exists(&path).unwrap();
        assert!(!path.exists());
    }
}
