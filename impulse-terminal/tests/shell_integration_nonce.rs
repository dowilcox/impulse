//! The app's shell-integration scripts (bash, zsh, fish) send the terminal's
//! nonce with every mark, so once they run, marks a program prints are
//! ignored while the shell's own still make blocks.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use impulse_terminal::{TerminalBackend, TerminalConfig, TerminalEvent};

fn script(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../impulse-kit/resources/shell-integration")
        .join(name)
}

/// A mark with no nonce, as a program (or a `cat`ed file) would print it.
const FORGED: &str = "printf '\\033]133;C\\033\\134x\\n\\033]133;D;1\\007\\033]7;file:///\\007'";

/// Run `shell_args` under `shell` until it exits, collecting what it reports.
fn run(shell: &str, shell_args: Vec<String>) -> (Vec<TerminalEvent>, TerminalBackend) {
    let config = TerminalConfig {
        shell_path: shell.into(),
        shell_args,
        ..TerminalConfig::default()
    };
    let backend = TerminalBackend::new(config, 80, 24, 8, 16);
    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !events.iter().any(|e| matches!(e, TerminalEvent::Exit)) {
        events.extend(backend.poll_events());
        std::thread::sleep(Duration::from_millis(25));
    }
    (events, backend)
}

fn check(shell: &str, events: &[TerminalEvent], backend: &TerminalBackend) {
    let blocks = backend.command_block_summaries();
    assert_eq!(blocks[0].command.as_deref(), Some("echo hi"), "{shell}");
    assert_eq!(blocks[0].exit_code, Some(0), "{shell}");
    // (bash's DEBUG trap also reports the commands that follow.)
    assert!(
        blocks.iter().all(|block| block.exit_code != Some(1)),
        "{shell}: the forged end mark counted: {blocks:#?}"
    );
    let count = |kind: fn(&TerminalEvent) -> bool| events.iter().filter(|e| kind(e)).count();
    assert_eq!(
        count(|e| matches!(e, TerminalEvent::PromptStart)),
        2,
        "{shell}"
    );
    assert!(
        count(|e| matches!(e, TerminalEvent::ShellPath(_))) >= 1,
        "{shell}"
    );
    assert!(
        count(|e| matches!(e, TerminalEvent::ShellNames(_))) >= 1,
        "{shell}"
    );
    let cwds: Vec<&String> = events
        .iter()
        .filter_map(|e| match e {
            TerminalEvent::CwdChanged(path) => Some(path),
            _ => None,
        })
        .collect();
    assert!(!cwds.is_empty(), "{shell}: no cwd");
    assert!(
        cwds.iter().all(|cwd| *cwd != "/"),
        "{shell}: the forged cwd counted"
    );
}

#[test]
fn zsh_marks_carry_the_nonce() {
    if !Path::new("/bin/zsh").exists() {
        return;
    }
    let body = format!(
        "source '{}'; __impulse_precmd; __impulse_preexec 'echo hi'; echo hi; \
         __impulse_precmd; {FORGED}; sleep 1",
        script("zsh.sh").display()
    );
    let (events, backend) = run("/bin/zsh", vec!["-f".into(), "-c".into(), body]);
    check("zsh", &events, &backend);
}

#[test]
fn bash_marks_carry_the_nonce() {
    if !Path::new("/bin/bash").exists() {
        return;
    }
    // The DEBUG trap reports `echo hi`; the prompt command runs as bash's
    // PROMPT_COMMAND would.
    let body = format!(
        "source '{}'\n__impulse_prompt_command\n__impulse_prompt_end\necho hi\n\
         __impulse_prompt_command\n__impulse_prompt_end\n{FORGED}\nsleep 1\n",
        script("bash.sh").display()
    );
    let (events, backend) = run("/bin/bash", vec!["--norc".into(), "-c".into(), body]);
    check("bash", &events, &backend);
}

#[test]
fn fish_marks_carry_the_nonce() {
    let Some(fish) = fish() else { return };
    let body = format!(
        "source '{}'; emit fish_prompt; emit fish_preexec 'echo hi'; echo hi; \
         emit fish_prompt; {FORGED}; sleep 1",
        script("fish.sh").display()
    );
    let (events, backend) = run(fish, vec!["--no-config".into(), "-c".into(), body]);
    check("fish", &events, &backend);
}

fn fish() -> Option<&'static str> {
    [
        "/opt/homebrew/bin/fish",
        "/usr/local/bin/fish",
        "/usr/bin/fish",
    ]
    .into_iter()
    .find(|path| Path::new(path).exists())
}

/// The command each shell reports for the contents of a file, sent as a
/// command typed: what the app's block and history keep.
fn reported(command: &str) -> Vec<(&'static str, Option<String>)> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("command");
    std::fs::write(&file, command).unwrap();
    let file = file.display();
    let source = |name: &str| script(name).display().to_string();
    let mut shells = Vec::new();
    for shell in ["/bin/zsh", "/bin/bash"] {
        if !Path::new(shell).exists() {
            continue;
        }
        let name = shell.trim_start_matches("/bin/");
        let body = format!(
            "source '{}'; trap - DEBUG; IFS= read -r -d '' typed < '{file}'; \
             __impulse_report_command \"$typed\"; printf '\\e]133;C;Nonce=%s\\a' \"$__impulse_nonce\"; sleep 0.3",
            source(&format!("{name}.sh"))
        );
        let no_startup = if name == "zsh" { "-f" } else { "--norc" };
        shells.push((shell, vec![no_startup.into(), "-c".into(), body]));
    }
    if let Some(fish) = fish() {
        let body = format!(
            "source '{}'; read -z typed < '{file}'; __impulse_preexec \"$typed\"; sleep 0.3",
            source("fish.sh")
        );
        shells.push((fish, vec!["--no-config".into(), "-c".into(), body]));
    }
    shells
        .into_iter()
        .map(|(shell, args)| {
            let (_, backend) = run(shell, args);
            let blocks = backend.command_block_summaries();
            let block = blocks.last().expect("a block");
            (shell, block.command.clone())
        })
        .collect()
}

#[test]
fn commands_arrive_as_typed() {
    let command = "echo \"caf\u{e9} '\u{65e5}\u{672c}\u{8a9e}' \u{1f389}\" 100% %41 `a` $b \\\\ \
                   *.{rs,toml} [x] ~ #y & ; |\n\tfor i in 1 2; do\n\t\tprintf '\u{1}\u{7f}'\ndone";
    // Once on its own, once over several of the pieces it's encoded in.
    for command in [command.to_string(), [command; 12].join("\n")] {
        for (shell, reported) in reported(&command) {
            assert_eq!(reported.as_ref(), Some(&command), "{shell}");
        }
    }
}

/// Part of a command is another command: Re-run and history would run it.
#[test]
fn a_command_too_long_to_send_is_not_cut() {
    let longest = "a".repeat(60_000);
    for (shell, reported) in reported(&longest) {
        assert_eq!(reported.as_ref(), Some(&longest), "{shell}");
    }
    let encoded_longer = "a \u{e9}\u{65e5}\u{1f389}".repeat(6000);
    for command in [format!("{longest}a"), encoded_longer] {
        for (shell, reported) in reported(&command) {
            assert_eq!(reported, None, "{shell}");
        }
    }
}

#[test]
fn fish_lists_names_again_when_they_change() {
    let Some(fish) = fish() else { return };
    let functions = tempfile::tempdir().unwrap();
    let body = format!(
        "source '{}'; set -p fish_function_path '{folder}'; emit fish_prompt; sleep 0.2; \
         emit fish_preexec 'echo function'; emit fish_prompt; sleep 0.2; \
         function my_new_one; end; emit fish_preexec 'ls'; emit fish_prompt; sleep 0.2; \
         echo 'function my_saved_one; end' >'{folder}/my_saved_one.fish'; \
         emit fish_preexec 'ls'; emit fish_prompt; sleep 1",
        script("fish.sh").display(),
        folder = functions.path().display()
    );
    let (events, _) = run(fish, vec!["--no-config".into(), "-c".into(), body]);
    let names: Vec<Vec<&str>> = events
        .iter()
        .filter_map(|e| match e {
            TerminalEvent::ShellNames(names) => Some(
                ["my_new_one", "my_saved_one"]
                    .into_iter()
                    .filter(|wanted| names.iter().any(|n| n == wanted))
                    .collect(),
            ),
            _ => None,
        })
        .collect();
    // However they came to be: defined by a plugin rather than at the
    // prompt, or saved in a functions folder.
    assert_eq!(
        names,
        [
            vec![],
            vec!["my_new_one"],
            vec!["my_new_one", "my_saved_one"]
        ]
    );
}

/// A command typed at fish's prompt after the key the app sends
/// (`impulse_kit::shell::integration::before_typing`) runs as written, though
/// a plugin closes brackets and quotes, and fish still expands abbreviations.
#[test]
fn fish_plugins_add_nothing_to_a_typed_command() {
    let Some(fish) = fish() else { return };
    let init = format!(
        "source '{}'; \
         function pair_up; commandline -i -- $argv[1]$argv[2]; commandline -f backward-char; end; \
         bind '\"' 'pair_up \\\" \\\"'; bind '[' 'pair_up [ ]'; abbr -a ec 'echo expanded'",
        script("fish.sh").display()
    );
    let config = TerminalConfig {
        shell_path: fish.into(),
        shell_args: vec![
            "--no-config".into(),
            "--private".into(),
            "--interactive".into(),
            "--init-command".into(),
            init,
        ],
        ..TerminalConfig::default()
    };
    let backend = TerminalBackend::new(config, 80, 24, 8, 16);
    // The command and output of each block so far, once `count` have ended.
    let blocks = |count: usize| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            backend.poll_events();
            let ended: Vec<_> = backend
                .command_block_summaries()
                .into_iter()
                .filter(|block| block.exit_code.is_some())
                .collect();
            if ended.len() >= count || Instant::now() > deadline {
                return ended
                    .into_iter()
                    .map(|b| (b.command.unwrap_or_default(), b.exit_code))
                    .collect::<Vec<_>>();
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    };
    let prompts = std::cell::Cell::new(0);
    let wait_for_prompt = |count: usize| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while prompts.get() < count && Instant::now() < deadline {
            let seen = backend.poll_events();
            let new = seen
                .iter()
                .filter(|e| matches!(e, TerminalEvent::PromptStart));
            prompts.set(prompts.get() + new.count());
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(prompts.get() >= count, "prompt {count}");
    };

    wait_for_prompt(1);
    backend.write(b"\x1b[24;8~ec \"a[31m\"\n");
    wait_for_prompt(2);
    // The plugin's bindings are back once the command runs.
    backend.write(b"\x1b[24;8~bind '[' | string match -q '*pair_up*'\n");
    assert_eq!(
        blocks(2),
        [
            ("echo expanded \"a[31m\"".to_string(), Some(0)),
            (
                "bind '[' | string match -q '*pair_up*'".to_string(),
                Some(0)
            ),
        ]
    );
}
