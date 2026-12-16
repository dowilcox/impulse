//! A shell that ends says so with its exit status (`ChildExited`), which is
//! what closes its pane: in each shell, typed `exit` or ended by itself, and
//! when the PTY's end is read before the shell has finished exiting.

use std::path::Path;
use std::time::{Duration, Instant};

use impulse_terminal::{TerminalBackend, TerminalConfig, TerminalEvent};

/// The events up to `Exit`, which must come within 10 s.
fn until_exit(backend: &TerminalBackend) -> Vec<TerminalEvent> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut events = Vec::new();
    while !events.iter().any(|e| matches!(e, TerminalEvent::Exit)) {
        assert!(Instant::now() < deadline, "no Exit in {events:?}");
        std::thread::sleep(Duration::from_millis(5));
        events.extend(backend.poll_events());
    }
    events
}

fn exit_codes(events: &[TerminalEvent]) -> Vec<i32> {
    let code = |event: &TerminalEvent| match event {
        TerminalEvent::ChildExited(code) => Some(*code),
        _ => None,
    };
    events.iter().filter_map(code).collect()
}

fn terminal(shell: &str, args: &[&str]) -> TerminalBackend {
    let config = TerminalConfig {
        shell_path: shell.into(),
        shell_args: args.iter().map(|a| a.to_string()).collect(),
        ..TerminalConfig::default()
    };
    TerminalBackend::new(config, 80, 24, 8, 16)
}

#[test]
fn typed_exit_reports_the_status_in_each_shell() {
    let shells: [(&[&str], &[&str]); 4] = [
        (&["/bin/zsh", "/usr/bin/zsh"], &["-f", "-i"]),
        (&["/bin/bash"], &["--norc", "--noprofile", "-i"]),
        (
            &[
                "/opt/homebrew/bin/fish",
                "/usr/local/bin/fish",
                "/usr/bin/fish",
            ],
            &["--no-config", "-i"],
        ),
        (&["/bin/sh"], &["-i"]),
    ];
    for (paths, args) in shells {
        let Some(shell) = paths.iter().find(|path| Path::new(path).exists()) else {
            continue;
        };
        for (line, code) in [("exit\n", 0), ("exit 3\n", 3)] {
            let backend = terminal(shell, args);
            // The shell reads its input once it has answered a command.
            backend.write(b"echo rea''dy\n");
            let deadline = Instant::now() + Duration::from_secs(10);
            while !backend.transcript(24, false).contains("ready") {
                assert!(Instant::now() < deadline, "{shell} doesn't answer");
                std::thread::sleep(Duration::from_millis(5));
            }
            backend.write(line.as_bytes());
            assert_eq!(exit_codes(&until_exit(&backend)), [code], "{shell} {line}");
        }
    }
}

#[test]
fn a_shell_that_ends_by_itself_reports_its_status() {
    for _ in 0..10 {
        let backend = terminal("/bin/sh", &["-c", "echo bye; exit 7"]);
        assert_eq!(exit_codes(&until_exit(&backend)), [7]);
    }
}

/// The PTY ends with the last process holding it, which may be a while
/// before the shell's own end.
#[test]
fn a_shell_that_lets_go_of_the_terminal_first_reports_its_status() {
    let script = "exec </dev/null >/dev/null 2>&1; sleep 0.2; exit 5";
    let backend = terminal("/bin/sh", &["-c", script]);
    assert_eq!(exit_codes(&until_exit(&backend)), [5]);
}

#[test]
fn a_shell_ended_by_a_signal_reports_it_too() {
    let backend = terminal("/bin/sh", &["-c", "kill -9 $$"]);
    assert_eq!(exit_codes(&until_exit(&backend)), [-1]);
}
