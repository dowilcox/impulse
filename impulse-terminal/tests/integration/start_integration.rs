//! The shell is started by the reader thread: what happens around that, with
//! the terminal resized, closed or asked for its shell before it's there.

use std::time::{Duration, Instant};

use impulse_terminal::{TerminalBackend, TerminalConfig, TerminalEvent};

fn config(script: &str) -> TerminalConfig {
    TerminalConfig {
        shell_path: "/bin/sh".into(),
        shell_args: vec!["-c".into(), script.into()],
        ..TerminalConfig::default()
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn what_is_asked_before_the_shell_starts_reaches_it() {
    let mut backend = TerminalBackend::new(config("read a; stty size; echo got $a"), 80, 24, 8, 16);
    backend.resize(70, 20, 8, 16);
    backend.resize(60, 10, 8, 16);
    backend.write(b"typed\n");
    wait_until("the answer", || {
        backend.transcript(10, false).contains("got typed")
    });
    let text = backend.transcript(10, false);
    assert!(text.contains("10 60"), "{text}");
}

#[test]
fn the_pid_is_known_by_the_first_output() {
    let backend = TerminalBackend::new(config("echo pid $$.; sleep 60"), 80, 24, 8, 16);
    let mut text = String::new();
    wait_until("output", || {
        text = backend.transcript(24, false);
        text.contains("pid ")
    });
    let pid = backend.child_pid().expect("a pid with the output");
    assert!(text.contains(&format!("pid {pid}.")), "{pid} in {text}");
    assert_eq!(backend.foreground_pid(), Some(pid as i32));
}

#[test]
fn the_pid_is_forgotten_once_the_shell_is_gone() {
    let backend = TerminalBackend::new(config("exit 3"), 80, 24, 8, 16);
    let mut events = Vec::new();
    wait_until("the exit", || {
        events.extend(backend.poll_events());
        events.iter().any(|e| matches!(e, TerminalEvent::Exit))
    });
    wait_until("the pid to go", || backend.child_pid().is_none());
    assert_eq!(backend.foreground_pid(), None);
}

#[test]
fn a_terminal_closed_at_once_leaves_no_shell() {
    let marker = format!("impulse-start-test-{}", std::process::id());
    for _ in 0..20 {
        let backend = TerminalBackend::new(config(&format!("sleep 60 # {marker}")), 80, 24, 8, 16);
        backend.close();
    }
    impulse_terminal::wait_for_closed_terminals();
    let found = std::process::Command::new("ps")
        .args(["-axo", "args"])
        .output()
        .expect("ps");
    let found = String::from_utf8_lossy(&found.stdout).into_owned();
    let left: Vec<&str> = found.lines().filter(|l| l.contains(&marker)).collect();
    assert!(left.is_empty(), "still running: {left:?}");
}

#[test]
fn a_shell_that_cannot_start_says_so() {
    // A NUL can't be passed to a program.
    let mut backend = TerminalBackend::new(config("\0"), 80, 24, 8, 16);
    let (tx, rx) = std::sync::mpsc::channel();
    // The failure may be in before there's anyone to tell.
    std::thread::sleep(Duration::from_millis(50));
    backend.set_wakeup_callback(Some(Box::new(move |urgent| {
        let _ = tx.send(urgent);
    })));
    assert_eq!(rx.recv_timeout(Duration::from_secs(20)), Ok(true));
    let events = backend.poll_events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, TerminalEvent::StartFailed)),
        "{events:?}"
    );
    assert!(!events
        .iter()
        .any(|e| matches!(e, TerminalEvent::ChildExited(_))));
    let text = backend.transcript(24, false);
    assert!(text.contains("The shell couldn't be started:"), "{text}");
    assert_eq!(backend.child_pid(), None);
    // Nothing hears this, and the text follows the pane's size.
    backend.write(b"ls\n");
    backend.resize(20, 10, 8, 16);
    let mut buffer = vec![0; backend.grid_buffer_size()];
    wait_until("the resize", || {
        backend.write_grid_to_buffer(&mut buffer) > 0 && buffer[..4] == [20, 0, 10, 0]
    });
    let started = Instant::now();
    backend.close();
    drop(backend);
    assert!(started.elapsed() < Duration::from_secs(1));
}
