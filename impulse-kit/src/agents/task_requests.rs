//! Tasks an agent asks for (`impulse tasks new`, the MCP server's
//! create_task): where their brief is kept, and whether Impulse creates one
//! straight away, asks you first, or refuses. Creating a task starts
//! processes (a setup script, an agent that spends money and edits files),
//! so the answer is "ask" unless the user chose otherwise, and some cases
//! always ask whatever they chose.

use std::io;
use std::path::Path;

use super::known_agents::AgentKind;
use crate::git::task_registry::{join, TaskRegistry};
use crate::git::trim_blanks;
use crate::safe_fs;

/// `.git/impulse/tasks/<task>/brief.md`: beside the task's Compose
/// override, outside its folder, so it's never committed by accident.
pub fn brief_path(task: &str, common_git_directory: &str) -> String {
    let folder = join(
        &TaskRegistry::directory(common_git_directory),
        &format!("tasks/{task}"),
    );
    join(&folder, "brief.md")
}

pub fn read_brief(task: &str, common_git_directory: &str) -> Option<String> {
    let data = safe_fs::read_limited(
        Path::new(&brief_path(task, common_git_directory)),
        BRIEF_LIMIT,
    )
    .ok()?;
    Some(String::from_utf8_lossy(&data).into_owned())
}

/// The most of a brief that's read back.
const BRIEF_LIMIT: u64 = 4 * 1024 * 1024;

/// Write the brief through nothing planted in `.git/impulse`
/// (`safe_fs::write_inside`).
pub fn write_brief(brief: &str, task: &str, common_git_directory: &str) -> io::Result<()> {
    safe_fs::write_inside(
        Path::new(common_git_directory),
        &Path::new("impulse/tasks").join(task).join("brief.md"),
        brief.as_bytes(),
        None,
    )
}

/// The brief's first non-empty line, shortened to `limit` characters, for
/// listings.
pub fn brief_summary(brief: &str, limit: usize) -> Option<String> {
    let line = brief
        .split([
            '\n', '\r', '\u{0B}', '\u{0C}', '\u{85}', '\u{2028}', '\u{2029}',
        ])
        .map(trim_blanks)
        .find(|line| !line.is_empty())?;
    if line.chars().count() > limit {
        let kept: String = line.chars().take(limit.saturating_sub(1)).collect();
        Some(format!("{kept}…"))
    } else {
        Some(line.to_string())
    }
}

/// How long a brief's summary is by default.
pub const BRIEF_SUMMARY_LIMIT: usize = 120;

/// `agent_task_creation`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    Ask,
    /// Create without asking in a trusted repository whose project settings
    /// are trusted; otherwise ask.
    TrustedProjects,
    Off,
}

impl Setting {
    pub const ALL: [Setting; 3] = [Setting::Ask, Setting::TrustedProjects, Setting::Off];

    pub fn as_str(self) -> &'static str {
        match self {
            Setting::Ask => "ask",
            Setting::TrustedProjects => "trusted_projects",
            Setting::Off => "off",
        }
    }

    /// The setting's value as written; anything unknown is `Ask`.
    pub fn from_setting(value: &str) -> Setting {
        Setting::ALL
            .into_iter()
            .find(|s| s.as_str() == value)
            .unwrap_or(Setting::Ask)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Show the New Task sheet, prefilled, and wait for the user.
    Ask,
    /// Create it now, with a toast and Undo.
    Create,
    Refuse(String),
}

/// The default for `agent_task_limit`: open tasks agents asked for, per
/// repository.
pub const DEFAULT_LIMIT: usize = 4;

/// What Impulse knows about an agent's request when deciding on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    /// The repository is a trusted folder.
    pub repository_trusted: bool,
    /// Every project settings file with commands is trusted (or there are
    /// none).
    pub project_trusted: bool,
    /// Open tasks agents asked for in the repository.
    pub agent_tasks: usize,
    /// The request comes from inside a task an agent asked for: a chain,
    /// which always asks.
    pub from_agent_task: bool,
    /// It takes the main checkout's uncommitted files.
    pub moves_changes: bool,
}

/// What to do with an agent's request, given `agent_task_creation` and
/// `agent_task_limit` (0: no limit).
pub fn decide(setting: Setting, limit: usize, request: Request) -> Decision {
    if setting == Setting::Off {
        return Decision::Refuse(
            "Starting tasks from agents is turned off in Impulse's settings (agent_task_creation)."
                .into(),
        );
    }
    let tasks = request.agent_tasks;
    if limit > 0 && tasks >= limit {
        let plural = if tasks == 1 { "" } else { "s" };
        return Decision::Refuse(format!(
            "This repository already has {tasks} open task{plural} agents asked for (the limit is {limit}). \
             Finish or archive one first, or ask the user to raise agent_task_limit."
        ));
    }
    let create = setting == Setting::TrustedProjects
        && request.repository_trusted
        && request.project_trusted
        && !request.from_agent_task
        && !request.moves_changes;
    if create {
        Decision::Create
    } else {
        Decision::Ask
    }
}

/// `agent_task_messages`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageSetting {
    Ask,
    /// Send without asking in a trusted repository whose project settings
    /// are trusted, from an agent in that same repository; otherwise ask.
    TrustedProjects,
    /// Send without asking to any task or project, with a high silent
    /// per-turn circuit-breaker (`ALWAYS_MESSAGES_PER_TURN`).
    Always,
    Off,
}

impl MessageSetting {
    pub const ALL: [MessageSetting; 4] = [
        MessageSetting::Ask,
        MessageSetting::TrustedProjects,
        MessageSetting::Always,
        MessageSetting::Off,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            MessageSetting::Ask => "ask",
            MessageSetting::TrustedProjects => "trusted_projects",
            MessageSetting::Always => "always",
            MessageSetting::Off => "off",
        }
    }

    /// The setting's value as written; anything unknown is `Ask`.
    pub fn from_setting(value: &str) -> MessageSetting {
        MessageSetting::ALL
            .into_iter()
            .find(|s| s.as_str() == value)
            .unwrap_or(MessageSetting::Ask)
    }
}

/// High silent circuit-breaker for `MessageSetting::Always`: messages never
/// trigger a user popup, and instead refuse with a clear error back to the
/// sending agent if a single sender hits this many messages to the same
/// target in one turn.
pub const ALWAYS_MESSAGES_PER_TURN: usize = 50;

/// What Impulse knows about an agent's message to another workspace's
/// agent when deciding on it (`agent_task_messages`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MessageRequest {
    /// The repository is a trusted folder.
    pub repository_trusted: bool,
    /// Every project settings file with commands is trusted (or there are
    /// none).
    pub project_trusted: bool,
    /// The user allowed this pane's messages to this workspace until
    /// Impulse quits.
    pub allowed_until_quit: bool,
    /// Messages this pane sent that workspace since its user last started
    /// a turn.
    pub sent_this_turn: usize,
    /// The sender's workspace is in another repository (or none): trusting
    /// the receiving one says nothing about where the message came from.
    pub from_other_repository: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessageDecision {
    /// Ask the user, showing the message.
    Ask,
    /// Send it now.
    Send,
    Refuse(String),
}

/// What to do with an agent's message, given `agent_task_messages`. A
/// message makes another agent act (and run commands), so it's asked about
/// unless the user chose otherwise; under `Ask` / `TrustedProjects`, past
/// [`super::task_messages::MESSAGES_PER_TURN`] in one turn it's asked about
/// again, so two agents can't keep each other going alone. Under `Always`,
/// messages go straight through across any task or repository up to
/// [`ALWAYS_MESSAGES_PER_TURN`] per turn, past which they refuse back to
/// the sender without ever interrupting the user.
pub fn decide_message(setting: MessageSetting, request: MessageRequest) -> MessageDecision {
    if setting == MessageSetting::Off {
        return MessageDecision::Refuse(
            "Sending messages to other agents is turned off in Impulse's settings (agent_task_messages)."
                .into(),
        );
    }
    if setting == MessageSetting::Always {
        if request.sent_this_turn >= ALWAYS_MESSAGES_PER_TURN {
            return MessageDecision::Refuse(format!(
                "This agent has already sent {ALWAYS_MESSAGES_PER_TURN} messages to this workspace \
                 in one turn (the safety limit for agent_task_messages = \"always\"). Wait for the \
                 user to start a new turn before sending more."
            ));
        }
        return MessageDecision::Send;
    }
    if request.sent_this_turn >= super::task_messages::MESSAGES_PER_TURN {
        return MessageDecision::Ask;
    }
    let trusted = setting == MessageSetting::TrustedProjects
        && request.repository_trusted
        && request.project_trusted
        && !request.from_other_repository;
    if trusted || request.allowed_until_quit {
        MessageDecision::Send
    } else {
        MessageDecision::Ask
    }
}

/// The shells Impulse types commands into.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShellType {
    Bash,
    Zsh,
    Fish,
}

/// How the command lines that take a first prompt and stay interactive
/// take it: after `--` (Claude Code, Codex, Pi, Oh My Pi), or as the value of
/// opencode's `--prompt` (its bare argument is the folder to open) or
/// Antigravity's `--prompt-interactive` (its plain `--prompt` runs one turn
/// and exits).
pub fn prompt_argument(agent_id: &str) -> Option<&'static str> {
    match agent_id {
        "claude" | "codex" | "pi" | "omp" => Some("-- "),
        "opencode" => Some("--prompt="),
        "agy" => Some("--prompt-interactive="),
        _ => None,
    }
}

/// Agents whose command line takes a first prompt and stays interactive.
pub const TAKES_PROMPT: [&str; 6] = ["claude", "codex", "opencode", "pi", "omp", "agy"];

/// The first terminal's command for a task started with `agent`, with the
/// brief saved at `brief_path` as its first prompt for the agents whose
/// command takes one. The brief is read from its file when the command
/// runs, so a long or many-line brief is never typed into the shell (or
/// kept in its history), after `--` or as an option's `=` value so a brief
/// that starts with a dash (a Markdown list) isn't taken for an option,
/// with `command cat` so a function or alias called cat (`cat=bat`) can't
/// change or lose it. For Antigravity (`agy`) in a task worktree, passing
/// `common_git_dir` adds `--add-dir <common_git_dir>` so `git` commands
/// inside `agy`'s sandbox can reach the shared `.git/worktrees/` metadata.
/// `None` when the agent's command takes no prompt: the brief is typed
/// into the agent once it's up.
pub fn command(
    agent: &AgentKind,
    brief_path: Option<&str>,
    common_git_dir: Option<&str>,
    shell: ShellType,
) -> Option<String> {
    let name = agent.names.first()?;
    let prefix = if agent.id == "agy" {
        match common_git_dir.filter(|dir| !dir.is_empty()) {
            Some(dir) => format!("{name} --add-dir {}", quoted(dir, shell)),
            None => name.clone(),
        }
    } else {
        name.clone()
    };
    let Some(brief_path) = brief_path else {
        return Some(prefix);
    };
    let prompt = prompt_argument(&agent.id)?;
    let file = quoted(brief_path, shell);
    Some(match shell {
        ShellType::Fish => format!("{prefix} {prompt}(command cat {file} | string collect)"),
        ShellType::Bash | ShellType::Zsh => {
            format!("{prefix} {prompt}\"$(command cat {file})\"")
        }
    })
}

/// `text` as one word for `shell`: as is when every character is safe
/// bare, otherwise in single quotes. sh, bash and zsh close the quotes
/// around a `'` (`'\''`); fish reads `\\` and `\'` as escapes inside single
/// quotes, so those two get a backslash. Control characters other than tab
/// and newline go outside the quotes as escapes (`$'\x0d'`, fish
/// `\u000d`), so they never reach a line editor as keys.
fn quoted(text: &str, shell: ShellType) -> String {
    if text.is_empty() {
        return "''".into();
    }
    if text.chars().all(is_safe) {
        return text.into();
    }
    let mut out = String::new();
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.is_empty() {
            return;
        }
        let literal = std::mem::take(run);
        match shell {
            ShellType::Fish => out.push_str(&format!(
                "'{}'",
                literal.replace('\\', "\\\\").replace('\'', "\\'")
            )),
            ShellType::Bash | ShellType::Zsh => {
                out.push_str(&format!("'{}'", literal.replace('\'', "'\\''")))
            }
        }
    };
    for c in text.chars() {
        if is_encoded(c) {
            flush(&mut run, &mut out);
            match shell {
                ShellType::Fish => out.push_str(&format!("\\u{:04x}", c as u32)),
                ShellType::Bash | ShellType::Zsh => {
                    let mut bytes = [0; 4];
                    let escaped: String = c
                        .encode_utf8(&mut bytes)
                        .bytes()
                        .map(|b| format!("\\x{b:02x}"))
                        .collect();
                    out.push_str(&format!("$'{escaped}'"));
                }
            }
        } else {
            run.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// Control characters that can't go in quotes as they are: C0, DEL and C1,
/// but tab and newline.
fn is_encoded(c: char) -> bool {
    let value = c as u32;
    (value < 0x20 || (0x7F..=0x9F).contains(&value)) && c != '\n' && c != '\t'
}

/// Read literally, bare, by every supported shell anywhere in a word: ASCII
/// letters and digits, `/ _ . - + , : @`, and anything beyond ASCII (none of
/// the shells gives those a meaning).
fn is_safe(c: char) -> bool {
    c.is_ascii_alphanumeric() || "+,-./:@_".contains(c) || (c as u32) > 0x9F
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::known_agents::built_in_kind;

    fn decide_with(
        setting: Setting,
        trusted: bool,
        project: bool,
        tasks: usize,
        limit: usize,
        chain: bool,
        moves: bool,
    ) -> Decision {
        decide(
            setting,
            limit,
            Request {
                repository_trusted: trusted,
                project_trusted: project,
                agent_tasks: tasks,
                from_agent_task: chain,
                moves_changes: moves,
            },
        )
    }

    #[test]
    fn when_an_agents_task_asks_first() {
        let simple = |setting| decide_with(setting, true, true, 0, 4, false, false);
        assert_eq!(simple(Setting::Ask), Decision::Ask);
        assert_eq!(simple(Setting::TrustedProjects), Decision::Create);
        assert_eq!(
            decide_with(Setting::TrustedProjects, false, true, 0, 4, false, false),
            Decision::Ask
        );
        assert_eq!(
            decide_with(Setting::TrustedProjects, true, false, 0, 4, false, false),
            Decision::Ask
        );
        assert_eq!(
            decide_with(Setting::TrustedProjects, true, true, 0, 4, true, false),
            Decision::Ask
        );
        assert_eq!(
            decide_with(Setting::TrustedProjects, true, true, 0, 4, false, true),
            Decision::Ask
        );
        assert!(
            matches!(simple(Setting::Off), Decision::Refuse(_)),
            "off refuses"
        );
        match decide_with(Setting::Ask, true, true, 4, 4, false, false) {
            Decision::Refuse(why) => assert!(why.contains("the limit is 4"), "{why}"),
            other => panic!("the limit refuses: {other:?}"),
        }
        assert_eq!(
            decide_with(Setting::Ask, true, true, 40, 0, false, false),
            Decision::Ask,
            "0: no limit"
        );
        assert_eq!(Setting::from_setting("nonsense"), Setting::Ask);
        assert_eq!(
            Setting::from_setting("trusted_projects"),
            Setting::TrustedProjects
        );
    }

    #[test]
    fn when_an_agents_message_asks_first() {
        let message = |trusted, project, allowed, sent| MessageRequest {
            repository_trusted: trusted,
            project_trusted: project,
            allowed_until_quit: allowed,
            sent_this_turn: sent,
            from_other_repository: false,
        };
        assert_eq!(
            decide_message(MessageSetting::Ask, message(true, true, false, 0)),
            MessageDecision::Ask
        );
        assert_eq!(
            decide_message(
                MessageSetting::TrustedProjects,
                message(true, true, false, 0)
            ),
            MessageDecision::Send
        );
        assert_eq!(
            decide_message(
                MessageSetting::TrustedProjects,
                message(false, true, false, 0)
            ),
            MessageDecision::Ask
        );
        assert_eq!(
            decide_message(
                MessageSetting::TrustedProjects,
                message(true, false, false, 0)
            ),
            MessageDecision::Ask
        );
        // Allowed until Impulse quits, whatever the setting…
        assert_eq!(
            decide_message(MessageSetting::Ask, message(false, false, true, 4)),
            MessageDecision::Send
        );
        // …up to the cap per turn, which asks again.
        assert_eq!(
            decide_message(MessageSetting::Ask, message(false, false, true, 5)),
            MessageDecision::Ask
        );
        assert_eq!(
            decide_message(
                MessageSetting::TrustedProjects,
                message(true, true, false, 5)
            ),
            MessageDecision::Ask
        );
        match decide_message(MessageSetting::Off, message(true, true, true, 0)) {
            MessageDecision::Refuse(why) => assert!(why.contains("agent_task_messages"), "{why}"),
            other => panic!("off refuses: {other:?}"),
        }
        // From another repository, perhaps an untrusted one, into a trusted
        // one: trusting the receiver isn't enough, but allowing the sender is.
        let elsewhere = |allowed| MessageRequest {
            from_other_repository: true,
            ..message(true, true, allowed, 0)
        };
        assert_eq!(
            decide_message(MessageSetting::TrustedProjects, elsewhere(false)),
            MessageDecision::Ask
        );
        assert_eq!(
            decide_message(MessageSetting::TrustedProjects, elsewhere(true)),
            MessageDecision::Send
        );

        // Always sends across repos, untrusted projects, and past the 5-message cap…
        let untrusted_cross_repo = |sent| MessageRequest {
            repository_trusted: false,
            project_trusted: false,
            allowed_until_quit: false,
            sent_this_turn: sent,
            from_other_repository: true,
        };
        assert_eq!(
            decide_message(MessageSetting::Always, untrusted_cross_repo(0)),
            MessageDecision::Send
        );
        assert_eq!(
            decide_message(MessageSetting::Always, untrusted_cross_repo(5)),
            MessageDecision::Send
        );
        assert_eq!(
            decide_message(
                MessageSetting::Always,
                untrusted_cross_repo(ALWAYS_MESSAGES_PER_TURN - 1)
            ),
            MessageDecision::Send
        );
        // …until the silent per-turn circuit-breaker trips (refuses, never asks).
        match decide_message(
            MessageSetting::Always,
            untrusted_cross_repo(ALWAYS_MESSAGES_PER_TURN),
        ) {
            MessageDecision::Refuse(why) => {
                assert!(why.contains("50"), "{why}");
                assert!(why.contains("agent_task_messages"), "{why}");
            }
            other => panic!("circuit breaker should refuse without asking: {other:?}"),
        }
        assert_eq!(
            MessageSetting::from_setting("always"),
            MessageSetting::Always
        );
        assert_eq!(
            MessageSetting::from_setting("trusted_projects"),
            MessageSetting::TrustedProjects
        );
        assert_eq!(MessageSetting::from_setting("off"), MessageSetting::Off);
        assert_eq!(
            MessageSetting::from_setting("nonsense"),
            MessageSetting::Ask
        );
    }

    #[test]
    fn the_brief_starts_the_agent_from_its_file() {
        let claude = built_in_kind("claude").unwrap();
        let aider = built_in_kind("aider").unwrap();
        let path = "/repo/.git/impulse/tasks/fix it/brief.md";
        let common = "/repo/.git";
        assert_eq!(
            command(claude, Some(path), Some(common), ShellType::Zsh).as_deref(),
            Some(r#"claude -- "$(command cat '/repo/.git/impulse/tasks/fix it/brief.md')""#)
        );
        assert_eq!(
            command(claude, Some(path), Some(common), ShellType::Fish).as_deref(),
            Some("claude -- (command cat '/repo/.git/impulse/tasks/fix it/brief.md' | string collect)")
        );
        assert_eq!(
            command(claude, None, Some(common), ShellType::Zsh).as_deref(),
            Some("claude")
        );
        assert_eq!(
            command(aider, Some(path), Some(common), ShellType::Zsh),
            None,
            "typed in once it's up"
        );
        // opencode's bare argument is the folder to open: the brief is
        // --prompt's value.
        let opencode = built_in_kind("opencode").unwrap();
        assert_eq!(
            command(opencode, Some(path), Some(common), ShellType::Bash).as_deref(),
            Some(
                r#"opencode --prompt="$(command cat '/repo/.git/impulse/tasks/fix it/brief.md')""#
            )
        );
        assert_eq!(
            command(opencode, Some(path), Some(common), ShellType::Fish).as_deref(),
            Some("opencode --prompt=(command cat '/repo/.git/impulse/tasks/fix it/brief.md' | string collect)")
        );
        // Antigravity's interactive prompt is an option's value too, so a
        // brief starting with a dash (or spanning lines) stays one word.
        let agy = built_in_kind("agy").unwrap();
        assert_eq!(
            command(agy, Some(path), None, ShellType::Zsh).as_deref(),
            Some(
                r#"agy --prompt-interactive="$(command cat '/repo/.git/impulse/tasks/fix it/brief.md')""#
            )
        );
        assert_eq!(
            command(agy, Some(path), None, ShellType::Bash).as_deref(),
            Some(
                r#"agy --prompt-interactive="$(command cat '/repo/.git/impulse/tasks/fix it/brief.md')""#
            )
        );
        assert_eq!(
            command(agy, Some(path), None, ShellType::Fish).as_deref(),
            Some("agy --prompt-interactive=(command cat '/repo/.git/impulse/tasks/fix it/brief.md' | string collect)")
        );
        assert_eq!(
            command(agy, None, None, ShellType::Fish).as_deref(),
            Some("agy")
        );
        assert!(TAKES_PROMPT.iter().all(|id| prompt_argument(id).is_some()));
    }

    #[test]
    fn antigravity_worktree_command_adds_common_git_dir() {
        let agy = built_in_kind("agy").unwrap();
        let brief = "/repo/.git/impulse/tasks/fix/brief.md";
        let plain = "/repo/.git";
        assert_eq!(
            command(agy, None, Some(plain), ShellType::Bash).as_deref(),
            Some("agy --add-dir /repo/.git")
        );
        assert_eq!(
            command(agy, Some(brief), Some(plain), ShellType::Zsh).as_deref(),
            Some(
                r#"agy --add-dir /repo/.git --prompt-interactive="$(command cat /repo/.git/impulse/tasks/fix/brief.md)""#
            )
        );
        assert_eq!(
            command(agy, Some(brief), Some(plain), ShellType::Fish).as_deref(),
            Some("agy --add-dir /repo/.git --prompt-interactive=(command cat /repo/.git/impulse/tasks/fix/brief.md | string collect)")
        );

        // Paths with spaces, quotes and backslashes are quoted per shell.
        let tricky = r"/Users/me/it's\repo/.git";
        let tricky_brief = r"/Users/me/it's\repo/.git/impulse/tasks/t/brief.md";
        assert_eq!(
            command(agy, None, Some(tricky), ShellType::Bash).as_deref(),
            Some(r"agy --add-dir '/Users/me/it'\''s\repo/.git'")
        );
        assert_eq!(
            command(agy, None, Some(tricky), ShellType::Zsh).as_deref(),
            Some(r"agy --add-dir '/Users/me/it'\''s\repo/.git'")
        );
        assert_eq!(
            command(agy, None, Some(tricky), ShellType::Fish).as_deref(),
            Some(r"agy --add-dir '/Users/me/it\'s\\repo/.git'")
        );
        assert_eq!(
            command(agy, Some(tricky_brief), Some(tricky), ShellType::Bash).as_deref(),
            Some(
                r#"agy --add-dir '/Users/me/it'\''s\repo/.git' --prompt-interactive="$(command cat '/Users/me/it'\''s\repo/.git/impulse/tasks/t/brief.md')""#
            )
        );
        assert_eq!(
            command(agy, Some(tricky_brief), Some(tricky), ShellType::Zsh).as_deref(),
            Some(
                r#"agy --add-dir '/Users/me/it'\''s\repo/.git' --prompt-interactive="$(command cat '/Users/me/it'\''s\repo/.git/impulse/tasks/t/brief.md')""#
            )
        );
        assert_eq!(
            command(agy, Some(tricky_brief), Some(tricky), ShellType::Fish).as_deref(),
            Some(
                r"agy --add-dir '/Users/me/it\'s\\repo/.git' --prompt-interactive=(command cat '/Users/me/it\'s\\repo/.git/impulse/tasks/t/brief.md' | string collect)"
            )
        );
    }

    #[test]
    fn odd_paths_are_quoted_for_each_shell() {
        assert_eq!(quoted("/plain/path.md", ShellType::Zsh), "/plain/path.md");
        assert_eq!(quoted("it's", ShellType::Bash), r"'it'\''s'");
        assert_eq!(quoted(r"it's\x", ShellType::Fish), r"'it\'s\\x'");
        assert_eq!(quoted("a\rb", ShellType::Zsh), r"'a'$'\x0d''b'");
        assert_eq!(quoted("a\rb", ShellType::Fish), r"'a'\u000d'b'");
        assert_eq!(quoted("", ShellType::Fish), "''");
    }

    #[test]
    fn briefs_are_kept_beside_the_registry() {
        let dir = tempfile::tempdir().unwrap();
        let common = format!("{}/.git", dir.path().display());
        write_brief("Do the thing.\nCarefully.", "t", &common).unwrap();
        assert_eq!(
            brief_path("t", &common),
            format!("{common}/impulse/tasks/t/brief.md")
        );
        assert_eq!(
            read_brief("t", &common).as_deref(),
            Some("Do the thing.\nCarefully.")
        );
        assert_eq!(
            brief_summary("\n\n  First line  \nsecond", BRIEF_SUMMARY_LIMIT).as_deref(),
            Some("First line")
        );
        assert_eq!(
            brief_summary(&"x".repeat(200), 10).as_deref(),
            Some("xxxxxxxxx…")
        );
        assert_eq!(brief_summary(" \n", 10), None);
    }
}
