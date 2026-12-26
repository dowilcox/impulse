//! Headless snapshots for the smoke checks and the docs screenshots (the
//! Swift `DebugSnapshot` and `MainWindowController+Debug`), in debug builds
//! only: `impulse-app --impulse-snapshot <dir>` opens the window from
//! `--impulse-snapshot-session` (or the default one), runs the actions one
//! after another, writes every window as `<dir>/window-<n>.png` with
//! `snapshot.log` beside them, and quits, without restoring or saving the
//! session or settings (`--impulse-snapshot-persist` saves them as usual).
//!
//!     impulse-app --impulse-snapshot /tmp/shots [--impulse-snapshot-delay 4]
//!         [--impulse-snapshot-cwd ~/Code/impulse]
//!         [--impulse-snapshot-actions sidebar,palette]
//!         [--impulse-snapshot-actions-file actions.json]
//!         [--impulse-snapshot-session saved-session.json]
//!         [--impulse-snapshot-size 1280x800] [--impulse-snapshot-no-lsp]
//!         [--impulse-snapshot-persist]
//!
//! Actions and `until=` conditions are the Swift app's, as far as the Rust
//! app has the features; one it can't do is reported as a failure in the
//! dump. Window images: on Linux (X11, Xvfb included) ImageMagick's
//! `import -window` reads each window from the X server. On macOS nothing
//! ever shows on screen: every window opens transparent and letting clicks
//! through (`open_window`, `keep_hidden`) and stays so, and since GPUI
//! draws no frame for a window macOS counts as covered, the run draws them
//! itself (`keep_drawing`) and renders each window's last frame to an image
//! with GPUI's `Window::render_to_image` (the `snapshot` feature, which
//! turns on GPUI's test-support: `cargo build -p impulse-app --features
//! snapshot`; without it macOS snapshots write no images and say why in
//! `snapshot.log`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use gpui_kit::component::WindowExt as _;
use gpui_kit::{App, AsyncApp, Context, Entity, Window};
use serde_json::{json, Map, Value};

use crate::workbench::workspace::{Kind, Surface};
use crate::workbench::Workbench;

/// The snapshot's arguments.
pub struct Config {
    pub output: PathBuf,
    pub delay: f64,
    /// Where relative paths in actions start (else the first workspace).
    pub cwd: Option<String>,
    pub actions: Vec<String>,
    pub session: Option<PathBuf>,
    pub size: (f32, f32),
    pub no_lsp: bool,
    pub persists: bool,
}

static CONFIG: OnceLock<Option<Config>> = OnceLock::new();

/// The snapshot run, when the app was started for one.
pub fn config() -> Option<&'static Config> {
    CONFIG.get().and_then(Option::as_ref)
}

pub fn is_active() -> bool {
    config().is_some()
}

/// `IMPULSE_SNAPSHOT_CHECK_KEPT` is set (`check_kept`).
pub(crate) fn checks_kept() -> bool {
    static CHECKS: OnceLock<bool> = OnceLock::new();
    *CHECKS.get_or_init(|| is_active() && std::env::var_os("IMPULSE_SNAPSHOT_CHECK_KEPT").is_some())
}

thread_local! {
    static DRAWING_AFRESH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The frame being drawn is `check_kept`'s own, every view in it drawn
/// again: not one to count.
pub(crate) fn drawing_afresh() -> bool {
    DRAWING_AFRESH.get()
}

fn expand(path: &str) -> String {
    match path.strip_prefix("~/") {
        Some(rest) => crate::workbench::workspace::home()
            .join(rest)
            .to_string_lossy()
            .into_owned(),
        None => path.to_string(),
    }
}

/// Read the `--impulse-snapshot*` arguments, before anything else starts:
/// a run that doesn't persist turns persistence off for the whole app.
pub fn configure() {
    let args: Vec<String> = std::env::args().collect();
    let value = |flag: &str| {
        let index = args.iter().position(|a| a == flag)?;
        args.get(index + 1).cloned()
    };
    let config = value("--impulse-snapshot").map(|dir| {
        let mut actions: Vec<String> = value("--impulse-snapshot-actions")
            .map(|raw| raw.split(',').map(|a| a.trim().to_string()).collect())
            .unwrap_or_default();
        if let Some(list) = value("--impulse-snapshot-actions-file")
            .and_then(|path| std::fs::read(expand(&path)).ok())
            .and_then(|data| serde_json::from_slice::<Vec<String>>(&data).ok())
        {
            actions = list;
        }
        let size = value("--impulse-snapshot-size")
            .and_then(|raw| {
                let (w, h) = raw.split_once('x')?;
                Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?))
            })
            .filter(|(w, h)| *w >= 400. && *h >= 300.)
            .unwrap_or((1440., 900.));
        Config {
            output: PathBuf::from(expand(&dir)),
            delay: value("--impulse-snapshot-delay")
                .and_then(|d| d.parse().ok())
                .unwrap_or(4.),
            cwd: value("--impulse-snapshot-cwd").map(|c| expand(&c)),
            actions,
            session: value("--impulse-snapshot-session").map(|p| PathBuf::from(expand(&p))),
            size,
            no_lsp: args.iter().any(|a| a == "--impulse-snapshot-no-lsp"),
            persists: args.iter().any(|a| a == "--impulse-snapshot-persist"),
        }
    });
    if config.as_ref().is_some_and(|c| !c.persists) {
        std::env::set_var("IMPULSE_NO_PERSISTENCE", "1");
    }
    let _ = CONFIG.set(config);
}

/// The window to open: the session file's, read only.
pub fn session(cx: &App) -> Option<impulse_kit::session::SessionState> {
    let path = config()?.session.as_ref()?;
    let home = crate::workbench::workspace::home()
        .to_string_lossy()
        .into_owned();
    let mut state = impulse_kit::session::SessionState::load(path, &home)?;
    if crate::settings::store::SettingsStore::get(cx).restore_scrollback {
        let dir = impulse_kit::session::scrollback_dir(cfg!(debug_assertions));
        for window in &mut state.windows {
            if let Some(workspaces) = window.workspaces.as_mut() {
                impulse_kit::session::load_scrollback(workspaces, &dir);
            }
        }
    }
    (!state.windows.is_empty()).then_some(state)
}

// MARK: What the dumps report

/// Something to run with the window: a toast's action, a dialog's button.
pub(crate) type Press = Rc<dyn Fn(&mut Window, &mut App)>;

struct ToastRecord {
    kind: String,
    message: String,
    detail: Option<String>,
    action: Option<(String, Press)>,
}

/// A dialog's texts and buttons, as it said when it opened.
struct Sheet {
    texts: Vec<String>,
    buttons: Vec<(String, Press)>,
}

#[derive(Default)]
struct State {
    toasts: Vec<ToastRecord>,
    results: Map<String, Value>,
    failures: Vec<String>,
    sheet: Option<Sheet>,
    task_sheet: Option<gpui_kit::WeakEntity<crate::tasks::sheet::TaskSheet>>,
    agent_sheet: Option<gpui_kit::WeakEntity<crate::agents::integration::AgentIntegration>>,
    /// The action running now (for the log).
    current: String,
    /// Pause between actions (seconds); defaults to 0.6 when unset.
    action_gap: Option<f64>,
    #[cfg(all(target_os = "macos", feature = "snapshot"))]
    recorder: Option<Recorder>,
}

#[cfg(all(target_os = "macos", feature = "snapshot"))]
struct Recorder {
    fps: u32,
    tx: Option<std::sync::mpsc::SyncSender<(Instant, image::RgbaImage)>>,
    thread: Option<std::thread::JoinHandle<Result<(), String>>>,
}

#[cfg(all(target_os = "macos", feature = "snapshot"))]
impl Recorder {
    fn start(output_dir: PathBuf, fps: u32) -> Self {
        let fps = fps.clamp(5, 60);
        let (tx, rx) = std::sync::mpsc::sync_channel::<(Instant, image::RgbaImage)>(64);
        let thread = std::thread::spawn(move || -> Result<(), String> {
            use std::io::Write as _;
            use std::process::{Command, Stdio};

            let Some((first_at, first)) = rx.recv().ok() else {
                return Ok(());
            };
            let (w, h) = (first.width(), first.height());
            let ffmpeg = std::env::var("IMPULSE_FFMPEG").unwrap_or_else(|_| "ffmpeg".into());
            let out_mp4 = output_dir.join("reel-raw.mp4");
            let mut child = Command::new(&ffmpeg)
                .args([
                    "-y",
                    "-loglevel",
                    "error",
                    "-f",
                    "rawvideo",
                    "-pix_fmt",
                    "rgba",
                    "-video_size",
                    &format!("{w}x{h}"),
                    "-framerate",
                    &fps.to_string(),
                    "-i",
                    "-",
                    "-c:v",
                    "libx264",
                    "-preset",
                    "fast",
                    "-crf",
                    "14",
                    "-pix_fmt",
                    "yuv420p",
                ])
                .arg(&out_mp4)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| format!("record: failed to start {ffmpeg}: {e}"))?;
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| "record: ffmpeg stdin unavailable".to_string())?;

            let mut written: u64 = 0;
            let write_frame = |stdin: &mut std::process::ChildStdin,
                               written: &mut u64,
                               img: &image::RgbaImage|
             -> Result<(), String> {
                stdin
                    .write_all(img.as_raw())
                    .map_err(|e| format!("record: write frame: {e}"))?;
                *written += 1;
                Ok(())
            };

            write_frame(&mut stdin, &mut written, &first)?;
            let mut last = first;
            while let Ok((at, img)) = rx.recv() {
                if img.width() != w || img.height() != h {
                    continue;
                }
                let elapsed = at.saturating_duration_since(first_at).as_secs_f64();
                let target = (elapsed * fps as f64).round() as u64;
                // Pad with the previous frame if a heavy paint took longer than 1/fps.
                while written < target {
                    write_frame(&mut stdin, &mut written, &last)?;
                }
                if written == target {
                    write_frame(&mut stdin, &mut written, &img)?;
                }
                last = img;
            }
            drop(stdin);
            let output = child
                .wait_with_output()
                .map_err(|e| format!("record: ffmpeg wait: {e}"))?;
            if !output.status.success() {
                return Err(format!(
                    "record: ffmpeg failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ));
            }
            let meta = json!({ "width": w, "height": h, "fps": fps, "frames": written });
            let _ = std::fs::write(output_dir.join("reel-meta.json"), meta.to_string());
            Ok(())
        });
        Self {
            fps,
            tx: Some(tx),
            thread: Some(thread),
        }
    }

    fn push(&self, image: image::RgbaImage) {
        if let Some(tx) = &self.tx {
            let _ = tx.try_send((Instant::now(), image));
        }
    }

    fn stop(mut self) -> Result<(), String> {
        self.tx.take();
        match self.thread.take() {
            Some(handle) => handle
                .join()
                .unwrap_or_else(|_| Err("record: encoder thread panicked".into())),
            None => Ok(()),
        }
    }
}

#[cfg(all(target_os = "macos", feature = "snapshot"))]
fn stop_recording() {
    if let Some(rec) = with_state(|s| s.recorder.take()) {
        if let Err(err) = rec.stop() {
            fail(err);
        }
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
    /// Where each window's open dialog, palette or popover painted in its
    /// last frame (`overlay_probe`, cleared by `frame_start`).
    static OVERLAY: RefCell<HashMap<gpui_kit::WindowId, gpui_kit::Bounds<gpui_kit::Pixels>>> =
        RefCell::new(HashMap::new());
}

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

/// A toast (or a status bar notice) was shown.
pub(crate) fn note_toast(
    kind: &str,
    message: &str,
    detail: Option<&str>,
    action: Option<(&str, Press)>,
) {
    if !is_active() {
        return;
    }
    with_state(|s| {
        s.toasts.push(ToastRecord {
            kind: kind.into(),
            message: message.into(),
            detail: detail.map(Into::into),
            action: action.map(|(label, press)| (label.to_string(), press)),
        })
    });
}

/// A dialog opened, with these texts and buttons.
pub(crate) fn note_sheet(texts: Vec<String>, buttons: Vec<(&str, Press)>) {
    if !is_active() {
        return;
    }
    let buttons = buttons
        .into_iter()
        .map(|(label, press)| (label.to_string(), press))
        .collect();
    with_state(|s| s.sheet = Some(Sheet { texts, buttons }));
}

pub(crate) fn note_task_sheet(sheet: &Entity<crate::tasks::sheet::TaskSheet>) {
    if is_active() {
        with_state(|s| s.task_sheet = Some(sheet.downgrade()));
    }
}

pub(crate) fn note_agent_sheet(sheet: &Entity<crate::agents::integration::AgentIntegration>) {
    if is_active() {
        with_state(|s| s.agent_sheet = Some(sheet.downgrade()));
    }
}

/// Something to report under `label` in the dumps' results.
pub(crate) fn note_result(label: &str, value: String) {
    if is_active() {
        report(label, Value::String(value));
    }
}

/// `frames=<label>:<kind>[:<count>]`: draws `count` frames (20 by default) in
/// the first window, each after one `kind` of change, and reports how long
/// they took on the main thread in ms (`{label: {median, max, count}}`,
/// also printed), layout and paint but not presenting them. Kinds:
///
///     chrome          the window's own views, the panes unchanged
///     spinner         the working rings turned a step
///     pane            the focused terminal or editor alone, as its output
///                     or caret draws it
///     scroll          a 40 pt wheel step over the middle of the window
///     drag            a text selection dragged on from the middle
///     hover           the pointer moved over the middle
///     caret           the caret of the pane in front redrawn, as a blink
///                     does: the editor's, or the terminal's input bar's
///     terminal        the terminal in front redrawn, its output unchanged
///     typing          a letter typed in its input bar
///     edit            a letter typed in the editor in front, with what
///                     follows from it (`time_edits`)
///     wrap            its word wrap turned on, then off, and so on
///     run <command>   the command run, then one frame (the count is 1)
///
/// Judge them in an optimized build (`--profile dev-app`).
///
/// Each change and each frame is an update of its own, as in the app: what
/// a change notifies is told before the frame it asked for.
fn time_frames(spec: &str, cx: &mut gpui_kit::AsyncApp) {
    use gpui_kit::{
        point, px, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
        PlatformInput, Point, ScrollDelta, ScrollWheelEvent,
    };
    let mut parts = spec.splitn(3, ':');
    let label = parts.next().unwrap_or_default().to_string();
    let kind = parts.next().unwrap_or_default();
    let command = kind.strip_prefix("run ");
    let count = match command {
        Some(_) => 1,
        None => parts
            .next()
            .and_then(|n| n.parse::<usize>().ok())
            .unwrap_or(20)
            .max(1),
    };
    let window = cx.update(|cx| {
        crate::workbench::session::workbenches(cx)
            .into_iter()
            .next()
    });
    let Some((workbench, handle)) = window else {
        return fail(format!("frames={spec}: no window"));
    };
    let draw = |cx: &mut gpui_kit::AsyncApp| {
        let _ = handle.update(cx, |_, window, cx| window.draw(cx).clear(cx));
    };
    let send = |event: PlatformInput, cx: &mut gpui_kit::AsyncApp| {
        let _ = handle.update(cx, |_, window, cx| window.dispatch_event(event, cx));
    };
    let Ok(size) = handle.update(cx, |_, window, _| window.viewport_size()) else {
        return;
    };
    let middle = point(size.width * 0.6, size.height * 0.5);
    let moved = |position: Point<Pixels>, pressed_button| {
        PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button,
            modifiers: Modifiers::default(),
        })
    };
    // Settled first, so only what each step changes is timed. The chrome is
    // drawn afresh: kept as it was, it would have the first of the `chrome`
    // frames take what drawing it costs after a pause, two or three times
    // the others.
    for _ in 0..2 {
        workbench.update(cx, |_, cx| cx.notify());
        draw(cx);
    }
    if kind == "drag" {
        send(moved(middle, None), cx);
        send(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: middle,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
            cx,
        );
    }
    let mut times: Vec<f64> = Vec::with_capacity(count);
    for step in 0..count {
        let along = middle + point(px(step as f32 * 3.), px(step as f32 * 5.));
        let started = Instant::now();
        match (command, kind) {
            (Some(id), _) => {
                cx.update(|cx| {
                    with_workbench(cx, |workbench, window, cx| {
                        workbench.run_command(id, window, cx)
                    })
                });
            }
            (_, "chrome") => workbench.update(cx, |_, cx| cx.notify()),
            (_, "spinner") => workbench.update(cx, |w, cx| w.turn_rings(cx)),
            // On the editor itself: a changed setting reaches it only after
            // all the frames are timed.
            (_, "wrap") => {
                let wrapped = cx.update(|cx| {
                    with_workbench(cx, |workbench, window, cx| {
                        let editor = workbench.active_editor()?.read(cx).state.clone();
                        editor.update(cx, |state, cx| {
                            state.set_soft_wrap(step % 2 == 0, window, cx)
                        });
                        Some(())
                    })
                });
                if wrapped.flatten().is_none() {
                    return fail(format!("frames={spec}: no editor in front"));
                }
            }
            (_, "scroll") => send(
                PlatformInput::ScrollWheel(ScrollWheelEvent {
                    position: middle,
                    delta: ScrollDelta::Pixels(point(px(0.), px(-40.))),
                    ..Default::default()
                }),
                cx,
            ),
            (_, "drag") => send(moved(along, Some(MouseButton::Left)), cx),
            (_, "hover") => send(moved(along, None), cx),
            (_, "caret") => {
                let drawn = cx.update(|cx| {
                    if let Some(editor) = workbench.read(cx).active_editor().cloned() {
                        let state = editor.read(cx).state.clone();
                        state.update(cx, |_, cx| cx.notify());
                    } else {
                        let terminal = workbench.read(cx).active_terminal().cloned()?;
                        let bar = terminal.read(cx).editor.clone();
                        bar.update(cx, |_, cx| cx.notify());
                    }
                    Some(())
                });
                if drawn.is_none() {
                    return fail(format!("frames={spec}: no editor or terminal in front"));
                }
            }
            (_, "terminal" | "typing") => {
                let terminal = cx.update(|cx| {
                    let terminal = workbench.read(cx).active_terminal().cloned()?;
                    Some((terminal.read(cx).editor.clone(), terminal))
                });
                let Some((bar, terminal)) = terminal else {
                    return fail(format!("frames={spec}: no terminal in front"));
                };
                match kind {
                    "terminal" => terminal.update(cx, |_, cx| cx.notify()),
                    _ => bar.update(cx, |bar, cx| bar.insert_text("x", cx)),
                }
            }
            _ => return fail(format!("frames={spec}: unknown kind")),
        }
        draw(cx);
        times.push(started.elapsed().as_secs_f64() * 1000.);
    }
    if kind == "drag" {
        send(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: middle,
                modifiers: Modifiers::default(),
                click_count: 1,
            }),
            cx,
        );
    }
    report_times(&label, times);
}

/// `frames=<label>:edit`: each key in an update of its own, so what the app
/// does about a change (effects run when the update ends) is timed too.
fn time_edits(label: &str, count: usize, cx: &mut AsyncApp) {
    let mut times = Vec::with_capacity(count.max(1));
    for _ in 0..count.max(1) {
        let started = Instant::now();
        let typed = cx.update(|cx| {
            with_workbench(cx, |workbench, window, cx| {
                let editor = workbench.active_editor()?.read(cx).state.clone();
                editor.update(cx, |state, cx| state.replace("x", window, cx));
                Some(())
            })
        });
        if typed.flatten().is_none() {
            return cx.update(|_| fail(format!("frames={label}:edit: no editor in front")));
        }
        cx.update(|cx| {
            with_workbench(cx, |_, window, _| window.window_handle())
                .map(|window| window.update(cx, |_, window, cx| window.draw(cx).clear(cx)))
        });
        times.push(started.elapsed().as_secs_f64() * 1000.);
    }
    report_times(label, times);
}

fn report_times(label: &str, mut times: Vec<f64>) {
    let count = times.len();
    times.sort_by(f64::total_cmp);
    let (median, max) = (times[times.len() / 2], times[times.len() - 1]);
    println!("frames {label}: median {median:.2} ms, max {max:.2} ms ({count})");
    report(label, json!({"median": median, "max": max, "count": count}));
}

fn fail(message: String) {
    with_state(|s| {
        log::warn!("snapshot, during “{}”: {message}", s.current);
        s.failures.push(message)
    });
}

fn report(label: &str, value: Value) {
    with_state(|s| s.results.insert(label.to_string(), value));
}

// MARK: The run

/// Scroll by `points` over the middle of the first window.
fn wheel(points: f32, cx: &mut App) {
    use gpui_kit::{point, px, PlatformInput, ScrollDelta, ScrollWheelEvent};
    let Some((_, handle)) = crate::workbench::session::workbenches(cx)
        .into_iter()
        .next()
    else {
        return;
    };
    let _ = handle.update(cx, |_, window, cx| {
        let size = window.viewport_size();
        let event = ScrollWheelEvent {
            position: point(size.width * 0.6, size.height * 0.5),
            delta: ScrollDelta::Pixels(point(px(0.), px(points))),
            ..Default::default()
        };
        window.dispatch_event(PlatformInput::ScrollWheel(event), cx);
    });
}

/// The first window's workbench, with its window.
fn with_workbench<R>(
    cx: &mut App,
    f: impl FnOnce(&mut Workbench, &mut Window, &mut Context<Workbench>) -> R,
) -> Option<R> {
    let (workbench, handle) = crate::workbench::session::workbenches(cx)
        .into_iter()
        .next()?;
    handle
        .update(cx, |_, window, cx| {
            workbench.update(cx, |workbench, cx| f(workbench, window, cx))
        })
        .ok()
}

/// Called once the windows are open: size them, run the actions, capture,
/// quit. Each action starts 0.6 s after the one before it finished, so its
/// animations settle; the capture follows the last one by delay/2.
pub fn run(cx: &mut App) {
    let Some(config) = config() else {
        return;
    };
    let _ = std::fs::create_dir_all(&config.output);
    with_workbench(cx, |_, window, cx| {
        // GPUI under Xvfb paints its first frame once the window changes.
        window.resize(gpui_kit::size(
            gpui_kit::px(config.size.0),
            gpui_kit::px(config.size.1),
        ));
        cx.notify();
    });
    keep_hidden(cx);
    if checks_kept() {
        // One that fades out looks different a moment later.
        gpui_kit::component::Theme::set_scrollbar_mode(
            gpui_kit::component::scroll::ScrollbarMode::Always,
            cx,
        );
    }
    #[cfg(target_os = "macos")]
    keep_drawing(cx);
    cx.spawn(async move |cx| {
        sleep(cx, config.delay / 2.).await;
        for action in &config.actions {
            with_state(|s| s.current = action.chars().take(60).collect());
            perform(action, cx).await;
            let gap = with_state(|s| s.action_gap).unwrap_or(0.6);
            if gap > 0. {
                sleep(cx, gap).await;
            }
            #[cfg(all(target_os = "macos", feature = "snapshot"))]
            if checks_kept() {
                hold_still(cx).await;
                cx.update(check_kept);
            }
        }
        sleep(cx, config.delay / 2.).await;
        cx.update(capture);
        cx.update(|cx| cx.quit());
    })
    .detach();
}

async fn sleep(cx: &mut AsyncApp, seconds: f64) {
    cx.background_executor()
        .timer(Duration::from_secs_f64(seconds.max(0.)))
        .await;
}

/// Actions that take time; the rest are `perform_now`.
///
///     sleep=<seconds>
///     until=[<seconds>:]<condition>   wait until it holds (30 s by default)
///     frames=<label>:<kind>[:<count>] frames timed (`time_frames`)
///     wheel=<points>                  a trackpad's scroll over the middle of
///                                     the window, up when positive
///     typing=<label>:<seconds>        a letter typed every 30 ms, as a key
///                                     held down, then what the preview
///                                     shows before any pause
///     task=<title>                    New Task with that title, created
///     agent-sheet-apply               Agent Integration's Install/Remove
async fn perform(action: &str, cx: &mut AsyncApp) {
    if let Some(seconds) = action.strip_prefix("sleep=") {
        return sleep(cx, seconds.parse().unwrap_or(0.)).await;
    }
    if let Some(seconds) = action.strip_prefix("action-gap=") {
        with_state(|s| s.action_gap = Some(seconds.parse().unwrap_or(0.6)));
        return;
    }
    if let Some(spec) = action.strip_prefix("record=") {
        #[cfg(all(target_os = "macos", feature = "snapshot"))]
        {
            if spec == "stop" {
                stop_recording();
            } else if let Some(dir) = config().map(|c| c.output.clone()) {
                let fps = spec
                    .strip_prefix("start:")
                    .and_then(|n| n.parse::<u32>().ok())
                    .or_else(|| spec.parse::<u32>().ok())
                    .unwrap_or(30);
                stop_recording();
                let _ = std::fs::create_dir_all(&dir);
                with_state(|s| s.recorder = Some(Recorder::start(dir, fps)));
            }
        }
        #[cfg(not(all(target_os = "macos", feature = "snapshot")))]
        let _ = spec;
        return;
    }
    if let Some(text) = action.strip_prefix("type-draft=") {
        let mut so_far = String::new();
        for ch in text.chars() {
            so_far.push(ch);
            let current = so_far.clone();
            cx.update(|cx| {
                with_workbench(cx, |workbench, _, cx| {
                    if let Some(terminal) = workbench.active_terminal().cloned() {
                        terminal.update(cx, |t, cx| {
                            t.editor.update(cx, |e, cx| e.set_text(&current, cx));
                            t.bar_text_changed(cx);
                        });
                    }
                });
            });
            sleep(cx, 0.048).await;
        }
        return;
    }
    if let Some(text) = action.strip_prefix("type-palette=") {
        let mut so_far = String::new();
        for ch in text.chars() {
            so_far.push(ch);
            let current = so_far.clone();
            cx.update(|cx| {
                with_workbench(cx, |workbench, window, cx| {
                    workbench.show_palette(&current, window, cx);
                });
            });
            sleep(cx, 0.055).await;
        }
        return;
    }
    if let Some(points) = action.strip_prefix("wheel=") {
        let points = points.parse::<f32>().unwrap_or(0.);
        return cx.update(|cx| wheel(points, cx));
    }
    if let Some(spec) = action.strip_prefix("until=") {
        let (timeout, condition) = match spec.split_once(':') {
            Some((t, rest)) if t.parse::<f64>().is_ok() => (t.parse().unwrap_or(30.), rest),
            _ => (30., spec),
        };
        let deadline = Instant::now() + Duration::from_secs_f64(timeout);
        loop {
            let holds = cx.update(|cx| holds(condition, cx));
            if holds {
                return;
            }
            if Instant::now() > deadline {
                return fail(format!("until {condition}: timed out"));
            }
            sleep(cx, 0.25).await;
        }
    }
    if let Some(spec) = action.strip_prefix("frames=") {
        let mut parts = spec.split(':');
        if let (Some(label), Some("edit")) = (parts.next(), parts.next()) {
            let count = parts.next().and_then(|n| n.parse().ok()).unwrap_or(20);
            return time_edits(label, count, cx);
        }
        time_frames(spec, cx);
        return;
    }
    if let Some(spec) = action.strip_prefix("typing=") {
        let (label, seconds) = spec.split_once(':').unwrap_or((spec, "1"));
        let until = Instant::now() + Duration::from_secs_f64(seconds.parse().unwrap_or(1.));
        while Instant::now() < until {
            cx.update(|cx| {
                with_workbench(cx, |workbench, window, cx| {
                    if let Some(editor) = workbench.active_editor().cloned() {
                        editor.update(cx, |e, cx| e.debug_edit("type a", window, cx));
                    }
                });
            });
            sleep(cx, 0.03).await;
        }
        let report = format!("preview-do={label}:");
        return cx.update(|cx| perform_now(&report, cx));
    }
    // `lsp=label:kind:line:character[:new name]` asks the selected editor's
    // server (EditorTab::debug_lsp) and reports the answer; `lsp-wait=` asks
    // until there's one (the server is still loading the project).
    for (prefix, wait) in [("lsp=", false), ("lsp-wait=", true)] {
        let Some(spec) = action.strip_prefix(prefix) else {
            continue;
        };
        let parts: Vec<&str> = spec.splitn(5, ':').collect();
        let (label, kind) = (
            parts.first().copied().unwrap_or(""),
            parts.get(1).copied().unwrap_or(""),
        );
        let number = |i: usize| {
            parts
                .get(i)
                .and_then(|n| n.parse::<u32>().ok())
                .unwrap_or(0)
        };
        let (line, character, new_name) =
            (number(2), number(3), parts.get(4).map(|n| n.to_string()));
        let deadline = Instant::now() + Duration::from_secs(if wait { 120 } else { 20 });
        loop {
            let task = cx.update(|cx| {
                with_workbench(cx, |workbench, window, cx| {
                    let editor = workbench.active_editor().cloned()?;
                    editor.update(cx, |e, cx| {
                        e.debug_lsp(kind, line, character, new_name.clone(), window, cx)
                    })
                })
                .flatten()
            });
            let answer = match task {
                Some(task) => task.await,
                None => Value::Null,
            };
            if !wait || !answer.is_null() || Instant::now() > deadline {
                if wait && answer.is_null() {
                    fail(format!("lsp-wait={label}: no answer"));
                }
                report(label, answer);
                return;
            }
            sleep(cx, 1.0).await;
        }
    }
    if let Some(title) = action.strip_prefix("task=") {
        let title = title.to_string();
        cx.update(|cx| present_task_sheet(&title, None, None, cx));
        // Created once the sheet has looked up the branches and copies.
        let path = cx.update(|cx| {
            let sheet = with_state(|s| s.task_sheet.clone()).and_then(|s| s.upgrade())?;
            Some(PathBuf::from(sheet.read(cx).path(cx)))
        });
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut created = false;
        while !created && Instant::now() < deadline {
            created = cx.update(task_sheet_create);
            if !created {
                sleep(cx, 0.25).await;
            }
        }
        if !created {
            return fail(format!(
                "task={title}: the New Task sheet couldn't create it"
            ));
        }
        // What the Swift app's `task=` starts the task with, once its
        // terminal is at a prompt.
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline {
            let started = cx.update(|cx| {
                with_workbench(cx, |workbench, _, cx| {
                    let terminal = workbench
                        .workspaces
                        .iter()
                        .find(|w| Some(&w.root) == path.as_ref())
                        .and_then(|w| w.active_tab())
                        .and_then(|t| t.focused_surface().terminal().cloned())
                        .filter(|t| t.read(cx).tracks_prompts && !t.read(cx).command_running);
                    terminal.map(|t| t.update(cx, |t, _| t.run_command("echo task ready")))
                })
                .flatten()
                .is_some()
            });
            if started {
                return;
            }
            sleep(cx, 0.25).await;
        }
        return fail(format!(
            "task={title}: the task's terminal never reached a prompt"
        ));
    }
    if let Some(spec) = action.strip_prefix("task-sheet=") {
        let mut parts = spec.split('|');
        let title = parts.next().unwrap_or_default().to_string();
        let command = parts.next().map(str::to_string);
        let base = parts.next().map(str::to_string);
        return cx.update(|cx| present_task_sheet(&title, command.as_deref(), base.as_deref(), cx));
    }
    if action == "task-sheet-create" {
        if !cx.update(task_sheet_create) {
            fail("task-sheet-create: no New Task sheet that can create is up".into());
        }
        return;
    }
    if action == "agent-sheet-apply" {
        let Some(sheet) = with_state(|s| s.agent_sheet.clone()).and_then(|s| s.upgrade()) else {
            return fail("agent-sheet-apply: no Agent Integration sheet is up".into());
        };
        with_state(|s| s.results.remove("agent-sheet"));
        cx.update(|cx| {
            with_window(cx, |window, cx| {
                sheet.update(cx, |sheet, cx| sheet.debug_apply(window, cx))
            })
        });
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline {
            if with_state(|s| s.results.contains_key("agent-sheet")) {
                return;
            }
            sleep(cx, 0.25).await;
        }
        return fail("agent-sheet-apply: no outcome".into());
    }
    cx.update(|cx| perform_now(action, cx));
}

/// A path from an action: absolute, under ~ (the demo home), or relative to
/// the starting folder.
fn debug_path(path: &str, workbench: &Workbench) -> PathBuf {
    let expanded = expand(path);
    if expanded.starts_with('/') {
        return PathBuf::from(expanded);
    }
    config()
        .and_then(|c| c.cwd.clone())
        .map(PathBuf::from)
        .unwrap_or_else(|| first_root(workbench))
        .join(expanded)
}

/// The first folder workspace's root (the Swift app's file tree root).
fn first_root(workbench: &Workbench) -> PathBuf {
    workbench
        .workspaces
        .iter()
        .find(|w| w.kind == Kind::Folder)
        .map(|w| w.root.clone())
        .unwrap_or_else(|| workbench.workspace().root.clone())
}

/// Every tab of every workspace, in order: (workspace, tab).
fn all_tabs(workbench: &Workbench) -> Vec<(usize, usize)> {
    workbench
        .workspaces
        .iter()
        .enumerate()
        .flat_map(|(w, ws)| (0..ws.tabs.len()).map(move |t| (w, t)))
        .collect()
}

fn select_tab(
    workbench: &mut Workbench,
    (w, t): (usize, usize),
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    workbench.activate_workspace(w, window, cx);
    workbench.activate_tab(t, window, cx);
}

/// The commands the Swift app's named actions run.
fn command_for(action: &str) -> Option<&'static str> {
    Some(match action {
        "review" => "review_changes",
        "changes" => "show_changes",
        "search" => "project_search",
        "history" => "git_history",
        "review-agent" => "review_agent_turn",
        "manage-branches" => "manage_branches",
        "keybindings" => "open_keybindings",
        "settings" => "open_settings",
        "quick-terminal" => "quick_terminal",
        "preview-beside" => "preview_beside",
        "diff-view" => "diff_view",
        "close-pane" => "close_tab",
        "reopen" => "reopen_tab",
        "newtab" | "new-terminal" => "new_tab",
        "close-workspace" => "close_workspace",
        "scratch-workspace" => "scratch_workspace",
        "finish-task" => "finish_task",
        "trust-prompt" => "trust_folder",
        "problems" => "show_problems",
        _ => return None,
    })
}

fn perform_now(action: &str, cx: &mut App) {
    let (name, argument) = match action.split_once('=') {
        Some((name, argument)) => (name, Some(argument)),
        None => (action, None),
    };
    let unknown = || fail(format!("unknown action “{action}”"));
    // A click goes to the window, outside the workbench's update (its
    // handlers update the workbench themselves).
    if let ("click", Some(at)) = (name, argument) {
        let point = match at {
            // The titlebar's buttons, wherever they are in the window.
            "agents-button" | "activity-button" => with_workbench(cx, |w, _, _| {
                w.debug_titlebar_button(at == "activity-button")
            }),
            _ => at
                .split_once(':')
                .and_then(|(x, y)| Some((x.parse::<f32>().ok()?, y.parse::<f32>().ok()?))),
        };
        let Some((x, y)) = point else {
            return unknown();
        };
        if let Some((_, handle)) = crate::workbench::session::workbenches(cx)
            .into_iter()
            .next()
        {
            let _ = handle.update(cx, |_, window, cx| click(window, x, y, cx));
        }
        return;
    }
    // `preview-do=label:script`, commands to the selected editor's preview
    // (`markdown_view::debug_preview`), one a line; what it then shows is
    // reported. They're mouse events too.
    if let ("preview-do", Some(spec)) = (name, argument) {
        let (label, script) = spec.split_once(':').unwrap_or((spec, ""));
        let preview = with_workbench(cx, |workbench, _, cx| {
            let editor = workbench.active_editor()?.read(cx);
            Some(editor.shown_preview()?.0)
        });
        let Some(preview) = preview.flatten() else {
            return fail(format!("preview-do={label}: no preview is open"));
        };
        if let Some((_, handle)) = crate::workbench::session::workbenches(cx)
            .into_iter()
            .next()
        {
            let _ = handle.update(cx, |_, window, cx| {
                for command in script.lines().map(str::trim).filter(|l| !l.is_empty()) {
                    if let Err(error) =
                        crate::editor::markdown_view::debug_preview(&preview, command, window, cx)
                    {
                        fail(error);
                    }
                }
                let shown = crate::editor::markdown_view::debug_shown(&preview, window, cx);
                report(label, shown);
            });
        }
        return;
    }
    let done = with_workbench(cx, |workbench, window, cx| {
        if let Some(command) = command_for(action) {
            workbench.run_command(command, window, cx);
            return None;
        }
        // Review's own actions, on every Review open.
        if let Some(review_action) = action.strip_prefix("review-") {
            let reviews: Vec<_> = workbench
                .workspaces
                .iter()
                .flat_map(|w| &w.tabs)
                .flat_map(|t| t.surfaces())
                .filter_map(|(_, s)| match s {
                    Surface::Review(r) => Some(r.clone()),
                    _ => None,
                })
                .collect();
            if reviews.is_empty() {
                fail(format!("{action}: no Review is open"));
            }
            for review in reviews {
                if let Err(error) =
                    review.update(cx, |r, cx| r.debug_action(review_action, window, cx))
                {
                    fail(error);
                }
            }
            return None;
        }
        match (name, argument) {
            ("wait", None) => {}
            ("sidebar" | "no-sidebar", None) => {
                workbench.sidebar_shown = name == "sidebar";
                cx.notify();
            }
            ("resize", Some(size)) => match size
                .split_once('x')
                .map(|(width, height)| (width.parse::<f32>(), height.parse::<f32>()))
            {
                Some((Ok(width), Ok(height))) => {
                    window.resize(gpui_kit::size(gpui_kit::px(width), gpui_kit::px(height)));
                }
                _ => fail(format!("resize: “{size}” isn't a size")),
            },
            ("palette", None) => workbench.show_palette(">", window, cx),
            ("quickopen", None) => workbench.show_palette("", window, cx),
            ("quickopen-query", None) => workbench.show_palette("wbv", window, cx),
            ("branches", None) => workbench.show_palette("b:", window, cx),
            ("palette", Some(prefix)) => workbench.show_palette(prefix, window, cx),
            ("command", Some(id)) => workbench.run_command(id, window, cx),
            ("pane", Some(id)) => workbench.run_command(id, window, cx),
            ("open", Some(path)) => {
                let path = debug_path(path, workbench);
                workbench.open_file(&path, window, cx)
            }
            ("workspace", Some(folder)) => {
                let folder = debug_path(folder, workbench);
                workbench.open_workspace(&folder, window, cx)
            }
            ("select-workspace", Some(wanted)) => {
                match workbench.workspaces.iter().position(|w| w.name() == wanted) {
                    Some(index) => workbench.activate_workspace(index, window, cx),
                    None => fail(format!("select-workspace: no workspace “{wanted}”")),
                }
            }
            ("toggle-repository", Some(wanted)) => {
                let key = workbench
                    .workspaces
                    .iter()
                    .find(|w| w.task.repository_name().as_deref() == Some(wanted))
                    .map(crate::tasks::group_key);
                match key {
                    Some(key) => workbench.toggle_repository(&key, cx),
                    None => fail(format!("toggle-repository: no repository “{wanted}”")),
                }
            }
            ("select-tab", Some(index)) => {
                let tabs = all_tabs(workbench);
                if let Some(at) = index.parse::<usize>().ok().and_then(|i| tabs.get(i)) {
                    select_tab(workbench, *at, window, cx);
                }
            }
            ("select-terminal", None) => {
                let found = all_tabs(workbench).into_iter().rev().find(|(w, t)| {
                    workbench.workspaces[*w].tabs[*t]
                        .surfaces()
                        .iter()
                        .any(|(_, s)| s.terminal().is_some())
                });
                if let Some(at) = found {
                    select_tab(workbench, at, window, cx);
                }
            }
            ("select-editor", Some(suffix)) => {
                let found = all_tabs(workbench).into_iter().find(|(w, t)| {
                    workbench.workspaces[*w].tabs[*t]
                        .surfaces()
                        .iter()
                        .any(|(_, s)| {
                            s.editor().is_some_and(|e| {
                                e.read(cx).path.to_string_lossy().ends_with(suffix)
                            })
                        })
                });
                if let Some(at) = found {
                    select_tab(workbench, at, window, cx);
                }
            }
            ("tree-expand", Some(relative)) => {
                // A folder in the file tree, by root-relative path.
                // Remembered, as a click would (Swift: expandDirectory).
                let path = workbench.workspace().root.join(relative);
                workbench.change_open_folders(
                    |open| {
                        open.insert(path);
                    },
                    cx,
                );
            }
            ("settings", Some(query)) => workbench.open_settings(Some(query), window, cx),
            ("preview", Some(path)) => {
                // What a single click in the file tree does.
                let path = workbench.workspace().root.join(path);
                workbench.open_file_as(&path, true, window, cx)
            }
            ("workspace-edit", Some(other)) => {
                // An edit to the open file plus one on disk, as a rename makes.
                let Some(editor) = workbench.active_editor().cloned() else {
                    fail(format!("{action}: no editor is selected"));
                    return None;
                };
                let own = editor.read(cx).path.clone();
                let root = workbench.workspace().root.clone();
                let other = root.join(other);
                let edit = |path: &std::path::Path, text: &str| {
                    Some(impulse_lsp::workspace_edit::Operation::Edit {
                        uri: impulse_lsp::path_uri(path)?,
                        edits: vec![lsp_types::TextEdit {
                            range: lsp_types::Range::default(),
                            new_text: text.to_string(),
                        }],
                    })
                };
                let operations = [edit(&own, "// edited\n"), edit(&other, "edited ")]
                    .into_iter()
                    .flatten()
                    .collect();
                workbench.apply_workspace_edit(
                    crate::editor::workspace_edits::PendingEdit {
                        edit: impulse_lsp::workspace_edit::WorkspaceEdit {
                            operations,
                            versions: Default::default(),
                        },
                        utf32: false,
                        origin: own,
                        server_root: root,
                        title: "Rename".into(),
                    },
                    window,
                    cx,
                );
            }
            ("search", Some(text)) => {
                workbench.run_command("project_search", window, cx);
                let search = workbench.search.clone();
                search.update(cx, |s, cx| s.search_for(text, window, cx));
            }
            ("search-opts", Some(spec)) => {
                // search-opts=case,word,regex,filters|include|exclude
                let mut parts = spec.split('|');
                let flags = parts.next().unwrap_or("");
                let include = parts.next().unwrap_or("");
                let exclude = parts.next().unwrap_or("");
                let search = workbench.search.clone();
                search.update(cx, |s, cx| {
                    s.configure_search(
                        flags.contains("case"),
                        flags.contains("word"),
                        flags.contains("regex"),
                        flags.contains("filters"),
                        include,
                        exclude,
                        window,
                        cx,
                    )
                });
            }
            ("gallery", options) => {
                // gallery, gallery=dark, gallery=light+contrast …
                let options = options.unwrap_or("");
                let light = if options.contains("light") {
                    Some(true)
                } else if options.contains("dark") {
                    Some(false)
                } else {
                    None
                };
                crate::ui::component_gallery::show(light, options.contains("contrast"), cx);
            }
            ("history-all", None) => {
                // Every History open shows all branches.
                let histories: Vec<_> = workbench
                    .workspaces
                    .iter()
                    .flat_map(|w| w.all_surfaces())
                    .filter_map(|s| match s {
                        Surface::History(h) => Some(h.clone()),
                        _ => None,
                    })
                    .collect();
                for history in histories {
                    history.update(cx, |h, cx| h.set_scope(impulse_git::log::LogScope::All, cx));
                }
            }
            ("history-filter", Some(text)) => {
                workbench.run_command("git_history", window, cx);
                if let Some(Surface::History(history)) = workbench.focused_surface().cloned() {
                    history.update(cx, |h, cx| h.set_filter(text, window, cx));
                }
            }
            ("history", Some(sha)) => {
                workbench.run_command("git_history", window, cx);
                if let Some(Surface::History(history)) = workbench.focused_surface().cloned() {
                    history.update(cx, |h, cx| h.reveal(sha.to_string(), cx));
                }
            }
            // Down (or, negative, Up) so many times, as a key held does.
            ("history-move", Some(rows)) => {
                let rows: i64 = rows.parse().unwrap_or(0);
                if let Some(Surface::History(history)) = workbench.focused_surface().cloned() {
                    history.update(cx, |h, cx| {
                        for _ in 0..rows.abs() {
                            h.move_selection(rows.signum(), cx);
                        }
                    });
                }
            }
            ("expand-workspaces", None) => {
                workbench.collapsed_repositories.clear();
                for workspace in &mut workbench.workspaces {
                    workspace.expanded = true;
                }
                cx.notify();
            }
            ("run", Some(command)) => match workbench.active_terminal().cloned() {
                Some(terminal) => terminal.update(cx, |t, _| t.run_command(command)),
                None => fail(format!("run: no terminal is selected ({command})")),
            },
            ("run-quoted", Some(spec)) => {
                let (command, path) = spec.split_once('|').unwrap_or((spec, ""));
                match workbench.active_terminal().cloned() {
                    Some(terminal) => terminal.update(cx, |t, _| {
                        let quoted = impulse_kit::shell::quoting::quoted(path, t.shell);
                        t.run_command(&format!("{command} {quoted}"))
                    }),
                    None => fail(format!("run-quoted: no terminal is selected ({command})")),
                }
            }
            ("draft", Some(text)) => {
                if let Some(terminal) = workbench.active_terminal().cloned() {
                    let text = text.replace("\\n", "\n");
                    terminal.update(cx, |t, cx| {
                        t.editor.update(cx, |e, cx| e.set_text(&text, cx));
                        // As typing it would: the ghost suggestion follows.
                        t.bar_text_changed(cx);
                    });
                }
            }
            ("submit", None) => match workbench.active_terminal().cloned() {
                // Return in the input bar: run what's in it, checked.
                Some(terminal) => terminal.update(cx, |t, cx| t.submit_bar(cx)),
                None => fail("submit: no terminal is selected".to_string()),
            },
            ("run-with-bash", None) => match workbench.active_terminal().cloned() {
                // The rejection panel's Run with bash.
                Some(terminal) => terminal.update(cx, |t, cx| t.run_with_bash(cx)),
                None => fail("run-with-bash: no terminal is selected".to_string()),
            },
            ("run-checked", Some(command)) => match workbench.active_terminal().cloned() {
                // A preview's Run in a terminal at its prompt: checked, and
                // a refused command put over whatever the bar held.
                Some(terminal) => {
                    let command = command.replace("\\n", "\n");
                    terminal.update(cx, |t, cx| t.run_checked(command, false, cx))
                }
                None => fail("run-checked: no terminal is selected".to_string()),
            },
            ("dismiss-rejection", None) => match workbench.active_terminal().cloned() {
                // The rejection panel's ✕.
                Some(terminal) => terminal.update(cx, |t, cx| t.dismiss_rejection(cx)),
                None => fail("dismiss-rejection: no terminal is selected".to_string()),
            },
            ("start-terminal", Some(command)) => {
                // A new terminal tab starting with a command, as a preview's
                // Run or a custom shortcut opens one.
                let dir = workbench.current_directory(cx);
                let command = command.replace("\\n", "\n");
                let terminal = workbench.new_terminal(dir, vec![command], window, cx);
                let active = workbench.active;
                workbench.add_tab(active, terminal, window, cx);
            }
            ("problems", Some(file)) => {
                // A JSON list of {path (root-relative), line, column,
                // severity, message, source, code?}.
                use impulse_kit::problems::{Problem, Severity};
                let list: Vec<Value> = std::fs::read_to_string(file)
                    .ok()
                    .and_then(|t| serde_json::from_str(&t).ok())
                    .unwrap_or_default();
                let root = first_root(workbench);
                let mut by_path: std::collections::BTreeMap<String, Vec<Problem>> =
                    Default::default();
                for item in list {
                    let (Some(relative), Some(message)) =
                        (item["path"].as_str(), item["message"].as_str())
                    else {
                        continue;
                    };
                    let path = root.join(relative).to_string_lossy().into_owned();
                    let severity = match item["severity"].as_str() {
                        Some("error") => Severity::Error,
                        Some("warning") => Severity::Warning,
                        Some("hint") => Severity::Hint,
                        _ => Severity::Info,
                    };
                    by_path.entry(path.clone()).or_default().push(Problem {
                        path,
                        line: item["line"].as_u64().unwrap_or(1) as usize,
                        column: item["column"].as_u64().unwrap_or(1) as usize,
                        severity,
                        message: message.to_string(),
                        source: item["source"].as_str().map(str::to_string),
                        code: item["code"].as_str().map(str::to_string),
                    });
                }
                let store = workbench.problems.clone();
                store.update(cx, |store, cx| {
                    for (path, list) in by_path {
                        store.set(&path, "snapshot", list);
                    }
                    cx.notify();
                });
                workbench.run_command("show_problems", window, cx);
            }
            ("focus-pane", Some(n)) => {
                // The nth pane of the active tab, in layout order (the
                // session's pane ids).
                let pane = n.parse::<usize>().ok().and_then(|n| {
                    let tab = workbench.workspace().active_tab()?;
                    tab.layout.leaves().get(n).copied()
                });
                match pane {
                    Some(pane) => {
                        if let Some(tab) = workbench.workspace_mut().active_tab_mut() {
                            tab.focused = pane;
                            tab.zoomed = None;
                        }
                        workbench.focus_active(window, cx);
                        cx.notify();
                    }
                    None => fail(format!("focus-pane: no pane {n}")),
                }
            }
            ("select-blocks", Some(n)) => {
                if let Some(terminal) = workbench.active_terminal().cloned() {
                    let count = n.parse().unwrap_or(1);
                    terminal.update(cx, |t, cx| t.select_last_blocks(count, window, cx));
                }
            }
            ("find-word", None) => {
                if let Some(terminal) = workbench.active_terminal().cloned() {
                    terminal.update(cx, |t, cx| t.find_whole_word(window, cx));
                }
            }
            ("settings-category", Some(name)) => {
                workbench.open_settings(None, window, cx);
                let category = impulse_kit::settings::Category::ALL
                    .into_iter()
                    .find(|c| c.title() == name);
                match (category, workbench.focused_surface().cloned()) {
                    (Some(category), Some(Surface::Settings(view))) => {
                        view.update(cx, |v, cx| v.select_category(category, window, cx))
                    }
                    _ => fail(format!("settings-category: no category “{name}”")),
                }
            }
            ("replace", Some(spec)) => {
                let (query, replacement) = spec.split_once(':').unwrap_or((spec, ""));
                workbench.run_command("project_search", window, cx);
                let search = workbench.search.clone();
                search.update(cx, |s, cx| s.replace_for(query, replacement, window, cx));
            }
            ("git-peek", Some(line)) => {
                let editor = workbench.active_editor().cloned();
                let peeked = match (editor, line.parse::<usize>()) {
                    (Some(editor), Ok(line)) => {
                        editor.update(cx, |e, cx| e.peek_change_at(line, cx))
                    }
                    _ => false,
                };
                if !peeked {
                    fail(format!("git-peek: no change on line {line}"));
                }
            }
            ("beside", Some(path)) => {
                let path = debug_path(path, workbench);
                workbench.open_beside(&path, window, cx)
            }
            ("tag-sheet", None) => workbench.run_command("git_create_tag", window, cx),
            ("tag" | "tag-push", Some(spec)) => {
                // Tag HEAD without the prompt (name[:message]).
                let (tag, message) = match spec.split_once(':') {
                    Some((tag, message)) => (tag, Some(message.to_string())),
                    None => (spec, None),
                };
                match workbench.git.active.clone() {
                    Some(repo) => workbench.git_create_tag(
                        &repo,
                        tag.to_string(),
                        "HEAD".into(),
                        message,
                        name == "tag-push",
                        false,
                        window,
                        cx,
                    ),
                    None => fail(format!("{name}: not in a git repository")),
                }
            }
            ("project-trust", None) => {
                let root = workbench.workspace().root.to_string_lossy().into_owned();
                workbench.trust_project_config(&root, window, cx, Box::new(|_, _, _, _| {}));
            }
            ("project-setup", None) => workbench.open_project_setup(None, None, window, cx),
            ("move-sheet", None) => workbench.present_new_task(None, true, window, cx),
            ("archive-merged", None) => {
                let index = workbench.active;
                workbench.present_archive_merged_tasks(index, window, cx)
            }
            ("composer", Some(text)) => {
                // The agent composer, opened with a draft.
                workbench.run_command("agent_composer", window, cx);
                if let Some(terminal) = workbench.active_terminal().cloned() {
                    let composer = terminal.read(cx).agent.composer.clone();
                    match composer {
                        Some(composer) => {
                            composer.update(cx, |c, cx| c.set_text(text.to_string(), cx))
                        }
                        None => fail(format!("composer: no agent composer opened ({text})")),
                    }
                }
            }
            ("pty", Some(text)) => match workbench.active_terminal().cloned() {
                // Bytes typed straight into the terminal: \e is Esc, \r Return.
                Some(terminal) => terminal.update(cx, |t, _| {
                    t.backend
                        .write(text.replace("\\e", "\x1b").replace("\\r", "\r").as_bytes())
                }),
                None => fail(format!("pty: no terminal is selected ({text})")),
            },
            ("composer-send", None) => {
                // Return in the agent composer: its text pasted and submitted.
                let composer = workbench
                    .active_terminal()
                    .and_then(|t| t.read(cx).agent.composer.clone());
                match composer {
                    Some(composer) => composer.update(cx, |c, cx| c.send(true, cx)),
                    None => fail("composer-send: no agent composer is open".to_string()),
                }
            }
            ("find", Some(text)) => {
                if let Some(terminal) = workbench.active_terminal().cloned() {
                    terminal.update(cx, |t, cx| t.find_text(text, window, cx));
                }
            }
            ("complete", None) => {
                // Tab in the input bar: the completion menu.
                if let Some(terminal) = workbench.active_terminal().cloned() {
                    terminal.update(cx, |t, cx| t.request_completions(cx));
                }
            }
            ("block", Some(id)) => {
                if let Some(terminal) = workbench.active_terminal().cloned() {
                    terminal.update(cx, |t, cx| t.perform_block_command(id, window, cx));
                }
            }
            ("save", None) => match workbench.active_editor().cloned() {
                Some(editor) => {
                    let name = editor
                        .read(cx)
                        .path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "untitled".into());
                    // The workbench's save: a file changed on disk asks.
                    workbench.save_editor(editor.clone(), window, cx);
                    let saved = !editor.read(cx).dirty;
                    report(&format!("save:{name}"), Value::Bool(saved));
                }
                None => fail("save: no editor is selected".into()),
            },
            ("write-file", Some(spec)) => {
                let (path, text) = spec.split_once('|').unwrap_or((spec, ""));
                let path = debug_path(path, workbench);
                // In place, as `>` does (the same inode).
                if let Err(error) = std::fs::write(&path, text) {
                    fail(format!("write-file {}: {error}", path.display()));
                }
            }
            ("read-file", Some(spec)) => {
                let (label, path) = spec.split_once('|').unwrap_or((spec, ""));
                let path = debug_path(path, workbench);
                let text = std::fs::read_to_string(path).map_or(Value::Null, Value::String);
                report(label, text);
            }
            ("theme", Some(theme)) => {
                let theme = theme.to_string();
                crate::settings::store::SettingsStore::update(cx, |s| s.color_scheme = theme)
            }
            ("setting-on", Some(key)) => set_setting(key, Value::Bool(true), cx),
            ("setting", Some(spec)) => {
                let (key, value) = spec.split_once('=').unwrap_or((spec, ""));
                set_setting(key, Value::String(value.into()), cx)
            }
            ("trust-on", None) => {
                workbench.trust.set_enabled(true);
                crate::settings::store::SettingsStore::update(cx, |s| {
                    s.ask_to_trust_folders = true
                });
                cx.notify();
            }
            ("trust-project-settings", None) => {
                let root = workbench.workspace().root.to_string_lossy().into_owned();
                if let Some(loaded) = crate::tasks::load_project_config(&root) {
                    let mut trust = crate::tasks::project_trust();
                    for source in loaded.sources() {
                        trust.trust(
                            &crate::tasks::trust_key(&source.path, &loaded, &root),
                            &source.digest,
                        );
                    }
                    crate::tasks::save_project_trust(&trust);
                }
            }
            ("finish-run", landing) => workbench.debug_finish(landing, window, cx),
            ("agents-menu", None) => workbench.toggle_agents_menu(window, cx),
            ("activity-pin", Some(to)) => {
                let pin = match to {
                    "tab" => crate::agents::activity::Pin::Tab,
                    _ => crate::agents::activity::Pin::Split,
                };
                workbench.pin_agent_activity(pin, window, cx);
            }
            ("activity-unpin", None) => workbench.unpin_agent_activity(window, cx),
            // The first row that says this, in the menu while it's open.
            ("activity-select", Some(text)) => {
                let (view, text) = (workbench.debug_activity(), text.to_string());
                window.defer(cx, move |_, cx| {
                    let found =
                        view.is_some_and(|v| v.update(cx, |v, cx| v.debug_select(&text, cx)));
                    if !found {
                        fail(format!("activity-select: no row says “{text}”"));
                    }
                });
            }
            ("request-review", filter) => {
                let items = workbench.pending_inbox_items(cx);
                let found = items.into_iter().find(|item| match (filter, item) {
                    (None, _) => true,
                    (Some(q), crate::agents::requests::InboxPendingItem::Request(r)) => {
                        r.title.contains(q) || r.kind.as_str().contains(q)
                    }
                    (Some(q), crate::agents::requests::InboxPendingItem::FinishReady(f)) => {
                        f.info.task_name.contains(q) || q == "finish_ready"
                    }
                });
                match found {
                    Some(crate::agents::requests::InboxPendingItem::Request(r)) => {
                        workbench.review_agent_request(r.id, window, cx);
                    }
                    Some(crate::agents::requests::InboxPendingItem::FinishReady(f)) => {
                        workbench.reveal_finish_tab(&f.view, window, cx);
                    }
                    None => fail(format!(
                        "request-review: no pending request matching {filter:?}"
                    )),
                }
            }
            ("request-approve", filter) => {
                let items = workbench.pending_inbox_items(cx);
                let found = items.into_iter().find(|item| match (filter, item) {
                    (None, _) => true,
                    (Some(q), crate::agents::requests::InboxPendingItem::Request(r)) => {
                        r.title.contains(q) || r.kind.as_str().contains(q)
                    }
                    (Some(q), crate::agents::requests::InboxPendingItem::FinishReady(f)) => {
                        f.info.task_name.contains(q) || q == "finish_ready"
                    }
                });
                match found {
                    Some(crate::agents::requests::InboxPendingItem::Request(r)) => {
                        if !workbench.approve_agent_request(r.id, window, cx) {
                            fail(format!(
                                "request-approve: request “{}” has no 1-click approve action",
                                r.title
                            ));
                        }
                    }
                    Some(crate::agents::requests::InboxPendingItem::FinishReady(f)) => {
                        if f.info.one_click_label.is_some() {
                            workbench.start_finish_in_background(f.view, window, cx);
                        } else {
                            fail(format!(
                                "request-approve: finish for “{}” has no 1-click land action",
                                f.info.task_name
                            ));
                        }
                    }
                    None => fail(format!(
                        "request-approve: no pending request matching {filter:?}"
                    )),
                }
            }
            ("request-decline", filter) => {
                let found =
                    workbench
                        .agent_requests
                        .summaries()
                        .into_iter()
                        .find(|r| match filter {
                            None => true,
                            Some(q) => r.title.contains(q) || r.kind.as_str().contains(q),
                        });
                match found {
                    Some(r) => {
                        workbench.decline_agent_request(r.id, window, cx);
                    }
                    None => fail(format!(
                        "request-decline: no pending request matching {filter:?}"
                    )),
                }
            }
            ("agent-sheet", Some(spec)) => {
                let mut parts = spec.split(':');
                let part = parts.next().unwrap_or_default();
                let agent = parts.next().unwrap_or_default().to_string();
                let project = parts.next() == Some("project");
                let part = if part == "mcp" {
                    crate::agents::integration::Part::Mcp
                } else {
                    crate::agents::integration::Part::Hooks
                };
                with_state(|s| s.agent_sheet = None);
                workbench.present_agent_integration(part, window, cx);
                let sheet = with_state(|s| s.agent_sheet.clone()).and_then(|s| s.upgrade());
                match sheet {
                    Some(sheet) => sheet.update(cx, |sheet, cx| {
                        sheet.debug_choose(None, Some(&agent), project, cx)
                    }),
                    None => fail(format!("agent-sheet={spec}: the sheet didn't open")),
                }
            }
            ("agent-sheet-part" | "agent-sheet-agent", Some(value)) => {
                match with_state(|s| s.agent_sheet.clone()).and_then(|s| s.upgrade()) {
                    Some(sheet) => sheet.update(cx, |sheet, cx| {
                        let (part, agent) = if name == "agent-sheet-part" {
                            (Some(value), None)
                        } else {
                            (None, Some(value))
                        };
                        sheet.debug_choose(part, agent, false, cx)
                    }),
                    None => fail(format!("{action}: no Agent Integration sheet is up")),
                }
            }
            ("agent-sheet-close", None) => window.close_dialog(cx),
            ("task-sheet-cancel", None) => window.close_dialog(cx),
            ("sheet-button", Some(title)) => {
                let press = with_state(|s| {
                    s.sheet.as_ref().and_then(|sheet| {
                        sheet
                            .buttons
                            .iter()
                            .find(|(label, _)| label == title)
                            .map(|(_, press)| press.clone())
                    })
                });
                match press.filter(|_| window.has_active_dialog(cx)) {
                    Some(press) => {
                        with_state(|s| s.sheet = None);
                        return Some(press);
                    }
                    None => fail(format!("sheet-button: no “{title}” button")),
                }
            }
            ("toast-action", Some(text)) => {
                let press = with_state(|s| {
                    s.toasts
                        .iter()
                        .rev()
                        .find(|t| t.message.contains(text) && t.action.is_some())
                        .and_then(|t| t.action.as_ref().map(|(_, press)| press.clone()))
                });
                match press {
                    Some(press) => return Some(press),
                    None => fail(format!(
                        "toast-action: no toast with “{text}” and an action"
                    )),
                }
            }
            ("save-session", None) => {
                return Some(Rc::new(|_: &mut Window, cx: &mut App| {
                    crate::workbench::session::save(cx)
                }));
            }
            ("dump", Some(name)) => dump(name, workbench, window, cx),
            ("js", Some(spec)) => {
                let label = spec.split_once(':').map_or(spec, |(label, _)| label);
                report(label, Value::Null);
                fail(format!(
                    "js={label}: the Rust app's editor has no web page to run it in"
                ));
            }
            // The Rust app's stand-in for `js=`: `edit=label:script`,
            // EditorTab::debug_edit's commands on the selected editor.
            // The Diff View's layout, as its Inline / Side by Side button.
            ("diff-inline" | "diff-side-by-side", None) => match workbench.active_editor().cloned()
            {
                Some(editor) => editor.update(cx, |e, cx| {
                    e.set_diff_inline(name == "diff-inline", window, cx)
                }),
                None => fail(format!("{name}: no editor is selected")),
            },
            ("diff-reveal", None) => match workbench.active_editor().cloned() {
                Some(editor) => editor.update(cx, |e, cx| e.reveal_first_hidden(cx)),
                None => fail(format!("{name}: no editor is selected")),
            },
            ("edit", Some(spec)) => {
                let (label, script) = spec.split_once(':').unwrap_or((spec, ""));
                match workbench.active_editor().cloned() {
                    Some(editor) => {
                        let text = editor.update(cx, |e, cx| e.debug_edit(script, window, cx));
                        report(label, Value::String(text));
                    }
                    None => fail(format!("edit={label}: no editor is selected")),
                }
            }
            // Close Window, as its menu item (the last one quits).
            ("close-window", None) => {
                let entity = cx.entity();
                return Some(std::rc::Rc::new(
                    move |window: &mut Window, cx: &mut App| {
                        entity.update(cx, |workbench, cx| workbench.close_window(window, cx));
                    },
                ));
            }
            // Sent once the workbench isn't being updated: the key's
            // handler may well update it.
            ("key", Some(key)) => {
                if let Ok(keystroke) = gpui_kit::Keystroke::parse(key) {
                    return Some(std::rc::Rc::new(
                        move |window: &mut Window, cx: &mut App| {
                            window.dispatch_keystroke(keystroke.clone(), cx);
                        },
                    ));
                }
            }
            _ => unknown(),
        }
        None
    });
    match done {
        // Toasts' and dialogs' buttons update the workbench themselves.
        Some(Some(press)) => {
            with_window(cx, |window, cx| press(window, cx));
        }
        Some(None) => {}
        None => fail(format!("{action}: no window")),
    }
}

fn with_window(cx: &mut App, f: impl FnOnce(&mut Window, &mut App)) {
    if let Some((_, handle)) = crate::workbench::session::workbenches(cx)
        .into_iter()
        .next()
    {
        let _ = handle.update(cx, |_, window, cx| f(window, cx));
    }
}

/// A left click at x:y points from the window's top-left.
fn click(window: &mut Window, x: f32, y: f32, cx: &mut App) {
    use gpui_kit::{
        point, px, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput,
    };
    let position = point(px(x), px(y));
    // Where the pointer stays (`keep_pointer`).
    let id = window.window_handle().window_id();
    POINTERS.with(|p| p.borrow_mut().insert(id, position));
    window.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }),
        cx,
    );
    window.dispatch_event(
        PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::default(),
            click_count: 1,
        }),
        cx,
    );
}

/// A setting by its `settings.json` key, in memory only (snapshot runs
/// save no settings unless they persist).
fn set_setting(key: &str, value: Value, cx: &mut App) {
    let mut changed = false;
    crate::settings::store::SettingsStore::update(cx, |s| {
        let current = s.get(key);
        // Numbers and booleans from text, as the setting's type wants.
        let value = match (&current, &value) {
            (Some(Value::Number(_)), Value::String(text)) => {
                serde_json::from_str(text).unwrap_or(value.clone())
            }
            (Some(Value::Bool(_)), Value::String(text)) => Value::Bool(text == "true"),
            _ => value.clone(),
        };
        changed = s.set(key, &value);
    });
    if !changed {
        fail(format!(
            "setting {key}: no such setting, or the value doesn't fit"
        ));
    }
}

fn present_task_sheet(title: &str, command: Option<&str>, base: Option<&str>, cx: &mut App) {
    with_state(|s| s.task_sheet = None);
    with_workbench(cx, |workbench, window, cx| {
        workbench.present_new_task(None, false, window, cx)
    });
    let sheet = with_state(|s| s.task_sheet.clone()).and_then(|s| s.upgrade());
    let Some(sheet) = sheet else {
        return fail(format!("task-sheet={title}: no New Task sheet opened"));
    };
    let (title, command, base) = (
        title.to_string(),
        command.map(str::to_string),
        base.map(str::to_string),
    );
    with_workbench(cx, |_, window, cx| {
        sheet.update(cx, |sheet, cx| {
            sheet.debug_fill(&title, command.as_deref(), base.as_deref(), window, cx)
        })
    });
}

/// Press the New Task sheet's Create once it can; false while it can't.
fn task_sheet_create(cx: &mut App) -> bool {
    let Some(sheet) = with_state(|s| s.task_sheet.clone()).and_then(|s| s.upgrade()) else {
        return false;
    };
    if !sheet.read(cx).can_create(cx) {
        return false;
    }
    with_workbench(cx, |workbench, window, cx| {
        workbench.create_task(sheet.clone(), window, cx)
    });
    true
}

// MARK: Conditions

/// Conditions for `until=`:
///
///     prompt              the selected terminal's shell is at a prompt
///     blocks:<n>          the selected terminal has n finished command blocks
///     editor              an editor is selected (its file is loaded)
///     file:<path>, no-file:<path>
///     sheet, no-sheet     a dialog is (not) showing
///     agent:<state>       the selected terminal's agent is in that state
///     toast:<text>        a toast with that text was shown
///     result:<label>      something was reported under label
///     tabs:<n>            at least n tabs
///     panes:<n>           at least n panes in the selected tab
///     tool:<title>        a tool tab whose title contains title is open
///     text:<text>         the selected editor holds text (`\n` escaped)
///     has:<text>          the selected editor's text contains text
fn holds(condition: &str, cx: &mut App) -> bool {
    let (kind, argument) = condition.split_once(':').unwrap_or((condition, ""));
    let count = argument.parse::<usize>().unwrap_or(1);
    let answer = with_workbench(cx, |workbench, window, cx| {
        let terminal = workbench.active_terminal().cloned();
        match kind {
            "prompt" => terminal.is_some_and(|t| {
                let t = t.read(cx);
                t.tracks_prompts && !t.command_running
            }),
            "blocks" => terminal.is_some_and(|t| {
                let blocks = t.read(cx).backend.command_blocks();
                blocks.iter().filter(|b| b.ended_at_ms.is_some()).count() >= count
            }),
            "editor" => workbench.active_editor().is_some(),
            "js" => {
                fail(format!(
                    "until js:{argument}: the Rust app's editor has no web page"
                ));
                true
            }
            "text" => workbench
                .active_editor()
                .is_some_and(|e| e.read(cx).text(cx) == argument.replace("\\n", "\n")),
            "has" => workbench
                .active_editor()
                .is_some_and(|e| e.read(cx).text(cx).contains(argument)),
            "file" => debug_path(argument, workbench).exists(),
            "no-file" => !debug_path(argument, workbench).exists(),
            "sheet" => window.has_active_dialog(cx),
            "no-sheet" => !window.has_active_dialog(cx),
            "pending-request" | "pending-requests" => {
                workbench.pending_inbox_items(cx).len() >= count
            }
            "no-pending-requests" => workbench.pending_inbox_items(cx).is_empty(),
            "activity" => workbench
                .debug_activity()
                .is_some_and(|v| argument.is_empty() || v.read(cx).debug_says(argument, cx)),
            "agent" => {
                terminal.is_some_and(|t| t.read(cx).agent.state().map(state_name) == Some(argument))
            }
            "toast" => with_state(|s| {
                s.toasts.iter().any(|t| {
                    t.message.contains(argument)
                        || t.detail.as_deref().is_some_and(|d| d.contains(argument))
                })
            }),
            "result" => with_state(|s| s.results.contains_key(argument)),
            "tabs" => all_tabs(workbench).len() >= count,
            "panes" => workbench
                .workspace()
                .active_tab()
                .is_some_and(|t| t.surfaces().len() >= count),
            "tool" => workbench
                .workspaces
                .iter()
                .flat_map(|w| w.all_surfaces())
                .any(|s| is_tool(s) && s.name(cx).contains(argument)),
            _ => {
                fail(format!("until: unknown condition “{condition}”"));
                true
            }
        }
    });
    answer.unwrap_or(false)
}

fn is_tool(surface: &Surface) -> bool {
    matches!(
        surface,
        Surface::Settings(_)
            | Surface::Keybindings(_)
            | Surface::TaskFinish(_)
            | Surface::Problems(_)
            | Surface::AgentActivity(_)
    )
}

/// The Swift `AgentState` raw values.
fn state_name(state: impulse_kit::agents::state_machine::AgentState) -> &'static str {
    use impulse_kit::agents::state_machine::AgentState::*;
    match state {
        Idle => "idle",
        Working => "working",
        NeedsInput => "needsInput",
        Done => "done",
        Exited => "exited",
    }
}

// MARK: Dumps

/// Writes `<name>.json`: workspaces, tabs and what each pane holds
/// (terminals with their blocks and output, editors with their text),
/// toasts, sheets, results and failures, in the Swift app's format.
fn dump(name: &str, workbench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let Some(config) = config() else {
        return;
    };
    let mut tabs = Vec::new();
    for (w, workspace) in workbench.workspaces.iter().enumerate() {
        for (t, tab) in workspace.tabs.iter().enumerate() {
            let order = tab.layout.leaves();
            let surfaces: Vec<Value> = order
                .iter()
                .filter_map(|id| tab.panes.get(id))
                .map(|s| describe(s, cx))
                .collect();
            tabs.push(json!({
                "workspace": workspace.name(),
                "selected": w == workbench.active && t == workspace.active,
                "title": tab.focused_surface().title(cx),
                "surfaces": surfaces,
            }));
        }
    }
    let workspaces: Vec<Value> = workbench
        .workspaces
        .iter()
        .enumerate()
        .map(|(index, w)| {
            json!({
                "name": w.name(),
                "root": w.root.to_string_lossy(),
                "kind": match w.kind { Kind::Folder => "folder", Kind::Scratch => "scratch" },
                "task": w.task.is_task,
                "active": index == workbench.active,
                "trusted": workbench.trust.is_trusted(&w.root.to_string_lossy()),
                "tabs": w.tabs.len(),
                "openedByAgent": w.opened_by_agent.is_some(),
                "collapsed": workbench.repository_collapsed(&crate::tasks::group_key(w)),
                "subagent": w.subagent(cx).map(|s| json!({
                    "id": s.id, "running": s.is_running(),
                })),
            })
        })
        .collect();
    let dialog = window.has_active_dialog(cx);
    let (toasts, sheets, results, failures, task_sheet, agent_sheet) = with_state(|s| {
        if !dialog {
            s.sheet = None;
        }
        let toasts: Vec<Value> = s
            .toasts
            .iter()
            .map(|t| {
                json!({
                    "kind": t.kind, "message": t.message, "detail": t.detail,
                    "action": t.action.as_ref().map(|(label, _)| label.clone()),
                })
            })
            .collect();
        let sheets: Vec<Value> = if dialog {
            vec![match &s.sheet {
                Some(sheet) => json!({
                    "texts": sheet.texts,
                    "buttons": sheet.buttons.iter().map(|(l, _)| l.clone()).collect::<Vec<_>>(),
                }),
                None => json!({"texts": [], "buttons": []}),
            }]
        } else {
            Vec::new()
        };
        (
            toasts,
            sheets,
            Value::Object(s.results.clone()),
            s.failures.clone(),
            s.task_sheet.clone(),
            s.agent_sheet.clone(),
        )
    });
    let task_sheet = task_sheet
        .and_then(|s| s.upgrade())
        .filter(|_| dialog)
        .map_or(Value::Null, |s| s.read(cx).debug_state(cx));
    let agent_sheet = agent_sheet
        .and_then(|s| s.upgrade())
        .filter(|_| dialog)
        .map_or(Value::Null, |s| s.read(cx).debug_state());
    let pending_requests: Vec<Value> = workbench
        .pending_inbox_items(cx)
        .into_iter()
        .map(|item| match item {
            crate::agents::requests::InboxPendingItem::Request(req) => json!({
                "id": req.id,
                "kind": req.kind.as_str(),
                "title": req.title,
                "requester": req.requester,
                "summary": req.summary,
                "canApprove": req.approve_label.is_some(),
                "approveLabel": req.approve_label,
                "reviewLabel": req.review_label,
                "declineLabel": req.decline_label,
            }),
            crate::agents::requests::InboxPendingItem::FinishReady(finish) => json!({
                "kind": "finish_ready",
                "task": finish.info.task_name,
                "repository": finish.info.repository,
                "requester": finish.info.requester,
                "detail": finish.info.detail,
                "canApprove": finish.info.one_click_label.is_some(),
                "approveLabel": finish.info.one_click_label,
                "needsLandingChoice": finish.info.needs_landing_choice,
                "failed": finish.info.failed,
            }),
        })
        .collect();
    let settings = crate::settings::store::SettingsStore::get(cx);
    let state = json!({
        "workspaces": workspaces,
        "trustEnabled": workbench.trust.is_enabled(),
        "agentActivity": workbench.debug_activity().map(|v| v.read(cx).debug_state(window, cx)),
        "agentCounts": workbench.agent_counts(cx).summary(),
        "agentsMenu": workbench.debug_agents_menu(window),
        "terminalFocused": workbench
            .focused_surface()
            .and_then(Surface::terminal)
            .is_some_and(|t| t.read(cx).focus_handle().contains_focused(window, cx)),
        "repository": workbench.git.active.as_ref().map(|r| r.read(cx).root.clone()),
        "tabs": tabs,
        "activeTabInView": active_tab_in_view(workbench),
        "toasts": toasts,
        "sheets": sheets,
        "pendingRequests": pending_requests,
        "toastPosition": settings.toast_position,
        "agentRequestPrompts": settings.agent_request_prompts,
        "agentSheet": agent_sheet,
        "taskSheet": task_sheet,
        "results": results,
        "failures": failures,
    });
    let text = serde_json::to_string_pretty(&state).unwrap_or_default();
    if let Err(error) = std::fs::write(config.output.join(format!("{name}.json")), text) {
        log::error!("snapshot: couldn't write {name}.json: {error}");
    }
}

/// Whether the titlebar's tab strip shows all of the active tab.
fn active_tab_in_view(workbench: &Workbench) -> Option<bool> {
    let scroll = &workbench.tab_scroll;
    let tab = scroll.bounds_for_item(workbench.workspace().active)?;
    let (strip, offset) = (scroll.bounds(), scroll.offset().x);
    let slack = gpui_kit::px(1.);
    Some(
        tab.left() + offset >= strip.left() - slack
            && tab.right() + offset <= strip.right() + slack,
    )
}

fn describe(surface: &Surface, cx: &App) -> Value {
    match surface {
        Surface::Terminal(t) => {
            let t = t.read(cx);
            let blocks: Vec<Value> = t
                .backend
                .command_blocks()
                .into_iter()
                .map(|b| {
                    json!({
                        "command": b.command, "cwd": b.cwd, "exit": b.exit_code,
                        "finished": b.ended_at_ms.is_some(),
                    })
                })
                .collect();
            let tracker = &t.agent;
            let layer = t.backend.image_layer();
            let images = json!({
                "placements": layer
                    .placements
                    .iter()
                    .map(|p| json!({"image": p.image_id, "row": p.row, "col": p.col, "z": p.z}))
                    .collect::<Vec<_>>(),
                "virtual": layer.virtuals.len(),
                "decoded": layer.sizes.keys().filter(|id| t.backend.image(**id).is_some()).count(),
            });
            json!({
                "kind": "terminal",
                "shell": t.shell.name(),
                "cwd": t.cwd,
                "running": t.command_running,
                "agent": tracker.agent.as_ref().map(|a| a.id.clone()),
                "agentState": tracker.state().map(state_name),
                "subagents": tracker
                    .subagents
                    .all()
                    .iter()
                    .map(|s| json!({
                        "label": s.label(),
                        "running": s.is_running(),
                        "result": s.result,
                    }))
                    .collect::<Vec<_>>(),
                "resume": tracker.session.as_ref().and_then(|(agent, session)| {
                    impulse_kit::agents::known_agents::resume_command(agent, session)
                }),
                "input": t.editor_text(cx),
                "openedBy": t.opened_by,
                "rejection": t.bar_rejection(),
                "blocks": blocks,
                "transcript": t.backend.transcript(400, false),
                "scrolledUp": t.backend.display_offset(),
                "tucks": t.tucks,
                "images": images,
            })
        }
        Surface::Editor(e) => {
            let e = e.read(cx);
            // One buffer: Impulse's copy is the editor's own text, with the
            // file's line ending as Monaco's getValue gives it.
            let text = e.disk_text(cx);
            json!({
                "kind": "editor", "path": e.path.to_string_lossy(), "modified": e.dirty,
                "language": e.language, "largeFile": false, "swift": text, "monaco": text,
            })
        }
        Surface::Image(i) => json!({"kind": "image", "path": i.read(cx).path.to_string_lossy()}),
        Surface::Review(r) => json!({"kind": "review", "root": r.read(cx).root}),
        Surface::History(h) => h.read(cx).debug_state(),
        other => json!({"kind": "tool", "title": other.name(cx)}),
    }
}

// MARK: Window images

/// The windows' native handles, for hiding and capturing them.
fn native(window: &Window) -> Option<raw_window_handle::RawWindowHandle> {
    raw_window_handle::HasWindowHandle::window_handle(window)
        .ok()
        .map(|h| h.as_raw())
}

/// Opens a snapshot's window (`crate::open_window`). On macOS it never
/// shows: it opens unshown and unfocused, is made transparent and to let
/// clicks through (`keep_hidden`'s `conceal`) before anything orders it on
/// screen, and only then, if it was to be shown, goes behind the windows of
/// its level without becoming key, so it has a screen and its backing scale
/// as a shown window does. Elsewhere (Xvfb, where nobody sees a window) it
/// opens as asked.
pub fn open_window<V: gpui_kit::Render>(
    #[allow(unused_mut)] mut options: gpui_kit::WindowOptions,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> gpui_kit::Result<(gpui_kit::AnyWindowHandle, Entity<V>)> {
    #[cfg(target_os = "macos")]
    let shown = std::mem::replace(&mut options.show, false);
    #[cfg(target_os = "macos")]
    {
        options.focus = false;
    }
    let opened = gpui_kit::open_window(options, cx, build)?;
    keep_pointer(opened.0, &opened.1, cx);
    #[cfg(target_os = "macos")]
    {
        conceal();
        if shown {
            // Ordered in once the App is no longer borrowed: going on screen
            // gives the window its screen and backing scale, and AppKit tells
            // GPUI so at once (`windowDidChangeScreen:` runs its resize
            // callback), which can't update the window while this caller
            // holds the App ("RefCell already borrowed", and the new scale
            // lost).
            let handle = opened.0;
            cx.spawn(async move |cx| {
                let view = cx.update(|cx| {
                    handle
                        .update(cx, |_, window, _| match native(window) {
                            Some(raw_window_handle::RawWindowHandle::AppKit(h)) => {
                                Some(h.ns_view.as_ptr() as usize)
                            }
                            _ => None,
                        })
                        .ok()
                        .flatten()
                });
                if let Some(view) = view {
                    mac::order_back(view as *mut std::ffi::c_void);
                }
            })
            .detach();
        }
    }
    Ok(opened)
}

thread_local! {
    /// Where each snapshot window's pointer is as far as GPUI knows: where
    /// an action last clicked, else nowhere over the window.
    static POINTERS: RefCell<HashMap<gpui_kit::WindowId, gpui_kit::Point<gpui_kit::Pixels>>> =
        RefCell::new(HashMap::new());
}

/// GPUI takes the real pointer's position from the system when a window
/// opens and whenever its bounds change (`Window::bounds_changed`, which
/// runs when the window is ordered on screen), and hover styles follow it:
/// a snapshot would show a hover wherever the user's pointer happens to be
/// over the window's place on screen. Each time, the position is put back
/// where the snapshot has it with a mouse move given to GPUI only (never
/// to the system), after the change's own handling, so the view isn't
/// being updated when the move reaches it.
fn keep_pointer<V: 'static>(handle: gpui_kit::AnyWindowHandle, view: &Entity<V>, cx: &mut App) {
    let _ = handle.update(cx, |_, window, cx| {
        view.update(cx, |_, cx| {
            cx.observe_window_bounds(window, |_, window, cx| window.defer(cx, place_pointer))
                .detach();
        });
        place_pointer(window, cx);
    });
}

/// GPUI's pointer to where the snapshot has it (`POINTERS`).
fn place_pointer(window: &mut Window, cx: &mut App) {
    use gpui_kit::{point, px, Modifiers, MouseMoveEvent, PlatformInput};
    let id = window.window_handle().window_id();
    let position = POINTERS
        .with(|p| p.borrow().get(&id).copied())
        .unwrap_or_else(|| point(px(-10_000.), px(-10_000.)));
    window.dispatch_event(
        PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers: Modifiers::default(),
        }),
        cx,
    );
}

/// Every window transparent and letting clicks through (a click on one
/// would make Impulse the active app, and the keys typed next, meant for
/// another app, would land in it); should Impulse become the active app
/// anyway, it steps back and the run reports it. The Swift
/// `keepWindowsTransparent`.
#[cfg(target_os = "macos")]
fn conceal() {
    if mac::conceal() {
        fail("Impulse became the active app".into());
    }
}

/// Nothing shows on screen and no click lands in a window (macOS: every
/// window, the ones opened later too, `conceal`ed again every 50 ms, for any
/// that didn't open through `open_window`; and since none is ever visible,
/// App Nap is kept from slowing the run's timers). An X server for
/// snapshots is Xvfb, where nobody sees the window.
fn keep_hidden(cx: &mut App) {
    #[cfg(target_os = "macos")]
    {
        mac::begin_activity();
        conceal();
        cx.spawn(async move |cx| loop {
            sleep(cx, 0.05).await;
            cx.update(|_| conceal());
        })
        .detach();
    }
    #[cfg(not(target_os = "macos"))]
    let _ = cx;
}

/// Lays out and paints every window, as GPUI's display link would: GPUI
/// stops a window's display link while macOS counts the window as covered,
/// which a transparent one always is, so without this no frame is ever
/// drawn and the windows' state (layout, painted overlays, next-frame
/// callbacks) stands still. Frames are drawn (`Window::draw`) but never
/// presented; at most a third of the main thread goes to them.
#[cfg(target_os = "macos")]
fn keep_drawing(cx: &mut App) {
    cx.spawn(async move |cx| loop {
        let started = Instant::now();
        let rec_fps = {
            #[cfg(feature = "snapshot")]
            {
                with_state(|s| s.recorder.as_ref().map(|r| r.fps))
            }
            #[cfg(not(feature = "snapshot"))]
            {
                None::<u32>
            }
        };
        cx.update(|cx| {
            #[cfg(feature = "snapshot")]
            let main_id = crate::workbench::session::workbenches(cx)
                .into_iter()
                .next()
                .map(|(_, h)| h.window_id());
            for handle in cx.windows() {
                draw_frame(handle, cx);
                #[cfg(feature = "snapshot")]
                if rec_fps.is_some() && Some(handle.window_id()) == main_id {
                    if let Ok(Ok(img)) = handle.update(cx, |_, window, _| window.render_to_image())
                    {
                        with_state(|s| {
                            if let Some(rec) = &s.recorder {
                                rec.push(img);
                            }
                        });
                    }
                }
            }
        });
        let spent = started.elapsed().as_secs_f64();
        let delay = match rec_fps {
            Some(fps) => (1. / fps as f64 - spent).max(0.002),
            None => (spent * 2.).max(1. / 30.),
        };
        sleep(cx, delay).await;
    })
    .detach();
}

/// One frame of the window, as GPUI's own frame request runs it: the
/// callbacks waiting for it (animations; only GPUI's test-support can run
/// them from outside), their effects flushed, then layout and paint into
/// the window's `rendered_frame`, what `render_to_image` renders.
#[cfg(target_os = "macos")]
fn draw_frame(handle: gpui_kit::AnyWindowHandle, cx: &mut App) {
    #[cfg(feature = "snapshot")]
    let _ = handle.update(cx, |_, window, cx| window.simulate_next_frame(cx));
    let _ = handle.update(cx, |_, window, cx| window.draw(cx).clear(cx));
}

/// Records where it's painted: put in a dialog's body (`overlays`) or the
/// palette, it tells `capture` where the overlay is for the docs shots'
/// crop (Swift's are windows of their own; GPUI Kit's are drawn inside).
pub(crate) fn overlay_probe() -> impl gpui_kit::IntoElement {
    use gpui_kit::Styled as _;
    gpui_kit::canvas(
        |bounds, window, _| {
            let id = window.window_handle().window_id();
            OVERLAY.with(|o| o.borrow_mut().insert(id, bounds));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Where the window's last frame drew an overlay with the probe in it.
pub(crate) fn overlay_bounds(window: &Window) -> Option<gpui_kit::Bounds<gpui_kit::Pixels>> {
    let id = window.window_handle().window_id();
    OVERLAY.with(|o| o.borrow().get(&id).copied())
}

/// The window's last frame drew an overlay with the probe in it.
pub(crate) fn overlay_shown(window: &Window) -> bool {
    let id = window.window_handle().window_id();
    OVERLAY.with(|o| o.borrow().contains_key(&id))
}

/// Painted first in a window's frame: forgets the overlay its last frame
/// drew, so only one painted in this frame (after it) is reported.
pub(crate) fn frame_start() -> impl gpui_kit::IntoElement {
    use gpui_kit::Styled as _;
    gpui_kit::canvas(
        |_, window, _| {
            let id = window.window_handle().window_id();
            OVERLAY.with(|o| o.borrow_mut().remove(&id));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_0()
}

/// Writes `window-<n>.png` for every open window and `snapshot.log`.
fn capture(cx: &mut App) {
    #[cfg(all(target_os = "macos", feature = "snapshot"))]
    stop_recording();
    let Some(config) = config() else {
        return;
    };
    let mut written = Vec::new();
    let mut frames = String::new();
    let mut notes = String::new();
    let main: Vec<_> = crate::workbench::session::workbenches(cx)
        .iter()
        .map(|(_, handle)| handle.window_id())
        .collect();
    for (index, handle) in cx.windows().into_iter().enumerate() {
        let name = format!("window-{index}.png");
        let path = config.output.join(&name);
        // A fresh frame for `write_image`, every view repainted; the second
        // takes in what the first's focus changes asked for.
        #[cfg(target_os = "macos")]
        {
            let _ = handle.update(cx, |_, window, _| window.refresh());
            draw_frame(handle, cx);
            draw_frame(handle, cx);
        }
        let outcome = handle.update(cx, |_, window, cx| {
            window.refresh();
            let bounds = window.bounds();
            let screen = window
                .display(cx)
                .map(|d| d.bounds().size.height)
                .unwrap_or(bounds.size.height);
            let (x, y) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            // The scripts read screen coordinates y-up, as AppKit has them.
            let y_up = f32::from(screen) - y - h;
            let class = if main.contains(&handle.window_id()) {
                "MainWindow"
            } else {
                "Window"
            };
            let mut frame = format!(
                "frame window-{index} x={x} y={y_up} w={w} h={h} level=0 sheet=false class={class}\n"
            );
            // An open dialog, palette or popover, inside its frame, from the
            // window's top left.
            if let Some(o) = OVERLAY.with(|o| o.borrow().get(&handle.window_id()).copied()) {
                frame.push_str(&format!(
                    "overlay window-{index} x={} y={} w={} h={}\n",
                    f32::from(o.origin.x),
                    f32::from(o.origin.y),
                    f32::from(o.size.width),
                    f32::from(o.size.height)
                ));
            }
            (frame, write_image(window, &path))
        });
        match outcome {
            Ok((frame, Ok(()))) => {
                frames.push_str(&frame);
                written.push(name);
            }
            Ok((frame, Err(error))) => {
                frames.push_str(&frame);
                notes.push_str(&format!("window-{index}: {error}\n"));
            }
            Err(error) => notes.push_str(&format!("window-{index}: {error}\n")),
        }
    }
    let report = format!("captured: {}\n{notes}{frames}", written.join(", "));
    let _ = std::fs::write(config.output.join("snapshot.log"), report);
}

/// The window's next frame, drawn now.
#[cfg(all(target_os = "macos", feature = "snapshot"))]
fn next_image(handle: gpui_kit::AnyWindowHandle, cx: &mut App) -> Option<image::RgbaImage> {
    draw_frame(handle, cx);
    let image = handle.update(cx, |_, window, _| window.render_to_image().ok());
    image.ok().flatten()
}

/// Wait while a dialog slides in, a few seconds at most: `check_kept` would
/// take that for a stale view. Nothing is refreshed, which would mend one.
#[cfg(all(target_os = "macos", feature = "snapshot"))]
async fn hold_still(cx: &mut AsyncApp) {
    let images = |cx: &mut App| -> Vec<_> {
        let mut windows = crate::workbench::session::workbenches(cx);
        windows.retain(|(_, handle)| {
            let dialog = handle.update(cx, |_, window, cx| window.has_active_dialog(cx));
            dialog.unwrap_or(false)
        });
        let images = windows.iter().map(|(_, handle)| next_image(*handle, cx));
        images.map(|i| i.map(|i| i.into_raw())).collect()
    };
    let mut last = cx.update(images);
    if last.is_empty() {
        return;
    }
    for _ in 0..10 {
        sleep(cx, 0.15).await;
        let now = cx.update(images);
        if now == last {
            return;
        }
        last = now;
    }
}

/// With `IMPULSE_SNAPSHOT_CHECK_KEPT` set, after each action: a frame with
/// the views kept as drawn (the chrome's parts, the panes) has to look like
/// one with every view drawn again. Where it doesn't, something changed
/// without notifying the view that shows it: both images are written, and
/// it's reported as a failure. A terminal's pane is left out (its program
/// may write in between), the working rings stand still, and scrollbars
/// don't fade out.
#[cfg(all(target_os = "macos", feature = "snapshot"))]
fn check_kept(cx: &mut App) {
    let Some(config) = config() else {
        return;
    };
    for (workbench, handle) in crate::workbench::session::workbenches(cx) {
        // Settled first: what the last frames asked for is drawn.
        draw_frame(handle, cx);
        let kept = next_image(handle, cx);
        let _ = handle.update(cx, |_, window, _| window.refresh());
        DRAWING_AFRESH.set(true);
        let fresh = next_image(handle, cx);
        DRAWING_AFRESH.set(false);
        let (Some(kept), Some(fresh)) = (kept, fresh) else {
            continue;
        };
        if kept.dimensions() != fresh.dimensions() || kept.as_raw() == fresh.as_raw() {
            continue;
        }
        let (width, height) = kept.dimensions();
        let scale = handle.update(cx, |_, window, _| window.scale_factor());
        let scale = scale.unwrap_or(1.);
        let view = workbench.read(cx);
        let terminal = matches!(view.focused_surface(), Some(Surface::Terminal(_)));
        let sidebar = if view.sidebar_shown {
            view.sidebar_width(cx)
        } else {
            0.
        };
        let metrics = (
            (impulse_kit::chrome::metrics::TITLEBAR_HEIGHT * scale) as u32,
            height - (impulse_kit::chrome::metrics::STATUS_BAR_HEIGHT * scale) as u32,
        );
        let stride = kept.as_raw().len() / height as usize;
        let mut stale: Option<(u32, u32, u32, u32)> = None;
        for y in 0..height {
            let row = y as usize * stride..(y as usize + 1) * stride;
            if kept.as_raw()[row.clone()] == fresh.as_raw()[row] {
                continue;
            }
            let shown = if terminal && (metrics.0..metrics.1).contains(&y) {
                (sidebar * scale) as u32
            } else {
                width
            };
            for x in (0..shown).filter(|&x| kept.get_pixel(x, y) != fresh.get_pixel(x, y)) {
                let (l, t, r, b) = stale.unwrap_or((x, y, x, y));
                stale = Some((l.min(x), t, r.max(x), b.max(y)));
            }
        }
        let Some((left, top, right, bottom)) = stale else {
            continue;
        };
        let count = with_state(|s| s.failures.len());
        for (name, image) in [("kept", &kept), ("fresh", &fresh)] {
            let _ = image.save(config.output.join(format!("stale-{count}-{name}.png")));
        }
        fail(format!(
            "a kept view is stale: {left},{top} to {right},{bottom} (stale-{count}-kept.png), after “{}”",
            with_state(|s| s.current.clone())
        ));
    }
}

/// The window's last drawn frame (`draw_frame`), rendered by its Metal
/// renderer into a texture and never presented: at the backing scale (2x
/// on a Retina screen), the GPUI content view only (a system titlebar, as
/// the Component Gallery's, isn't in it, as on X11).
#[cfg(all(target_os = "macos", feature = "snapshot"))]
fn render_image(window: &Window, path: &Path) -> Result<(), String> {
    let image = window
        .render_to_image()
        .map_err(|e| format!("render_to_image: {e:#}"))?;
    image
        .save(path)
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(all(target_os = "macos", not(feature = "snapshot")))]
fn render_image(_: &Window, _: &Path) -> Result<(), String> {
    Err(
        "no image: macOS window images need impulse-app's snapshot feature \
         (cargo build -p impulse-app -p impulse-cli --features impulse-app/snapshot)"
            .into(),
    )
}

fn write_image(window: &Window, path: &Path) -> Result<(), String> {
    let run = |program: &str, args: &[String]| -> Result<(), String> {
        let output = std::process::Command::new(program)
            .args(args)
            .output()
            .map_err(|e| format!("{program}: {e}"))?;
        if output.status.success() && path.exists() {
            Ok(())
        } else {
            Err(format!(
                "{program} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ))
        }
    };
    let path_arg = path.to_string_lossy().into_owned();
    match native(window) {
        Some(raw_window_handle::RawWindowHandle::Xcb(handle)) => run(
            "import",
            &[
                "-window".into(),
                handle.window.get().to_string(),
                format!("png:{path_arg}"),
            ],
        ),
        Some(raw_window_handle::RawWindowHandle::Xlib(handle)) => run(
            "import",
            &[
                "-window".into(),
                handle.window.to_string(),
                format!("png:{path_arg}"),
            ],
        ),
        #[cfg(target_os = "macos")]
        Some(raw_window_handle::RawWindowHandle::AppKit(_)) => render_image(window, path),
        Some(_) => Err("window images need X11 or macOS (Wayland can't be read)".into()),
        None => Err("no native window".into()),
    }
}

/// The AppKit calls, through objc's `Message` rather than its `msg_send!`,
/// whose expansion asks for a `cargo-clippy` feature it doesn't declare.
#[cfg(target_os = "macos")]
mod mac {
    use objc::runtime::{Class, Object, Sel, BOOL, NO, YES};
    use objc::{Message as _, MessageArguments};

    /// `[receiver selector…]`. Safety: the selector and its argument and
    /// return types are AppKit's own.
    unsafe fn send<A: MessageArguments, R: 'static>(
        receiver: *mut Object,
        selector: &str,
        args: A,
    ) -> R {
        (*receiver)
            .send_message(Sel::register(selector), args)
            .expect(selector)
    }

    fn shared(class: &str, selector: &str) -> Option<*mut Object> {
        let class = Class::get(class)?;
        let object: *mut Object =
            unsafe { class.send_message(Sel::register(selector), ()) }.ok()?;
        (!object.is_null()).then_some(object)
    }

    /// Puts the view's window on screen behind the other windows of its
    /// level, neither key nor main.
    pub fn order_back(view: *mut std::ffi::c_void) {
        unsafe {
            let window: *mut Object = send(view as *mut Object, "window", ());
            if !window.is_null() {
                let _: () = send(window, "orderBack:", (std::ptr::null_mut::<Object>(),));
            }
        }
    }

    /// Tells macOS the run is work the user asked for, until the process
    /// ends, so App Nap doesn't throttle an app none of whose windows is
    /// visible (`NSActivityUserInitiatedAllowingIdleSystemSleep`).
    pub fn begin_activity() {
        const USER_INITIATED_ALLOWING_IDLE_SYSTEM_SLEEP: u64 = 0x00FF_FFFF & !(1 << 20);
        let (Some(info), Some(string)) = (
            shared("NSProcessInfo", "processInfo"),
            Class::get("NSString"),
        ) else {
            return;
        };
        unsafe {
            let reason: *mut Object = string
                .send_message(
                    Sel::register("stringWithUTF8String:"),
                    (c"Impulse headless snapshot".as_ptr(),),
                )
                .expect("stringWithUTF8String:");
            let activity: *mut Object = send(
                info,
                "beginActivityWithOptions:reason:",
                (USER_INITIATED_ALLOWING_IDLE_SYSTEM_SLEEP, reason),
            );
            // Held for the rest of the run.
            let _: *mut Object = send(activity, "retain", ());
        }
    }

    /// Every window of the app, shown or not: fully transparent and letting
    /// clicks through. When the app has become the active one, it steps
    /// back, and this says so.
    pub fn conceal() -> bool {
        let Some(app) = shared("NSApplication", "sharedApplication") else {
            return false;
        };
        unsafe {
            let windows: *mut Object = send(app, "windows", ());
            let count: usize = send(windows, "count", ());
            for i in 0..count {
                let window: *mut Object = send(windows, "objectAtIndex:", (i,));
                let alpha: f64 = send(window, "alphaValue", ());
                if alpha != 0.0 {
                    let _: () = send(window, "setAlphaValue:", (0.0f64,));
                }
                let ignores: BOOL = send(window, "ignoresMouseEvents", ());
                if ignores == NO {
                    let _: () = send(window, "setIgnoresMouseEvents:", (YES,));
                }
            }
            let active: BOOL = send(app, "isActive", ());
            if active != NO {
                let _: () = send(app, "deactivate", ());
                return true;
            }
        }
        false
    }
}
