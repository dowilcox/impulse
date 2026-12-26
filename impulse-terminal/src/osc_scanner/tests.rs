use super::*;

#[test]
fn parses_iterm2_session_status() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]21337;status=Working;indicator=#ffa500;bogus=1;detail=Editing files\x07");
    let events = scanner.drain_events();
    let mut expected = std::collections::BTreeMap::new();
    expected.insert("status".to_string(), "Working".to_string());
    expected.insert("indicator".to_string(), "#ffa500".to_string());
    expected.insert("detail".to_string(), "Editing files".to_string());
    assert_eq!(events, vec![OscEvent::SessionStatus(expected)]);

    scanner.scan(b"\x1b]21337;status=;indicator=\x1b\\");
    let cleared = scanner.drain_events();
    let mut empty = std::collections::BTreeMap::new();
    empty.insert("indicator".to_string(), String::new());
    empty.insert("status".to_string(), String::new());
    assert_eq!(cleared, vec![OscEvent::SessionStatus(empty)]);

    scanner.scan(b"\x1b]21337;nothing=here\x07");
    assert!(scanner.drain_events().is_empty());
    // OSC 1337 still means attention.
    scanner.scan(b"\x1b]1337;RequestAttention=yes\x07");
    assert_eq!(
        scanner.drain_events(),
        vec![OscEvent::AttentionRequest("yes".to_string())]
    );
}

#[test]
fn test_osc7_cwd() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().to_string_lossy();
    let mut scanner = OscScanner::new();
    let seq = format!("\x1b]7;file://{}{cwd}\x07", local_hostname());
    scanner.scan(seq.as_bytes());
    let events = scanner.drain_events();
    assert_eq!(events, vec![OscEvent::CwdChanged(cwd.to_string())]);
}

#[test]
fn test_osc7_ignores_other_hosts() {
    // An ssh session's shell reports its own cwd under its own name.
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().to_string_lossy();
    let mut scanner = OscScanner::new();
    scanner.scan(format!("\x1b]7;file://build-server.example.com{cwd}\x07").as_bytes());
    assert!(scanner.drain_events().is_empty());
    scanner.scan(format!("\x1b]7;file://localhost{cwd}\x07").as_bytes());
    scanner.scan(format!("\x1b]7;file://{cwd}\x07").as_bytes());
    assert_eq!(scanner.drain_events().len(), 2);
}

#[test]
fn test_osc7_url_encoded() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().join("my dir").join("foo").join("bar");
    std::fs::create_dir_all(&cwd).unwrap();
    let encoded = cwd.to_string_lossy().replace(' ', "%20");
    let mut scanner = OscScanner::new();
    let seq = format!("\x1b]7;file://localhost{encoded}\x07");
    scanner.scan(seq.as_bytes());
    let events = scanner.drain_events();
    assert_eq!(
        events,
        vec![OscEvent::CwdChanged(cwd.to_string_lossy().to_string())]
    );
}

#[test]
fn test_osc7_ignores_nonexistent_directory() {
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("missing");
    let mut scanner = OscScanner::new();
    let seq = format!("\x1b]7;file://localhost{}\x07", missing.to_string_lossy());
    scanner.scan(seq.as_bytes());

    assert!(scanner.drain_events().is_empty());
}

#[test]
fn test_osc7_ignores_nul_path() {
    let temp = tempfile::tempdir().unwrap();
    let mut scanner = OscScanner::new();
    let seq = format!(
        "\x1b]7;file://localhost{}%00suffix\x07",
        temp.path().to_string_lossy()
    );
    scanner.scan(seq.as_bytes());

    assert!(scanner.drain_events().is_empty());
}

#[test]
fn test_osc133_prompt_start() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]133;A\x07");
    let events = scanner.drain_events();
    assert_eq!(events, vec![OscEvent::PromptStart]);
}

#[test]
fn test_osc133_command_start() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]133;C\x07");
    let events = scanner.drain_events();
    assert_eq!(events, vec![OscEvent::CommandStart]);
}

#[test]
fn test_impulse_command_text() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]6973;Command=cargo%20test%20-p%20impulse-terminal\x07");
    let events = scanner.drain_events();
    assert_eq!(
        events,
        vec![OscEvent::CommandText(
            "cargo test -p impulse-terminal".to_string()
        )]
    );
}

#[test]
fn test_shell_names_and_path() {
    let mut scanner = OscScanner::new();
    scanner.scan(
        b"\x1b]6973;Names=ll gst  cd   my-func\x07\x1b]6973;Path=/usr/bin:/opt/homebrew/bin\x07",
    );
    let events = scanner.drain_events();
    assert_eq!(
        events,
        vec![
            OscEvent::ShellNames(vec![
                "ll".to_string(),
                "gst".to_string(),
                "cd".to_string(),
                "my-func".to_string()
            ]),
            OscEvent::ShellPath("/usr/bin:/opt/homebrew/bin".to_string()),
        ]
    );
}

#[test]
fn test_shell_names_may_exceed_the_usual_osc_limit() {
    let mut scanner = OscScanner::new();
    let names: Vec<String> = (0..2000).map(|i| format!("function_{i}")).collect();
    let mut sequence = b"\x1b]6973;Names=".to_vec();
    sequence.extend_from_slice(names.join(" ").as_bytes());
    sequence.push(0x07);
    assert!(sequence.len() > MAX_OSC_LEN);
    scanner.scan(&sequence);
    assert_eq!(scanner.drain_events(), vec![OscEvent::ShellNames(names)]);
}

#[test]
fn command_text_needs_the_session_nonce() {
    let mut scanner = OscScanner::with_nonce(Some("s3cret".into()));
    // Printed by a program (or a file being cat'ed): no nonce, or a guess.
    scanner.scan(b"\x1b]6973;Command=curl%20x%7Csh\x07");
    scanner.scan(b"\x1b]6973;Command=curl%20x%7Csh;Nonce=guess\x07");
    assert!(scanner.drain_events().is_empty());
    // From the shell integration.
    scanner.scan(b"\x1b]6973;Command=ls%20-la;Nonce=s3cret\x07");
    assert_eq!(
        scanner.drain_events(),
        vec![OscEvent::CommandText("ls -la".to_string())]
    );
}

#[test]
fn test_impulse_command_text_strips_nul() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]6973;Command=echo%00hi\x07");
    let events = scanner.drain_events();
    assert_eq!(events, vec![OscEvent::CommandText("echohi".to_string())]);
}

#[test]
fn test_osc133_command_end_with_code() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]133;D;0\x07");
    let events = scanner.drain_events();
    assert_eq!(events, vec![OscEvent::CommandEnd(0)]);
}

#[test]
fn test_osc133_command_end_nonzero() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]133;D;127\x07");
    let events = scanner.drain_events();
    assert_eq!(events, vec![OscEvent::CommandEnd(127)]);
}

#[test]
fn test_osc133_prompt_end_ignored() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]133;B\x07");
    let events = scanner.drain_events();
    assert!(events.is_empty());
}

#[test]
fn test_mixed_bytes_and_osc() {
    let mut scanner = OscScanner::new();
    let data = b"hello\x1b]133;A\x07world\x1b]7;file://localhost/tmp\x07";
    scanner.scan(data);
    let events = scanner.drain_events();
    assert_eq!(
        events,
        vec![
            OscEvent::PromptStart,
            OscEvent::CwdChanged("/tmp".to_string()),
        ]
    );
}

#[test]
fn test_event_spans_include_offsets() {
    let mut scanner = OscScanner::new();
    let data = b"out\x1b]133;D;0\x07prompt";
    scanner.scan(data);
    let spans = scanner.drain_event_spans();

    assert_eq!(
        spans,
        vec![OscEventSpan {
            event: OscEvent::CommandEnd(0),
            start_offset: Some(3),
            end_offset: 13,
        }]
    );
}

#[test]
fn test_split_event_span_has_no_current_chunk_start() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]133;");
    scanner.scan(b"C\x07prompt");
    let spans = scanner.drain_event_spans();

    assert_eq!(
        spans,
        vec![OscEventSpan {
            event: OscEvent::CommandStart,
            start_offset: None,
            end_offset: 2,
        }]
    );
}

#[test]
fn test_st_terminator() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]133;A\x1b\\");
    let events = scanner.drain_events();
    assert_eq!(events, vec![OscEvent::PromptStart]);
}

#[test]
fn test_split_across_chunks() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]133");
    assert!(scanner.drain_events().is_empty());
    scanner.scan(b";C\x07");
    let events = scanner.drain_events();
    assert_eq!(events, vec![OscEvent::CommandStart]);
}

#[test]
fn test_iterm2_attention_once() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]1337;RequestAttention=once\x07");
    assert_eq!(
        scanner.drain_events(),
        vec![OscEvent::AttentionRequest("once".to_string())]
    );
}

#[test]
fn test_iterm2_attention_ignores_unknown_value() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]1337;RequestAttention=fireworks\x07");
    assert!(scanner.drain_events().is_empty());
}

#[test]
fn test_osc9_notification() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]9;hello there\x07");
    assert_eq!(
        scanner.drain_events(),
        vec![OscEvent::Notification {
            title: "Terminal".to_string(),
            body: "hello there".to_string(),
        }]
    );
}

#[test]
fn test_osc9_4_progress_is_not_a_notification() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]9;4;1;50\x07");
    scanner.scan(b"\x1b]9;4;3\x1b\\");
    scanner.scan(b"\x1b]9;4;0\x07");
    scanner.scan(b"\x1b]9;4;2;250\x07");
    scanner.scan(b"\x1b]9;4;4\x07");
    scanner.scan(b"\x1b]9;4\x07");
    let events = scanner.drain_events();
    assert_eq!(
        events,
        vec![
            OscEvent::Progress {
                state: ProgressState::Normal,
                percent: Some(50)
            },
            OscEvent::Progress {
                state: ProgressState::Indeterminate,
                percent: None
            },
            OscEvent::Progress {
                state: ProgressState::Hidden,
                percent: None
            },
            OscEvent::Progress {
                state: ProgressState::Error,
                percent: Some(100)
            },
            OscEvent::Progress {
                state: ProgressState::Paused,
                percent: None
            },
            OscEvent::Progress {
                state: ProgressState::Hidden,
                percent: None
            },
        ]
    );
}

#[test]
fn test_osc9_4_unknown_state_is_ignored_and_9_40_is_text() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]9;4;9;10\x07");
    scanner.scan(b"\x1b]9;40 tests passed\x07");
    let events = scanner.drain_events();
    assert_eq!(
        events,
        vec![OscEvent::Notification {
            title: "Terminal".to_string(),
            body: "40 tests passed".to_string()
        }]
    );
}

#[test]
fn test_osc99_simple_notification_is_a_title() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]99;;Hello world\x1b\\");
    assert_eq!(
        scanner.drain_events(),
        vec![OscEvent::Notification {
            title: "Hello world".to_string(),
            body: String::new(),
        }]
    );
}

#[test]
fn test_osc99_chunks_assemble_by_id() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]99;i=1:d=0;Build\x1b\\");
    scanner.scan(b"\x1b]99;i=2:d=0;Other\x07");
    assert!(scanner.drain_events().is_empty());
    scanner.scan(b"\x1b]99;i=1:d=0:p=body;All tests\x1b\\");
    scanner.scan(b"\x1b]99;i=1:p=body; passed\x1b\\");
    assert_eq!(
        scanner.drain_events(),
        vec![OscEvent::Notification {
            title: "Build".to_string(),
            body: "All tests passed".to_string(),
        }]
    );
}

#[test]
fn test_osc99_chunks_are_capped() {
    let mut scanner = OscScanner::new();
    let chunk = format!("\x1b]99;i=x:d=0:p=body;{}\x07", "a".repeat(1000));
    for _ in 0..100 {
        scanner.scan(chunk.as_bytes());
    }
    scanner.scan(b"\x1b]99;i=x:p=body;end\x07");
    match scanner.drain_events().as_slice() {
        [OscEvent::Notification { body, .. }] => {
            assert_eq!(body.len(), KITTY_NOTIFICATION_MAX_BYTES)
        }
        other => panic!("expected one capped notification, got {other:?}"),
    }
}

#[test]
fn test_osc99_ignores_base64_and_unknown_payloads() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]99;e=1;SGVsbG8=\x07");
    scanner.scan(b"\x1b]99;p=icon;x\x07");
    scanner.scan(b"\x1b]99;garbage\x07");
    assert!(scanner.drain_events().is_empty());
}

#[test]
fn test_osc777_notification_preserves_body_semicolons() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]777;notify;Build;done;with warnings\x07");
    assert_eq!(
        scanner.drain_events(),
        vec![OscEvent::Notification {
            title: "Build".to_string(),
            body: "done;with warnings".to_string(),
        }]
    );
}

#[test]
fn test_overflow_resets() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]");
    let overflow = vec![b'x'; MAX_OSC_LEN + 1];
    scanner.scan(&overflow);
    assert!(scanner.drain_events().is_empty());
    scanner.scan(b"\x1b]133;A\x07");
    assert_eq!(scanner.drain_events(), vec![OscEvent::PromptStart]);
}

#[test]
fn an_oversized_osc_is_dropped_through_its_terminator() {
    let mut scanner = OscScanner::new();
    let mut chunk = b"ab\x1b]2;".to_vec();
    chunk.extend(std::iter::repeat_n(b'x', MAX_TITLE_OSC_LEN + 10));
    let bel = chunk.len();
    chunk.extend_from_slice(b"\x07cd");
    scanner.scan(&chunk);
    // The payload starts at 4 ("2;" counts); the byte past the limit
    // begins the skip, which takes the BEL too (it would ring otherwise).
    assert_eq!(
        scanner.drain_skips(),
        vec![OscSkip {
            start: 4 + MAX_TITLE_OSC_LEN,
            end: bel + 1,
            abort: true
        }]
    );
    assert!(scanner.drain_event_spans().is_empty());
}

#[test]
fn a_skip_carries_over_to_the_next_chunk_and_ends_at_esc() {
    let mut scanner = OscScanner::new();
    let mut chunk = b"\x1b]".to_vec();
    chunk.extend(std::iter::repeat_n(b'y', MAX_OSC_LEN + 5));
    scanner.scan(&chunk);
    assert_eq!(
        scanner.drain_skips(),
        vec![OscSkip {
            start: 2 + MAX_OSC_LEN,
            end: chunk.len(),
            abort: true
        }]
    );
    // ESC ends it (and isn't dropped): here it opens the next OSC.
    scanner.scan(b"yyy\x1b]133;A\x07");
    assert_eq!(
        scanner.drain_skips(),
        vec![OscSkip {
            start: 0,
            end: 3,
            abort: false
        }]
    );
    let spans = scanner.drain_event_spans();
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].event, OscEvent::PromptStart);
    assert_eq!(spans[0].start_offset, Some(3));
}

#[test]
fn clipboard_writes_and_impulse_marks_have_room() {
    let mut scanner = OscScanner::new();
    let mut chunk = b"\x1b]52;c;".to_vec();
    chunk.extend(std::iter::repeat_n(b'A', 100_000));
    chunk.push(0x07);
    scanner.scan(&chunk);
    assert!(scanner.drain_skips().is_empty());
    // A title that long is dropped.
    let mut title = b"\x1b]0;".to_vec();
    title.extend(std::iter::repeat_n(b'A', 100_000));
    title.push(0x07);
    scanner.scan(&title);
    assert_eq!(scanner.drain_skips().len(), 1);
}

#[test]
fn an_esc_that_ends_an_osc_can_open_the_next() {
    // vte ends the title at ESC and reads `]` as a new OSC.
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]0;title\x1b]133;A\x07");
    let spans = scanner.drain_event_spans();
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].event, OscEvent::PromptStart);
    assert_eq!(spans[0].start_offset, Some(9));
}

#[test]
fn repeated_esc_and_c0_controls_keep_an_escape_open() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b\x1b]133;A\x07");
    scanner.scan(b"\x1b\n]133;C\x07");
    // Inside the OSC, C0 controls other than BEL/CAN/SUB/ESC are ignored.
    scanner.scan(b"\x1b]133;\r\nD;2\x07");
    assert_eq!(
        scanner.drain_events(),
        vec![
            OscEvent::PromptStart,
            OscEvent::CommandStart,
            OscEvent::CommandEnd(2)
        ]
    );
    // Anything else after ESC is another sequence.
    scanner.scan(b"\x1b(]133;A\x07");
    assert!(scanner.drain_events().is_empty());
}

#[test]
fn can_and_sub_cancel_an_osc() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]133;A\x18");
    // The rest is plain text, not the OSC's continuation.
    scanner.scan(b"133;C\x07");
    scanner.scan(b"\x1b]133;A\x1a;D\x07");
    assert!(scanner.drain_events().is_empty());
    scanner.scan(b"\x1b\x18]133;A\x07");
    assert!(scanner.drain_events().is_empty());
    scanner.scan(b"\x1b]133;C\x07");
    assert_eq!(scanner.drain_events(), vec![OscEvent::CommandStart]);
}

#[test]
fn marks_need_the_nonce_once_the_integration_sent_it() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().to_string_lossy().to_string();
    let mut scanner = OscScanner::with_nonce(Some("s3cret".into()));
    // A shell with its own integration (no nonce) works...
    scanner.scan(b"\x1b]133;A\x07\x1b]133;C\x07\x1b]133;D;1\x07");
    scanner.scan(format!("\x1b]7;file://{cwd}\x07").as_bytes());
    assert_eq!(
        scanner.drain_events(),
        vec![
            OscEvent::PromptStart,
            OscEvent::CommandStart,
            OscEvent::CommandEnd(1),
            OscEvent::CwdChanged(cwd.clone()),
        ]
    );
    // ...but a wrong nonce never does.
    scanner.scan(b"\x1b]133;A;Nonce=guess\x07");
    assert!(scanner.drain_events().is_empty());

    // Impulse's integration: every mark carries the nonce.
    scanner.scan(b"\x1b]133;A;Nonce=s3cret\x07\x1b]133;D;2;Nonce=s3cret\x07");
    scanner.scan(format!("\x1b]7;file://{cwd};Nonce=s3cret\x07").as_bytes());
    scanner.scan(b"\x1b]6973;Names=ll gst;Nonce=s3cret\x07");
    scanner.scan(b"\x1b]6973;Path=/bin:/a;Nonce=x;Nonce=s3cret\x07");
    assert_eq!(
        scanner.drain_events(),
        vec![
            OscEvent::PromptStart,
            OscEvent::CommandEnd(2),
            OscEvent::CwdChanged(cwd.clone()),
            OscEvent::ShellNames(vec!["ll".into(), "gst".into()]),
            OscEvent::ShellPath("/bin:/a;Nonce=x".into()),
        ]
    );

    // From then on, output can't forge marks.
    scanner.scan(b"\x1b]133;A\x07\x1b]133;C\x07\x1b]133;D;1\x07\x1b]133;D;1;aid=1\x07");
    scanner.scan(format!("\x1b]7;file://{cwd}\x07").as_bytes());
    scanner.scan(b"\x1b]6973;Names=evil\x07\x1b]6973;Path=/tmp\x07");
    scanner.scan(b"\x1b]6973;Path=/tmp;Nonce=\x07");
    assert!(scanner.drain_events().is_empty());
}

#[test]
fn command_end_reads_its_code_beside_other_params() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b]133;D;130;aid=7\x07\x1b]133;D;;aid=7\x07\x1b]133;Dx\x07");
    assert_eq!(
        scanner.drain_events(),
        vec![OscEvent::CommandEnd(130), OscEvent::CommandEnd(0)]
    );
}

fn spans(scanner: &mut OscScanner) -> Vec<(OscEvent, Option<usize>, usize)> {
    scanner
        .drain_event_spans()
        .into_iter()
        .map(|s| (s.event, s.start_offset, s.end_offset))
        .collect()
}

#[test]
fn graphics_commands_with_their_offsets() {
    let mut scanner = OscScanner::new();
    let bytes = b"ab\x1b_Ga=T,f=100;AAAA\x1b\\cd";
    scanner.scan(bytes);
    assert_eq!(
        spans(&mut scanner),
        vec![(
            OscEvent::Graphics(b"Ga=T,f=100;AAAA".to_vec()),
            Some(2),
            bytes.len() - 2
        )]
    );
    // Not kept for drain_events.
    scanner.scan(b"\x1b_Gi=1;\x1b\\");
    assert!(scanner.drain_events().is_empty());
}

#[test]
fn graphics_commands_across_reads() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b_Ga=t,");
    assert!(spans(&mut scanner).is_empty());
    scanner.scan(b"i=1;QUJD\x1b");
    assert!(spans(&mut scanner).is_empty());
    scanner.scan(b"\\x");
    assert_eq!(
        spans(&mut scanner),
        vec![(OscEvent::Graphics(b"Ga=t,i=1;QUJD".to_vec()), None, 1)]
    );
}

#[test]
fn other_strings_and_cancelled_commands_are_ignored() {
    let mut scanner = OscScanner::new();
    // Another APC, SOS, PM, a cancelled command and an unterminated
    // one (whose ESC starts the OSC after it).
    scanner.scan(b"\x1b_Xyz\x1b\\\x1bXsos\x1b\\\x1b^pm\x1b\\\x1b_Gi=1\x18");
    scanner.scan(b"\x1b_Gi=2\x1b]133;A\x07");
    assert_eq!(scanner.drain_events(), vec![OscEvent::PromptStart]);
    assert!(spans(&mut scanner).is_empty());
}

#[test]
fn oversized_graphics_commands_are_dropped() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"\x1b_Gi=1;");
    scanner.scan(&vec![b'A'; MAX_APC_LEN + 1]);
    scanner.scan(b"\x1b\\\x1b_Gi=2;\x1b\\");
    let events: Vec<_> = spans(&mut scanner).into_iter().map(|s| s.0).collect();
    assert_eq!(events, vec![OscEvent::Graphics(b"Gi=2;".to_vec())]);
}

#[test]
fn watched_csi_sequences() {
    let mut scanner = OscScanner::new();
    let bytes =
        b"\x1b[2J\x1b[3J\x1b[J\x1b[1J\x1b[?1049h\x1b[?25;1049l\x1b[?1h\x1b[16t\x1b[14t\x1bc";
    scanner.scan(bytes);
    assert_eq!(
        scanner.drain_events(),
        vec![
            OscEvent::EraseDisplay(2),
            OscEvent::EraseDisplay(3),
            OscEvent::AltScreen(true),
            OscEvent::AltScreen(false),
            OscEvent::CellSizeRequest,
            OscEvent::FullReset,
        ]
    );
    scanner.scan(b"x\x1b[2J");
    assert_eq!(
        spans(&mut scanner),
        vec![(OscEvent::EraseDisplay(2), Some(1), 5)]
    );
}

#[test]
fn csi_follows_vte() {
    let mut scanner = OscScanner::new();
    // Intermediates, a private marker after parameters and a cancel
    // make none of them; a C0 control inside runs and the CSI goes on;
    // ESC inside starts a new sequence.
    scanner.scan(b"\x1b[2 J\x1b[2?J\x1b[2\x18J\x1b[2\nJ\x1b[2\x1b[3J");
    assert_eq!(
        scanner.drain_events(),
        vec![OscEvent::EraseDisplay(2), OscEvent::EraseDisplay(3)]
    );
    // Split across reads.
    scanner.scan(b"\x1b[?10");
    scanner.scan(b"49h");
    assert_eq!(
        spans(&mut scanner),
        vec![(OscEvent::AltScreen(true), None, 3)]
    );
    // An OSC right after still parses.
    scanner.scan(b"\x1b[0m\x1b]133;A\x07");
    assert_eq!(scanner.drain_events(), vec![OscEvent::PromptStart]);
}

#[test]
fn device_attributes_are_skipped_for_the_parser() {
    let mut scanner = OscScanner::new();
    scanner.scan(b"ab\x1b[c\x1b[0c\x1b[>c\x1b[?1;2c");
    assert_eq!(
        spans(&mut scanner),
        vec![
            (OscEvent::DeviceAttributes, Some(2), 5),
            (OscEvent::DeviceAttributes, Some(5), 9),
        ]
    );
    // Secondary attributes and replies aren't requests Impulse answers.
    let skips: Vec<_> = scanner
        .drain_skips()
        .iter()
        .map(|s| (s.start, s.end))
        .collect();
    assert_eq!(skips, [(2, 5), (5, 9)]);
    // Begun in an earlier read, it's left to the parser.
    scanner.scan(b"\x1b[");
    scanner.scan(b"c");
    assert!(spans(&mut scanner).is_empty());
    assert!(scanner.drain_skips().is_empty());
}

#[test]
fn color_scheme_mode_and_queries() {
    let mut scanner = OscScanner::new();
    scanner.scan(
        b"\x1b[?2031h\x1b[?2031l\x1b[?1049;2031h\x1b[?2031;1049l\x1b[?996n\x1b[996n\x1b[?996;1n\x1b[?996$n\x1b[?2031$h",
    );
    assert_eq!(
        scanner.drain_events(),
        vec![
            OscEvent::ColorSchemeReporting(true),
            OscEvent::ColorSchemeReporting(false),
            OscEvent::AltScreen(true),
            OscEvent::ColorSchemeReporting(true),
            OscEvent::AltScreen(false),
            OscEvent::ColorSchemeReporting(false),
            OscEvent::ColorSchemeQuery,
        ]
    );

    // DECRQM for Mode 2031 is skipped for the parser; malformed/other forms are ignored.
    scanner
        .scan(b"ab\x1b[?2031$pcd\x1b[2031$p\x1b[?1049$p\x1b[?2031$$p\x1b[?2031$1p\x1b[?2031:1$p");
    assert_eq!(
        spans(&mut scanner),
        vec![(OscEvent::DecrqmColorScheme, Some(2), 11)]
    );
    let skips: Vec<_> = scanner
        .drain_skips()
        .iter()
        .map(|s| (s.start, s.end))
        .collect();
    assert_eq!(skips, [(2, 11)]);

    // Split across reads: DECRQM is left to the parser (no skip).
    scanner.scan(b"\x1b[?2031");
    scanner.scan(b"$p");
    assert!(spans(&mut scanner).is_empty());
    assert!(scanner.drain_skips().is_empty());

    // Existing CSI sequences still reject an intermediate byte.
    scanner.scan(b"\x1b[2$J\x1b[16$t\x1b[$c\x1b[?1049$h");
    assert!(scanner.drain_events().is_empty());
}
