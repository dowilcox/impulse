use super::{
    apply_minimum_contrast, collect_term_damage, contrast_ratio, flush_pending_input, queue_input,
    send_wakeup, BackendMsg, ConfiguredColors, EventProxy, EventSink, Replies, TermSize,
    WakeNotifier, MAX_PENDING_REPLIES,
};
use crate::config::{TerminalColors, TerminalConfig};
use crate::event::TerminalEvent;
use crate::grid::RgbColor;
use alacritty_terminal::event::{Event as AlacEvent, EventListener};
use alacritty_terminal::vte::ansi::NamedColor;
use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

struct FlakyWriter {
    output: Vec<u8>,
    calls: usize,
}

impl FlakyWriter {
    fn new() -> Self {
        Self {
            output: Vec::new(),
            calls: 0,
        }
    }
}

impl Write for FlakyWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.calls += 1;
        match self.calls {
            1 => {
                let count = buf.len().min(3);
                self.output.extend_from_slice(&buf[..count]);
                Ok(count)
            }
            2 => Err(io::Error::from(io::ErrorKind::WouldBlock)),
            3 => Err(io::Error::from(io::ErrorKind::Interrupted)),
            _ => {
                let count = buf.len().min(4);
                self.output.extend_from_slice(&buf[..count]);
                Ok(count)
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct ZeroWriter;

impl Write for ZeroWriter {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Ok(0)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn answers_to_queries_stop_queueing_while_the_program_reads_nothing() {
    let mut pending = VecDeque::new();
    for _ in 0..100_000 {
        queue_input(&mut pending, b"\x1b[?62;22c".to_vec(), true);
    }
    assert!(pending.len() <= MAX_PENDING_REPLIES);
    // One long answer goes to a program that has read everything.
    let mut empty = VecDeque::new();
    queue_input(&mut empty, vec![b'c'; MAX_PENDING_REPLIES * 2], true);
    assert_eq!(empty.len(), MAX_PENDING_REPLIES * 2);
    queue_input(&mut empty, b"\x1b[?62;22c".to_vec(), true);
    assert_eq!(empty.len(), MAX_PENDING_REPLIES * 2);
    // What the user types still goes in.
    let before = pending.len();
    queue_input(&mut pending, vec![b'x'; 100_000], false);
    assert_eq!(pending.len(), before + 100_000);
}

#[test]
fn flush_pending_input_preserves_bytes_across_would_block() {
    let mut writer = FlakyWriter::new();
    let mut pending = VecDeque::from(Vec::from(&b"large paste payload"[..]));

    flush_pending_input(&mut writer, &mut pending).unwrap();
    assert_eq!(writer.output, b"lar");
    assert_eq!(pending.len(), b"ge paste payload".len());

    flush_pending_input(&mut writer, &mut pending).unwrap();
    assert_eq!(writer.output, b"large paste payload");
    assert!(pending.is_empty());
}

#[test]
fn flush_pending_input_reports_write_zero() {
    let mut writer = ZeroWriter;
    let mut pending = VecDeque::from(Vec::from(&b"payload"[..]));
    let err = flush_pending_input(&mut writer, &mut pending).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::WriteZero);
}

/// Where a program's answers go, and what was sent there.
fn test_replies() -> (Replies, impl Fn() -> Vec<String>) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let sent = move || {
        rx.try_iter()
            .filter_map(|msg| match msg {
                BackendMsg::Reply(bytes) => Some(String::from_utf8(bytes).unwrap()),
                _ => None,
            })
            .collect()
    };
    (Replies(tx), sent)
}

fn test_sink() -> (EventSink, crossbeam_channel::Receiver<TerminalEvent>) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let sink = EventSink {
        tx,
        notifier: Arc::new(WakeNotifier::new()),
    };
    (sink, rx)
}

#[test]
fn wake_notifier_fires_once_per_arm() {
    use std::sync::atomic::AtomicUsize;
    let (sink, _rx) = test_sink();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    *sink.notifier.callback.lock().unwrap() = Some(Box::new(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    }));

    sink.send(TerminalEvent::Bell);
    sink.send(TerminalEvent::Bell);
    assert_eq!(calls.load(Ordering::SeqCst), 1, "coalesced until re-armed");

    sink.notifier.arm();
    sink.send(TerminalEvent::Bell);
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // Removing the callback stops further calls.
    *sink.notifier.callback.lock().unwrap() = None;
    sink.notifier.arm();
    sink.send(TerminalEvent::Bell);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn resizes_in_a_row_become_the_last_one() {
    use super::{next_command, BackendMsg};
    let (tx, rx) = crossbeam_channel::unbounded();
    let resize = |cols| BackendMsg::Resize {
        cols,
        rows: 24,
        cell_width: 8,
        cell_height: 16,
    };
    let input = |text: &str| BackendMsg::Input(text.into());
    for msg in [
        resize(1),
        resize(2),
        input("a"),
        input("b"),
        resize(3),
        resize(4),
        resize(5),
        BackendMsg::Shutdown,
    ] {
        tx.send(msg).unwrap();
    }
    let mut held = None;
    let order: Vec<String> = std::iter::from_fn(|| next_command(&rx, &mut held))
        .map(|msg| match msg {
            BackendMsg::Resize { cols, .. } => cols.to_string(),
            BackendMsg::Input(text) => String::from_utf8(text).unwrap(),
            BackendMsg::Shutdown => "end".into(),
            BackendMsg::Reply(_) => unreachable!(),
        })
        .collect();
    assert_eq!(order, ["2", "a", "b", "5", "end"]);
    assert!(held.is_none());
}

#[test]
fn an_urgent_event_wakes_once_more_before_the_poll() {
    let (sink, _rx) = test_sink();
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = Arc::clone(&calls);
    *sink.notifier.callback.lock().unwrap() =
        Some(Box::new(move |urgent| seen.lock().unwrap().push(urgent)));

    sink.send(TerminalEvent::Wakeup);
    sink.send(TerminalEvent::PromptStart);
    sink.send(TerminalEvent::CommandEnd(0));
    sink.send(TerminalEvent::Wakeup);
    assert_eq!(*calls.lock().unwrap(), [false, true]);

    // Urgent from the start, it's one wake.
    sink.notifier.arm();
    sink.send(TerminalEvent::Exit);
    sink.send(TerminalEvent::Wakeup);
    assert_eq!(*calls.lock().unwrap(), [false, true, true]);
}

#[test]
fn send_wakeup_coalesces_until_pending_flag_is_cleared() {
    let (tx, rx) = test_sink();
    let pending = AtomicBool::new(false);

    send_wakeup(&tx, &pending);
    send_wakeup(&tx, &pending);

    assert_eq!(rx.try_iter().count(), 1);
    assert!(pending.load(Ordering::Acquire));

    pending.store(false, Ordering::Release);
    send_wakeup(&tx, &pending);

    assert_eq!(rx.try_iter().count(), 1);
}

#[test]
fn contrast_ratio_extremes() {
    let black = RgbColor::new(0, 0, 0);
    let white = RgbColor::new(255, 255, 255);
    assert!((contrast_ratio(black, white) - 21.0).abs() < 0.01);
    assert!((contrast_ratio(white, white) - 1.0).abs() < 0.01);
}

#[test]
fn minimum_contrast_fixes_dark_on_dark() {
    // The lazygit case: Harbor's dark green text on its indigo selection
    // bar (~1.2:1) must be raised to at least the configured ratio.
    let green = RgbColor::new(0x09, 0x5c, 0x34);
    let indigo = RgbColor::new(0x39, 0x59, 0xa6);
    let adjusted = apply_minimum_contrast(green, indigo, 3.0);
    assert!(contrast_ratio(adjusted, indigo) >= 3.0);
}

#[test]
fn minimum_contrast_preserves_compliant_and_hidden_text() {
    let ink = RgbColor::new(0x22, 0x29, 0x35);
    let cream = RgbColor::new(0xf8, 0xfa, 0xfd);
    // Already compliant — untouched.
    assert_eq!(apply_minimum_contrast(ink, cream, 4.5), ink);
    // fg == bg is intentional hiding — untouched.
    assert_eq!(apply_minimum_contrast(cream, cream, 4.5), cream);
    // Ratio 1.0 disables the feature.
    let red = RgbColor::new(200, 60, 60);
    assert_eq!(apply_minimum_contrast(red, cream, 1.0), red);
}

#[test]
fn minimum_contrast_preserves_hue_in_oklch() {
    // Low-contrast saturated green on dark indigo: stepping OKLCH lightness
    // raises contrast cleanly while keeping the perceptual hue within a
    // small angle (no muddy gray/brown shift).
    let green = RgbColor::new(0x09, 0x5c, 0x34);
    let indigo = RgbColor::new(0x39, 0x59, 0xa6);
    let adjusted = apply_minimum_contrast(green, indigo, 4.5);
    assert!(contrast_ratio(adjusted, indigo) >= 4.5);
    let before = super::Oklch::from_rgb(green);
    let after = super::Oklch::from_rgb(adjusted);
    let mut hue_diff = (before.h - after.h).abs();
    if hue_diff > std::f64::consts::PI {
        hue_diff = 2.0 * std::f64::consts::PI - hue_diff;
    }
    assert!(
        hue_diff < 0.08,
        "expected OKLCH hue preserved, got diff {hue_diff} rad ({green:?} -> {adjusted:?})"
    );
    assert!(after.c > 0.05, "expected chroma preserved, got {}", after.c);

    // Light background: low-contrast yellow text darkens in OKLCH while
    // keeping its hue.
    let yellow = RgbColor::new(0xe8, 0xd4, 0x4d);
    let paper = RgbColor::new(0xf8, 0xfa, 0xfd);
    let darkened = apply_minimum_contrast(yellow, paper, 4.5);
    assert!(contrast_ratio(darkened, paper) >= 4.5);
    let before_y = super::Oklch::from_rgb(yellow);
    let after_y = super::Oklch::from_rgb(darkened);
    let mut hue_diff_y = (before_y.h - after_y.h).abs();
    if hue_diff_y > std::f64::consts::PI {
        hue_diff_y = 2.0 * std::f64::consts::PI - hue_diff_y;
    }
    assert!(
        hue_diff_y < 0.08,
        "expected OKLCH hue preserved on light bg, got diff {hue_diff_y} rad ({yellow:?} -> {darkened:?})"
    );
}

#[test]
fn osc12_cursor_query_replies_with_cursor_color() {
    use alacritty_terminal::vte::ansi::Processor;

    let cursor = RgbColor::new(0x7a, 0xa2, 0xf7);
    let foreground = RgbColor::new(0xc0, 0xca, 0xf5);
    let config = TerminalConfig {
        colors: TerminalColors {
            foreground,
            cursor,
            ..TerminalColors::default()
        },
        ..TerminalConfig::default()
    };
    let colors = ConfiguredColors::from_config(&config);
    assert_eq!(colors.palette[NamedColor::Cursor as usize], cursor);
    assert_ne!(colors.palette[NamedColor::Cursor as usize], foreground);

    let (tx, _rx) = test_sink();
    let (replies, replied) = test_replies();
    let proxy = EventProxy {
        event_tx: tx,
        replies,
        wakeup_pending: Arc::new(AtomicBool::new(false)),
        query_colors: Arc::new(RwLock::new(colors.palette)),
    };
    let mut term = term_with_scrollback(100, 20, 5, proxy);
    let mut processor: Processor = Processor::new();

    // OSC 12;? queries the cursor color; alacritty replies with 16-bit
    // per-channel hex (each byte doubled, e.g. 0x7a -> 7a7a).
    processor.advance(&mut term, b"\x1b]12;?\x07");

    let expected = format!(
        "\x1b]12;rgb:{0:02x}{0:02x}/{1:02x}{1:02x}/{2:02x}{2:02x}\x07",
        cursor.r, cursor.g, cursor.b
    );
    assert_eq!(replied(), [expected]);
}

#[test]
fn color_request_replies_with_configured_palette() {
    let config = TerminalConfig::default();
    let colors = ConfiguredColors::from_config(&config);
    let (tx, _rx) = test_sink();
    let (replies, replied) = test_replies();
    let proxy = EventProxy {
        event_tx: tx,
        replies,
        wakeup_pending: Arc::new(AtomicBool::new(false)),
        query_colors: Arc::new(RwLock::new(colors.palette)),
    };

    // OSC 11 (background) arrives as a request for NamedColor::Background.
    let index = NamedColor::Background as usize;
    proxy.send_event(AlacEvent::ColorRequest(
        index,
        Arc::new(|rgb| format!("11;rgb:{:02x}/{:02x}/{:02x}", rgb.r, rgb.g, rgb.b)),
    ));

    let bg = config.colors.background;
    assert_eq!(
        replied(),
        [format!("11;rgb:{:02x}/{:02x}/{:02x}", bg.r, bg.g, bg.b)]
    );
}

#[test]
fn configured_colors_dims_bright_palette_without_overflow() {
    let config = TerminalConfig {
        colors: TerminalColors {
            foreground: RgbColor::new(255, 255, 255),
            background: RgbColor::new(0, 0, 0),
            cursor: RgbColor::new(255, 255, 255),
            palette: [RgbColor::new(255, 240, 224); 16],
            is_light: None,
        },
        ..TerminalConfig::default()
    };

    let colors = ConfiguredColors::from_config(&config);

    let dim_red = alacritty_terminal::vte::ansi::NamedColor::DimBlack as usize + 1;
    assert_eq!(colors.palette[dim_red].r, 191);
    assert_eq!(colors.palette[dim_red].g, 180);
    assert_eq!(colors.palette[dim_red].b, 168);
}

#[test]
fn kitty_keyboard_flags_reach_the_mode() {
    use super::convert_mode;
    use crate::grid::TerminalMode;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Term;
    use alacritty_terminal::vte::ansi::Processor;

    let size = TermSize {
        columns: 20,
        screen_lines: 5,
    };
    let config = TerminalConfig::default().to_alacritty_config();
    let mut term = Term::new(config, &size, VoidListener);
    let mut processor: Processor = Processor::new();

    // Push disambiguate + report all keys (1 | 8).
    processor.advance(&mut term, b"\x1b[>9u");
    let mode = convert_mode(*term.mode());
    assert!(mode.contains(TerminalMode::KITTY_DISAMBIGUATE));
    assert!(mode.contains(TerminalMode::KITTY_ALL_KEYS));
    assert!(!mode.contains(TerminalMode::KITTY_EVENT_TYPES));
    assert_eq!(mode.bits() >> 11, 9, "flags keep the protocol's bit order");

    // Pop: back to legacy keys.
    processor.advance(&mut term, b"\x1b[<u");
    assert_eq!(convert_mode(*term.mode()).bits() >> 11, 0);
}

#[test]
fn block_rows_follow_text_when_a_resize_rewraps_it() {
    use super::resize_term;
    use crate::blocks::CommandBlockTracker;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;
    use std::sync::Mutex;

    let size = |columns| TermSize {
        columns,
        screen_lines: 10,
    };
    let mut term = Term::new(Config::default(), &size(20), VoidListener);
    let mut processor: Processor = Processor::new();
    // Row 0 the prompt, rows 1-2 one long line wrapped, row 3 the next prompt.
    processor.advance(&mut term, b"$ long\r\n");
    processor.advance(&mut term, "a".repeat(30).as_bytes());
    processor.advance(&mut term, b"\r\n$ next");

    let blocks = Mutex::new(CommandBlockTracker::new());
    {
        let mut blocks = blocks.lock().unwrap();
        blocks.prompt_marked(0);
        blocks.command_started(Some(1));
        blocks.command_ended(0, Some(3));
        blocks.prompt_marked(3);
    }
    let rows = |blocks: &Mutex<CommandBlockTracker>| {
        let blocks = blocks.lock().unwrap();
        let block = blocks.iter_blocks().next().unwrap().clone();
        (
            block.prompt_row,
            block.output_row,
            block.end_row,
            blocks.pending_prompt_row(),
        )
    };

    // Narrower: the long line takes three rows, pushing the prompt down.
    resize_term(&mut term, &blocks, &test_images(), size(10), 10_000);
    assert_eq!(rows(&blocks), (Some(0), Some(1), Some(4), Some(4)));

    // Wider: it fits on one row, pulling the prompt up.
    resize_term(&mut term, &blocks, &test_images(), size(40), 10_000);
    assert_eq!(rows(&blocks), (Some(0), Some(1), Some(2), Some(2)));
}

#[test]
fn block_rows_follow_text_in_the_scrollback_too() {
    use super::{absolute_cursor_row, resize_term};
    use crate::blocks::CommandBlockTracker;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;
    use std::sync::Mutex;

    let size = |columns| TermSize {
        columns,
        screen_lines: 4,
    };
    let mut term = Term::new(Config::default(), &size(20), VoidListener);
    let mut processor: Processor = Processor::new();
    for i in 0..6 {
        processor.advance(&mut term, format!("line {i}\r\n").as_bytes());
    }
    processor.advance(&mut term, "b".repeat(50).as_bytes());
    processor.advance(&mut term, b"\r\nout\r\n");
    let blocks = Mutex::new(CommandBlockTracker::new());
    blocks
        .lock()
        .unwrap()
        .prompt_marked(absolute_cursor_row(&term, 0));
    // Rows 0-5 the short lines, 6-8 the long one, 9 "out", 10 the prompt —
    // most of it scrolled into history on a four-line screen.
    assert_eq!(blocks.lock().unwrap().pending_prompt_row(), Some(10));

    resize_term(&mut term, &blocks, &test_images(), size(10), 10_000);
    // The long line now takes five rows.
    assert_eq!(blocks.lock().unwrap().pending_prompt_row(), Some(12));
    resize_term(&mut term, &blocks, &test_images(), size(80), 10_000);
    assert_eq!(blocks.lock().unwrap().pending_prompt_row(), Some(8));
}

#[test]
fn collect_term_damage_reports_written_rows_and_resets() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    let size = TermSize {
        columns: 20,
        screen_lines: 5,
    };
    let mut term = Term::new(Config::default(), &size, VoidListener);

    // A fresh term starts fully damaged.
    assert!(collect_term_damage(&mut term).is_none());

    // After a reset, plain output damages only the written row (plus the
    // cursor row, which is the same here).
    let mut processor: Processor = Processor::new();
    processor.advance(&mut term, b"hello");
    let rows = collect_term_damage(&mut term).expect("expected partial damage");
    assert!(rows.contains(&0), "row 0 should be damaged, got {rows:?}");
    assert!(rows.iter().all(|&r| r < 5));

    // Damage was reset: with no changes, only the cursor row reports.
    let rows = collect_term_damage(&mut term).expect("expected partial damage");
    assert!(rows.iter().all(|&r| r < 5));
}

/// A term with the scrollback Impulse configures: `max` lines plus the
/// headroom it trims back.
fn term_with_scrollback<T: EventListener>(
    max: usize,
    columns: usize,
    screen_lines: usize,
    listener: T,
) -> alacritty_terminal::term::Term<T> {
    let mut config = TerminalConfig::default().to_alacritty_config();
    config.scrolling_history = max + super::SCROLLBACK_HEADROOM;
    let size = TermSize {
        columns,
        screen_lines,
    };
    alacritty_terminal::term::Term::new(config, &size, listener)
}

#[test]
fn rows_move_when_the_scrollback_is_cleared_or_the_screen_changes() {
    use super::{GridChanges, OutputPipeline};
    use crate::blocks::CommandBlockTracker;
    use crate::history::{CommandHistoryContext, CommandHistoryStore};
    use alacritty_terminal::event::VoidListener;
    use std::sync::Mutex;

    let mut term = term_with_scrollback(50, 20, 5, VoidListener);
    let blocks = Mutex::new(CommandBlockTracker::new());
    let history = Mutex::new(CommandHistoryStore::new());
    let (sink, _rx) = test_sink();
    let changes = Arc::new(GridChanges::default());
    let mut pipeline =
        OutputPipeline::new(None, 50, test_replies().0).with_changes(Arc::clone(&changes));
    let mut moved = |bytes: &[u8]| {
        let before = changes.rows(&term, &blocks);
        let context = CommandHistoryContext::default();
        pipeline.process(&mut term, bytes, &blocks, &history, &context, &sink);
        let after = changes.rows(&term, &blocks);
        (after.epoch != before.epoch, after.screen - before.screen)
    };
    // Output scrolls them, past the scrollback's end too, and no more.
    assert_eq!(moved(&b"line\r\n".repeat(44)), (false, 40));
    assert_eq!(moved(&b"line\r\n".repeat(3000)), (false, 3000));
    assert_eq!(moved(b"\x1b[2Ktext\x1b[H"), (false, 0));
    assert!(moved(b"\x1b[3J").0);
    assert!(moved(b"\x1b[?1049h").0);
    assert!(!moved(b"text").0);
    assert!(moved(b"\x1b[?1049l").0);
}

/// The text of a grid line (0 is the top of the screen, negative lines
/// are scrollback), without trailing blanks.
fn test_images() -> std::sync::Mutex<crate::graphics::ImageStore> {
    std::sync::Mutex::new(crate::graphics::ImageStore::new(Arc::new(|| {})))
}

#[test]
fn graphics_commands_place_images_and_answer() {
    use super::OutputPipeline;
    use crate::blocks::CommandBlockTracker;
    use crate::history::{CommandHistoryContext, CommandHistoryStore};
    use alacritty_terminal::grid::Dimensions;
    use base64::Engine as _;
    use std::sync::Mutex;

    let (sink, _rx) = test_sink();
    let (replies, replied) = test_replies();
    let proxy = EventProxy {
        event_tx: sink.clone(),
        replies: replies.clone(),
        wakeup_pending: Arc::new(AtomicBool::new(false)),
        query_colors: Arc::new(RwLock::new([RgbColor::new(0, 0, 0); 269])),
    };
    let mut term = term_with_scrollback(100, 20, 5, proxy);
    let blocks = Mutex::new(CommandBlockTracker::new());
    let history = Mutex::new(CommandHistoryStore::new());
    let context = CommandHistoryContext::default();
    let mut pipeline = OutputPipeline::new(None, 100, replies);
    pipeline
        .cell_pixels
        .store(super::pack_cell(10, 20), Ordering::Relaxed);
    let images = Arc::clone(&pipeline.images);
    let enabled = Arc::clone(&pipeline.images_enabled);
    let mut process = |term: &mut _, bytes: &[u8]| {
        pipeline.process(term, bytes, &blocks, &history, &context, &sink)
    };
    // 25×30 pixels in 10×20 cells: 3 columns, 2 rows, placed after
    // "ab"; the cursor goes to the right of its last row.
    let data = base64::engine::general_purpose::STANDARD.encode(vec![9u8; 25 * 30 * 3]);
    let command = format!("ab\x1b_Ga=T,f=24,s=25,v=30,i=1;{data}\x1b\\cd");
    process(&mut term, command.as_bytes());
    assert_eq!(replied(), ["\x1b_Gi=1;OK\x1b\\"]);
    assert_eq!(row_text(&term, 1), "     cd");
    let layer = |term: &alacritty_terminal::term::Term<_>| {
        let images = images.lock().unwrap();
        let top = images.row_base() + term.grid().history_size() as i64;
        images.layer(false, top, 0, 5)
    };
    let placed = layer(&term).placements;
    assert_eq!((placed.len(), placed[0].row, placed[0].col), (1, 0, 2));

    // Scrolled up a line by output, it moves with its text.
    process(&mut term, b"\r\n\r\n\r\n\r\n");
    assert_eq!(layer(&term).placements[0].row, -1);

    // The cell size, for programs that ask.
    process(&mut term, b"\x1b[16t");
    assert_eq!(replied(), ["\x1b[6;20;10t"]);

    // Erasing the screen takes the image with it.
    process(&mut term, b"\x1b[2J");
    assert!(layer(&term).placements.is_empty());

    // Turned off: a query is refused and nothing is stored.
    enabled.store(false, Ordering::Relaxed);
    process(&mut term, b"\x1b_Ga=q,i=5,s=1,v=1,f=24;AAAA\x1b\\");
    process(&mut term, b"\x1b_Ga=T,i=6,s=1,v=1,f=24;AAAA\x1b\\");
    assert_eq!(replied(), ["\x1b_Gi=5;EINVAL:images are turned off\x1b\\"]);
    assert!(images.lock().unwrap().image(6).is_none());
}

#[test]
fn device_attributes_are_answered_once() {
    use super::OutputPipeline;
    use crate::blocks::CommandBlockTracker;
    use crate::history::{CommandHistoryContext, CommandHistoryStore};
    use std::sync::Mutex;

    let (sink, _rx) = test_sink();
    let (replies, replied) = test_replies();
    let proxy = EventProxy {
        event_tx: sink.clone(),
        replies: replies.clone(),
        wakeup_pending: Arc::new(AtomicBool::new(false)),
        query_colors: Arc::new(RwLock::new([RgbColor::new(0, 0, 0); 269])),
    };
    let mut term = term_with_scrollback(100, 20, 5, proxy);
    let blocks = Mutex::new(CommandBlockTracker::new());
    let history = Mutex::new(CommandHistoryStore::new());
    let context = CommandHistoryContext::default();
    let mut pipeline = OutputPipeline::new(None, 100, replies);
    pipeline.process(
        &mut term,
        b"x\x1b[cy\x1b[>c",
        &blocks,
        &history,
        &context,
        &sink,
    );
    let replies = replied();
    // Impulse's answer to the primary request; alacritty's own to the
    // secondary one.
    assert_eq!(replies.len(), 2, "{replies:?}");
    assert_eq!(replies[0], super::DEVICE_ATTRIBUTES);
    assert!(replies[1].starts_with("\x1b[>"), "{replies:?}");
    assert_eq!(row_text(&term, 0), "xy");
}

#[test]
fn color_scheme_mode_2031_queries_reset_and_live_notifications() {
    use super::{
        GridChanges, OutputPipeline, ReaderState, ShellProcess, TerminalBackend, TerminalSearch,
    };
    use crate::blocks::CommandBlockTracker;
    use crate::graphics::ImageStore;
    use crate::history::{CommandHistoryContext, CommandHistoryStore};
    use alacritty_terminal::sync::FairMutex;
    use std::sync::atomic::{AtomicU32, AtomicU64};
    use std::sync::Mutex;

    let dark_config = TerminalConfig {
        colors: TerminalColors {
            background: RgbColor::new(31, 31, 40),
            is_light: Some(false),
            ..TerminalColors::default()
        },
        ..TerminalConfig::default()
    };
    let dark_config_2 = TerminalConfig {
        colors: TerminalColors {
            background: RgbColor::new(20, 22, 28),
            is_light: Some(false),
            ..TerminalColors::default()
        },
        ..TerminalConfig::default()
    };
    let light_config = TerminalConfig {
        colors: TerminalColors {
            background: RgbColor::new(245, 245, 245),
            is_light: Some(true),
            ..TerminalColors::default()
        },
        ..TerminalConfig::default()
    };
    let light_config_2 = TerminalConfig {
        colors: TerminalColors {
            background: RgbColor::new(250, 248, 240),
            is_light: Some(true),
            ..TerminalColors::default()
        },
        ..TerminalConfig::default()
    };

    let (sink, event_rx) = test_sink();
    let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
    let replies = Replies(cmd_tx.clone());
    let replied = || -> Vec<String> {
        cmd_rx
            .try_iter()
            .filter_map(|msg| match msg {
                BackendMsg::Reply(bytes) => Some(String::from_utf8(bytes).unwrap()),
                _ => None,
            })
            .collect()
    };

    let colors = ConfiguredColors::from_config(&dark_config);
    let query_colors = Arc::new(RwLock::new(colors.palette));
    let wakeup_pending = Arc::new(AtomicBool::new(false));
    let proxy = EventProxy {
        event_tx: sink.clone(),
        replies: replies.clone(),
        wakeup_pending: Arc::clone(&wakeup_pending),
        query_colors: Arc::clone(&query_colors),
    };
    let term = Arc::new(FairMutex::new(term_with_scrollback(100, 20, 5, proxy)));
    let blocks = Arc::new(Mutex::new(CommandBlockTracker::new()));
    let history = Arc::new(Mutex::new(CommandHistoryStore::new()));
    let images = Arc::new(Mutex::new(ImageStore::new(Arc::new(|| {}))));
    let images_enabled = Arc::new(AtomicBool::new(true));
    let cell_pixels = Arc::new(AtomicU32::new(super::pack_cell(8, 16)));
    let color_scheme_reporting = Arc::new(AtomicBool::new(false));
    let is_light = Arc::new(AtomicBool::new(dark_config.colors.is_light()));

    let mut backend = TerminalBackend {
        term: Arc::clone(&term),
        cmd_tx,
        poller: None,
        event_rx,
        read_thread: Mutex::new(None),
        reader_state: ReaderState::default(),
        cols: 20,
        rows: 5,
        cell_width: 8,
        cell_height: 16,
        colors,
        query_colors,
        shell: Arc::new(ShellProcess::new()),
        search: Mutex::new(TerminalSearch::new()),
        blocks: Arc::clone(&blocks),
        history: Arc::clone(&history),
        wakeup_pending,
        password_input: Arc::new(AtomicBool::new(false)),
        force_full_damage: AtomicBool::new(true),
        extra_row: AtomicBool::new(false),
        changes: Arc::new(GridChanges::default()),
        damage_version: AtomicU64::new(0),
        notifier: Arc::clone(&sink.notifier),
        images,
        images_enabled,
        cell_pixels,
        color_scheme_reporting: Arc::clone(&color_scheme_reporting),
        is_light: Arc::clone(&is_light),
    };

    let context = CommandHistoryContext::default();
    let mut pipeline =
        OutputPipeline::new(None, 100, replies).with_color_scheme(color_scheme_reporting, is_light);
    let mut process = |bytes: &[u8]| {
        let mut guard = term.lock();
        pipeline.process(&mut guard, bytes, &blocks, &history, &context, &sink);
    };

    // Mode 2031 off: DSR 996 still replies (dark), DECRQM replies reset (2)
    // with no double-reply from alacritty, and surrounding text renders.
    process(b"a\x1b[?996nb\x1b[?2031$pc");
    assert_eq!(replied(), ["\x1b[?997;1n", "\x1b[?2031;2$y"]);
    assert_eq!(row_text(&term.lock(), 0), "abc");

    // Mode 2031 off: polarity changes do NOT emit live notifications,
    // though DSR 996 reflects the updated polarity.
    backend.set_colors(&light_config);
    assert!(replied().is_empty());
    process(b"\x1b[?996n");
    assert_eq!(replied(), ["\x1b[?997;2n"]);

    // Enable Mode 2031 (combined with alt-screen 1049): DECRQM now replies set (1).
    process(b"\x1b[?1049;2031h\x1b[?2031$p\x1b[?996n");
    assert_eq!(replied(), ["\x1b[?2031;1$y", "\x1b[?997;2n"]);

    // Same polarity (light -> different light): NO notification.
    backend.set_colors(&light_config_2);
    assert!(replied().is_empty());

    // Polarity flip light -> dark: emits dark notification.
    backend.set_colors(&dark_config);
    assert_eq!(replied(), ["\x1b[?997;1n"]);

    // Same polarity (dark -> different dark): NO notification.
    backend.set_colors(&dark_config_2);
    assert!(replied().is_empty());

    // Polarity flip dark -> light: emits light notification.
    backend.set_colors(&light_config);
    assert_eq!(replied(), ["\x1b[?997;2n"]);

    // ESC c (FullReset) disables Mode 2031: DECRQM replies 2 and flips don't emit.
    process(b"\x1bc\x1b[?2031$p");
    assert_eq!(replied(), ["\x1b[?2031;2$y"]);
    backend.set_colors(&dark_config);
    assert!(replied().is_empty());

    // Re-enable and explicitly disable with CSI ? 2031 l.
    process(b"\x1b[?2031h");
    backend.set_colors(&light_config);
    assert_eq!(replied(), ["\x1b[?997;2n"]);
    process(b"\x1b[?2031l\x1b[?2031$p");
    assert_eq!(replied(), ["\x1b[?2031;2$y"]);
    backend.set_colors(&dark_config);
    assert!(replied().is_empty());
}

#[test]
fn images_leave_with_the_alternate_screen() {
    use super::OutputPipeline;
    use crate::blocks::CommandBlockTracker;
    use crate::history::{CommandHistoryContext, CommandHistoryStore};
    use std::sync::Mutex;

    let (sink, _rx) = test_sink();
    let (replies, _replied) = test_replies();
    let proxy = EventProxy {
        event_tx: sink.clone(),
        replies: replies.clone(),
        wakeup_pending: Arc::new(AtomicBool::new(false)),
        query_colors: Arc::new(RwLock::new([RgbColor::new(0, 0, 0); 269])),
    };
    let mut term = term_with_scrollback(100, 20, 5, proxy);
    let blocks = Mutex::new(CommandBlockTracker::new());
    let history = Mutex::new(CommandHistoryStore::new());
    let context = CommandHistoryContext::default();
    let mut pipeline = OutputPipeline::new(None, 100, replies);
    let images = Arc::clone(&pipeline.images);
    let mut process = |term: &mut _, bytes: &[u8]| {
        pipeline.process(term, bytes, &blocks, &history, &context, &sink)
    };
    process(
        &mut term,
        b"\x1b_Ga=T,f=24,s=1,v=1,i=1,q=2;AAAA\x1b\\\x1b[?1049h\x1b_Ga=p,i=1,q=2\x1b\\",
    );
    assert!(images.lock().unwrap().has_placements(true));
    process(&mut term, b"\x1b[?1049l");
    let images = images.lock().unwrap();
    assert!(!images.has_placements(true));
    assert!(images.has_placements(false));
}

fn row_text<T>(term: &alacritty_terminal::term::Term<T>, line: i64) -> String {
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::index::{Column, Line};
    let row = &term.grid()[Line(line as i32)];
    let text: String = (0..term.grid().columns())
        .map(|column| row[Column(column)].c)
        .collect();
    text.trim_end().to_string()
}

#[test]
fn block_rows_stay_on_their_text_once_the_scrollback_is_full() {
    use super::OutputPipeline;
    use crate::blocks::CommandBlockTracker;
    use crate::history::{CommandHistoryContext, CommandHistoryStore};
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::grid::Dimensions;
    use std::sync::Mutex;

    let max = 20;
    let mut session = Vec::new();
    for i in 0..40 {
        session.extend_from_slice(format!("line {i}\r\n").as_bytes());
    }
    session.extend_from_slice(b"\x1b]133;A\x07$ build\r\n\x1b]133;C\x07");
    // One line, ten rows on a 20-column screen: counting newlines took it
    // for one, so every block row above it drifted.
    session.extend(std::iter::repeat_n(b'x', 200));
    session.extend_from_slice(b"\r\n\x1b]133;D;0\x07\x1b]133;A\x07$ ");

    // All in one read (marks after evictions in the same read), and in
    // reads that split everything.
    for read_size in [session.len(), 7] {
        let mut term = term_with_scrollback(max, 20, 5, VoidListener);
        let blocks = Mutex::new(CommandBlockTracker::new());
        let history = Mutex::new(CommandHistoryStore::new());
        let context = CommandHistoryContext::default();
        let (sink, _rx) = test_sink();
        let mut pipeline = OutputPipeline::new(None, max, test_replies().0);
        for read in session.chunks(read_size) {
            pipeline.process(&mut term, read, &blocks, &history, &context, &sink);
        }

        assert_eq!(term.grid().history_size(), max);
        let blocks = blocks.lock().unwrap();
        let line = |abs: i64| abs - blocks.row_base() - max as i64;
        let block = blocks.iter_blocks().next().unwrap();
        assert_eq!(row_text(&term, line(block.prompt_row.unwrap())), "$ build");
        assert_eq!(
            row_text(&term, line(block.output_row.unwrap())),
            "x".repeat(20)
        );
        assert_eq!(row_text(&term, line(block.end_row.unwrap())), "$");
        assert_eq!(
            row_text(&term, line(blocks.pending_prompt_row().unwrap())),
            "$"
        );
    }
}

#[test]
fn an_oversized_osc_never_reaches_the_terminal() {
    use super::OutputPipeline;
    use crate::blocks::CommandBlockTracker;
    use crate::history::{CommandHistoryContext, CommandHistoryStore};
    use crate::osc_scanner::{MAX_CLIPBOARD_OSC_LEN, MAX_TITLE_OSC_LEN};
    use std::sync::Mutex;

    let (sink, rx) = test_sink();
    let (replies, _replied) = test_replies();
    let proxy = EventProxy {
        event_tx: sink.clone(),
        replies: replies.clone(),
        wakeup_pending: Arc::new(AtomicBool::new(false)),
        query_colors: Arc::new(RwLock::new([RgbColor::new(0, 0, 0); 269])),
    };
    let mut term = term_with_scrollback(100, 20, 5, proxy);
    let blocks = Mutex::new(CommandBlockTracker::new());
    let history = Mutex::new(CommandHistoryStore::new());
    let context = CommandHistoryContext::default();
    let mut pipeline = OutputPipeline::new(None, 100, replies);
    let mut process = |term: &mut _, bytes: &[u8]| {
        pipeline.process(term, bytes, &blocks, &history, &context, &sink)
    };

    // A title past its limit, then text.
    let mut title = b"\x1b]2;".to_vec();
    title.extend(std::iter::repeat_n(b'T', MAX_TITLE_OSC_LEN + 1));
    title.extend_from_slice(b"\x07ok");
    process(&mut term, &title);
    // A clipboard write past its limit, over many reads, ended by ST.
    let mut clipboard = b"\x1b]52;c;".to_vec();
    clipboard.extend(std::iter::repeat_n(b'A', MAX_CLIPBOARD_OSC_LEN + 8));
    clipboard.extend_from_slice(b"\x1b\\!");
    for read in clipboard.chunks(0x10000) {
        process(&mut term, read);
    }
    // Within their limits they still work.
    process(&mut term, b"\x1b]2;fine\x07\x1b]52;c;aGk=\x07");

    let events: Vec<String> = rx
        .try_iter()
        .filter(|event| !matches!(event, TerminalEvent::Wakeup))
        .map(|event| format!("{event:?}"))
        .collect();
    assert_eq!(
        events,
        [r#"TitleChanged("fine")"#, r#"ClipboardStore("hi")"#],
        "no bell from the dropped OSC's BEL either"
    );
    // What follows each dropped OSC is text again.
    assert_eq!(row_text(&term, 0), "ok!");
}

fn summary(id: u64, command: Option<&str>) -> crate::blocks::TerminalCommandBlockSummary {
    crate::blocks::TerminalCommandBlockSummary {
        id: crate::blocks::TerminalBlockId(id),
        command: command.map(str::to_string),
        cwd: None,
        started_at_ms: 0,
        ended_at_ms: None,
        exit_code: None,
        output_start_line: 0,
        output_end_line: None,
        has_output: false,
    }
}

fn status(key: &str, value: &str) -> TerminalEvent {
    TerminalEvent::SessionStatus([(key.to_string(), value.to_string())].into_iter().collect())
}

fn debug(events: &[TerminalEvent]) -> Vec<String> {
    events.iter().map(|event| format!("{event:?}")).collect()
}

#[test]
fn a_poll_passes_one_bell_and_the_latest_state() {
    use super::coalesce_events;
    use TerminalEvent as E;

    let events = vec![
        E::Bell,
        E::TitleChanged("a".into()),
        E::CwdChanged("/a".into()),
        E::Bell,
        status("status", "Working"),
        E::ResetTitle,
        E::PromptStart,
        E::TitleChanged("b".into()),
        status("detail", "x"),
        E::CwdChanged("/b".into()),
        status("status", "Done"),
        E::Bell,
        E::ClipboardLoad,
        E::ClipboardLoad,
    ];
    assert_eq!(
        debug(&coalesce_events(events)),
        [
            "Bell",
            "PromptStart",
            r#"TitleChanged("b")"#,
            r#"CwdChanged("/b")"#,
            "ClipboardLoad",
            r#"SessionStatus({"detail": "x", "status": "Done"})"#,
        ]
    );
}

#[test]
fn session_status_is_not_merged_across_a_command_ending() {
    use super::coalesce_events;
    use TerminalEvent as E;

    // The status set before the command ended is cleared by its end; the
    // one set after stands alone.
    let events = vec![
        status("status", "Working"),
        status("detail", "x"),
        E::CommandBlockEnded(summary(1, Some("claude"))),
        status("indicator", "#ffa500"),
    ];
    assert_eq!(
        debug(&coalesce_events(events)),
        [
            r#"SessionStatus({"detail": "x", "status": "Working"})"#,
            r#"CommandBlockEnded(TerminalCommandBlockSummary { id: TerminalBlockId(1), command: Some("claude"), cwd: None, started_at_ms: 0, ended_at_ms: None, exit_code: None, output_start_line: 0, output_end_line: None, has_output: false })"#,
            r##"SessionStatus({"indicator": "#ffa500"})"##,
        ]
    );
}

#[test]
fn a_poll_passes_the_newest_alerts() {
    use super::{coalesce_events, MAX_ALERTS_PER_POLL};
    use TerminalEvent as E;

    let notification = |i: usize| E::Notification {
        title: "t".into(),
        body: i.to_string(),
    };
    let mut events: Vec<E> = (0..20).map(notification).collect();
    events.extend((0..10).map(|_| E::AttentionRequest("yes".into())));
    events.push(E::AttentionRequest("no".into()));
    let kept = coalesce_events(events);
    let bodies: Vec<&str> = kept
        .iter()
        .filter_map(|event| match event {
            E::Notification { body, .. } => Some(body.as_str()),
            _ => None,
        })
        .collect();
    let newest: Vec<String> = (20 - MAX_ALERTS_PER_POLL..20)
        .map(|i| i.to_string())
        .collect();
    assert_eq!(bodies, newest);
    let attention: Vec<&str> = kept
        .iter()
        .filter_map(|event| match event {
            E::AttentionRequest(value) => Some(value.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(attention.len(), MAX_ALERTS_PER_POLL);
    assert_eq!(attention.last(), Some(&"no"));

    // Nothing carries over between polls: a prompt a second all arrive.
    for _ in 0..5 {
        assert_eq!(coalesce_events(vec![notification(0)]).len(), 1);
    }
}

#[test]
fn a_flood_of_anonymous_blocks_passes_only_the_newest_whole() {
    use super::{coalesce_events, MAX_ANONYMOUS_BLOCKS_PER_POLL};
    use TerminalEvent as E;

    let cycle = |events: &mut Vec<E>, id: u64, command: Option<&str>| {
        events.push(E::PromptStart);
        events.push(E::CommandBlockStarted(summary(id, command)));
        events.push(E::CommandStart);
        events.push(E::CommandBlockEnded(summary(id, command)));
        events.push(E::CommandEnd(0));
    };
    // Marks printed by output: blocks with no command text.
    let mut events = Vec::new();
    for id in 0..1000 {
        cycle(&mut events, id, None);
        if id == 500 {
            cycle(&mut events, 5000, Some("make"));
        }
    }
    let kept = coalesce_events(events);
    let block_ids = |kind: fn(&E) -> Option<u64>| kept.iter().filter_map(kind).collect();
    let started: Vec<u64> = block_ids(|e| match e {
        E::CommandBlockStarted(block) => Some(block.id.0),
        _ => None,
    });
    let ended: Vec<u64> = block_ids(|e| match e {
        E::CommandBlockEnded(block) => Some(block.id.0),
        _ => None,
    });
    // The block with a command always gets through; each anonymous one
    // either whole or not at all.
    let anonymous = MAX_ANONYMOUS_BLOCKS_PER_POLL as u64;
    let expected: Vec<u64> = std::iter::once(5000)
        .chain(1000 - anonymous..1000)
        .collect();
    assert_eq!(started, expected);
    assert_eq!(ended, expected);
    // A dropped block's marks go with it, and the prompts between them
    // become one.
    let marks = |kind: fn(&E) -> bool| kept.iter().filter(|e| kind(e)).count();
    assert_eq!(marks(|e| matches!(e, E::CommandStart)), expected.len());
    assert_eq!(marks(|e| matches!(e, E::CommandEnd(_))), expected.len());
    assert_eq!(
        debug(&kept[..3]),
        debug(&[
            E::PromptStart,
            E::CommandBlockStarted(summary(5000, Some("make"))),
            E::CommandStart
        ])
    );
    assert!(matches!(kept.last(), Some(E::CommandEnd(0))));

    // A pasted script's commands all get through, however many.
    let mut events = Vec::new();
    for id in 0..200 {
        cycle(&mut events, id, Some("echo"));
    }
    assert_eq!(coalesce_events(events).len(), 1000);
}

#[test]
fn luminance_comes_out_as_it_did_before_the_table() {
    use super::relative_luminance;
    // The formula as it was computed per cell.
    fn reference(c: RgbColor) -> f32 {
        fn channel(v: u8) -> f32 {
            let v = v as f32 / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * channel(c.r) + 0.7152 * channel(c.g) + 0.0722 * channel(c.b)
    }
    for v in 0..=255u8 {
        for c in [
            RgbColor::new(v, v, v),
            RgbColor::new(v, 255 - v, v / 2),
            RgbColor::new(0, v, 255),
        ] {
            assert_eq!(relative_luminance(c).to_bits(), reference(c).to_bits());
        }
    }
}
