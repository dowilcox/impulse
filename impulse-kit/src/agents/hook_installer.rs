//! Edits agent configuration so the agent tells Impulse what it's doing:
//! Claude Code hooks in settings.json, Codex's `notify` program and its
//! Stop hook in config.toml, a plugin folder in opencode's plugins folder, an
//! extension file in Pi's extensions folder, and Antigravity's named hook
//! in its global hooks.json. Every hook calls the bundled CLI through
//! $IMPULSE_CLI, which only Impulse terminals set: anywhere else the hook is
//! a no-op.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value};

/// The Claude Code events Impulse listens to, each with the tools a tool
/// event is limited to: before shell commands (a merge of a branch still
/// being worked on asks first), before edits (one that would overwrite a
/// subagent's is stopped once) and after edits and shell commands (notes
/// about files other tasks change, and dependencies that changed), and
/// around subagents (Agent, `Task` in older versions: which ones run, and
/// notes when they share a checkout). StopFailure ends a turn an API error
/// stopped, which sends no Stop; PermissionRequest reports approval prompts
/// immediately (before Claude Code's 6 s Notification); SessionEnd reports
/// when a session exits or clears.
pub const CLAUDE_HOOKS: [(&str, Option<&str>); 11] = [
    ("SessionStart", None),
    ("SessionEnd", None),
    ("UserPromptSubmit", None),
    ("Notification", None),
    ("PermissionRequest", None),
    ("Stop", None),
    ("StopFailure", None),
    (
        "PreToolUse",
        Some("Edit|Write|MultiEdit|NotebookEdit|Bash|Agent|Task"),
    ),
    (
        "PostToolUse",
        Some("Edit|Write|MultiEdit|NotebookEdit|Bash|Agent|Task"),
    ),
    ("SubagentStart", None),
    ("SubagentStop", None),
];

pub fn claude_events() -> Vec<&'static str> {
    CLAUDE_HOOKS.iter().map(|(event, _)| *event).collect()
}

/// Whether Impulse's hooks (or its plugin, or its MCP server) are in an
/// agent's configuration: all of them, some or an older version
/// (installed by an older Impulse), or none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    NotInstalled,
    Outdated,
    Installed,
}

/// The shell command each Claude Code hook runs.
pub const CLAUDE_COMMAND: &str = r#"[ -n "$IMPULSE_CLI" ] && "$IMPULSE_CLI" hook claude || true"#;

/// Codex appends its notification JSON as the last argument.
pub const CODEX_NOTIFY: [&str; 4] = [
    "sh",
    "-c",
    r#"[ -n "$IMPULSE_CLI" ] && "$IMPULSE_CLI" hook codex "$1" || true"#,
    "impulse-hook",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallError {
    /// The existing file isn't the JSON/TOML shape expected.
    Unreadable(String),
    /// The place is taken: Codex already runs another notify program, or
    /// something Impulse didn't write is where its entry would go.
    InUse(String),
}

impl std::fmt::Display for InstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InstallError::Unreadable(message) | InstallError::InUse(message) => {
                f.write_str(message)
            }
        }
    }
}

impl std::error::Error for InstallError {}

// Claude Code (settings.json)

fn settings_object(json: Option<&[u8]>) -> Option<Map<String, Value>> {
    match serde_json::from_slice(json?).ok()? {
        Value::Object(object) => Some(object),
        _ => None,
    }
}

/// An array whose items are all objects, as Swift's `as? [[String: Any]]`
/// reads one.
fn objects(value: Option<&Value>) -> Option<Vec<&Map<String, Value>>> {
    value?.as_array()?.iter().map(Value::as_object).collect()
}

fn is_our_claude_entry(entry: &Map<String, Value>) -> bool {
    objects(entry.get("hooks")).is_some_and(|hooks| {
        hooks
            .iter()
            .any(|hook| hook.get("command").and_then(Value::as_str) == Some(CLAUDE_COMMAND))
    })
}

pub fn claude_hooks_installed(json: Option<&[u8]>) -> bool {
    claude_hook_status(json) == Status::Installed
}

pub fn claude_hook_status(json: Option<&[u8]>) -> Status {
    let Some(settings) = settings_object(json) else {
        return Status::NotInstalled;
    };
    let Some(hooks) = settings.get("hooks").and_then(Value::as_object) else {
        return Status::NotInstalled;
    };
    let ours = |event: &str| -> Vec<&Map<String, Value>> {
        objects(hooks.get(event))
            .unwrap_or_default()
            .into_iter()
            .filter(|entry| is_our_claude_entry(entry))
            .collect()
    };
    let present = CLAUDE_HOOKS
        .iter()
        .filter(|(event, _)| !ours(event).is_empty())
        .count();
    // An older Impulse's entry may listen to fewer tools.
    let current = CLAUDE_HOOKS
        .iter()
        .filter(|(event, matcher)| {
            ours(event)
                .iter()
                .any(|entry| entry.get("matcher").and_then(Value::as_str) == *matcher)
        })
        .count();
    if present == 0 {
        Status::NotInstalled
    } else if current == CLAUDE_HOOKS.len() {
        Status::Installed
    } else {
        Status::Outdated
    }
}

/// settings.json with Impulse's hooks added (other settings and hooks
/// kept). Already-installed hooks aren't duplicated, and get the tools an
/// older Impulse's didn't listen to.
pub fn installing_claude_hooks(json: Option<&[u8]>) -> Result<Vec<u8>, InstallError> {
    let mut settings = Map::new();
    if let Some(json) = json.filter(|j| !j.is_empty()) {
        settings = settings_object(Some(json))
            .ok_or_else(|| InstallError::Unreadable("settings.json isn't a JSON object".into()))?;
    }
    let mut hooks = match settings.remove("hooks") {
        None => Map::new(),
        Some(Value::Object(hooks)) => hooks,
        Some(_) => return Err(InstallError::Unreadable("\"hooks\" isn't an object".into())),
    };
    for (event, matcher) in CLAUDE_HOOKS {
        let mut entries: Vec<Value> = match objects(hooks.get(event)) {
            Some(entries) => entries
                .into_iter()
                .map(|entry| {
                    let mut entry = entry.clone();
                    if let Some(matcher) = matcher.filter(|_| is_our_claude_entry(&entry)) {
                        entry.insert("matcher".into(), Value::from(matcher));
                    }
                    Value::Object(entry)
                })
                .collect(),
            None => Vec::new(),
        };
        if !entries
            .iter()
            .filter_map(Value::as_object)
            .any(is_our_claude_entry)
        {
            let mut entry = json!({ "hooks": [{ "type": "command", "command": CLAUDE_COMMAND }] });
            if let Some(matcher) = matcher {
                entry["matcher"] = Value::from(matcher);
            }
            entries.push(entry);
        }
        hooks.insert(event.into(), Value::Array(entries));
    }
    settings.insert("hooks".into(), Value::Object(hooks));
    Ok(serialize(Value::Object(settings)))
}

/// settings.json without Impulse's hooks (empty events and an empty "hooks"
/// object are removed).
pub fn removing_claude_hooks(json: &[u8]) -> Result<Vec<u8>, InstallError> {
    let mut settings = settings_object(Some(json))
        .ok_or_else(|| InstallError::Unreadable("settings.json isn't a JSON object".into()))?;
    let Some(Value::Object(hooks)) = settings.get("hooks").cloned() else {
        return Ok(json.to_vec());
    };
    let mut kept_hooks = Map::new();
    for (event, value) in hooks {
        let Some(entries) = objects(Some(&value)) else {
            kept_hooks.insert(event, value);
            continue;
        };
        let kept: Vec<Value> = entries
            .into_iter()
            .filter_map(|entry| {
                let Some(inner) = objects(entry.get("hooks")) else {
                    return Some(Value::Object(entry.clone()));
                };
                let inner: Vec<Value> = inner
                    .into_iter()
                    .filter(|hook| {
                        hook.get("command").and_then(Value::as_str) != Some(CLAUDE_COMMAND)
                    })
                    .map(|hook| Value::Object(hook.clone()))
                    .collect();
                if inner.is_empty() {
                    return None;
                }
                let mut copy = entry.clone();
                copy.insert("hooks".into(), Value::Array(inner));
                Some(Value::Object(copy))
            })
            .collect();
        if !kept.is_empty() {
            kept_hooks.insert(event, Value::Array(kept));
        }
    }
    if kept_hooks.is_empty() {
        settings.remove("hooks");
    } else {
        settings.insert("hooks".into(), Value::Object(kept_hooks));
    }
    Ok(serialize(Value::Object(settings)))
}

/// Pretty JSON with sorted keys and a final newline, byte for byte as the
/// Swift app writes it (`JSONSerialization`), so a file either app wrote
/// isn't rewritten by the other.
pub(crate) fn serialize(value: Value) -> Vec<u8> {
    let mut data = super::foundation_json::pretty(&value).into_bytes();
    data.push(b'\n');
    data
}

// Codex (config.toml)

pub fn codex_notify_installed(toml: Option<&str>) -> bool {
    toml.is_some_and(|text| {
        text.split('\n')
            .any(|l| crate::git::trim_blanks(l).starts_with("notify") && l.contains("hook codex"))
    })
}

/// Codex's Stop hook: at a turn's end it reports what Codex said (the
/// reply to another agent's message) and answers with any message waiting,
/// which keeps Codex going (`{"decision":"block","reason":…}`). Codex runs
/// it through the user's shell once they've trusted it (/hooks).
pub const CODEX_STOP_COMMAND: &str =
    r#"[ -n "$IMPULSE_CLI" ] && "$IMPULSE_CLI" hook codex Stop || true"#;

const CODEX_STOP_COMMENT: &str = "# Gives Codex other agents' messages when a turn ends, and tells Impulse what it said (no-op outside Impulse).";

fn codex_stop_table() -> String {
    format!(
        "{CODEX_STOP_COMMENT}\n[[hooks.Stop]]\n[[hooks.Stop.hooks]]\ntype = \"command\"\ncommand = '{CODEX_STOP_COMMAND}'\ntimeout = 30\n"
    )
}

pub fn codex_stop_hook_installed(toml: Option<&str>) -> bool {
    toml.is_some_and(|text| text.contains("hook codex Stop"))
}

/// Codex's hooks: the Stop hook installed (with Impulse's notify program,
/// unless another holds the place), only the notify program an older
/// Impulse added, or neither.
pub fn codex_hook_status(toml: Option<&str>) -> Status {
    if codex_stop_hook_installed(toml) {
        Status::Installed
    } else if codex_notify_installed(toml) {
        Status::Outdated
    } else {
        Status::NotInstalled
    }
}

/// config.toml with Impulse's notify program (when no other is set) and
/// its Stop hook, a table at the end. Refuses when the hooks it has can't
/// take another `[[hooks.Stop]]`.
pub fn installing_codex_hooks(toml: Option<&str>) -> Result<String, InstallError> {
    let mut text = toml.unwrap_or("").to_string();
    if !codex_notify_installed(Some(&text)) {
        match installing_codex_notify(Some(&text)) {
            Ok(installed) => text = installed,
            // Another notify program: the Stop hook reports turns alone.
            Err(InstallError::InUse(_)) => {}
            Err(failure) => return Err(failure),
        }
    }
    if codex_stop_hook_installed(Some(&text)) {
        return Ok(text);
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    let added = if text.is_empty() {
        codex_stop_table()
    } else {
        format!("{text}\n{}", codex_stop_table())
    };
    if added.parse::<toml::Table>().is_err() {
        return Err(if text.parse::<toml::Table>().is_ok() {
            InstallError::InUse(
                "config.toml sets Codex's hooks in a way Impulse can't add to; add its Stop hook by hand".into(),
            )
        } else {
            InstallError::Unreadable("config.toml isn't valid TOML".into())
        });
    }
    Ok(added)
}

/// config.toml without Impulse's notify line and Stop hook (each with its
/// comment and the blank line installing added). Anything else stays.
pub fn removing_codex_hooks(toml: &str) -> String {
    let text = removing_codex_notify(toml);
    let mut lines: Vec<&str> = text.split('\n').collect();
    let Some(command) = lines.iter().position(|l| l.contains("hook codex Stop")) else {
        return text;
    };
    let expected = [
        "[[hooks.Stop]]",
        "[[hooks.Stop.hooks]]",
        "type = \"command\"",
    ];
    if command < 3 || (0..3).any(|i| crate::git::trim_blanks(lines[command - 3 + i]) != expected[i])
    {
        return text;
    }
    let mut start = command - 3;
    if start > 0 && lines[start - 1] == CODEX_STOP_COMMENT {
        start -= 1;
    }
    let mut end = command + 1;
    if lines
        .get(end)
        .is_some_and(|l| crate::git::trim_blanks(l).starts_with("timeout"))
    {
        end += 1;
    }
    if start > 0 && lines[start - 1].is_empty() {
        start -= 1;
    }
    lines.drain(start..end);
    lines.join("\n")
}

const CODEX_COMMENT: &str = "# Tells Impulse when Codex finishes a turn (no-op outside Impulse).";

/// config.toml with Impulse as the `notify` program. Top-level keys must
/// come before any table, so it's added at the top. Refuses when another
/// notify program is configured.
pub fn installing_codex_notify(toml: Option<&str>) -> Result<String, InstallError> {
    let text = toml.unwrap_or("");
    if codex_notify_installed(Some(text)) {
        return Ok(text.to_string());
    }
    let has_notify = text
        .split(['\n', '\r'])
        .any(|line| crate::git::trim_blanks(line).starts_with("notify") && line.contains('='));
    if has_notify {
        return Err(InstallError::InUse(
            "config.toml already sets notify; add Impulse's command by hand".into(),
        ));
    }
    let array = CODEX_NOTIFY
        .iter()
        .map(|part| format!("\"{}\"", part.replace('\\', "\\\\").replace('"', "\\\"")))
        .collect::<Vec<_>>()
        .join(", ");
    let line = format!("{CODEX_COMMENT}\nnotify = [{array}]\n");
    Ok(if text.is_empty() {
        line
    } else {
        format!("{line}\n{text}")
    })
}

/// config.toml without Impulse's `notify` line, the comment above it and
/// the blank line installing put after it. Another program's `notify` is
/// left alone.
pub fn removing_codex_notify(toml: &str) -> String {
    let mut lines: Vec<&str> = toml.split('\n').collect();
    let Some(mut index) = lines
        .iter()
        .position(|l| crate::git::trim_blanks(l).starts_with("notify") && l.contains("hook codex"))
    else {
        return toml.to_string();
    };
    lines.remove(index);
    if index > 0 && lines[index - 1] == CODEX_COMMENT {
        index -= 1;
        lines.remove(index);
    }
    if index == 0 && lines.len() > 1 && lines[0].is_empty() {
        lines.remove(0);
    }
    lines.join("\n")
}

// opencode (a plugin folder)

/// Impulse's plugin: a folder in opencode's plugins folder. opencode loads
/// its server.js in its background service and its tui.js in each terminal
/// running opencode (rpc.js is how the two talk).
pub const OPENCODE_PLUGIN_FOLDER: &str = "impulse";

/// The single-file plugin Impulse installed for opencode 1, which opencode
/// 2 can't load: installing the folder removes it.
pub const OPENCODE_LEGACY_PLUGIN_NAME: &str = "impulse.js";

/// Each file's first line, which tells an older version of it from a file
/// that isn't Impulse's.
pub const OPENCODE_PLUGIN_MARKER: &str = "// Impulse's opencode plugin";

/// The plugin's files by name, from `resources/agents/opencode-plugin/`
/// (each replaced or removed as a whole).
pub fn opencode_plugin_files() -> BTreeMap<String, String> {
    [
        (
            "rpc.js",
            include_str!("../../resources/agents/opencode-plugin/rpc.js"),
        ),
        (
            "server.js",
            include_str!("../../resources/agents/opencode-plugin/server.js"),
        ),
        (
            "tui.js",
            include_str!("../../resources/agents/opencode-plugin/tui.js"),
        ),
    ]
    .into_iter()
    .map(|(name, text)| (name.to_string(), text.to_string()))
    .collect()
}

/// What's in opencode's plugins folder: the files in Impulse's folder, by
/// name, and the older single-file plugin (`None` when there's none).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OpencodePlugin {
    pub files: BTreeMap<String, String>,
    pub legacy: Option<String>,
}

impl OpencodePlugin {
    /// Whether the single-file plugin is Impulse's.
    pub fn legacy_is_impulses(&self) -> bool {
        self.legacy.as_deref().is_some_and(is_opencode_plugin_file)
    }
}

/// Whether a file in opencode's plugins folder is one of Impulse's (this
/// version's or an older one's).
pub fn is_opencode_plugin_file(text: &str) -> bool {
    text.starts_with(OPENCODE_PLUGIN_MARKER)
}

/// Whether `found` is this version of the plugin, an older one (an older
/// folder, or the single file opencode 1 loaded), or not there (or not
/// Impulse's).
pub fn opencode_plugin_status(found: &OpencodePlugin) -> Status {
    if found.files == opencode_plugin_files() && !found.legacy_is_impulses() {
        return Status::Installed;
    }
    let older = found.legacy_is_impulses()
        || found
            .files
            .values()
            .any(|text| is_opencode_plugin_file(text));
    if older {
        Status::Outdated
    } else {
        Status::NotInstalled
    }
}

/// The files to write into Impulse's folder; refuses a folder holding a
/// file that isn't Impulse's.
pub fn installing_opencode_plugin(
    found: &OpencodePlugin,
) -> Result<BTreeMap<String, String>, InstallError> {
    if let Some((theirs, _)) = found
        .files
        .iter()
        .find(|(_, text)| !is_opencode_plugin_file(text))
    {
        return Err(InstallError::InUse(format!(
            "{OPENCODE_PLUGIN_FOLDER}/{theirs} in opencode's plugins folder isn't Impulse's; rename or remove the \
             {OPENCODE_PLUGIN_FOLDER} folder first"
        )));
    }
    Ok(opencode_plugin_files())
}

/// The plugin's files as one text, each under its path, for the preview.
pub fn opencode_plugin_text(found: &OpencodePlugin) -> String {
    let mut parts: Vec<String> = found
        .files
        .iter()
        .map(|(name, text)| format!("// {OPENCODE_PLUGIN_FOLDER}/{name}\n{text}"))
        .collect();
    if let Some(legacy) = &found.legacy {
        parts.push(format!("// {OPENCODE_LEGACY_PLUGIN_NAME}\n{legacy}"));
    }
    parts.join("\n")
}

// Pi and Oh My Pi (an extension file)

/// Impulse's extension, in Pi's extensions folder (`<Pi's folder>/extensions`,
/// `pi_agent_directory`): Pi loads it in each terminal running Pi. It
/// reports Pi's state, reads Impulse's answers, and gives Pi Impulse's
/// tools as its own, so Pi needs no MCP server entry. Oh My Pi (`omp`,
/// Pi's fork) loads the same file from its own folder
/// (`omp_agent_directory`); the extension tells the two apart.
pub const PI_EXTENSION_NAME: &str = "impulse.js";

/// Its first line, which tells an older version of it from a file that
/// isn't Impulse's.
pub const PI_EXTENSION_MARKER: &str = "// Impulse's Pi extension";

/// The extension, from `resources/agents/pi-extension/`.
pub const PI_EXTENSION: &str = include_str!("../../resources/agents/pi-extension/impulse.js");

/// The environment agents' folders are found in: Impulse's own, with what
/// the login shell sets on top (`shell::login::LOGIN_VARIABLES`), as an
/// agent started in a terminal sees it. Impulse started from a desktop
/// launcher misses `PI_CODING_AGENT_DIR` set in a shell profile otherwise.
pub fn agents_environment() -> std::collections::HashMap<String, String> {
    let mut environment: std::collections::HashMap<String, String> = std::env::vars().collect();
    for name in crate::shell::login::LOGIN_VARIABLES {
        if let Some(value) = crate::shell::login::login_variable(name) {
            environment.insert(name.to_string(), value);
        }
    }
    environment
}

/// Pi's own folder: `$PI_CODING_AGENT_DIR` (a leading `~` is the home
/// folder), else `~/.pi/agent`.
pub fn pi_agent_directory(
    environment: &std::collections::HashMap<String, String>,
    home: &str,
) -> String {
    agent_directory_variable(environment, home)
        .unwrap_or_else(|| format!("{}/.pi/agent", home.trim_end_matches('/')))
}

/// `$PI_CODING_AGENT_DIR`, a leading `~` the home folder; `None` unset.
fn agent_directory_variable(
    environment: &std::collections::HashMap<String, String>,
    home: &str,
) -> Option<String> {
    match environment
        .get("PI_CODING_AGENT_DIR")
        .map(|d| d.trim())
        .filter(|d| !d.is_empty())?
    {
        "~" => Some(home.to_string()),
        dir => Some(match dir.strip_prefix("~/") {
            Some(rest) => format!("{}/{rest}", home.trim_end_matches('/')),
            None => dir.to_string(),
        }),
    }
}

/// Oh My Pi's own folder, as omp finds it: with a profile (`$OMP_PROFILE`,
/// else `$PI_PROFILE`; none for "default") `<root>/profiles/<profile>/agent`,
/// else `$PI_CODING_AGENT_DIR` (Pi's variable, which omp reads too), else
/// `<root>/agent`; the root is `~/.omp`, or the folder `$PI_CONFIG_DIR`
/// names under the home folder.
pub fn omp_agent_directory(
    environment: &std::collections::HashMap<String, String>,
    home: &str,
) -> String {
    let home = home.trim_end_matches('/');
    let set = |name: &str| environment.get(name).map(|v| v.trim());
    let root = match set("PI_CONFIG_DIR").filter(|d| !d.is_empty()) {
        Some(dir) => format!("{home}/{}", dir.trim_matches('/')),
        None => format!("{home}/.omp"),
    };
    // omp's own rule for a profile's name; one it would refuse is no
    // profile here.
    let valid = |name: &str| {
        let mut chars = name.chars();
        chars
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            && name.len() <= 64
            && !name.ends_with('.')
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c))
    };
    let profile = set("OMP_PROFILE")
        .or_else(|| set("PI_PROFILE"))
        .filter(|p| !p.is_empty() && *p != "default" && valid(p));
    match profile {
        Some(profile) => format!("{root}/profiles/{profile}/agent"),
        None => {
            agent_directory_variable(environment, home).unwrap_or_else(|| format!("{root}/agent"))
        }
    }
}

/// Whether a file is Impulse's extension (this version's or an older one's).
pub fn is_pi_extension(text: &str) -> bool {
    text.starts_with(PI_EXTENSION_MARKER)
}

/// Whether `found` (the file where Impulse's extension goes) is this
/// version of it, an older one, or not there (or not Impulse's).
pub fn pi_extension_status(found: Option<&str>) -> Status {
    match found {
        Some(PI_EXTENSION) => Status::Installed,
        Some(text) if is_pi_extension(text) => Status::Outdated,
        _ => Status::NotInstalled,
    }
}

/// The extension to write; refuses a file of the same name that isn't
/// Impulse's.
pub fn installing_pi_extension(found: Option<&str>) -> Result<&'static str, InstallError> {
    match found {
        Some(text) if !text.is_empty() && !is_pi_extension(text) => {
            Err(InstallError::InUse(format!(
                "{PI_EXTENSION_NAME} in the extensions folder isn't Impulse's; rename or remove it first"
            )))
        }
        _ => Ok(PI_EXTENSION),
    }
}

// Antigravity (~/.gemini/config/hooks.json)

/// Antigravity's global hooks, under the home folder. (A project's
/// `.agents/hooks.json` is the repository's, shared with everyone who
/// clones it: Impulse never writes there.)
pub const AGY_HOOKS_FILE: &str = ".gemini/config/hooks.json";

/// The name Impulse's hooks go under in Antigravity's hooks.json, an object
/// of named hooks, each an object of events.
pub const AGY_HOOK_KEY: &str = "impulse";

/// The command each of Antigravity's hooks runs. Antigravity reads its
/// hooks' output strictly (JSON it knows, nothing else), so outside Impulse
/// terminals, the Antigravity app's included, it answers `{}`.
pub const AGY_COMMAND: &str =
    r#"[ -n "$IMPULSE_CLI" ] && "$IMPULSE_CLI" hook agy || printf '{}\n'"#;

/// The tools Impulse's PreToolUse and PostToolUse hooks run for: the shell
/// (a merge asked about, dependencies changed), edits (notes about files
/// other workspaces or subagents change) and subagents.
pub const AGY_TOOL_MATCHER: &str = "run_command|edit_file|write_file|replace_file_content|multi_replace_file_content|write_to_file|invoke_subagent";

/// Antigravity's events Impulse listens to, each with its tool matcher:
/// tool events take matcher groups, the others plain handlers.
pub const AGY_HOOKS: [(&str, Option<&str>); 5] = [
    ("SessionStart", None),
    ("PreInvocation", None),
    ("PreToolUse", Some(AGY_TOOL_MATCHER)),
    ("PostToolUse", Some(AGY_TOOL_MATCHER)),
    ("Stop", None),
];

/// Impulse's entry, as it writes it.
fn agy_entry() -> Value {
    let handler = json!({ "type": "command", "command": AGY_COMMAND });
    let events: Map<String, Value> = AGY_HOOKS
        .iter()
        .map(|(event, matcher)| {
            let entries = match matcher {
                Some(matcher) => json!([{ "matcher": matcher, "hooks": [handler.clone()] }]),
                None => json!([handler.clone()]),
            };
            (event.to_string(), entries)
        })
        .collect();
    Value::Object(events)
}

/// Whether an entry named `impulse` is Impulse's (this version's or an
/// older one's): some command in it runs `impulse hook agy`.
fn is_our_agy_entry(entry: &Value) -> bool {
    fn mentions(value: &Value) -> bool {
        match value {
            Value::String(text) => text.contains("\"$IMPULSE_CLI\" hook agy"),
            Value::Array(items) => items.iter().any(mentions),
            Value::Object(object) => object.values().any(mentions),
            _ => false,
        }
    }
    entry.is_object() && mentions(entry)
}

/// Whether Antigravity's hooks.json (`None` when there's none) has
/// Impulse's hooks: this version's, an older one's, or none (a hook of
/// someone else's named `impulse` isn't Impulse's).
pub fn agy_hook_status(json: Option<&[u8]>) -> Status {
    let Some(entry) = settings_object(json).and_then(|hooks| hooks.get(AGY_HOOK_KEY).cloned())
    else {
        return Status::NotInstalled;
    };
    if entry == agy_entry() {
        Status::Installed
    } else if is_our_agy_entry(&entry) {
        Status::Outdated
    } else {
        Status::NotInstalled
    }
}

fn agy_hooks_object(json: Option<&[u8]>) -> Result<Map<String, Value>, InstallError> {
    match json.filter(|j| !j.iter().all(u8::is_ascii_whitespace)) {
        None => Ok(Map::new()),
        Some(json) => settings_object(Some(json))
            .ok_or_else(|| InstallError::Unreadable("hooks.json isn't a JSON object".into())),
    }
}

/// hooks.json with Impulse's hooks under `impulse` (other hooks kept); an
/// older version of them is replaced, someone else's `impulse` refused.
pub fn installing_agy_hooks(json: Option<&[u8]>) -> Result<Vec<u8>, InstallError> {
    let mut hooks = agy_hooks_object(json)?;
    if let Some(existing) = hooks.get(AGY_HOOK_KEY) {
        if !is_our_agy_entry(existing) {
            return Err(InstallError::InUse(format!(
                "hooks.json already has hooks named \"{AGY_HOOK_KEY}\" that aren't Impulse's; rename or remove them first"
            )));
        }
    }
    hooks.insert(AGY_HOOK_KEY.into(), agy_entry());
    Ok(serialize(Value::Object(hooks)))
}

/// hooks.json without Impulse's hooks; someone else's `impulse` is refused.
pub fn removing_agy_hooks(json: &[u8]) -> Result<Vec<u8>, InstallError> {
    let mut hooks = agy_hooks_object(Some(json))?;
    match hooks.get(AGY_HOOK_KEY) {
        None => return Ok(json.to_vec()),
        Some(entry) if !is_our_agy_entry(entry) => {
            return Err(InstallError::InUse(format!(
                "the hooks named \"{AGY_HOOK_KEY}\" in hooks.json aren't Impulse's"
            )))
        }
        Some(_) => {}
    }
    hooks.remove(AGY_HOOK_KEY);
    Ok(serialize(Value::Object(hooks)))
}

// Preview

/// A unified-style line diff of a config change, for confirmation: kept
/// lines indented by two spaces, removed ones after `- `, added ones after
/// `+ `.
pub fn diff_lines(before: &str, after: &str) -> Vec<String> {
    let old: Vec<&str> = before.split('\n').collect();
    let new: Vec<&str> = after.split('\n').collect();
    // The longest common subsequence, from the ends: common[i][j] is its
    // length for old[i..] and new[j..].
    let mut common = vec![vec![0usize; new.len() + 1]; old.len() + 1];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            common[i][j] = if old[i] == new[j] {
                common[i + 1][j + 1] + 1
            } else {
                common[i + 1][j].max(common[i][j + 1])
            };
        }
    }
    let mut removed = BTreeSet::new();
    let mut inserted = BTreeSet::new();
    let (mut i, mut j) = (0, 0);
    while i < old.len() || j < new.len() {
        if i < old.len() && j < new.len() && old[i] == new[j] {
            i += 1;
            j += 1;
        } else if j == new.len() || (i < old.len() && common[i + 1][j] >= common[i][j + 1]) {
            removed.insert(i);
            i += 1;
        } else {
            inserted.insert(j);
            j += 1;
        }
    }
    let mut lines = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < old.len() || j < new.len() {
        if i < old.len() && removed.contains(&i) {
            lines.push(format!("- {}", old[i]));
            i += 1;
        } else if j < new.len() && inserted.contains(&j) {
            lines.push(format!("+ {}", new[j]));
            j += 1;
        } else {
            if i < old.len() {
                lines.push(format!("  {}", old[i]));
            }
            i += 1;
            j += 1;
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::hook_events;

    fn object(data: &[u8]) -> Map<String, Value> {
        settings_object(Some(data)).unwrap_or_default()
    }

    #[test]
    fn pi_extension_is_one_file_of_impulses_own() {
        assert!(is_pi_extension(PI_EXTENSION));
        assert_eq!(pi_extension_status(None), Status::NotInstalled);
        assert_eq!(pi_extension_status(Some(PI_EXTENSION)), Status::Installed);
        let older = format!("{PI_EXTENSION_MARKER}.\nexport default () => {{}}\n");
        assert_eq!(pi_extension_status(Some(&older)), Status::Outdated);
        assert_eq!(installing_pi_extension(Some(&older)), Ok(PI_EXTENSION));
        assert_eq!(installing_pi_extension(None), Ok(PI_EXTENSION));
        let theirs = "export default function (pi) {}\n";
        assert_eq!(pi_extension_status(Some(theirs)), Status::NotInstalled);
        assert!(matches!(
            installing_pi_extension(Some(theirs)),
            Err(InstallError::InUse(_))
        ));
    }

    #[test]
    fn pi_extension_sends_the_events_impulse_knows() {
        // One file for both agents, calling the CLI by its path (no shell)
        // as whichever of them loaded it, and nothing outside Impulse.
        assert!(PI_EXTENSION.contains("if (!cli) return;"));
        assert!(PI_EXTENSION.contains(r#"spawn(cli, ["hook", agent, event]"#));
        let known = |agent: &str, event: &str| {
            hook_events::hook(Some(agent), event, Some("bash"), None).is_some()
                || hook_events::reply(Some(agent), event, Some("bash")).is_some()
                || hook_events::reply(Some(agent), event, Some("edit")).is_some()
        };
        let both = [
            "SessionStart",
            "UserPromptSubmit",
            "Stop",
            "StopFailure",
            "Interrupted",
            "prompt.start",
            "prompt.end",
            "PreToolUse",
            "PostToolUse",
        ];
        for event in both {
            for agent in ["pi", "omp"] {
                assert!(known(agent, event), "{agent} {event}");
            }
        }
        for (agent, event) in [
            ("pi", "prompt.closed"),
            ("pi", "ProjectTrust"),
            ("omp", "SubagentStart"),
        ] {
            assert!(known(agent, event), "{agent} {event}");
        }
        for event in both.iter().chain(&[
            "prompt.closed",
            "ProjectTrust",
            "SubagentStart",
            "SubagentStop",
        ]) {
            assert!(PI_EXTENSION.contains(&format!("\"{event}\"")), "{event}");
        }
        for tool in hook_events::PI_EDIT_TOOLS {
            assert!(PI_EXTENSION.contains(&format!("\"{tool}\"")), "{tool}");
        }
    }

    #[test]
    fn pi_keeps_its_files_where_its_variable_says() {
        let mut environment = std::collections::HashMap::new();
        assert_eq!(
            pi_agent_directory(&environment, "/home/me"),
            "/home/me/.pi/agent"
        );
        environment.insert("PI_CODING_AGENT_DIR".into(), "~/dotfiles/pi".into());
        assert_eq!(
            pi_agent_directory(&environment, "/home/me"),
            "/home/me/dotfiles/pi"
        );
        environment.insert("PI_CODING_AGENT_DIR".into(), "/opt/pi".into());
        assert_eq!(pi_agent_directory(&environment, "/home/me"), "/opt/pi");
        environment.insert("PI_CODING_AGENT_DIR".into(), " ".into());
        assert_eq!(
            pi_agent_directory(&environment, "/home/me/"),
            "/home/me/.pi/agent"
        );
    }

    #[test]
    fn oh_my_pi_keeps_its_files_where_omp_looks() {
        let mut environment = std::collections::HashMap::new();
        let omp = |environment: &std::collections::HashMap<String, String>| {
            omp_agent_directory(environment, "/home/me")
        };
        assert_eq!(omp(&environment), "/home/me/.omp/agent");
        // Pi's variable moves omp's folder too…
        environment.insert("PI_CODING_AGENT_DIR".into(), "~/agents/pi".into());
        assert_eq!(omp(&environment), "/home/me/agents/pi");
        // …unless a profile is chosen, which has a folder of its own.
        environment.insert("PI_PROFILE".into(), "work".into());
        assert_eq!(omp(&environment), "/home/me/.omp/profiles/work/agent");
        environment.insert("OMP_PROFILE".into(), "home".into());
        assert_eq!(omp(&environment), "/home/me/.omp/profiles/home/agent");
        environment.insert("OMP_PROFILE".into(), "default".into());
        assert_eq!(omp(&environment), "/home/me/agents/pi");
        environment.insert("OMP_PROFILE".into(), "Not/A/Name".into());
        assert_eq!(omp(&environment), "/home/me/agents/pi");
        environment.remove("PI_CODING_AGENT_DIR");
        environment.insert("PI_CONFIG_DIR".into(), ".config/omp".into());
        assert_eq!(omp(&environment), "/home/me/.config/omp/agent");
        environment.insert("OMP_PROFILE".into(), "home".into());
        assert_eq!(
            omp(&environment),
            "/home/me/.config/omp/profiles/home/agent"
        );
    }

    #[test]
    fn installs_claude_hooks_into_empty_or_missing_settings() {
        let fresh = installing_claude_hooks(None).unwrap();
        assert!(claude_hooks_installed(Some(&fresh)));
        let settings = object(&fresh);
        let keys: BTreeSet<&str> = settings["hooks"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, claude_events().into_iter().collect());
        assert!(!claude_hooks_installed(None));
    }

    #[test]
    fn keeps_other_settings_and_hooks_and_does_not_duplicate() {
        let existing = br#"{"model": "opus", "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "say done"}]}],
 "PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "audit"}]}]}}"#;
        let once = installing_claude_hooks(Some(existing)).unwrap();
        let twice = installing_claude_hooks(Some(&once)).unwrap();
        assert_eq!(once, twice);
        let settings = object(&twice);
        assert_eq!(settings["model"], "opus");
        let hooks = settings["hooks"].as_object().unwrap();
        assert_eq!(hooks["Stop"].as_array().unwrap().len(), 2);
        // Impulse's own PreToolUse hook (for shell commands) goes beside the
        // user's.
        let pre_tool_use = hooks["PreToolUse"].as_array().unwrap();
        assert_eq!(pre_tool_use.len(), 2);
        assert_eq!(pre_tool_use[0]["hooks"][0]["command"], "audit");
        assert_eq!(
            pre_tool_use[1]["matcher"],
            "Edit|Write|MultiEdit|NotebookEdit|Bash|Agent|Task"
        );
        assert_eq!(
            hooks["PostToolUse"][0]["matcher"],
            "Edit|Write|MultiEdit|NotebookEdit|Bash|Agent|Task"
        );
    }

    #[test]
    fn hooks_from_an_older_impulse_are_out_of_date() {
        let command = CLAUDE_COMMAND.replace('"', "\\\"");
        let older = format!(
            r#"{{"hooks": {{"SessionStart": [{{"hooks": [{{"type": "command", "command": "{command}"}}]}}],
 "Stop": [{{"hooks": [{{"type": "command", "command": "{command}"}}]}}]}}}}"#
        );
        assert_eq!(claude_hook_status(Some(older.as_bytes())), Status::Outdated);
        assert_eq!(claude_hook_status(None), Status::NotInstalled);
        let updated = installing_claude_hooks(Some(older.as_bytes())).unwrap();
        assert_eq!(claude_hook_status(Some(&updated)), Status::Installed);
        // Everything but StopFailure (Impulse 0.35 and before).
        let mut settings = object(&updated);
        settings["hooks"]
            .as_object_mut()
            .unwrap()
            .remove("StopFailure");
        let before_stop_failure = serde_json::to_vec(&settings).unwrap();
        assert_eq!(
            claude_hook_status(Some(&before_stop_failure)),
            Status::Outdated
        );
        // Installs from before PermissionRequest and SessionEnd are out of date
        // and brought up to date in place.
        for added in ["PermissionRequest", "SessionEnd"] {
            let mut settings = object(&updated);
            settings["hooks"].as_object_mut().unwrap().remove(added);
            let older_hooks = serde_json::to_vec(&settings).unwrap();
            assert_eq!(claude_hook_status(Some(&older_hooks)), Status::Outdated);
            let upgraded = installing_claude_hooks(Some(&older_hooks)).unwrap();
            assert_eq!(claude_hook_status(Some(&upgraded)), Status::Installed);
        }
        // Shell commands only, before subagents, and before edits too: the
        // matcher is brought up to date in place.
        let mut settings = object(&updated);
        settings["hooks"]["PreToolUse"][0]["matcher"] = "Bash".into();
        let shell_only = serde_json::to_vec(&settings).unwrap();
        assert_eq!(claude_hook_status(Some(&shell_only)), Status::Outdated);
        let again = object(&installing_claude_hooks(Some(&shell_only)).unwrap());
        assert_eq!(again["hooks"]["PreToolUse"].as_array().unwrap().len(), 1);
        assert_eq!(
            again["hooks"]["PreToolUse"][0]["matcher"],
            "Edit|Write|MultiEdit|NotebookEdit|Bash|Agent|Task"
        );
        let mut settings = object(&updated);
        settings["hooks"]["PreToolUse"][0]["matcher"] = "Bash|Agent|Task".into();
        let before_edits = serde_json::to_vec(&settings).unwrap();
        assert_eq!(claude_hook_status(Some(&before_edits)), Status::Outdated);
    }

    #[test]
    fn uninstall_restores_the_rest() {
        let existing = br#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "say done"}]}]}, "x": 1}"#;
        let installed = installing_claude_hooks(Some(existing)).unwrap();
        let removed = removing_claude_hooks(&installed).unwrap();
        let settings = object(&removed);
        assert_eq!(settings["x"], 1);
        let keys: Vec<&str> = settings["hooks"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, ["Stop"]);
        assert!(!claude_hooks_installed(Some(&removed)));
        // Removing from a file that only had ours drops "hooks" entirely.
        let only_ours = installing_claude_hooks(None).unwrap();
        assert!(!object(&removing_claude_hooks(&only_ours).unwrap()).contains_key("hooks"));
    }

    /// The testdata files are what the Swift app's `AgentHookInstaller`
    /// wrote for the same input, plus the hooks added since (SubagentStart,
    /// SubagentStop, Agent|Task in the tool matchers, PreToolUse's edits):
    /// Impulse writes settings.json the same way whichever app does it.
    #[test]
    fn writes_settings_as_the_swift_app_does() {
        let fresh = include_str!("testdata/claude-settings-fresh.json");
        let installed = include_str!("testdata/claude-settings-installed.json");
        let removed = include_str!("testdata/claude-settings-removed.json");
        let existing = r#"{"$schema":"https://json.schemastore.org/claude-code-settings.json","env":{"CLAUDEX":"1","CLAUDE_CODE_X":"2","A_b":"3","AB":"4"},"model":"opus","alwaysThinkingEnabled":true,"cleanupPeriodDays":30,"ratio":0.1,"permissions":{"allow":["Bash(git log:*)","Read(//tmp/**)"],"deny":[]},"hooks":{"Stop":[{"hooks":[{"type":"command","command":"say \"done\" \/ ok","timeout":5}]}]},"statusLine":{"type":"command","command":"~/bin/status"},"enabledPlugins":{"a@b":true,"A@c":false,"plugin10@x":true,"plugin9@x":true}}"#;
        let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
        assert_eq!(text(installing_claude_hooks(None).unwrap()), fresh);
        let ours = text(installing_claude_hooks(Some(existing.as_bytes())).unwrap());
        assert_eq!(ours, installed);
        assert_eq!(
            text(removing_claude_hooks(ours.as_bytes()).unwrap()),
            removed
        );
        // Installing over what the Swift app installed changes nothing.
        assert_eq!(
            text(installing_claude_hooks(Some(installed.as_bytes())).unwrap()),
            installed
        );
    }

    /// Detection reads the JSON, not its layout: hooks the Swift app wrote
    /// and hooks an earlier Rust build wrote (serde's `"key": value`) are
    /// both found, and installing again only reformats the latter.
    #[test]
    fn finds_hooks_whichever_app_wrote_them() {
        let swift = include_bytes!("testdata/claude-settings-installed.json");
        assert_eq!(claude_hook_status(Some(swift)), Status::Installed);
        let value: Value = serde_json::from_slice(swift).unwrap();
        let serde_pretty = serde_json::to_vec_pretty(&value).unwrap();
        assert_ne!(serde_pretty.as_slice(), swift.as_slice());
        assert_eq!(claude_hook_status(Some(&serde_pretty)), Status::Installed);
        assert_eq!(
            installing_claude_hooks(Some(&serde_pretty)).unwrap(),
            swift.to_vec()
        );
        let removed = removing_claude_hooks(&serde_pretty).unwrap();
        assert_eq!(
            removed,
            include_bytes!("testdata/claude-settings-removed.json").to_vec()
        );
        assert_eq!(claude_hook_status(Some(&removed)), Status::NotInstalled);
    }

    #[test]
    fn rejects_unexpected_shapes() {
        assert_eq!(
            installing_claude_hooks(Some(b"[1,2]")),
            Err(InstallError::Unreadable(
                "settings.json isn't a JSON object".into()
            ))
        );
        assert_eq!(
            installing_claude_hooks(Some(br#"{"hooks": 3}"#)),
            Err(InstallError::Unreadable("\"hooks\" isn't an object".into()))
        );
    }

    #[test]
    fn codex_notify_goes_at_the_top_and_respects_existing_programs() {
        let config = "model = \"o3\"\n\n[profiles.fast]\nmodel = \"mini\"\n";
        let installed = installing_codex_notify(Some(config)).unwrap();
        assert!(installed.starts_with("# Tells Impulse"));
        assert!(installed.contains(r#"notify = ["sh", "-c", "[ -n \"$IMPULSE_CLI\" ]"#));
        assert!(installed.ends_with(config));
        assert!(codex_notify_installed(Some(&installed)));
        assert_eq!(
            installing_codex_notify(Some(&installed)).unwrap(),
            installed
        );
        assert_eq!(
            installing_codex_notify(Some("notify = [\"growl\"]\n")),
            Err(InstallError::InUse(
                "config.toml already sets notify; add Impulse's command by hand".into()
            ))
        );
    }

    #[test]
    fn codex_gets_a_stop_hook_beside_its_notify_program() {
        let config = "model = \"o3\"\n\n[profiles.fast]\nmodel = \"mini\"\n";
        assert_eq!(codex_hook_status(Some(config)), Status::NotInstalled);
        let installed = installing_codex_hooks(Some(config)).unwrap();
        assert!(installed.starts_with("# Tells Impulse"));
        assert!(installed.ends_with(
            "[[hooks.Stop]]\n[[hooks.Stop.hooks]]\ntype = \"command\"\ncommand = '[ -n \"$IMPULSE_CLI\" ] && \"$IMPULSE_CLI\" hook codex Stop || true'\ntimeout = 30\n"
        ));
        assert_eq!(codex_hook_status(Some(&installed)), Status::Installed);
        let parsed: toml::Table = installed.parse().unwrap();
        assert_eq!(
            parsed["hooks"]["Stop"][0]["hooks"][0]["type"].as_str(),
            Some("command")
        );
        assert_eq!(installing_codex_hooks(Some(&installed)).unwrap(), installed);
        assert_eq!(removing_codex_hooks(&installed), config);
        // An older Impulse's notify alone is out of date, and gets the hook.
        let old = installing_codex_notify(Some(config)).unwrap();
        assert_eq!(codex_hook_status(Some(&old)), Status::Outdated);
        assert!(codex_stop_hook_installed(Some(
            &installing_codex_hooks(Some(&old)).unwrap()
        )));
        // Another notify program stays; the Stop hook goes in anyway.
        let growl = "notify = [\"growl\"]\n";
        let beside = installing_codex_hooks(Some(growl)).unwrap();
        assert!(beside.starts_with(growl) && codex_stop_hook_installed(Some(&beside)));
        assert!(!codex_notify_installed(Some(&beside)));
        assert_eq!(removing_codex_hooks(&beside), growl);
        // Only Impulse's: empty again.
        assert_eq!(
            removing_codex_hooks(&installing_codex_hooks(None).unwrap()),
            ""
        );
        // Hooks written as an inline table can't take another.
        assert!(matches!(
            installing_codex_hooks(Some("hooks = { Stop = [] }\n")),
            Err(InstallError::InUse(_))
        ));
        // The user's own Stop hooks are kept.
        let own =
            "[[hooks.Stop]]\n[[hooks.Stop.hooks]]\ntype = \"command\"\ncommand = \"say done\"\n";
        let both = installing_codex_hooks(Some(own)).unwrap();
        let parsed: toml::Table = both.parse().unwrap();
        assert_eq!(parsed["hooks"]["Stop"].as_array().unwrap().len(), 2);
        assert_eq!(
            removing_codex_hooks(&both).trim_start_matches(|c| c != '['),
            own
        );
    }

    #[test]
    fn codex_notify_removal_restores_the_file() {
        let config = "model = \"o3\"\n\n[profiles.fast]\nmodel = \"mini\"\n";
        let installed = installing_codex_notify(Some(config)).unwrap();
        let removed = removing_codex_notify(&installed);
        assert_eq!(removed, config);
        assert!(!codex_notify_installed(Some(&removed)));
        // A file that only had Impulse's notify ends up empty.
        let only_ours = installing_codex_notify(None).unwrap();
        assert_eq!(removing_codex_notify(&only_ours), "");
        // Someone else's notify program stays.
        let other = "notify = [\"growl\"]\nmodel = \"o3\"\n";
        assert_eq!(removing_codex_notify(other), other);
    }

    #[test]
    fn opencode_plugin_is_a_folder_replaced_whole_and_only_if_its_impulses() {
        let files = opencode_plugin_files();
        assert_eq!(
            files.keys().map(String::as_str).collect::<Vec<_>>(),
            ["rpc.js", "server.js", "tui.js"]
        );
        for (name, text) in &files {
            assert!(is_opencode_plugin_file(text), "{name}");
        }
        let found = |files: BTreeMap<String, String>, legacy: Option<String>| OpencodePlugin {
            files,
            legacy,
        };
        assert_eq!(
            opencode_plugin_status(&OpencodePlugin::default()),
            Status::NotInstalled
        );
        assert_eq!(
            opencode_plugin_status(&found(files.clone(), None)),
            Status::Installed
        );
        // opencode 1's single file, from an older Impulse: replaced by the
        // folder.
        let single =
            format!("{OPENCODE_PLUGIN_MARKER}, from an older Impulse\nexport const X = 1\n");
        assert_eq!(
            opencode_plugin_status(&found(BTreeMap::new(), Some(single.clone()))),
            Status::Outdated
        );
        assert_eq!(
            opencode_plugin_status(&found(files.clone(), Some(single.clone()))),
            Status::Outdated
        );
        let theirs = "export const Mine = async () => ({})\n".to_string();
        assert_eq!(
            opencode_plugin_status(&found(files.clone(), Some(theirs.clone()))),
            Status::Installed
        );
        // An older folder: updated whole.
        let mut older = files.clone();
        older.insert(
            "server.js".into(),
            format!("{OPENCODE_PLUGIN_MARKER}, older\n"),
        );
        older.insert(
            "gone.js".into(),
            format!("{OPENCODE_PLUGIN_MARKER}, a file this version doesn't have\n"),
        );
        assert_eq!(
            opencode_plugin_status(&found(older.clone(), None)),
            Status::Outdated
        );
        assert_eq!(
            installing_opencode_plugin(&found(older, None)).unwrap(),
            files
        );
        assert_eq!(
            installing_opencode_plugin(&OpencodePlugin::default()).unwrap(),
            files
        );
        // A folder holding someone else's file is left alone.
        let someone_elses: BTreeMap<String, String> =
            [("index.js".to_string(), theirs)].into_iter().collect();
        assert_eq!(
            opencode_plugin_status(&found(someone_elses.clone(), None)),
            Status::NotInstalled
        );
        assert!(installing_opencode_plugin(&found(someone_elses, None)).is_err());
        // The preview names each file.
        let text = opencode_plugin_text(&found(files, Some(single)));
        for name in [
            "impulse/rpc.js",
            "impulse/server.js",
            "impulse/tui.js",
            "impulse.js",
        ] {
            assert!(text.contains(&format!("// {name}\n")), "{name}");
        }
    }

    #[test]
    fn opencode_plugin_sends_the_events_impulse_knows() {
        let files = opencode_plugin_files();
        let tui = &files["tui.js"];
        let server = &files["server.js"];
        // The terminal's half is a no-op outside Impulse and calls the CLI
        // by its path (no shell); the service's half never trusts its own
        // environment, which is whichever terminal started the service.
        assert!(tui.contains("process.env.IMPULSE_CLI"));
        assert!(tui.contains("if (!cli) return;"));
        assert!(tui.contains(r#"spawn(cli, ["hook", "opencode", event]"#));
        assert!(!server.contains("process.env.IMPULSE"));
        assert!(
            !server.contains("spawn("),
            "only the terminal's half runs impulse"
        );
        for event in [
            "start",
            "session.start",
            "session.execution.started",
            "session.execution.succeeded",
            "session.execution.failed",
            "session.execution.interrupted",
            "permission.asked",
            "permission.replied",
            "form.created",
            "form.replied",
            "form.cancelled",
            "tool.execute.before",
            "tool.execute.after",
        ] {
            assert!(tui.contains(&format!("\"{event}\"")), "{event}");
            let known = hook_events::hook(Some("opencode"), event, Some("shell"), None).is_some()
                || hook_events::reply(Some("opencode"), event, Some("shell")).is_some();
            assert!(known, "{event}");
        }
        for tool in hook_events::OPENCODE_EDIT_TOOLS {
            assert!(server.contains(&format!("\"{tool}\"")), "{tool}");
        }
        // The variables a shell command gets from its terminal are the ones
        // the terminal sends.
        fn variables(text: &str) -> Vec<String> {
            let Some(start) = text.find("const paneVariables = [") else {
                return Vec::new();
            };
            let rest = &text[start + "const paneVariables = [".len()..];
            let Some(end) = rest.find("];") else {
                return Vec::new();
            };
            rest[..end]
                .split('"')
                .enumerate()
                .filter(|(i, _)| i % 2 == 1)
                .map(|(_, v)| v.to_string())
                .collect()
        }
        assert_eq!(variables(server), variables(tui));
        assert!(variables(server).iter().any(|v| v == "IMPULSE_PANE_TOKEN"));
        // opencode loads a plugin module's default export.
        for text in [server, tui] {
            assert_eq!(text.matches("export default").count(), 1);
        }
    }

    #[test]
    fn antigravity_hooks_go_under_their_own_name() {
        let fresh = installing_agy_hooks(None).unwrap();
        assert_eq!(agy_hook_status(Some(&fresh)), Status::Installed);
        assert_eq!(agy_hook_status(None), Status::NotInstalled);
        let hooks = object(&fresh);
        let ours = hooks["impulse"].as_object().unwrap();
        let events: BTreeSet<&str> = ours.keys().map(String::as_str).collect();
        assert_eq!(events, AGY_HOOKS.iter().map(|(event, _)| *event).collect());
        // Plain handlers for the turn's events, matcher groups for tools.
        assert_eq!(ours["Stop"][0]["type"], "command");
        assert_eq!(ours["Stop"][0]["command"], AGY_COMMAND);
        assert_eq!(ours["SessionStart"][0]["command"], AGY_COMMAND);
        assert_eq!(ours["PreInvocation"][0]["command"], AGY_COMMAND);
        assert_eq!(ours["PreToolUse"][0]["matcher"], AGY_TOOL_MATCHER);
        assert_eq!(ours["PostToolUse"][0]["hooks"][0]["command"], AGY_COMMAND);
        for tool in hook_events::AGY_EDIT_TOOLS.iter().chain([
            &hook_events::AGY_SHELL_TOOL,
            &hook_events::AGY_SUBAGENT_TOOL,
        ]) {
            assert!(AGY_TOOL_MATCHER.split('|').any(|t| t == *tool), "{tool}");
        }
        // The command is a no-op that still answers outside Impulse.
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(AGY_COMMAND)
            .env_remove("IMPULSE_CLI")
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout), "{}\n");
        assert!(output.status.success());
    }

    #[test]
    fn antigravity_keeps_others_hooks_and_refuses_a_foreign_impulse() {
        let existing = br#"{"lint": {"PostToolUse": [{"matcher": "edit_file", "hooks": [{"type": "command", "command": "eslint"}]}]}}"#;
        let once = installing_agy_hooks(Some(existing)).unwrap();
        assert_eq!(installing_agy_hooks(Some(&once)).unwrap(), once);
        let hooks = object(&once);
        assert_eq!(
            hooks["lint"]["PostToolUse"][0]["hooks"][0]["command"],
            "eslint"
        );
        let removed = removing_agy_hooks(&once).unwrap();
        assert_eq!(object(&removed), object(existing));
        assert_eq!(agy_hook_status(Some(&removed)), Status::NotInstalled);
        assert_eq!(removing_agy_hooks(existing).unwrap(), existing.to_vec());

        // An older Impulse's (fewer events) is out of date and replaced.
        let mut older = object(&once);
        older["impulse"]
            .as_object_mut()
            .unwrap()
            .remove("PreInvocation");
        let older = serde_json::to_vec(&older).unwrap();
        assert_eq!(agy_hook_status(Some(&older)), Status::Outdated);
        let updated = installing_agy_hooks(Some(&older)).unwrap();
        assert_eq!(agy_hook_status(Some(&updated)), Status::Installed);

        // Someone else's hooks named impulse are theirs.
        let foreign = br#"{"impulse": {"Stop": [{"type": "command", "command": "say done"}]}}"#;
        assert_eq!(agy_hook_status(Some(foreign)), Status::NotInstalled);
        assert!(matches!(
            installing_agy_hooks(Some(foreign)),
            Err(InstallError::InUse(_))
        ));
        assert!(matches!(
            removing_agy_hooks(foreign),
            Err(InstallError::InUse(_))
        ));
        assert!(matches!(
            installing_agy_hooks(Some(b"[]")),
            Err(InstallError::Unreadable(_))
        ));
        // An empty file is no hooks yet.
        assert_eq!(
            installing_agy_hooks(Some(b"\n")).unwrap(),
            installing_agy_hooks(None).unwrap()
        );
    }

    #[test]
    fn diff_shows_added_and_removed_lines() {
        assert_eq!(
            diff_lines("a\nb\nc", "a\nB\nc\nd"),
            ["  a", "- b", "+ B", "  c", "+ d"]
        );
        assert_eq!(diff_lines("", "x"), ["- ", "+ x"]);
        assert_eq!(diff_lines("same", "same"), ["  same"]);
    }
}
