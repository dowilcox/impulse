//! `take_damage` over a real program: what it changes is reported, and
//! nothing is once it's quiet, the cursor's row included.

use std::time::{Duration, Instant};

use impulse_terminal::{TerminalBackend, TerminalConfig};
use impulse_terminal::{CELL_STRIDE, FIXED_HEADER_SIZE, RANGE_ENTRY_SIZE};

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

/// The rows of the grid's snapshot, as text.
fn rows(backend: &TerminalBackend) -> Vec<String> {
    let mut buffer = vec![0; backend.grid_buffer_size()];
    let length = backend.write_grid_to_buffer(&mut buffer);
    assert!(length > 0);
    let number = |at: usize| usize::from(u16::from_le_bytes([buffer[at], buffer[at + 1]]));
    let (cols, lines) = (number(0), number(2));
    let cells = FIXED_HEADER_SIZE + (number(12) + number(14)) * RANGE_ENTRY_SIZE;
    (0..lines)
        .map(|row| {
            let text: String = (0..cols)
                .map(|col| char::from(buffer[cells + (row * cols + col) * CELL_STRIDE]))
                .collect();
            text.trim_end().to_string()
        })
        .collect()
}

#[test]
fn an_extra_row_shows_the_one_below_the_screen() {
    let backend = backend(
        "for i in 1 2 3 4 5 6 7 8; do echo $i; done; printf end; sleep 60",
        3,
    );
    wait_for(&backend, "end");
    settle(&backend);
    backend.set_extra_row(true);
    assert_eq!(rows(&backend), ["7", "8", "end"], "none below the last row");
    assert_eq!(backend.block_overlay().rows, 3);
    backend.scroll(1);
    assert_eq!(rows(&backend), ["6", "7", "8", "end"]);
    assert_eq!(backend.block_overlay().rows, 4);
    assert_eq!(backend.block_overlay().cursor_row, Some(3));
    backend.scroll(100);
    assert_eq!(rows(&backend), ["1", "2", "3", "4"]);
    backend.set_extra_row(false);
    assert_eq!(rows(&backend), ["1", "2", "3"]);
}

#[test]
fn a_change_on_the_extra_row_is_damage() {
    // The last line alone changes, as a progress line does.
    let backend = backend(
        "stty -echo; for i in 1 2 3 4 5; do echo $i; done; printf ' 10%%'; read a; \
         printf '\\r 90%%'; read a; sleep 60",
        3,
    );
    wait_for(&backend, "10%");
    backend.scroll(1);
    backend.set_extra_row(true);
    settle(&backend);
    assert_eq!(rows(&backend), ["3", "4", "5", " 10%"]);
    backend.write(b"\n");
    wait_for(&backend, "90%");
    assert_eq!(backend.take_damage(), None, "the row below the screen's");
    assert_eq!(backend.take_damage(), Some(vec![]));
    assert_eq!(rows(&backend)[3], " 90%");
}
