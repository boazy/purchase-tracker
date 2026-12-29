//! OpenCode harness: `opencode acp` speaking the Agent Client Protocol
//! (JSON-RPC 2.0, one object per line) over stdio.
//!
//! Isolation does not rely on flags alone. The child gets a private
//! `XDG_CONFIG_HOME` holding a generated `opencode.json`, so the user's global
//! `AGENTS.md`, plugins, MCP servers, agents, commands and instructions are not
//! loaded; only provider definitions and the default model are carried over.
//! Project config, Claude Code files, external skills and external plugins are
//! disabled; the home directory used for `~/.opencode`, `~/.claude` and skill
//! discovery points at an empty private directory; sessions live in an
//! in-memory database. Every built-in agent is disabled (including the title
//! agent, which would send prompts to a second model) and replaced with one
//! primary agent whose permissions deny every tool, so the model is offered no
//! tools. Each session is checked to run that agent before a prompt is sent.
//! The loopback server that `opencode acp` starts internally is protected
//! with a random password.

use std::ffi::OsString;
use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

use eyre::{Result, WrapErr, bail, eyre};
use regex::Regex;
use serde_json::{Map, Value, json};

use super::{
    Failure, Launch, Protocol, SYSTEM_PROMPT, Worker, checked_model, has_flag, prompt_message,
    run_bounded, str_of,
};

pub(super) const PROGRAM: &str = "opencode";

/// Oldest release whose isolation controls were verified.
const MIN_VERSION: (u64, u64, u64) = (1, 19, 5);

/// ACP protocol version spoken by this client.
const ACP_VERSION: u64 = 1;

/// Name of the generated tool-free agent.
const AGENT: &str = "extract";

/// Built-in agents, all disabled.
const BUILTIN_AGENTS: [&str; 6] = ["build", "plan", "general", "explore", "title", "summary"];

/// Global config files, in OpenCode's load order (later files win).
const USER_CONFIG_FILES: [&str; 3] = ["config.json", "opencode.json", "opencode.jsonc"];

/// User config keys carried into the isolated config: model access only.
const CARRIED_KEYS: [&str; 4] = [
    "provider",
    "model",
    "enabled_providers",
    "disabled_providers",
];

/// Inherited `OPENCODE_*` variables that select model sources, not behaviour.
const KEPT_ENV: [&str; 4] = [
    "OPENCODE_API_KEY",
    "OPENCODE_MODELS_URL",
    "OPENCODE_MODELS_PATH",
    "OPENCODE_DISABLE_MODELS_FETCH",
];

/// Per-worker OpenCode settings.
pub(super) struct Session {
    /// Absolute working directory sent with every `session/new`.
    cwd: String,
    model: Option<String>,
}

/// Builds the isolated environment, probes the installed CLI with it and
/// returns the launch for `opencode acp`.
pub(super) fn prepare(model: Option<&str>, probe_limit: Duration) -> Result<(Session, Launch)> {
    let model = model.map(checked_model).transpose()?.map(str::to_owned);
    let dir = tempfile::tempdir().wrap_err("creating opencode worker directory")?;
    let work = dir.path().join("work");
    let config_root = dir.path().join("config");
    let config_dir = config_root.join(PROGRAM);
    let home = dir.path().join("home");
    for path in [&work, &config_dir, &home] {
        std::fs::create_dir_all(path).wrap_err_with(|| format!("creating {}", path.display()))?;
    }
    let real_home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let user_dir = crate::config::config_home()?.join(PROGRAM);
    let carried = user_settings(&user_dir, real_home.as_deref())?;
    write_private(
        &config_dir.join("opencode.json"),
        &serde_json::to_vec_pretty(&isolation_config(carried))?,
    )?;
    let cwd = work
        .to_str()
        .ok_or_else(|| eyre!("worker directory {} is not UTF-8", work.display()))?
        .to_owned();
    let (env_remove, env) = environment(
        std::env::vars_os().map(|(key, _)| key),
        &config_root,
        &home,
        &random_token()?,
    );
    let launch = Launch {
        program: PROGRAM.into(),
        args: vec!["acp".into(), "--pure".into(), "--cwd".into(), cwd.clone()],
        env_remove,
        env,
        dir,
        cwd: work,
    };
    let version = run_bounded(launch.command().arg("--version"), probe_limit)
        .wrap_err("probing `opencode --version`")?;
    check_version(&version)?;
    let help = run_bounded(launch.command().args(["acp", "--help"]), probe_limit)
        .wrap_err("probing `opencode acp --help`")?;
    let missing: Vec<&str> = ["--pure", "--cwd"]
        .into_iter()
        .filter(|flag| !has_flag(&help, flag))
        .collect();
    if !missing.is_empty() {
        bail!(
            "installed opencode acp lacks required flags {}; upgrade it",
            missing.join(", ")
        );
    }
    Ok((Session { cwd, model }, launch))
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .open(path)
        .and_then(|mut file| file.write_all(bytes))
        .wrap_err_with(|| format!("writing {}", path.display()))
}

/// Variables to remove and to set for the child.
fn environment(
    inherited: impl Iterator<Item = OsString>,
    config_root: &Path,
    home: &Path,
    password: &str,
) -> (Vec<OsString>, Vec<(OsString, OsString)>) {
    let remove = inherited
        .filter(|key| {
            key.to_str()
                .is_some_and(|key| key.starts_with("OPENCODE_") && !KEPT_ENV.contains(&key))
        })
        .collect();
    let mut set: Vec<(OsString, OsString)> = vec![
        ("XDG_CONFIG_HOME".into(), config_root.into()),
        ("OPENCODE_TEST_HOME".into(), home.into()),
        ("OPENCODE_SERVER_PASSWORD".into(), password.into()),
        ("OPENCODE_PERMISSION".into(), r#"{"*":"deny"}"#.into()),
        ("OPENCODE_DB".into(), ":memory:".into()),
    ];
    for flag in [
        "OPENCODE_PURE",
        "OPENCODE_DISABLE_PROJECT_CONFIG",
        "OPENCODE_DISABLE_CLAUDE_CODE",
        "OPENCODE_DISABLE_EXTERNAL_SKILLS",
        "OPENCODE_DISABLE_AUTOUPDATE",
        "OPENCODE_DISABLE_AUTOCOMPACT",
        "OPENCODE_DISABLE_LSP_DOWNLOAD",
        "OPENCODE_EXPERIMENTAL_DISABLE_FILEWATCHER",
    ] {
        set.push((flag.into(), "1".into()));
    }
    (remove, set)
}

fn random_token() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).wrap_err("generating local server password")?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}

fn check_version(output: &str) -> Result<()> {
    let version = Regex::new(r"(\d+)\.(\d+)\.(\d+)")
        .expect("valid regex")
        .captures(output)
        .and_then(|caps| {
            let part = |i: usize| caps[i].parse::<u64>().ok();
            Some((part(1)?, part(2)?, part(3)?))
        })
        .ok_or_else(|| eyre!("cannot read opencode version from {:?}", output.trim()))?;
    if version < MIN_VERSION {
        let (a, b, c) = version;
        let (x, y, z) = MIN_VERSION;
        bail!("installed opencode {a}.{b}.{c} is older than the supported {x}.{y}.{z}; upgrade it");
    }
    Ok(())
}

/// The generated global config: one tool-free primary agent, nothing else.
fn isolation_config(carried: Map<String, Value>) -> Value {
    let mut agents = Map::new();
    for name in BUILTIN_AGENTS {
        agents.insert(name.to_owned(), json!({"disable": true}));
    }
    agents.insert(
        AGENT.to_owned(),
        json!({
            "mode": "primary",
            "description": "Extracts structured data from purchase records.",
            "prompt": SYSTEM_PROMPT,
            "permission": {"*": "deny"},
            "steps": 1,
        }),
    );
    let mut config = json!({
        "$schema": "https://opencode.ai/config.json",
        "plugin": [],
        "mcp": {},
        "instructions": [],
        "command": {},
        "share": "disabled",
        "autoupdate": false,
        "snapshot": false,
        "lsp": false,
        "formatter": false,
        "permission": {"*": "deny"},
        "tools": {"*": false},
        "compaction": {"auto": false, "prune": false},
        "default_agent": AGENT,
        "agent": agents,
    });
    let object = config.as_object_mut().expect("object literal");
    for (key, value) in carried {
        object.insert(key, value);
    }
    config
}

/// Reads model-access settings from the user's global OpenCode config.
fn user_settings(dir: &Path, home: Option<&Path>) -> Result<Map<String, Value>> {
    let mut carried = Map::new();
    for name in USER_CONFIG_FILES {
        let path = dir.join(name);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).wrap_err_with(|| format!("reading {}", path.display()));
            }
        };
        let Value::Object(mut file) = serde_json::from_str(&strip_jsonc(&text))
            .wrap_err_with(|| format!("parsing {}", path.display()))?
        else {
            bail!("{} is not a JSON object", path.display());
        };
        for key in CARRIED_KEYS {
            if let Some(value) = file.remove(key) {
                match carried.get_mut(key) {
                    Some(existing) => merge(existing, value),
                    None => {
                        carried.insert(key.to_owned(), value);
                    }
                }
            }
        }
    }
    for value in carried.values_mut() {
        absolutize_file_refs(value, dir, home);
    }
    Ok(carried)
}

/// Deep-merges objects; any other value replaces the existing one.
fn merge(base: &mut Value, over: Value) {
    match (base, over) {
        (Value::Object(base), Value::Object(over)) => {
            for (key, value) in over {
                match base.get_mut(&key) {
                    Some(existing) => merge(existing, value),
                    None => {
                        base.insert(key, value);
                    }
                }
            }
        }
        (base, over) => *base = over,
    }
}

/// `{file:…}` references resolve against the config file's directory and the
/// home directory, both of which differ in the isolated child.
fn absolutize_file_refs(value: &mut Value, dir: &Path, home: Option<&Path>) {
    match value {
        Value::String(text) if text.contains("{file:") => {
            let pattern = Regex::new(r"\{file:([^}]+)\}").expect("valid regex");
            let replaced = pattern.replace_all(text, |caps: &regex::Captures<'_>| {
                let target = &caps[1];
                let path = match (target.strip_prefix("~/"), home) {
                    (Some(rest), Some(home)) => home.join(rest),
                    _ if Path::new(target).is_absolute() => return caps[0].to_owned(),
                    (Some(_), None) => return caps[0].to_owned(),
                    (None, _) => dir.join(target),
                };
                format!("{{file:{}}}", path.display())
            });
            *text = replaced.into_owned();
        }
        Value::Array(items) => {
            for item in items {
                absolutize_file_refs(item, dir, home);
            }
        }
        Value::Object(map) => {
            for item in map.values_mut() {
                absolutize_file_refs(item, dir, home);
            }
        }
        _ => {}
    }
}

/// Removes `//` and `/* */` comments and trailing commas outside strings.
fn strip_jsonc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                out.push(c);
                while let Some(c) = chars.next() {
                    out.push(c);
                    match c {
                        '\\' => out.extend(chars.next()),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        out.push(c);
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut prev = '\0';
                for c in chars.by_ref() {
                    if prev == '*' && c == '/' {
                        break;
                    }
                    prev = c;
                }
                out.push(' ');
            }
            '}' | ']' => {
                let trimmed = out.trim_end_matches(char::is_whitespace).len();
                if out[..trimmed].ends_with(',') {
                    out.remove(trimmed - 1);
                }
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

/// Answers requests the agent sends to the client. No client capabilities
/// are advertised, so permission prompts are cancelled and anything else is
/// unknown.
pub(super) fn client_reply(frame: &Value) -> Option<Value> {
    let method = str_of(frame, "method")?;
    let id = frame.get("id")?;
    Some(if method == "session/request_permission" {
        json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": {"outcome": "cancelled"}}})
    } else {
        json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "method not found"}})
    })
}

/// A JSON-RPC error response.
#[derive(Debug)]
struct AcpError(String);

impl std::fmt::Display for AcpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl AcpError {
    fn from_frame(error: &Value) -> Self {
        let message = str_of(error, "message").unwrap_or("unknown error");
        Self(match error.get("code").and_then(Value::as_i64) {
            Some(code) => format!("{message} (code {code})"),
            None => message.to_owned(),
        })
    }
}

impl Worker {
    pub(super) fn acp_handshake(&mut self, deadline: Instant) -> Result<()> {
        let params = json!({
            "protocolVersion": ACP_VERSION,
            "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
            "clientInfo": {"name": env!("CARGO_PKG_NAME"), "version": env!("CARGO_PKG_VERSION")},
        });
        let result = self
            .acp_call("initialize", params, deadline, |_| {})?
            .map_err(|error| eyre!("opencode rejected initialize: {error}"))?;
        let version = result.get("protocolVersion").and_then(Value::as_u64);
        if version != Some(ACP_VERSION) {
            bail!("unsupported opencode ACP protocol version {version:?}; expected {ACP_VERSION}");
        }
        // A probe session validates the isolated agent and model without a model call.
        let session = self.acp_open(deadline)?;
        self.acp_close(&session, deadline)
    }

    pub(super) fn acp_ask(&mut self, prompt: &str) -> Result<String, Failure> {
        let deadline = Instant::now() + self.limits.ask;
        let session = self.acp_open(deadline).map_err(Failure::Fatal)?;
        let params = json!({
            "sessionId": session,
            "prompt": [{"type": "text", "text": prompt_message(prompt)}],
        });
        let mut turn = AcpTurn::new(&session);
        let response = self
            .acp_call("session/prompt", params, deadline, |update| {
                turn.on_update(update)
            })
            .map_err(Failure::Fatal)?;
        self.acp_close(&session, deadline).map_err(Failure::Fatal)?;
        turn.finish(response).map_err(Failure::Turn)
    }

    /// Starts a session, applies the model override and checks that the
    /// session runs the isolated agent with an available model.
    fn acp_open(&mut self, deadline: Instant) -> Result<String> {
        let Protocol::OpenCode(settings) = &self.protocol else {
            bail!("not an opencode worker");
        };
        let (cwd, model) = (settings.cwd.clone(), settings.model.clone());
        let created = self
            .acp_call(
                "session/new",
                json!({"cwd": cwd, "mcpServers": []}),
                deadline,
                |_| {},
            )?
            .map_err(|error| eyre!("opencode could not start a session: {error}"))?;
        let session = str_of(&created, "sessionId")
            .ok_or_else(|| eyre!("opencode session/new returned no sessionId"))?
            .to_owned();
        let mut options = created.get("configOptions").cloned().unwrap_or(Value::Null);
        if let Some(model) = &model {
            let params = json!({"sessionId": session, "configId": "model", "value": model});
            let result = self
                .acp_call("session/set_config_option", params, deadline, |_| {})?
                .map_err(|error| eyre!("opencode cannot use model {model:?}: {error}"))?;
            options = result.get("configOptions").cloned().unwrap_or(Value::Null);
        }
        verify_options(&options, model.as_deref())?;
        Ok(session)
    }

    fn acp_close(&mut self, session: &str, deadline: Instant) -> Result<()> {
        // A rejected close leaves only an idle in-memory session behind.
        let _ = self.acp_call(
            "session/close",
            json!({"sessionId": session}),
            deadline,
            |_| {},
        )?;
        Ok(())
    }

    /// Sends one request and waits for its response, passing `session/update`
    /// notifications to `on_update`. The outer error is a transport failure.
    fn acp_call(
        &mut self,
        method: &str,
        params: Value,
        deadline: Instant,
        mut on_update: impl FnMut(&Value),
    ) -> Result<Result<Value, AcpError>> {
        let id = self.next_id();
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.write_line(&super::encode(&request)?)?;
        loop {
            let frame = self.next_frame(deadline)?;
            if let Some(kind) = str_of(&frame, "method") {
                if kind == "session/update" && frame.get("id").is_none() {
                    on_update(frame.get("params").unwrap_or(&Value::Null));
                }
                continue;
            }
            if str_of(&frame, "id") != Some(id.as_str()) {
                continue;
            }
            if let Some(error) = frame.get("error") {
                return Ok(Err(AcpError::from_frame(error)));
            }
            return Ok(Ok(frame.get("result").cloned().unwrap_or(Value::Null)));
        }
    }
}

fn option<'a>(options: &'a Value, id: &str) -> Option<&'a Value> {
    options
        .as_array()?
        .iter()
        .find(|option| str_of(option, "id") == Some(id))
}

fn values(option: &Value) -> Vec<&str> {
    option
        .get("options")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| str_of(item, "value"))
                .collect()
        })
        .unwrap_or_default()
}

/// Checks a session's config options: the isolated agent must be the only
/// mode, and the model must be available (and match any override).
fn verify_options(options: &Value, model: Option<&str>) -> Result<()> {
    let mode = option(options, "mode");
    let isolated = mode
        .is_some_and(|mode| str_of(mode, "currentValue") == Some(AGENT) && values(mode) == [AGENT]);
    if !isolated {
        bail!("opencode did not apply the isolated tool-free agent configuration");
    }
    let current = option(options, "model").and_then(|option| {
        let current = str_of(option, "currentValue")?;
        values(option).contains(&current).then_some(current)
    });
    let Some(current) = current else {
        bail!("opencode has no model available; log in with `opencode auth login` or set `model`");
    };
    if let Some(model) = model
        && current != model
        && !model
            .strip_prefix(current)
            .is_some_and(|variant| variant.starts_with('/'))
    {
        bail!("opencode selected model {current:?} instead of {model:?}");
    }
    Ok(())
}

/// Collects one prompt's streamed reply.
struct AcpTurn<'a> {
    session: &'a str,
    /// Assistant text per message id, in arrival order.
    messages: Vec<(Option<String>, String)>,
    tool_calls: Vec<String>,
}

impl<'a> AcpTurn<'a> {
    fn new(session: &'a str) -> Self {
        Self {
            session,
            messages: Vec::new(),
            tool_calls: Vec::new(),
        }
    }

    fn on_update(&mut self, params: &Value) {
        if str_of(params, "sessionId") != Some(self.session) {
            return;
        }
        let Some(update) = params.get("update") else {
            return;
        };
        match str_of(update, "sessionUpdate") {
            Some("agent_message_chunk") => {
                let Some(content) = update.get("content") else {
                    return;
                };
                if str_of(content, "type") != Some("text") {
                    return;
                }
                let text = str_of(content, "text").unwrap_or_default();
                let id = str_of(update, "messageId");
                match self.messages.last_mut() {
                    Some((last, buffer)) if last.as_deref() == id => buffer.push_str(text),
                    _ => self.messages.push((id.map(str::to_owned), text.to_owned())),
                }
            }
            Some("tool_call") => self.tool_calls.push(
                str_of(update, "title")
                    .or_else(|| str_of(update, "kind"))
                    .unwrap_or("unknown")
                    .to_owned(),
            ),
            _ => {}
        }
    }

    fn finish(self, response: Result<Value, AcpError>) -> Result<String> {
        let result = response.map_err(|error| eyre!("model turn failed: {error}"))?;
        if !self.tool_calls.is_empty() {
            bail!(
                "model attempted a tool call ({}); no tools are available",
                self.tool_calls.join(", ")
            );
        }
        match str_of(&result, "stopReason") {
            Some("end_turn") => {}
            Some("max_tokens") => bail!("model reply was truncated at the output token limit"),
            Some("cancelled") => bail!("model turn was aborted"),
            Some("refusal") => bail!("model refused to answer"),
            other => bail!("model turn ended with stop reason {other:?}"),
        }
        let text = self
            .messages
            .into_iter()
            .next_back()
            .map(|(_, text)| text)
            .unwrap_or_default();
        if text.trim().is_empty() {
            bail!("model returned an empty reply");
        }
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(mode: &[&str], current_mode: &str, models: &[&str], current_model: &str) -> Value {
        let list = |values: &[&str]| -> Vec<Value> {
            values
                .iter()
                .map(|v| json!({"value": v, "name": v}))
                .collect()
        };
        json!([
            {"id": "model", "currentValue": current_model, "options": list(models)},
            {"id": "mode", "currentValue": current_mode, "options": list(mode)},
        ])
    }

    #[test]
    fn jsonc_comments_and_trailing_commas_are_removed_outside_strings() {
        let text = r#"{
            // line comment
            "url": "http://x//y", /* block */ "s": "a\"/*b*/",
            "list": [1, 2,],
        }"#;
        let value: Value = serde_json::from_str(&strip_jsonc(text)).expect("valid JSON");
        assert_eq!(
            value,
            json!({"url": "http://x//y", "s": "a\"/*b*/", "list": [1, 2]})
        );
    }

    #[test]
    fn user_settings_carry_only_model_access_and_resolve_file_refs() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("opencode.json"),
            r#"{"model": "a/b", "plugin": ["evil"], "mcp": {"x": {}}, "instructions": ["i.md"],
                "provider": {"p": {"options": {"apiKey": "{file:key.txt}", "baseURL": "u1"}}}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("opencode.jsonc"),
            "{ // override\n \"provider\": {\"p\": {\"options\": {\"baseURL\": \"u2\", \"h\": \"{file:~/k}\"}}},}",
        )
        .unwrap();
        let carried = user_settings(dir.path(), Some(Path::new("/home/u"))).expect("parsed");
        assert_eq!(
            carried.keys().map(String::as_str).collect::<Vec<_>>(),
            ["model", "provider"]
        );
        let options = &carried["provider"]["p"]["options"];
        assert_eq!(options["baseURL"], "u2");
        assert_eq!(
            options["apiKey"],
            format!("{{file:{}}}", dir.path().join("key.txt").display())
        );
        assert_eq!(options["h"], "{file:/home/u/k}");
        assert!(
            user_settings(&dir.path().join("absent"), None)
                .unwrap()
                .is_empty()
        );
        std::fs::write(dir.path().join("config.json"), "{not json").unwrap();
        assert!(user_settings(dir.path(), None).is_err());
    }

    #[test]
    fn isolation_config_denies_tools_and_disables_builtin_agents() {
        let mut carried = Map::new();
        carried.insert("model".into(), json!("a/b"));
        let config = isolation_config(carried);
        assert_eq!(config["permission"], json!({"*": "deny"}));
        assert_eq!(config["default_agent"], AGENT);
        assert_eq!(config["agent"][AGENT]["permission"], json!({"*": "deny"}));
        assert_eq!(config["agent"][AGENT]["prompt"], SYSTEM_PROMPT);
        for name in BUILTIN_AGENTS {
            assert_eq!(config["agent"][name]["disable"], true, "{name}");
        }
        assert_eq!(config["plugin"], json!([]));
        assert_eq!(config["model"], "a/b");
    }

    #[test]
    fn environment_drops_inherited_opencode_overrides() {
        let inherited = [
            "OPENCODE_CONFIG",
            "OPENCODE_API_KEY",
            "PATH",
            "OPENCODE_ENABLE_EXA",
        ]
        .map(OsString::from);
        let (remove, set) = environment(
            inherited.into_iter(),
            Path::new("/c"),
            Path::new("/h"),
            "pw",
        );
        assert_eq!(
            remove,
            ["OPENCODE_CONFIG", "OPENCODE_ENABLE_EXA"].map(OsString::from)
        );
        let get = |key: &str| {
            set.iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.to_str().unwrap().to_owned())
        };
        assert_eq!(get("XDG_CONFIG_HOME").as_deref(), Some("/c"));
        assert_eq!(get("OPENCODE_TEST_HOME").as_deref(), Some("/h"));
        assert_eq!(get("OPENCODE_DB").as_deref(), Some(":memory:"));
        assert_eq!(get("OPENCODE_PURE").as_deref(), Some("1"));
        assert_eq!(get("OPENCODE_DISABLE_PROJECT_CONFIG").as_deref(), Some("1"));
        assert_eq!(get("OPENCODE_SERVER_PASSWORD").as_deref(), Some("pw"));
    }

    #[test]
    fn random_tokens_are_long_and_distinct() {
        let (a, b) = (random_token().unwrap(), random_token().unwrap());
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
    }

    #[test]
    fn version_must_be_supported() {
        assert!(check_version("1.19.5\n").is_ok());
        assert!(check_version("opencode 2.0.1").is_ok());
        assert!(check_version("1.19.4").is_err());
        assert!(check_version("0.99.0").is_err());
        assert!(check_version("dev").is_err());
    }

    #[test]
    fn options_require_isolated_agent_and_available_model() {
        let ok = options(&[AGENT], AGENT, &["a/b", "c/d"], "a/b");
        assert!(verify_options(&ok, None).is_ok());
        assert!(verify_options(&ok, Some("a/b")).is_ok());
        assert!(verify_options(&ok, Some("a/b/high")).is_ok());
        assert!(verify_options(&ok, Some("c/d")).is_err());
        assert!(verify_options(&ok, Some("a/bc")).is_err());

        let leaked = options(&[AGENT, "build"], AGENT, &["a/b"], "a/b");
        assert!(format!("{:#}", verify_options(&leaked, None).unwrap_err()).contains("isolated"));
        let other = options(&["build"], "build", &["a/b"], "a/b");
        assert!(verify_options(&other, None).is_err());
        let none = options(&[AGENT], AGENT, &[], "unknown/unknown");
        assert!(format!("{:#}", verify_options(&none, None).unwrap_err()).contains("no model"));
        assert!(verify_options(&Value::Null, None).is_err());
    }

    fn chunk(session: &str, message: &str, text: &str) -> Value {
        json!({"sessionId": session, "update": {
            "sessionUpdate": "agent_message_chunk", "messageId": message,
            "content": {"type": "text", "text": text}}})
    }

    #[test]
    fn turn_returns_last_message_of_its_session() {
        let mut turn = AcpTurn::new("s1");
        for update in [
            chunk("s1", "m1", "partial"),
            chunk("s2", "m9", "other session"),
            json!({"sessionId": "s1", "update": {"sessionUpdate": "agent_thought_chunk",
                   "content": {"type": "text", "text": "thinking"}}}),
            chunk("s1", "m2", "{\"a\":"),
            chunk("s1", "m2", "1}"),
        ] {
            turn.on_update(&update);
        }
        let text = turn.finish(Ok(json!({"stopReason": "end_turn"})));
        assert_eq!(text.expect("ok"), "{\"a\":1}");
    }

    #[test]
    fn turn_failures_are_reported() {
        let finish = |updates: &[Value], response: Result<Value, AcpError>| {
            let mut turn = AcpTurn::new("s1");
            for update in updates {
                turn.on_update(update);
            }
            format!("{:#}", turn.finish(response).expect_err("fails"))
        };
        let reply = [chunk("s1", "m1", "{}")];
        assert!(finish(&reply, Ok(json!({"stopReason": "max_tokens"}))).contains("truncated"));
        assert!(finish(&reply, Ok(json!({"stopReason": "cancelled"}))).contains("aborted"));
        assert!(finish(&[], Ok(json!({"stopReason": "end_turn"}))).contains("empty"));
        assert!(
            finish(&reply, Err(AcpError("auth required (code -32000)".into())))
                .contains("auth required")
        );
        let tool =
            json!({"sessionId": "s1", "update": {"sessionUpdate": "tool_call", "title": "bash"}});
        assert!(
            finish(
                &[tool, reply[0].clone()],
                Ok(json!({"stopReason": "end_turn"}))
            )
            .contains("tool call (bash)")
        );
    }

    #[test]
    fn client_requests_are_refused() {
        let permission = client_reply(&json!({"jsonrpc": "2.0", "id": 7,
            "method": "session/request_permission", "params": {}}));
        assert_eq!(
            permission.unwrap()["result"]["outcome"]["outcome"],
            "cancelled"
        );
        let read =
            client_reply(&json!({"jsonrpc": "2.0", "id": "x", "method": "fs/read_text_file"}));
        assert_eq!(read.unwrap()["error"]["code"], -32601);
        assert!(client_reply(&json!({"jsonrpc": "2.0", "method": "session/update"})).is_none());
        assert!(client_reply(&json!({"jsonrpc": "2.0", "id": 1, "result": {}})).is_none());
    }

    #[cfg(unix)]
    mod process {
        use super::*;
        use crate::rpc::Limits;

        fn spawn(script: &str, model: Option<&str>) -> Result<Worker> {
            let launch = Launch::plain("sh", vec!["-c".to_owned(), script.to_owned()])?;
            let session = Session {
                cwd: "/work".to_owned(),
                model: model.map(str::to_owned),
            };
            let limits = Limits {
                help: Duration::from_secs(5),
                startup: Duration::from_secs(5),
                ask: Duration::from_secs(5),
                shutdown: Duration::from_millis(500),
            };
            Worker::spawn(Protocol::OpenCode(session), "fake", launch, limits)
        }

        const OPTIONS: &str = r#"[{"id":"model","currentValue":"a/b","options":[{"value":"a/b"}]},{"id":"mode","currentValue":"extract","options":[{"value":"extract"}]}]"#;

        #[test]
        fn worker_handshakes_and_answers_in_fresh_sessions() {
            let script = format!(
                r#"
read -r l; case "$l" in *'"method":"initialize"'*) ;; *) exit 9;; esac
echo '{{"jsonrpc":"2.0","id":"req-1","result":{{"protocolVersion":1}}}}'
read -r l; case "$l" in *'"cwd":"/work"'*'"mcpServers":[]'*) ;; *) exit 10;; esac
echo '{{"jsonrpc":"2.0","id":"req-2","result":{{"sessionId":"s1","configOptions":{OPTIONS}}}}}'
read -r l; case "$l" in *'"method":"session/close"'*'"s1"'*) ;; *) exit 11;; esac
echo '{{"jsonrpc":"2.0","id":"req-3","result":{{}}}}'
read -r l; echo '{{"jsonrpc":"2.0","id":"req-4","result":{{"sessionId":"s2","configOptions":{OPTIONS}}}}}'
read -r l; case "$l" in *'"method":"session/prompt"'*'Task:\n/cmd'*) ;; *) exit 12;; esac
echo '{{"jsonrpc":"2.0","id":0,"method":"session/request_permission","params":{{}}}}'
read -r l; case "$l" in *'"cancelled"'*) ;; *) exit 13;; esac
echo '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"s2","update":{{"sessionUpdate":"agent_message_chunk","messageId":"m","content":{{"type":"text","text":"[1"}}}}}}}}'
echo '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"s2","update":{{"sessionUpdate":"agent_message_chunk","messageId":"m","content":{{"type":"text","text":"]"}}}}}}}}'
echo '{{"jsonrpc":"2.0","id":"req-5","result":{{"stopReason":"end_turn"}}}}'
read -r l; echo '{{"jsonrpc":"2.0","id":"req-6","result":{{}}}}'
read -r l; echo '{{"jsonrpc":"2.0","id":"req-7","result":{{"sessionId":"s3","configOptions":{OPTIONS}}}}}'
read -r l; echo '{{"jsonrpc":"2.0","id":"req-8","error":{{"code":-32000,"message":"provider authentication required"}}}}'
read -r l; echo '{{"jsonrpc":"2.0","id":"req-9","result":{{}}}}'
read -r l
"#
            );
            let mut worker = spawn(&script, None).expect("start");
            assert_eq!(worker.ask("/cmd").expect("first ask"), "[1]");
            let error = format!("{:#}", worker.ask("Extract").expect_err("auth error"));
            assert!(error.contains("authentication required"), "{error}");
        }

        #[test]
        fn startup_rejects_unknown_models_and_leaked_agents() {
            let script = format!(
                r#"
read -r l; echo '{{"jsonrpc":"2.0","id":"req-1","result":{{"protocolVersion":1}}}}'
read -r l; echo '{{"jsonrpc":"2.0","id":"req-2","result":{{"sessionId":"s1","configOptions":{OPTIONS}}}}}'
read -r l; case "$l" in *'"configId":"model"'*'"value":"x/y"'*) ;; *) exit 9;; esac
echo '{{"jsonrpc":"2.0","id":"req-3","error":{{"code":-32602,"message":"Invalid params: model not found: x/y"}}}}'
read -r l
"#
            );
            let error = format!("{:#}", spawn(&script, Some("x/y")).err().expect("fails"));
            assert!(error.contains("model not found"), "{error}");

            let leaked = OPTIONS.replace(
                r#"[{"value":"extract"}]"#,
                r#"[{"value":"extract"},{"value":"build"}]"#,
            );
            let script = format!(
                r#"
read -r l; echo '{{"jsonrpc":"2.0","id":"req-1","result":{{"protocolVersion":1}}}}'
read -r l; echo '{{"jsonrpc":"2.0","id":"req-2","result":{{"sessionId":"s1","configOptions":{leaked}}}}}'
read -r l
"#
            );
            let error = format!("{:#}", spawn(&script, None).err().expect("fails"));
            assert!(error.contains("isolated"), "{error}");

            let script = r#"read -r l; echo '{"jsonrpc":"2.0","id":"req-1","result":{"protocolVersion":2}}'; read -r l"#;
            let error = format!("{:#}", spawn(script, None).err().expect("fails"));
            assert!(error.contains("protocol version"), "{error}");
        }
    }
}
