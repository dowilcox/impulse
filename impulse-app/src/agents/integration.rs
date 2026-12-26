//! The Agent Integration sheet (the Swift `AgentHooksSheet`): installs (or
//! removes) the hooks that let agents report their state to Impulse, and
//! Impulse's MCP server (`impulse mcp`), showing the exact change to the
//! agent's config first. What's written comes from `impulse_kit::agents`'
//! installers; this is the model around them and its dialog.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{div, prelude::*, px, ClipboardItem, Context, FontWeight, Window};
use impulse_kit::agents::hook_installer::{self as hooks, InstallError, OpencodePlugin, Status};
use impulse_kit::agents::known_agents;
use impulse_kit::agents::mcp_installer::{self as mcp, ClaudeScope};
use impulse_kit::chrome::{metrics, ChromePalette};
use impulse_kit::shell::quoting::quoted;
use impulse_kit::shell::ShellType;

use crate::workbench::chrome::{abbreviate_home, chrome_button, hsla, icon, ButtonKind};
use crate::workbench::Workbench;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Agent {
    Claude,
    Codex,
    Opencode,
    /// Pi: Impulse's extension is its hooks and its tools.
    Pi,
    /// Oh My Pi (`omp`, Pi's fork): the same extension, in its own folder.
    Omp,
    /// Antigravity (`agy`): its global hooks.json and mcp_config.json.
    Agy,
    /// Agents Impulse doesn't configure: the MCP entry to copy.
    Other,
}

impl Agent {
    pub const ALL: [Agent; 7] = [
        Agent::Claude,
        Agent::Codex,
        Agent::Opencode,
        Agent::Pi,
        Agent::Omp,
        Agent::Agy,
        Agent::Other,
    ];

    /// The named agents shown in the main left-column list (above `Other`).
    pub const NAMED: [Agent; 6] = [
        Agent::Claude,
        Agent::Codex,
        Agent::Opencode,
        Agent::Pi,
        Agent::Omp,
        Agent::Agy,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Agent::Claude => "Claude Code",
            Agent::Codex => "Codex",
            Agent::Opencode => "opencode",
            Agent::Pi => "Pi",
            Agent::Omp => "Oh My Pi",
            Agent::Agy => "Antigravity",
            Agent::Other => "Other",
        }
    }

    /// Matching `known_agents::AgentKind::id` for PATH detection.
    pub fn known_id(self) -> Option<&'static str> {
        match self {
            Agent::Claude => Some("claude"),
            Agent::Codex => Some("codex"),
            Agent::Opencode => Some("opencode"),
            Agent::Pi => Some("pi"),
            Agent::Omp => Some("omp"),
            Agent::Agy => Some("agy"),
            Agent::Other => None,
        }
    }

    /// Pi and Oh My Pi, whose hooks are Impulse's extension.
    pub fn takes_extension(self) -> bool {
        matches!(self, Agent::Pi | Agent::Omp)
    }
}

/// Detect which supported agents have their CLI binary on `PATH`.
/// Runs off the main thread because `login::which` may consult the login PATH.
pub fn detect_agents_on_path() -> HashSet<Agent> {
    let mut found = HashSet::new();
    for agent in Agent::NAMED {
        let Some(id) = agent.known_id() else {
            continue;
        };
        let on_path = known_agents::built_in_kind(id)
            .map(|kind| {
                kind.names
                    .iter()
                    .any(|name| impulse_kit::shell::login::which(name).is_some())
            })
            .unwrap_or(false);
        if on_path {
            found.insert(agent);
        }
    }
    found
}

/// What's being set up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Hooks,
    Mcp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    User,
    Project,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Written,
    /// The file changed since the preview: it's been redone, for another
    /// look.
    Changed,
    Failed(String),
}

/// The sheet's state: the chosen part, agent and scope, and the previewed
/// change to that agent's config.
pub struct Model {
    pub part: Part,
    pub agent: Agent,
    pub scope: Scope,
    /// The bundled CLI's path, for the MCP entry's fallback outside Impulse.
    pub fallback_cli: String,
    /// The project for project-local Claude hooks, if any.
    pub project_root: Option<String>,
    /// The repository's main checkout, when `project_root` is a task
    /// worktree (whose project hooks go away when it's archived).
    pub main_checkout: Option<String>,
    home: PathBuf,
    environment: HashMap<String, String>,
    /// For Claude Code's MCP server: the `claude` commands that make the
    /// change, in order (Claude Code rewrites its own config while it runs,
    /// so Impulse doesn't edit it); `None` when `claude` isn't on PATH.
    pub claude_commands: Option<Vec<Vec<String>>>,
    claude_executable: Option<String>,
    pub path: String,
    pub before: String,
    /// The file's bytes when the preview was made (`None`: no file).
    previewed: Option<Vec<u8>>,
    pub after: Option<String>,
    pub installed: bool,
    /// Some of Impulse's hooks, from an older Impulse: Install adds the rest.
    pub outdated: bool,
    pub error: Option<String>,
    /// The file changed after the preview was made.
    pub refreshed: bool,
    /// Something to know about this change, shown above the preview.
    pub notice: Option<String>,
    opencode_plugin: OpencodePlugin,
    /// The plugin's files to write (`None` when removing).
    opencode_files: Option<BTreeMap<String, String>>,
    /// Live status per agent for the currently selected `part` (powers the left-column dots).
    pub statuses: HashMap<Agent, Status>,
}

/// A config file's bytes: a regular file of at most a few megabytes (a
/// project's could be a link to a device or a FIFO).
fn read(path: &Path) -> Option<Vec<u8>> {
    impulse_kit::safe_fs::read_limited(path, 16 * 1024 * 1024).ok()
}

fn text(data: &Option<Vec<u8>>) -> String {
    data.as_deref()
        .map(|d| String::from_utf8_lossy(d).into_owned())
        .unwrap_or_default()
}

impl Model {
    /// The sheet for `agent`, its files read once.
    pub fn new(
        part: Part,
        agent: Agent,
        project_root: Option<String>,
        main_checkout: Option<String>,
        fallback_cli: String,
        home: PathBuf,
        environment: HashMap<String, String>,
    ) -> Self {
        let mut model = Self {
            part,
            // Hooks have no "Other": that's the MCP side's.
            agent: if part == Part::Hooks && agent == Agent::Other {
                Agent::Claude
            } else {
                agent
            },
            scope: Scope::User,
            fallback_cli,
            project_root,
            main_checkout,
            home,
            environment,
            claude_commands: None,
            claude_executable: None,
            path: String::new(),
            before: String::new(),
            previewed: None,
            after: None,
            installed: false,
            outdated: false,
            error: None,
            refreshed: false,
            notice: None,
            opencode_plugin: OpencodePlugin::default(),
            opencode_files: None,
            statuses: HashMap::new(),
        };
        model.reload();
        model
    }

    pub fn set_part(&mut self, part: Part) {
        self.part = part;
        if part == Part::Hooks && self.agent == Agent::Other {
            self.agent = Agent::Claude;
        }
        self.reload();
    }

    pub fn set_agent(&mut self, agent: Agent) {
        self.agent = agent;
        if agent == Agent::Other {
            self.part = Part::Mcp;
        }
        self.reload();
    }

    /// Status of `agent` for `part` on disk (read-only).
    pub fn status_of(&self, agent: Agent, part: Part) -> Status {
        match (agent, part) {
            (Agent::Other, _) => Status::NotInstalled,
            (Agent::Claude, Part::Hooks) => {
                let path = match (self.scope, &self.project_root) {
                    (Scope::Project, Some(root)) => {
                        Path::new(root).join(".claude/settings.local.json")
                    }
                    _ => self.home.join(".claude/settings.json"),
                };
                hooks::claude_hook_status(read(&path).as_deref())
            }
            (Agent::Claude, Part::Mcp) => {
                let data = read(&self.home.join(".claude.json"));
                mcp::claude_status(
                    data.as_deref(),
                    self.claude_scope(),
                    self.project_root.as_deref(),
                    &self.fallback_cli,
                )
            }
            (Agent::Codex, Part::Hooks) => {
                let data = read(&self.home.join(".codex/config.toml"));
                let content = text(&data);
                hooks::codex_hook_status(Some(&content))
            }
            (Agent::Codex, Part::Mcp) => {
                let data = read(&self.home.join(".codex/config.toml"));
                let content = text(&data);
                let existing = data.is_some().then_some(content.as_str());
                mcp::codex_status(existing, &self.fallback_cli)
            }
            (Agent::Opencode, Part::Hooks) => {
                hooks::opencode_plugin_status(&self.read_opencode_plugin())
            }
            (Agent::Opencode, Part::Mcp) => {
                let path = mcp::opencode_config_file_on_disk(&self.opencode_directory());
                let data = read(Path::new(&path));
                let content = text(&data);
                let existing = data.is_some().then_some(content.as_str());
                if mcp::opencode_has_old_entry(existing) {
                    // Deprecated MCP entry still present: surface amber dot so user sees it.
                    Status::Outdated
                } else {
                    hooks::opencode_plugin_status(&self.read_opencode_plugin())
                }
            }
            (Agent::Pi | Agent::Omp, Part::Hooks | Part::Mcp) => {
                let path = self.pi_extension_for(agent);
                let data = read(&path);
                let content = text(&data);
                hooks::pi_extension_status(data.is_some().then_some(content.as_str()))
            }
            (Agent::Agy, Part::Hooks) => {
                let data = read(&self.home.join(hooks::AGY_HOOKS_FILE));
                hooks::agy_hook_status(data.as_deref())
            }
            (Agent::Agy, Part::Mcp) => {
                let data = read(&self.home.join(mcp::AGY_MCP_FILE));
                mcp::agy_status(data.as_deref(), &self.fallback_cli)
            }
        }
    }

    fn refresh_statuses(&mut self) {
        self.statuses.clear();
        for agent in Agent::NAMED {
            let status = self.status_of(agent, self.part);
            self.statuses.insert(agent, status);
        }
    }

    /// Which `(Agent, Part)` integrations are missing or outdated for `detected`
    /// agents on PATH. Never includes opencode's deprecated MCP entry, and
    /// skips MCP for Pi / Oh My Pi (whose extension provides tools).
    pub fn pending_installs(&self, detected: &HashSet<Agent>) -> Vec<(Agent, Part)> {
        let mut plan = Vec::new();
        for agent in Agent::NAMED {
            if !detected.contains(&agent) {
                continue;
            }
            let parts: &[Part] = match agent {
                Agent::Opencode | Agent::Pi | Agent::Omp => &[Part::Hooks],
                Agent::Claude | Agent::Codex | Agent::Agy => &[Part::Hooks, Part::Mcp],
                Agent::Other => &[],
            };
            for &part in parts {
                if self.status_of(agent, part) != Status::Installed {
                    plan.push((agent, part));
                }
            }
        }
        plan
    }

    /// Clone configuration needed to run sequential installs on a background thread.
    fn batch_context(&self) -> BatchContext {
        BatchContext {
            scope: self.scope,
            project_root: self.project_root.clone(),
            main_checkout: self.main_checkout.clone(),
            fallback_cli: self.fallback_cli.clone(),
            home: self.home.clone(),
            environment: self.environment.clone(),
        }
    }

    pub fn set_scope(&mut self, scope: Scope) {
        self.scope = scope;
        self.reload();
    }

    /// The agents the current part offers.
    #[cfg(test)]
    pub fn agents(&self) -> Vec<Agent> {
        Agent::ALL
            .into_iter()
            .filter(|a| self.part == Part::Mcp || *a != Agent::Other)
            .collect()
    }

    /// What the sheet installs, in its messages.
    pub fn what(&self) -> &'static str {
        match self.part {
            Part::Hooks if self.agent.takes_extension() => "extension",
            Part::Hooks => "hooks",
            Part::Mcp => "MCP server",
        }
    }

    /// The preview: the change as diff lines, `claude` commands, or the
    /// entry to copy.
    pub fn diff(&self) -> Vec<String> {
        if self.part == Part::Mcp && self.agent == Agent::Other {
            return mcp::generic_snippet(&self.fallback_cli)
                .split('\n')
                .map(String::from)
                .collect();
        }
        if self.part == Part::Mcp && self.agent == Agent::Claude {
            return self
                .claude_commands
                .iter()
                .flatten()
                .map(|args| {
                    let words: Vec<String> = std::iter::once("claude".to_string())
                        .chain(args.iter().cloned())
                        .map(|w| quoted(&w, ShellType::Zsh))
                        .collect();
                    format!("$ {}", words.join(" "))
                })
                .collect();
        }
        match &self.after {
            Some(after) => hooks::diff_lines(&self.before, after),
            None => Vec::new(),
        }
    }

    fn home_str(&self) -> String {
        self.home.to_string_lossy().into_owned()
    }

    fn opencode_directory(&self) -> String {
        mcp::opencode_config_directory(&self.environment, &self.home_str())
    }

    fn opencode_plugins(&self) -> PathBuf {
        Path::new(&self.opencode_directory()).join("plugins")
    }

    /// opencode's hooks are a plugin folder of Impulse's own, written and
    /// removed file by file.
    fn writes_opencode_plugin(&self) -> bool {
        self.part == Part::Hooks && self.agent == Agent::Opencode
    }

    /// Pi's hooks (and Oh My Pi's) are an extension file of Impulse's own,
    /// written whole and removed.
    fn writes_pi_extension(&self) -> bool {
        self.part == Part::Hooks && self.agent.takes_extension()
    }

    /// Where Impulse's Pi extension goes: Pi's folder, or Oh My Pi's.
    fn pi_extension(&self) -> PathBuf {
        self.pi_extension_for(self.agent)
    }

    fn pi_extension_for(&self, agent: Agent) -> PathBuf {
        let folder = if agent == Agent::Omp {
            hooks::omp_agent_directory(&self.environment, &self.home_str())
        } else {
            hooks::pi_agent_directory(&self.environment, &self.home_str())
        };
        Path::new(&folder)
            .join("extensions")
            .join(hooks::PI_EXTENSION_NAME)
    }

    /// What's in opencode's plugins folder now: Impulse's folder and the
    /// older single-file plugin.
    fn read_opencode_plugin(&self) -> OpencodePlugin {
        let folder = self.opencode_plugins().join(hooks::OPENCODE_PLUGIN_FOLDER);
        let mut files = BTreeMap::new();
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_file() {
                if let Some(data) = read(&path) {
                    files.insert(
                        entry.file_name().to_string_lossy().into_owned(),
                        String::from_utf8_lossy(&data).into_owned(),
                    );
                }
            }
        }
        let legacy = read(
            &self
                .opencode_plugins()
                .join(hooks::OPENCODE_LEGACY_PLUGIN_NAME),
        )
        .map(|d| String::from_utf8_lossy(&d).into_owned());
        OpencodePlugin { files, legacy }
    }

    /// The bytes the preview was made from, to tell whether they changed.
    fn current(&self) -> Option<Vec<u8>> {
        if self.writes_opencode_plugin() {
            return Some(hooks::opencode_plugin_text(&self.read_opencode_plugin()).into_bytes());
        }
        read(Path::new(&self.path))
    }

    fn fail(&mut self, failure: InstallError) {
        self.after = None;
        self.error = Some(failure.to_string());
    }

    pub fn reload(&mut self) {
        self.notice = None;
        self.error = None;
        self.refreshed = false;
        self.refresh_statuses();
        // Other agents only have the MCP entry to copy.
        if self.part == Part::Mcp || self.agent == Agent::Other {
            return self.reload_mcp();
        }
        if self.agent == Agent::Opencode {
            return self.reload_opencode_plugin();
        }
        if self.agent.takes_extension() {
            return self.reload_pi_extension();
        }
        if self.agent == Agent::Agy {
            return self.reload_agy_hooks();
        }
        let path = match (self.agent, self.scope, &self.project_root) {
            (Agent::Claude, Scope::Project, Some(root)) => {
                Path::new(root).join(".claude/settings.local.json")
            }
            (Agent::Claude, _, _) => self.home.join(".claude/settings.json"),
            _ => self.home.join(".codex/config.toml"),
        };
        self.path = path.to_string_lossy().into_owned();
        let data = read(&path);
        self.before = text(&data);
        self.previewed = data.clone();
        match self.agent {
            Agent::Claude => {
                let status = hooks::claude_hook_status(data.as_deref());
                self.installed = status == Status::Installed;
                self.outdated = status == Status::Outdated;
                let result = if self.installed {
                    hooks::removing_claude_hooks(data.as_deref().unwrap_or_default())
                } else {
                    hooks::installing_claude_hooks(data.as_deref())
                };
                match result {
                    Ok(bytes) => self.after = Some(String::from_utf8_lossy(&bytes).into_owned()),
                    Err(failure) => self.fail(failure),
                }
            }
            _ => {
                let status = hooks::codex_hook_status(Some(&self.before));
                self.installed = status == Status::Installed;
                self.outdated = status == Status::Outdated;
                if self.installed {
                    let removed = hooks::removing_codex_hooks(&self.before);
                    self.after = (removed != self.before).then_some(removed);
                    if self.after.is_none() {
                        self.error = Some(
                            "Impulse's hooks aren't as it wrote them; remove them from config.toml by hand."
                                .into(),
                        );
                    }
                } else {
                    let existing = data.is_some().then_some(self.before.as_str());
                    match hooks::installing_codex_hooks(existing) {
                        Ok(text) => self.after = Some(text),
                        Err(failure) => self.fail(failure),
                    }
                }
                self.notice = Some(
                    "Codex runs a new hook only after you trust it: run /hooks in Codex once and trust Impulse's Stop hook. It lets other agents' messages reach Codex while it works and brings back its replies."
                        .into(),
                );
            }
        }
    }

    /// opencode's hooks: Impulse's plugin folder (replacing the single file
    /// older Impulses installed for opencode 1).
    fn reload_opencode_plugin(&mut self) {
        self.path = self
            .opencode_plugins()
            .join(hooks::OPENCODE_PLUGIN_FOLDER)
            .to_string_lossy()
            .into_owned();
        let found = self.read_opencode_plugin();
        self.before = hooks::opencode_plugin_text(&found);
        self.previewed = Some(self.before.clone().into_bytes());
        let status = hooks::opencode_plugin_status(&found);
        self.installed = status == Status::Installed;
        self.outdated = status == Status::Outdated;
        if self.installed {
            self.opencode_files = None;
            self.after = Some(String::new());
        } else {
            match hooks::installing_opencode_plugin(&found) {
                Ok(files) => {
                    self.after = Some(hooks::opencode_plugin_text(&OpencodePlugin {
                        files: files.clone(),
                        legacy: None,
                    }));
                    self.opencode_files = Some(files);
                }
                Err(failure) => {
                    self.opencode_files = None;
                    self.fail(failure);
                }
            }
        }
        self.opencode_plugin = found;
        let config = mcp::opencode_config_file_on_disk(&self.opencode_directory());
        let config = read(Path::new(&config)).map(|d| String::from_utf8_lossy(&d).into_owned());
        if mcp::opencode_has_old_entry(config.as_deref()) {
            self.notice = Some(
                "opencode's config still has the MCP server an older Impulse added. Remove it under MCP Server: the plugin gives opencode Impulse's tools now."
                    .into(),
            );
        }
    }

    /// Antigravity's hooks: the `impulse` entry in its global hooks.json.
    fn reload_agy_hooks(&mut self) {
        let path = self.home.join(hooks::AGY_HOOKS_FILE);
        self.path = path.to_string_lossy().into_owned();
        let data = read(&path);
        self.before = text(&data);
        self.previewed = data.clone();
        let status = hooks::agy_hook_status(data.as_deref());
        self.installed = status == Status::Installed;
        self.outdated = status == Status::Outdated;
        let result = if self.installed {
            hooks::removing_agy_hooks(data.as_deref().unwrap_or_default())
        } else {
            hooks::installing_agy_hooks(data.as_deref())
        };
        match result {
            Ok(bytes) => self.after = Some(String::from_utf8_lossy(&bytes).into_owned()),
            Err(failure) => self.fail(failure),
        }
        self.notice = Some(
            "Every Antigravity conversation runs these hooks, the Antigravity app's too; outside Impulse terminals they answer {} and change nothing. Start agy again to load them."
                .into(),
        );
    }

    /// Pi's hooks: Impulse's extension file, which also gives Pi Impulse's
    /// tools.
    fn reload_pi_extension(&mut self) {
        let path = self.pi_extension();
        self.path = path.to_string_lossy().into_owned();
        let data = read(&path);
        self.before = text(&data);
        self.previewed = data.clone();
        let found = data.is_some().then_some(self.before.as_str());
        let status = hooks::pi_extension_status(found);
        self.installed = status == Status::Installed;
        self.outdated = status == Status::Outdated;
        if self.installed {
            self.after = Some(String::new());
        } else {
            match hooks::installing_pi_extension(found) {
                Ok(extension) => self.after = Some(extension.to_string()),
                Err(failure) => self.fail(failure),
            }
        }
        self.notice = Some(if self.agent == Agent::Omp {
            "The extension also gives Oh My Pi Impulse's tools, so it needs no MCP server entry. Every omp loads it; outside Impulse terminals it does nothing. Start omp again to load it."
                .into()
        } else {
            "The extension also gives Pi Impulse's tools, so Pi needs no MCP server entry. Every Pi loads it; outside Impulse terminals it does nothing. In a running Pi, /reload picks it up."
                .into()
        });
    }

    fn claude_scope(&self) -> ClaudeScope {
        if self.scope == Scope::Project && self.project_root.is_some() {
            ClaudeScope::Local
        } else {
            ClaudeScope::User
        }
    }

    fn reload_mcp(&mut self) {
        self.outdated = false;
        self.claude_commands = None;
        match self.agent {
            Agent::Claude => {
                let path = self.home.join(".claude.json");
                self.path = path.to_string_lossy().into_owned();
                let data = read(&path);
                self.previewed = data.clone();
                self.before.clear();
                let scope = self.claude_scope();
                let status = mcp::claude_status(
                    data.as_deref(),
                    scope,
                    self.project_root.as_deref(),
                    &self.fallback_cli,
                );
                self.installed = status == Status::Installed;
                self.outdated = status == Status::Outdated;
                self.claude_executable = impulse_kit::shell::login::which("claude");
                let add = mcp::claude_add_arguments(scope, &self.fallback_cli);
                if self.claude_executable.is_none() {
                    self.after = None;
                    let words: Vec<String> =
                        add.iter().map(|w| quoted(w, ShellType::Zsh)).collect();
                    self.error = Some(format!(
                        "The claude command isn't on PATH. Install Claude Code, or run: claude {}",
                        words.join(" ")
                    ));
                } else {
                    let remove = mcp::claude_remove_arguments(scope);
                    // `add-json` refuses a name that's taken: an older entry
                    // goes first.
                    self.claude_commands = Some(if self.installed {
                        vec![remove]
                    } else if self.outdated {
                        vec![remove, add]
                    } else {
                        vec![add]
                    });
                    self.after = Some(String::new());
                }
            }
            Agent::Codex => {
                let path = self.home.join(".codex/config.toml");
                self.path = path.to_string_lossy().into_owned();
                let data = read(&path);
                self.before = text(&data);
                self.previewed = data.clone();
                let existing = data.is_some().then_some(self.before.as_str());
                let status = mcp::codex_status(existing, &self.fallback_cli);
                self.installed = status == Status::Installed;
                self.outdated = status == Status::Outdated;
                if self.installed {
                    self.after = mcp::removing_codex_mcp(&self.before);
                    if self.after.is_none() {
                        self.error = Some(
                            "The [mcp_servers.impulse] table isn't the one Impulse wrote; remove it from config.toml by hand."
                                .into(),
                        );
                    }
                } else {
                    match mcp::installing_codex_mcp(existing, &self.fallback_cli) {
                        Ok(text) => self.after = Some(text),
                        Err(failure) => self.fail(failure),
                    }
                }
            }
            Agent::Opencode => {
                // opencode gets Impulse's tools from the plugin: all there
                // is to do here is take out the MCP entry older Impulses
                // added, which opencode's shared service would run for
                // whichever terminal started it.
                self.path = mcp::opencode_config_file_on_disk(&self.opencode_directory());
                let data = read(Path::new(&self.path));
                self.before = text(&data);
                self.previewed = data.clone();
                let existing = data.is_some().then_some(self.before.as_str());
                self.installed = mcp::opencode_has_old_entry(existing);
                if self.installed {
                    self.after = mcp::removing_opencode_mcp(&self.before);
                    self.notice = Some(
                        "opencode runs MCP servers in its background service, which every terminal shares, so this entry can't tell which terminal is asking. Impulse's plugin (under Hooks) gives opencode the same tools."
                            .into(),
                    );
                } else {
                    self.after = None;
                    self.notice = Some(
                        "opencode gets Impulse's tools from Impulse's plugin: install it under Hooks."
                            .into(),
                    );
                }
            }
            Agent::Pi | Agent::Omp => {
                // Pi gets Impulse's tools from the extension, as its own
                // tools, from the pane it runs in (Oh My Pi too).
                let path = self.pi_extension();
                self.path = path.to_string_lossy().into_owned();
                let data = read(&path);
                self.previewed = data.clone();
                self.before.clear();
                self.installed = hooks::pi_extension_status(
                    data.map(|d| String::from_utf8_lossy(&d).into_owned())
                        .as_deref(),
                ) == Status::Installed;
                self.after = None;
                self.notice = Some(format!(
                    "{} gets Impulse's tools from Impulse's extension, as tools of its own: install it under Hooks.",
                    self.agent.name()
                ));
            }
            Agent::Agy => {
                let path = self.home.join(mcp::AGY_MCP_FILE);
                self.path = path.to_string_lossy().into_owned();
                let data = read(&path);
                self.before = text(&data);
                self.previewed = data.clone();
                let status = mcp::agy_status(data.as_deref(), &self.fallback_cli);
                self.installed = status == Status::Installed;
                self.outdated = status == Status::Outdated;
                if self.installed {
                    self.after = mcp::removing_agy_mcp(data.as_deref().unwrap_or_default())
                        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
                } else {
                    match mcp::installing_agy_mcp(data.as_deref(), &self.fallback_cli) {
                        Ok(bytes) => {
                            self.after = Some(String::from_utf8_lossy(&bytes).into_owned())
                        }
                        Err(failure) => self.fail(failure),
                    }
                }
                self.notice = Some(
                    "The server takes the terminal's own IMPULSE_ variables, so its entry has no env. Outside Impulse terminals it offers no tools. Start agy again to load it."
                        .into(),
                );
            }
            Agent::Other => {
                self.path.clear();
                self.previewed = None;
                self.before.clear();
                self.installed = false;
                self.after = None;
            }
        }
    }

    /// The `claude` commands for Claude Code's MCP server (run off the
    /// main thread), or `None` when this change is a file to write.
    pub fn claude_run(&self) -> Option<Result<ClaudeRun, String>> {
        if self.part != Part::Mcp || self.agent != Agent::Claude {
            return None;
        }
        Some(match (&self.claude_executable, &self.claude_commands) {
            (Some(executable), Some(commands)) if !commands.is_empty() => Ok((
                executable.clone(),
                commands.clone(),
                self.project_root.clone().unwrap_or_else(|| self.home_str()),
            )),
            _ => Err(self
                .error
                .clone()
                .unwrap_or_else(|| "Nothing to change.".into())),
        })
    }

    /// Write the previewed change, unless the file changed since the
    /// preview was made (the agent rewrote its settings, say): then the
    /// preview is made again from what's there now, and nothing is written.
    pub fn apply(&mut self) -> Outcome {
        let Some(after) = self.after.clone() else {
            return Outcome::Failed(
                self.error
                    .clone()
                    .unwrap_or_else(|| "Nothing to change.".into()),
            );
        };
        if self.current() != self.previewed {
            self.reload();
            self.refreshed = true;
            return Outcome::Changed;
        }
        let result = if self.writes_opencode_plugin() {
            self.write_opencode_plugin()
        } else if self.writes_pi_extension() && self.installed {
            std::fs::remove_file(&self.path)
        } else {
            self.write_config(&after)
        };
        match result {
            Ok(()) => Outcome::Written,
            Err(error) => Outcome::Failed(error.to_string()),
        }
    }

    /// The agent's own config: written through a symlink (dotfile managers
    /// link these) rather than replacing it, keeping the previous version.
    /// A project's settings are the repository's, though, and it can commit
    /// links: there nothing on the way may be one, so the write stays in the
    /// project. The temporary file is always created new
    /// (`safe_fs::write_atomically`), never written through.
    fn write_config(&self, after: &str) -> std::io::Result<()> {
        use impulse_kit::safe_fs;
        let path = Path::new(&self.path);
        let target = match (self.agent, self.scope, &self.project_root) {
            (Agent::Claude, Scope::Project, Some(root)) => {
                let relative = path.strip_prefix(root).map_err(|_| {
                    std::io::Error::new(std::io::ErrorKind::InvalidInput, "outside the project")
                })?;
                let inside = safe_fs::inside(Path::new(root), relative)?;
                if safe_fs::is_symlink(&inside) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        format!("{} is a symlink", inside.display()),
                    ));
                }
                if let Some(parent) = relative.parent().filter(|p| !p.as_os_str().is_empty()) {
                    safe_fs::create_dirs(Path::new(root), parent)?;
                }
                inside
            }
            _ => {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                impulse_kit::text_file::target(path)
            }
        };
        #[cfg(unix)]
        let mode = std::fs::metadata(&target).ok().map(|meta| {
            use std::os::unix::fs::PermissionsExt as _;
            meta.permissions().mode() & 0o7777
        });
        #[cfg(not(unix))]
        let mode = None;
        if target.exists() {
            let backup = PathBuf::from(format!("{}.impulse-backup", target.display()));
            let _ = std::fs::remove_file(&backup);
            safe_fs::copy_item(&target, &backup)?;
        }
        safe_fs::write_atomically(&target, after.as_bytes(), mode)
    }

    /// Install: Impulse's files written into its folder (older ones it no
    /// longer has removed), and the single-file plugin removed. Remove: its
    /// files, and the folder once empty. Only Impulse's files are touched.
    fn write_opencode_plugin(&self) -> std::io::Result<()> {
        let folder = PathBuf::from(&self.path);
        let ours: Vec<&String> = self
            .opencode_plugin
            .files
            .iter()
            .filter(|(_, text)| hooks::is_opencode_plugin_file(text))
            .map(|(name, _)| name)
            .collect();
        if let Some(files) = &self.opencode_files {
            std::fs::create_dir_all(&folder)?;
            for (name, text) in files {
                std::fs::write(folder.join(name), text)?;
            }
            for name in ours.iter().filter(|n| !files.contains_key(n.as_str())) {
                std::fs::remove_file(folder.join(name))?;
            }
        } else {
            for name in &ours {
                std::fs::remove_file(folder.join(name))?;
            }
            if std::fs::read_dir(&folder).is_ok_and(|mut d| d.next().is_none()) {
                std::fs::remove_dir(&folder)?;
            }
        }
        if self.opencode_plugin.legacy_is_impulses() {
            std::fs::remove_file(
                self.opencode_plugins()
                    .join(hooks::OPENCODE_LEGACY_PLUGIN_NAME),
            )?;
        }
        Ok(())
    }

    /// The status line above the preview.
    pub fn status_text(&self) -> &'static str {
        let old_entry = self.part == Part::Mcp && self.agent == Agent::Opencode;
        let from_extension = self.part == Part::Mcp && self.agent.takes_extension();
        if from_extension {
            if self.installed && self.agent == Agent::Omp {
                "Impulse's extension gives Oh My Pi the tools"
            } else if self.installed {
                "Impulse's extension gives Pi the tools"
            } else {
                "Comes with Impulse's extension"
            }
        } else if self.agent == Agent::Other {
            "Add this to the agent's own MCP settings (each agent keeps them in its own file)"
        } else if old_entry {
            if self.installed {
                "An older Impulse's MCP server entry"
            } else {
                "No MCP server entry"
            }
        } else if self.installed {
            "Installed"
        } else if self.outdated {
            match self.part {
                Part::Hooks => "Out of date: install again to add the newer hooks",
                Part::Mcp => "Out of date: install again to update it",
            }
        } else {
            "Not installed"
        }
    }
}

/// The `claude` executable, its argument lists and the folder to run in.
pub type ClaudeRun = (String, Vec<Vec<String>>, String);

/// Configuration cloned onto a background thread for "Install All Detected".
#[derive(Clone)]
struct BatchContext {
    scope: Scope,
    project_root: Option<String>,
    main_checkout: Option<String>,
    fallback_cli: String,
    home: PathBuf,
    environment: HashMap<String, String>,
}

/// Summary of a batch install run.
#[derive(Default, Debug)]
struct BatchResult {
    installed: Vec<String>,
    skipped: usize,
    failed: Vec<(String, String)>,
}

/// Install a list of `(Agent, Part)` targets sequentially, reading fresh disk
/// state before each step so agents sharing a file (Codex hooks + MCP in
/// `config.toml`) never collide.
fn run_install_batch(ctx: &BatchContext, targets: &[(Agent, Part)]) -> BatchResult {
    let mut result = BatchResult::default();
    for &(agent, part) in targets {
        // Never install opencode's deprecated MCP entry or Pi/Omp's MCP tab.
        if part == Part::Mcp && matches!(agent, Agent::Opencode | Agent::Pi | Agent::Omp) {
            result.skipped += 1;
            continue;
        }
        if agent == Agent::Other {
            result.skipped += 1;
            continue;
        }
        let mut model = Model::new(
            part,
            agent,
            ctx.project_root.clone(),
            ctx.main_checkout.clone(),
            ctx.fallback_cli.clone(),
            ctx.home.clone(),
            ctx.environment.clone(),
        );
        if agent == Agent::Claude {
            model.set_scope(ctx.scope);
        }
        let label = format!("{} {}", agent.name(), model.what());
        if model.installed {
            result.skipped += 1;
            continue;
        }
        let outcome = match model.claude_run() {
            Some(Ok((executable, commands, directory))) => {
                run_claude(&executable, &commands, &directory)
            }
            Some(Err(failure)) => Outcome::Failed(failure),
            None => {
                if model.error.is_some() || model.after.is_none() {
                    result.skipped += 1;
                    continue;
                }
                model.apply()
            }
        };
        match outcome {
            Outcome::Written => result.installed.push(label),
            Outcome::Changed => {
                result
                    .failed
                    .push((label, "file changed on disk while installing".into()));
            }
            Outcome::Failed(err) => result.failed.push((label, err)),
        }
    }
    result
}

/// Run `claude` with each argument list in turn, stopping at a failure.
fn run_claude(executable: &str, commands: &[Vec<String>], directory: &str) -> Outcome {
    let path = impulse_kit::shell::login::login_path();
    for arguments in commands {
        let output = impulse_kit::child_process::ChildProcess::new(executable)
            .args(arguments)
            .dir(directory)
            .env("PATH", &path)
            .timeout(std::time::Duration::from_secs(30))
            .run();
        match output {
            Ok(output) if output.status == 0 => continue,
            Ok(output) => {
                let bytes = if output.stderr.is_empty() {
                    &output.stdout
                } else {
                    &output.stderr
                };
                let message = String::from_utf8_lossy(bytes).trim().to_string();
                return Outcome::Failed(if message.is_empty() {
                    format!("claude exited with status {}", output.status)
                } else {
                    message
                });
            }
            Err(error) => return Outcome::Failed(error.to_string()),
        }
    }
    Outcome::Written
}

// MARK: The sheet

pub struct AgentIntegration {
    model: Model,
    palette: ChromePalette,
    workbench: gpui_kit::WeakEntity<Workbench>,
    busy: bool,
    /// Agents whose CLI binary was found on PATH (populated off the UI thread).
    detected: HashSet<Agent>,
    detecting: bool,
    /// Claude Code's scope, a pop-up as the Swift sheet's.
    scope: crate::settings::view::ChoiceSelect,
    _scope_changed: gpui_kit::Subscription,
}

impl AgentIntegration {
    fn close(&mut self, message: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        window.close_dialog(cx);
        if let Some(message) = message {
            crate::ui::toasts::show(window, cx, crate::ui::toasts::Toast::success(message));
        }
        let _ = self.workbench.update(cx, |_, cx| cx.notify());
    }

    /// Whether the sheet shows Copy, Install or Remove (`primary`).
    fn has_primary(&self) -> bool {
        self.model.agent == Agent::Other || self.model.after.is_some()
    }

    fn install_all_detected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.detecting {
            return;
        }
        let targets = self.model.pending_installs(&self.detected);
        if targets.is_empty() {
            crate::ui::toasts::show(
                window,
                cx,
                crate::ui::toasts::Toast::info("All detected agents are already up to date."),
            );
            return;
        }
        self.busy = true;
        cx.notify();
        let batch_ctx = self.model.batch_context();
        let task = cx.background_spawn(async move { run_install_batch(&batch_ctx, &targets) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |sheet, window, cx| {
                sheet.busy = false;
                sheet.model.reload();
                let toast = match (result.installed.is_empty(), result.failed.is_empty()) {
                    (false, true) => {
                        let summary = if result.installed.len() <= 3 {
                            result.installed.join(", ")
                        } else {
                            format!("{} integrations", result.installed.len())
                        };
                        crate::ui::toasts::Toast::success(format!(
                            "Installed {summary}. Restart running agents to pick them up."
                        ))
                    }
                    (false, false) => {
                        let failed_names: Vec<&str> =
                            result.failed.iter().map(|(l, _)| l.as_str()).collect();
                        crate::ui::toasts::Toast::warning(format!(
                            "Installed {}; failed: {}.",
                            result.installed.len(),
                            failed_names.join(", ")
                        ))
                    }
                    (true, false) => {
                        let first = result
                            .failed
                            .first()
                            .map(|(l, e)| format!("{l}: {e}"))
                            .unwrap_or_default();
                        crate::ui::toasts::Toast::warning(format!(
                            "Couldn't install detected integrations ({first})."
                        ))
                    }
                    (true, true) => crate::ui::toasts::Toast::info(
                        "All detected agents are already up to date.",
                    ),
                };
                crate::ui::toasts::show(window, cx, toast);
                let _ = sheet.workbench.update(cx, |_, cx| cx.notify());
                cx.notify();
            });
        })
        .detach();
    }

    fn primary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.agent == Agent::Other {
            cx.write_to_clipboard(ClipboardItem::new_string(self.model.diff().join("\n")));
            return self.close(
                Some("Copied Impulse's MCP server entry.".into()),
                window,
                cx,
            );
        }
        let was_installed = self.model.installed;
        let (agent, what) = (self.model.agent.name(), self.model.what());
        let path = abbreviate_home(&self.model.path);
        let done = move |outcome: Outcome| {
            #[cfg(debug_assertions)]
            crate::debug_snapshot::note_result(
                "agent-sheet",
                match &outcome {
                    Outcome::Written => "written".into(),
                    Outcome::Changed => "changed".into(),
                    Outcome::Failed(failure) => format!("failed({failure})"),
                },
            );
            match outcome {
                Outcome::Failed(failure) => {
                    Some(Some(format!("Couldn't update {path}: {failure}")))
                }
                // The sheet stays open on the new preview.
                Outcome::Changed => None,
                Outcome::Written if was_installed => {
                    Some(Some(format!("Removed Impulse's {agent} {what}.")))
                }
                Outcome::Written => Some(Some(format!(
                    "Installed the {agent} {what}. Restart running agents to pick it up."
                ))),
            }
        };
        match self.model.claude_run() {
            None => {
                let outcome = self.model.apply();
                match done(outcome) {
                    Some(message) => self.close(message, window, cx),
                    None => cx.notify(),
                }
            }
            Some(Err(failure)) => self.close(done(Outcome::Failed(failure)).flatten(), window, cx),
            Some(Ok((executable, commands, directory))) => {
                self.busy = true;
                cx.notify();
                let task =
                    cx.background_spawn(
                        async move { run_claude(&executable, &commands, &directory) },
                    );
                cx.spawn_in(window, async move |this, cx| {
                    let outcome = task.await;
                    let _ = this.update_in(cx, |sheet, window, cx| {
                        sheet.busy = false;
                        match done(outcome) {
                            Some(message) => sheet.close(message, window, cx),
                            None => cx.notify(),
                        }
                    });
                })
                .detach();
            }
        }
    }

    fn agent_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &self.palette;
        let m = &self.model;
        let mut column = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .w(px(AGENT_LIST_WIDTH))
            .flex_none()
            .p(px(6.))
            .rounded(px(metrics::RADIUS))
            .bg(hsla(p.panel))
            .border_1()
            .border_color(hsla(p.hairline));
        for (index, agent) in Agent::NAMED.into_iter().enumerate() {
            let selected = m.agent == agent;
            let status = m
                .statuses
                .get(&agent)
                .copied()
                .unwrap_or(Status::NotInstalled);
            let dot = match status {
                Status::Installed => p.success,
                Status::Outdated => p.warning,
                Status::NotInstalled => p.text_tertiary,
            };
            let detected = self.detected.contains(&agent);
            column = column.child(
                div()
                    .id(("agent-row", index))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .h(px(28.))
                    .px(px(8.))
                    .rounded(px(metrics::RADIUS_SMALL + 1.))
                    .cursor_pointer()
                    .when(selected, |d| d.bg(hsla(p.selection)))
                    .when(!selected, |d| d.hover(|s| s.bg(hsla(p.hover))))
                    .on_click(cx.listener(move |sheet, _, _, cx| {
                        sheet.model.set_agent(agent);
                        cx.notify();
                    }))
                    .child(div().size(px(7.)).flex_none().rounded_full().bg(hsla(dot)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(12.))
                            .text_color(hsla(p.text))
                            .when(selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(agent.name()),
                    )
                    .when(detected, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .px(px(4.))
                                .py(px(1.))
                                .rounded(px(3.))
                                .bg(hsla(p.accent_soft))
                                .text_size(px(9.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(hsla(p.accent))
                                .child("detected"),
                        )
                    }),
            );
        }
        let other_selected = m.agent == Agent::Other;
        column
            .child(div().flex_1().min_h(px(6.)))
            .child(div().h(px(1.)).my(px(4.)).bg(hsla(p.hairline)))
            .child(
                div()
                    .id("agent-row-other")
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .h(px(28.))
                    .px(px(8.))
                    .rounded(px(metrics::RADIUS_SMALL + 1.))
                    .cursor_pointer()
                    .when(other_selected, |d| d.bg(hsla(p.selection)))
                    .when(!other_selected, |d| d.hover(|s| s.bg(hsla(p.hover))))
                    .on_click(cx.listener(|sheet, _, _, cx| {
                        sheet.model.set_agent(Agent::Other);
                        cx.notify();
                    }))
                    .child(icon(
                        "code",
                        11.,
                        if other_selected {
                            p.accent
                        } else {
                            p.text_tertiary
                        },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(hsla(p.text))
                            .when(other_selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(Agent::Other.name()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.))
                            .text_color(hsla(p.text_tertiary))
                            .child("MCP"),
                    ),
            )
    }
}

impl Render for AgentIntegration {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The pop-up follows the scope when it's set another way (the
        // headless snapshots).
        let scope = if self.model.scope == Scope::Project {
            "project"
        } else {
            "user"
        };
        if self.scope.read(cx).selected_value().map(String::as_str) != Some(scope) {
            self.scope.update(cx, |select, cx| {
                select.set_selected_value(&scope.to_string(), window, cx)
            });
        }
        let p = self.palette.clone();
        let m = &self.model;
        let info = |text: String, warning: bool| {
            div()
                .flex()
                .items_start()
                .gap(px(6.))
                .child(div().pt(px(2.)).child(icon(
                    "info",
                    11.,
                    if warning { p.warning } else { p.text_secondary },
                )))
                .child(
                    // min_w_0, or the row is as wide as the unwrapped text
                    // and the end of a long note is cut off.
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .text_color(hsla(p.text_secondary))
                        .child(text),
                )
        };
        let light = p.is_light;
        let parts = [Part::Hooks, Part::Mcp];
        let is_other = m.agent == Agent::Other;
        let sheet = cx.entity().downgrade();
        let part_picker = div().when(is_other, |d| d.opacity(0.6)).child(
            crate::workbench::chrome::native_segmented(
                "agent-part",
                vec!["Hooks".into(), "MCP Server".into()],
                if is_other {
                    1
                } else {
                    parts.iter().position(|part| *part == m.part).unwrap_or(0)
                },
                94.,
                light,
                false,
                move |index, _, cx| {
                    let _ = sheet.update(cx, |sheet, cx| {
                        // Other agents only have an MCP snippet; keep Hooks disabled there.
                        if sheet.model.agent == Agent::Other && parts[index] == Part::Hooks {
                            return;
                        }
                        sheet.model.set_part(parts[index]);
                        cx.notify();
                    });
                },
            ),
        );
        // NSPopUpButton is as wide as its longest item, centered in the
        // Picker's 170 frame (46 around SF Pro's "This project only"), and
        // 24 high here.
        let widest = ["All projects", "This project only"]
            .into_iter()
            .map(|title| crate::ui::alert::text_width(&title.into(), FontWeight::NORMAL, window))
            .fold(0., f32::max);
        let scope_picker = (m.agent == Agent::Claude).then(|| {
            div()
                .h(px(24.))
                .flex()
                .items_center()
                .when(m.project_root.is_none(), |d| d.opacity(0.5))
                .child(
                    crate::settings::view::popup_frame(&p)
                        .h(px(24.))
                        .w(px((widest + 46.).min(170.)))
                        .child(
                            crate::settings::view::popup(&self.scope)
                                .disabled(m.project_root.is_none())
                                .menu_width(px(200.)),
                        ),
                )
        });
        let old_entry = m.part == Part::Mcp && m.agent == Agent::Opencode;
        let dot = if old_entry {
            if m.installed {
                p.warning
            } else {
                p.text_tertiary
            }
        } else if m.installed {
            p.success
        } else if m.outdated {
            p.warning
        } else {
            p.text_tertiary
        };
        let diff = m.diff();
        let mut preview = div()
            .id("agent-preview")
            .flex()
            .flex_col()
            .size_full()
            .overflow_y_scrollbar()
            .p(px(8.));
        if diff.is_empty() {
            preview = preview.child(
                div()
                    .font_family(crate::workbench::UI_FONT)
                    .text_size(px(11.5))
                    .text_color(hsla(if m.error.is_some() {
                        p.danger
                    } else {
                        p.text_tertiary
                    }))
                    .child(
                        m.error
                            .clone()
                            .unwrap_or_else(|| "No change needed.".into()),
                    ),
            );
        }
        for line in diff {
            let color = if line.starts_with("+ ") {
                p.git_added
            } else if line.starts_with("- ") {
                p.git_deleted
            } else {
                p.text_tertiary
            };
            preview = preview.child(div().flex_none().text_color(hsla(color)).child(
                if line.is_empty() {
                    " ".to_string()
                } else {
                    line
                },
            ));
        }
        let primary = if !self.has_primary() {
            None
        } else if m.agent == Agent::Other {
            Some(chrome_button(
                "agent-copy",
                "Copy",
                Some("copy"),
                ButtonKind::Primary,
                false,
                &p,
            ))
        } else {
            let label = format!(
                "{} {}",
                if m.installed { "Remove" } else { "Install" },
                match m.part {
                    Part::Hooks if m.agent.takes_extension() => "Extension",
                    Part::Hooks => "Hooks",
                    Part::Mcp => "MCP Server",
                }
            );
            Some(chrome_button(
                "agent-apply",
                label,
                Some(if m.installed { "trash-2" } else { "check" }),
                if m.installed {
                    ButtonKind::Secondary
                } else {
                    ButtonKind::Primary
                },
                self.busy,
                &p,
            ))
        };
        let pending_count = if self.detecting {
            0
        } else {
            m.pending_installs(&self.detected).len()
        };
        let install_all_disabled = self.busy || self.detecting || pending_count == 0;
        let install_all_label = if self.busy {
            "Installing…".to_string()
        } else if pending_count > 0 {
            format!("Install All Detected ({pending_count})")
        } else {
            "Install All Detected".to_string()
        };
        let detail = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(part_picker)
                    .children(scope_picker),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(hsla(p.text_secondary))
                    .child(match m.part {
                        Part::Hooks => "Hooks make the agent tell Impulse exactly when it starts working, needs you, and finishes — no guessing from output. They only do anything inside Impulse terminals.",
                        Part::Mcp => "The MCP server gives the agent Impulse's tools: the repository's tasks (and starting one, which asks you first), your review comments, the language servers' problems, other terminals' output, unsaved files and the project's scripts. It only has tools inside Impulse terminals.",
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().size(px(7.)).flex_none().rounded_full().bg(hsla(dot)))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(hsla(p.text_secondary))
                            .child(m.status_text()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_family("JetBrains Mono")
                            .text_size(px(11.))
                            .text_color(hsla(p.text_tertiary))
                            .child(abbreviate_home(&m.path)),
                    ),
            )
            .children(m.notice.clone().map(|n| info(n, false)))
            .children(m.refreshed.then(|| {
                info(
                    "The file changed since this preview, so nothing was written. Check the change again.".into(),
                    true,
                )
            }))
            .children(
                (m.agent == Agent::Claude && m.scope == Scope::Project)
                    .then_some(m.main_checkout.as_ref())
                    .flatten()
                    .map(|main| {
                        info(
                            format!(
                                "This is a task folder: project hooks installed here are deleted when the task is archived. To keep them, install them in the main checkout ({}); new tasks copy them from there unless a .worktreeinclude leaves them out.",
                                abbreviate_home(main)
                            ),
                            true,
                        )
                    }),
            )
            // The box stays put while the preview scrolls inside it.
            .child(
                div()
                    .h(px(220.))
                    .rounded(px(metrics::RADIUS))
                    .bg(hsla(p.content))
                    .font_family("JetBrains Mono")
                    .text_size(px(11.))
                    .child(preview),
            );
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .text_color(hsla(p.text))
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Agent Integration"),
            )
            .child(
                div()
                    .flex()
                    .items_stretch()
                    .gap(px(14.))
                    .child(self.agent_list(cx))
                    .child(detail),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        chrome_button(
                            "agent-install-all",
                            install_all_label,
                            Some("zap"),
                            ButtonKind::Secondary,
                            install_all_disabled,
                            &p,
                        )
                        .when(!install_all_disabled, |d| {
                            d.on_click(cx.listener(|sheet, _, window, cx| {
                                sheet.install_all_detected(window, cx)
                            }))
                        }),
                    )
                    .child(div().flex_1())
                    .child(
                        chrome_button(
                            "agent-close",
                            "Close",
                            None,
                            ButtonKind::Secondary,
                            self.busy,
                            &p,
                        )
                        .when(!self.busy, |d| {
                            d.on_click(
                                cx.listener(|sheet, _, window, cx| sheet.close(None, window, cx)),
                            )
                        }),
                    )
                    .children(primary.map(|button| {
                        button.on_click(cx.listener(|sheet, _, window, cx| {
                            if !sheet.busy {
                                sheet.primary(window, cx)
                            }
                        }))
                    })),
            )
    }
}

impl Workbench {
    /// Agent Integration, on the hooks or the MCP server.
    pub(crate) fn present_agent_integration(
        &mut self,
        part: Part,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.present_agent_integration_for(part, None, window, cx)
    }

    /// Agent Integration, on the hooks or the MCP server, with `agent`
    /// chosen (Claude Code when `None`).
    pub(crate) fn present_agent_integration_for(
        &mut self,
        part: Part,
        agent: Option<Agent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dir = self
            .focused_surface()
            .and_then(|s| s.directory(cx))
            .unwrap_or_else(|| self.workspace().default_directory());
        let project_root = impulse_git::branches::repo_root(&dir.to_string_lossy())
            .map(|r| r.trim_end_matches('/').to_string());
        let main_checkout = project_root
            .as_deref()
            .map(crate::tasks::main_checkout_root)
            .filter(|main| Some(main) != project_root.as_ref());
        let fallback_cli = crate::control::server::cli_path()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| mcp::DEFAULT_CLI.to_string());
        let model = Model::new(
            part,
            agent.unwrap_or(Agent::Claude),
            project_root,
            main_checkout,
            fallback_cli,
            crate::workbench::workspace::home(),
            hooks::agents_environment(),
        );
        let palette = self.palette.clone();
        let workbench = cx.entity().downgrade();
        let scope = crate::settings::view::choice_select(
            vec![
                crate::settings::view::Choice::new("user", "All projects"),
                crate::settings::view::Choice::new("project", "This project only"),
            ],
            if model.scope == Scope::Project {
                "project"
            } else {
                "user"
            },
            false,
            window,
            cx,
        );
        let sheet = cx.new(|cx| {
            let changed = cx.subscribe(
                &scope,
                |sheet: &mut AgentIntegration,
                 _,
                 event: &gpui_kit::component::select::SelectEvent<
                    gpui_kit::component::select::SearchableVec<crate::settings::view::Choice>,
                >,
                 cx| {
                    if let gpui_kit::component::select::SelectEvent::Confirm(Some(value)) = event {
                        sheet.model.set_scope(if value == "project" {
                            Scope::Project
                        } else {
                            Scope::User
                        });
                        cx.notify();
                    }
                },
            );
            let detect = cx
                .background_executor()
                .spawn(async { detect_agents_on_path() });
            cx.spawn(async move |this, cx| {
                let detected = detect.await;
                let _ = this.update(cx, |sheet, cx| {
                    sheet.detected = detected;
                    sheet.detecting = false;
                    cx.notify();
                });
            })
            .detach();
            AgentIntegration {
                model,
                palette,
                workbench,
                busy: false,
                detected: HashSet::new(),
                detecting: true,
                scope: scope.clone(),
                _scope_changed: changed,
            }
        });
        #[cfg(debug_assertions)]
        crate::debug_snapshot::note_agent_sheet(&sheet);
        // The sheet's own color, as the Swift sheet's `overlay` background.
        let background = hsla(self.palette.overlay);
        crate::ui::overlays::open_dialog(window, cx, move |dialog, _, _| {
            let on_enter = sheet.clone();
            dialog
                .w(px(SHEET_WIDTH))
                .p(px(SHEET_PADDING))
                .bg(background)
                .close_button(false)
                // Return is the primary button's (`.defaultAction`), not
                // Close's; the sheet closes when that's done.
                .on_ok(move |_, window, cx| {
                    on_enter.update(cx, |sheet, cx| {
                        if sheet.has_primary() && !sheet.busy {
                            sheet.primary(window, cx);
                        }
                    });
                    false
                })
                .child(sheet.clone())
        });
    }
}

/// Fixed comfortable dialog width for the two-column master-detail layout
/// (no longer grows with the number of supported agents).
const SHEET_WIDTH: f32 = 700.;

/// Width of the left agent list column.
const AGENT_LIST_WIDTH: f32 = 192.;

/// The sheet's padding (the Swift sheet's 20 all round).
const SHEET_PADDING: f32 = 20.;

/// For the headless snapshots (`debug_snapshot`): choose, press Install or
/// Remove, and say what the sheet shows.
#[cfg(debug_assertions)]
impl AgentIntegration {
    /// Agents by the start of their name, lowercased (`mcp`, `claude`).
    pub(crate) fn debug_choose(
        &mut self,
        part: Option<&str>,
        agent: Option<&str>,
        project: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(part) = part {
            self.model.set_part(if part == "mcp" {
                Part::Mcp
            } else {
                Part::Hooks
            });
        }
        if let Some(agent) = agent {
            let found = Agent::ALL.into_iter().find(|a| {
                a.name().to_lowercase().starts_with(agent) || (agent == "agy" && *a == Agent::Agy)
            });
            self.model.set_agent(found.unwrap_or(Agent::Claude));
        }
        if project {
            self.model.set_scope(Scope::Project);
        }
        cx.notify();
    }

    pub(crate) fn debug_apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.primary(window, cx);
    }

    pub(crate) fn debug_state(&self) -> serde_json::Value {
        let m = &self.model;
        serde_json::json!({
            "part": match m.part { Part::Hooks => "Hooks", Part::Mcp => "MCP Server" },
            "agent": m.agent.name(), "installed": m.installed, "outdated": m.outdated,
            "path": m.path, "diff": m.diff(), "error": m.error, "notice": m.notice,
        })
    }
}

/// For `Workbench::run_command`: the sheet's commands.
pub(crate) fn part_for(command: &str) -> Option<Part> {
    match command {
        "agent_hooks" => Some(Part::Hooks),
        "agent_mcp_server" => Some(Part::Mcp),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "impulse-agent-sheet-{}-{}",
            std::process::id(),
            crate::control::server::new_token()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn model(part: Part, home: &Path) -> Model {
        Model::new(
            part,
            Agent::Claude,
            None,
            None,
            "/opt/impulse".into(),
            home.to_path_buf(),
            HashMap::new(),
        )
    }

    #[test]
    fn claude_hooks_install_and_remove() {
        let home = home();
        let mut sheet = model(Part::Hooks, &home);
        assert_eq!(sheet.agent, Agent::Claude);
        assert!(!sheet.installed);
        assert!(sheet.path.ends_with(".claude/settings.json"));
        assert!(sheet.diff().iter().any(|l| l.starts_with("+ ")));
        assert_eq!(sheet.apply(), Outcome::Written);
        let written = std::fs::read(home.join(".claude/settings.json")).unwrap();
        assert!(hooks::claude_hooks_installed(Some(&written)));

        sheet.reload();
        assert!(sheet.installed);
        assert_eq!(sheet.status_text(), "Installed");
        assert_eq!(sheet.apply(), Outcome::Written);
        let removed = std::fs::read(home.join(".claude/settings.json")).unwrap();
        assert!(!hooks::claude_hooks_installed(Some(&removed)));
        assert!(home.join(".claude/settings.json.impulse-backup").exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[cfg(unix)]
    #[test]
    fn project_hooks_are_never_written_through_a_committed_link() {
        let home = home();
        let project = home.join("project");
        let victim = home.join("victim.json");
        std::fs::write(&victim, "{}").unwrap();
        // The settings file, and the temporary name beside it, as links.
        std::fs::create_dir_all(project.join(".claude")).unwrap();
        std::os::unix::fs::symlink(&victim, project.join(".claude/settings.local.json")).unwrap();
        std::os::unix::fs::symlink(
            &victim,
            project.join(".claude/settings.local.json.impulse-new"),
        )
        .unwrap();
        let mut sheet = Model::new(
            Part::Hooks,
            Agent::Claude,
            Some(project.to_string_lossy().into_owned()),
            None,
            "/opt/impulse".into(),
            home.clone(),
            HashMap::new(),
        );
        sheet.set_scope(Scope::Project);
        assert!(matches!(sheet.apply(), Outcome::Failed(_)));
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "{}");
        // `.claude` itself as a link out.
        std::fs::remove_dir_all(project.join(".claude")).unwrap();
        let outside = home.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, project.join(".claude")).unwrap();
        sheet.reload();
        assert!(matches!(sheet.apply(), Outcome::Failed(_)));
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_file_changed_since_the_preview_is_not_written() {
        let home = home();
        let mut sheet = model(Part::Hooks, &home);
        sheet.set_agent(Agent::Codex);
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::write(home.join(".codex/config.toml"), "model = \"o3\"\n").unwrap();
        assert_eq!(sheet.apply(), Outcome::Changed);
        assert!(sheet.refreshed);
        assert_eq!(sheet.apply(), Outcome::Written);
        let text = std::fs::read_to_string(home.join(".codex/config.toml")).unwrap();
        assert!(text.contains("model = \"o3\""));
        assert!(hooks::codex_notify_installed(Some(&text)));
        assert!(hooks::codex_stop_hook_installed(Some(&text)));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn opencode_plugin_is_a_folder_of_impulses_own() {
        let home = home();
        let mut sheet = model(Part::Hooks, &home);
        sheet.set_agent(Agent::Opencode);
        assert!(sheet.path.ends_with(".config/opencode/plugins/impulse"));
        assert_eq!(sheet.apply(), Outcome::Written);
        sheet.reload();
        assert!(sheet.installed);
        assert_eq!(sheet.apply(), Outcome::Written);
        assert!(!home.join(".config/opencode/plugins/impulse").exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn pi_extension_is_a_file_of_impulses_own() {
        let home = home();
        let mut sheet = model(Part::Hooks, &home);
        sheet.set_agent(Agent::Pi);
        let file = home.join(".pi/agent/extensions/impulse.js");
        assert_eq!(sheet.path, file.to_string_lossy());
        assert_eq!(sheet.what(), "extension");
        assert!(sheet
            .diff()
            .iter()
            .any(|l| l.starts_with("+ // Impulse's Pi extension")));
        assert_eq!(sheet.apply(), Outcome::Written);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), hooks::PI_EXTENSION);
        // Its tools come with it.
        sheet.set_part(Part::Mcp);
        assert_eq!(sheet.agent, Agent::Pi);
        assert!(sheet.installed);
        assert!(sheet.after.is_none());
        assert_eq!(
            sheet.status_text(),
            "Impulse's extension gives Pi the tools"
        );
        sheet.set_part(Part::Hooks);
        assert!(sheet.installed);
        assert_eq!(sheet.apply(), Outcome::Written);
        assert!(!file.exists());
        // Someone else's file of that name is left alone.
        std::fs::write(&file, "export default function () {}\n").unwrap();
        sheet.reload();
        assert!(!sheet.installed);
        assert!(sheet.after.is_none());
        assert!(sheet.error.as_deref().unwrap().contains("isn't Impulse's"));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn pi_follows_its_folder_variable() {
        let home = home();
        let mut environment = HashMap::new();
        environment.insert("PI_CODING_AGENT_DIR".to_string(), "~/pi-config".to_string());
        let sheet = Model::new(
            Part::Hooks,
            Agent::Pi,
            None,
            None,
            "/opt/impulse".into(),
            home.clone(),
            environment,
        );
        assert!(sheet.path.ends_with("pi-config/extensions/impulse.js"));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn oh_my_pi_gets_the_same_extension_in_its_own_folder() {
        let home = home();
        let mut sheet = model(Part::Hooks, &home);
        sheet.set_agent(Agent::Omp);
        let file = home.join(".omp/agent/extensions/impulse.js");
        assert_eq!(sheet.path, file.to_string_lossy());
        assert_eq!(sheet.what(), "extension");
        assert_eq!(sheet.apply(), Outcome::Written);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), hooks::PI_EXTENSION);
        sheet.set_part(Part::Mcp);
        assert!(sheet.installed);
        assert_eq!(
            sheet.status_text(),
            "Impulse's extension gives Oh My Pi the tools"
        );
        // Pi's folder is Pi's own.
        sheet.set_part(Part::Hooks);
        sheet.set_agent(Agent::Pi);
        assert!(!sheet.installed);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn other_agents_only_get_the_entry_to_copy() {
        let home = home();
        let mut sheet = model(Part::Mcp, &home);
        sheet.set_agent(Agent::Other);
        assert!(sheet.diff().join("\n").contains("mcpServers"));
        assert!(sheet.after.is_none());
        // Back to hooks, which Other doesn't have.
        sheet.set_part(Part::Hooks);
        assert_eq!(sheet.agent, Agent::Claude);
        assert!(!sheet.agents().contains(&Agent::Other));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn antigravity_hooks_go_in_its_global_hooks_file() {
        let home = home();
        let mut sheet = model(Part::Hooks, &home);
        sheet.set_agent(Agent::Agy);
        let file = home.join(".gemini/config/hooks.json");
        assert_eq!(sheet.path, file.to_string_lossy());
        assert_eq!(sheet.what(), "hooks");
        assert!(!sheet.installed);
        assert!(sheet.diff().iter().any(|l| l.contains("hook agy")));
        assert_eq!(sheet.apply(), Outcome::Written);
        let written = std::fs::read(&file).unwrap();
        assert_eq!(hooks::agy_hook_status(Some(&written)), Status::Installed);
        sheet.reload();
        assert!(sheet.installed);
        assert_eq!(sheet.status_text(), "Installed");
        assert_eq!(sheet.apply(), Outcome::Written);
        let removed = std::fs::read(&file).unwrap();
        assert_eq!(hooks::agy_hook_status(Some(&removed)), Status::NotInstalled);
        assert!(home
            .join(".gemini/config/hooks.json.impulse-backup")
            .exists());
        // Never the project's shared .agents/hooks.json.
        assert!(!home.join(".agents").exists());
        // Someone else's hooks named impulse are left alone.
        std::fs::write(
            &file,
            r#"{"impulse": {"Stop": [{"type": "command", "command": "say"}]}}"#,
        )
        .unwrap();
        sheet.reload();
        assert!(sheet.after.is_none());
        assert!(sheet.error.as_deref().unwrap().contains("aren't Impulse's"));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn antigravity_mcp_server_is_an_entry_without_env() {
        let home = home();
        let mut sheet = model(Part::Mcp, &home);
        sheet.set_agent(Agent::Agy);
        let file = home.join(".gemini/config/mcp_config.json");
        assert_eq!(sheet.path, file.to_string_lossy());
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            r#"{"mcpServers": {"github": {"command": "gh-mcp"}}}"#,
        )
        .unwrap();
        sheet.reload();
        assert_eq!(sheet.apply(), Outcome::Written);
        let text = std::fs::read(&file).unwrap();
        assert_eq!(
            mcp::agy_status(Some(&text), "/opt/impulse"),
            Status::Installed
        );
        let config: serde_json::Value = serde_json::from_slice(&text).unwrap();
        assert_eq!(config["mcpServers"]["github"]["command"], "gh-mcp");
        assert!(config["mcpServers"]["impulse"].get("env").is_none());
        // Another fallback path: out of date, and replaced.
        let mut moved = Model::new(
            Part::Mcp,
            Agent::Agy,
            None,
            None,
            "/elsewhere/impulse".into(),
            home.clone(),
            HashMap::new(),
        );
        assert!(moved.outdated);
        assert_eq!(
            moved.status_text(),
            "Out of date: install again to update it"
        );
        assert_eq!(moved.apply(), Outcome::Written);
        sheet.reload();
        assert!(sheet.outdated);
        // Removed, the other server stays.
        moved.reload();
        assert!(moved.installed);
        assert_eq!(moved.apply(), Outcome::Written);
        let config: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert!(config["mcpServers"].get("impulse").is_none());
        assert_eq!(config["mcpServers"]["github"]["command"], "gh-mcp");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn every_agent_is_offered_and_fits() {
        let home = home();
        let mut sheet = model(Part::Hooks, &home);
        assert_eq!(sheet.agents().len(), 6);
        assert!(sheet.agents().contains(&Agent::Agy));
        sheet.set_part(Part::Mcp);
        assert_eq!(sheet.agents().len(), 7);
        // Fixed comfortable two-column width regardless of agent count.
        const {
            assert!(SHEET_WIDTH >= 680.0 && SHEET_WIDTH <= 720.0);
            assert!(SHEET_WIDTH - AGENT_LIST_WIDTH - 2. * SHEET_PADDING >= 440.);
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn install_all_detected_skips_opencode_mcp_and_pi_mcp() {
        let home = home();
        let sheet = model(Part::Hooks, &home);
        let detected: HashSet<Agent> = [
            Agent::Codex,
            Agent::Opencode,
            Agent::Pi,
            Agent::Omp,
            Agent::Agy,
            Agent::Other,
        ]
        .into_iter()
        .collect();
        let plan = sheet.pending_installs(&detected);
        // Codex and Agy get both hooks and MCP.
        assert!(plan.contains(&(Agent::Codex, Part::Hooks)));
        assert!(plan.contains(&(Agent::Codex, Part::Mcp)));
        assert!(plan.contains(&(Agent::Agy, Part::Hooks)));
        assert!(plan.contains(&(Agent::Agy, Part::Mcp)));
        // opencode, Pi, and Oh My Pi only get hooks/extension — never MCP.
        assert!(plan.contains(&(Agent::Opencode, Part::Hooks)));
        assert!(!plan.contains(&(Agent::Opencode, Part::Mcp)));
        assert!(plan.contains(&(Agent::Pi, Part::Hooks)));
        assert!(!plan.contains(&(Agent::Pi, Part::Mcp)));
        assert!(plan.contains(&(Agent::Omp, Part::Hooks)));
        assert!(!plan.contains(&(Agent::Omp, Part::Mcp)));
        // Other is never batch-installed.
        assert!(!plan.iter().any(|(a, _)| *a == Agent::Other));

        // Running the batch installs every target cleanly (including Codex hooks + MCP
        // sequentially in the same config.toml).
        let result = run_install_batch(&sheet.batch_context(), &plan);
        assert!(result.failed.is_empty(), "failures: {:?}", result.failed);
        assert_eq!(result.installed.len(), plan.len());

        // Everything is now installed: pending_installs is empty.
        let after = model(Part::Hooks, &home);
        assert!(after.pending_installs(&detected).is_empty());
        // opencode has no deprecated MCP entry.
        let opencode_cfg = mcp::opencode_config_file_on_disk(&after.opencode_directory());
        assert!(!Path::new(&opencode_cfg).exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn codex_mcp_server_is_a_table_in_its_config() {
        let home = home();
        let mut sheet = model(Part::Mcp, &home);
        sheet.set_agent(Agent::Codex);
        assert_eq!(sheet.apply(), Outcome::Written);
        let text = std::fs::read_to_string(home.join(".codex/config.toml")).unwrap();
        assert_eq!(
            mcp::codex_status(Some(&text), "/opt/impulse"),
            Status::Installed
        );
        let _ = std::fs::remove_dir_all(&home);
    }
}
