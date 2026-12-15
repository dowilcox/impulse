//! A program's queries are answered by the reader thread alone: nothing
//! here polls the backend's events, as while the app's main thread is busy.

use std::time::{Duration, Instant};

use impulse_terminal::{TerminalBackend, TerminalConfig};

#[test]
fn queries_are_answered_without_the_main_thread() {
    // Asks where the cursor is, what the terminal is and its background,
    // reading each answer before the next question.
    let script = r#"
        printf 'ab\033[6n'; IFS= read -rs -t 10 -d R cursor
        printf '\033[c'; IFS= read -rs -t 10 -d c device
        printf '\033]11;?\033\\'; IFS= read -rs -t 10 -d '\' color
        answers="$cursor|$device|$color|done"
        printf '\n%s\n' "${answers//$'\033'/}"
        sleep 20
    "#;
    let config = TerminalConfig {
        shell_path: "/bin/bash".into(),
        shell_args: vec!["-c".into(), script.into()],
        ..TerminalConfig::default()
    };
    let backend = TerminalBackend::new(config, 120, 24, 8, 16).expect("spawn backend");
    let end = Instant::now() + Duration::from_secs(40);
    let text = loop {
        let text = backend.transcript(100, false);
        if text.contains("|done") || Instant::now() > end {
            break text;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(text.contains("[1;3|[?62;22|]11;rgb:"), "{text}");
}
