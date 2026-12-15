//! `take_damage` over a real program: what it changes is reported, and
//! nothing is once it's quiet, the cursor's row included.

use std::time::{Duration, Instant};

use impulse_terminal::{TerminalBackend, TerminalConfig};

fn backend(script: &str, rows: u16) -> TerminalBackend {
    let config = TerminalConfig {
        shell_path: "/bin/sh".into(),
        shell_args: vec!["-c".into(), script.into()],
        ..TerminalConfig::default()
    };
    TerminalBackend::new(config, 10, rows, 8, 16).expect("spawn backend")
}

fn wait_for(backend: &TerminalBackend, text: &str) {
    let end = Instant::now() + Duration::from_secs(20);
    while !backend.transcript(100, false).contains(text) {
        assert!(Instant::now() < end, "no {text:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Damage until none comes for a while.
fn settle(backend: &TerminalBackend) {
    let mut quiet = 0;
    while quiet < 5 {
        match backend.take_damage() {
            Some(rows) if rows.is_empty() => quiet += 1,
            _ => quiet = 0,
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn next_damage(backend: &TerminalBackend) -> Option<Vec<u16>> {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let damage = backend.take_damage();
        if !matches!(&damage, Some(rows) if rows.is_empty()) {
            return damage;
        }
        assert!(Instant::now() < end, "no damage");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn only_changes_are_damage() {
    // Each line typed has the program write one thing more.
    let script = "stty -echo; printf 'ready'; read a; \
                  printf '\\033[2;10Hx'; read a; \
                  printf '\\033[2;10Hy'; read a; \
                  printf '\\033[4;1H'; read a; \
                  for i in 1 2 3 4 5 6 7 8 9; do echo $i; done; printf end; sleep 60";
    let mut backend = backend(script, 5);
    // The first frame paints everything.
    assert_eq!(backend.take_damage(), None);
    wait_for(&backend, "ready");
    settle(&backend);
    assert_ne!(backend.output_version(), 0);
    for _ in 0..3 {
        assert_eq!(backend.take_damage(), Some(vec![]), "nothing changed");
    }

    // A character in the last column leaves the cursor on it: its cell is
    // the cursor's, and changed all the same, the second time too.
    for expected in ["x", "y"] {
        backend.write(b"\n");
        let rows = next_damage(&backend).expect("partial damage");
        assert!(rows.contains(&1), "{expected}: {rows:?}");
        wait_for(&backend, expected);
        settle(&backend);
    }

    // The cursor moving alone.
    backend.write(b"\n");
    let rows = next_damage(&backend).expect("partial damage");
    assert!(rows.contains(&1) && rows.contains(&3), "{rows:?}");
    settle(&backend);

    // Scrolling by output and by the user, a selection, a resize.
    backend.write(b"\n");
    wait_for(&backend, "end");
    settle(&backend);
    let output = backend.output_version();
    backend.scroll(2);
    assert_eq!(backend.take_damage(), None, "scrolled");
    assert_eq!(backend.take_damage(), Some(vec![]));
    backend.select_all();
    assert_eq!(backend.take_damage(), None, "selected");
    assert_eq!(backend.take_damage(), Some(vec![]));
    backend.resize(12, 6, 8, 16);
    assert_eq!(backend.take_damage(), None, "resizing");
    settle(&backend);
    assert_eq!(backend.take_damage(), Some(vec![]));
    // None of that is output.
    assert_eq!(backend.output_version(), output);
}
