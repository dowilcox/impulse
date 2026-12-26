//! Impulse desktop application on GPUI, for macOS and Linux.
//!
//! `impulse-app [--theme <id>] [--cwd <dir>] [--run <command>]... [--open <file>]... [--trust]`
//! (`--install-lsp-servers` installs the managed language servers and
//! quits; debug builds take `debug_snapshot`'s `--impulse-snapshot` flags)

mod agents;
mod control;
#[cfg(debug_assertions)]
mod debug_snapshot;
mod editor;
mod git;
mod settings;
mod tasks;
mod terminal;
mod ui;
mod util;
mod workbench;

use std::borrow::Cow;

// GPUI's test-support (`Window::render_to_image` for the macOS snapshots'
// window images) stays out of release builds.
#[cfg(all(feature = "snapshot", not(debug_assertions)))]
compile_error!("the snapshot feature is for debug builds only (debug_snapshot.rs)");

use gpui_kit::{
    px, size, App, AppContext, AssetSource, Bounds, SharedString, TitlebarOptions, WindowBounds,
    WindowOptions,
};

/// Icons from the vendored lucide set, by name (`icons/<name>.svg`), with
/// Impulse's own in the same style (`settings::resources::own_icon`), and the
/// material file icons (`material/<file>.svg`).
struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        let resources = settings::resources::get();
        let file = if let Some(name) = path.strip_prefix("material/") {
            resources.material.join(name)
        } else if let Some(name) = path.strip_prefix("icons/") {
            if let Some(svg) = settings::resources::own_icon(name) {
                return Ok(Some(Cow::Borrowed(svg)));
            }
            resources.lucide.join(name)
        } else {
            return gpui_kit::assets::Assets.load(path);
        };
        match std::fs::read(file) {
            Ok(bytes) => Ok(Some(Cow::Owned(bytes))),
            // The completion menu's kind icons (vendored GPUI Kit's), then
            // GPUI Kit's own (menus, dialogs).
            Err(_) => match gpui_kit::component::input::CompletionIconAssets.load(path)? {
                Some(bytes) => Ok(Some(bytes)),
                None => gpui_kit::assets::Assets.load(path),
            },
        }
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        gpui_kit::assets::Assets.list(path)
    }
}

/// The same bundled fonts on every platform, so text looks the same
/// everywhere: Inter for the chrome (SF Pro can't ship on Linux) and
/// JetBrains Mono, the default terminal font. Each comes with its italic
/// faces: GPUI doesn't slant a face itself, so without them italic text
/// (preview tabs, a terminal's italic cells) would draw upright.
fn bundled_fonts() -> Vec<Cow<'static, [u8]>> {
    let fonts = &settings::resources::get().fonts;
    [
        "inter/Inter-Regular.ttf",
        "inter/Inter-Italic.ttf",
        "inter/Inter-Medium.ttf",
        "inter/Inter-MediumItalic.ttf",
        "inter/Inter-SemiBold.ttf",
        "inter/Inter-SemiBoldItalic.ttf",
        "jetbrains-mono/JetBrainsMono-Regular.ttf",
        "jetbrains-mono/JetBrainsMono-Italic.ttf",
        "jetbrains-mono/JetBrainsMono-Bold.ttf",
        "jetbrains-mono/JetBrainsMono-BoldItalic.ttf",
    ]
    .iter()
    .filter_map(|name| std::fs::read(fonts.join(name)).ok().map(Cow::Owned))
    .collect()
}

pub struct Args {
    /// A theme for this run, instead of `color_scheme`.
    pub theme: Option<String>,
    pub cwd: String,
    pub commands: Vec<String>,
    /// Files to open in editor tabs; the last one has the focus.
    pub open: Vec<String>,
    /// Trust the folder without asking (for scripted runs).
    pub trust: bool,
    /// The trusted folders: `trusted-folders.json` in the data directory
    /// (`impulse-dev` for debug builds, as for the Swift dev build).
    pub trust_store: std::sync::Arc<impulse_kit::trust::WorkspaceTrust>,
    /// A saved window to bring back instead of the default one.
    pub session: Option<impulse_kit::session::SessionWindow>,
}

/// The arguments, and whether any asked for a particular folder, command
/// or file (then the saved session isn't restored).
/// What a launch asked for beyond restoring the session: a folder
/// (`--cwd`), commands (`--run`) and files (`--open`).
struct Launch {
    cwd: Option<String>,
    commands: Vec<String>,
    open: Vec<String>,
}

fn parse_args() -> (Args, Launch) {
    let mut args = Args {
        theme: None,
        // A launch from Finder, the Dock or a desktop entry starts in `/`,
        // which isn't a folder anyone means to work in: start at home then,
        // as the Swift app does.
        cwd: std::env::current_dir()
            .ok()
            .filter(|p| p.parent().is_some())
            .unwrap_or_else(crate::workbench::workspace::home)
            .to_string_lossy()
            .into_owned(),
        commands: Vec::new(),
        open: Vec::new(),
        trust: false,
        session: None,
        trust_store: std::sync::Arc::new(impulse_kit::trust::WorkspaceTrust::new(Some(
            impulse_kit::paths::trusted_folders_file(cfg!(debug_assertions)),
        ))),
    };
    let mut cwd_given = false;
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        if flag == "--trust" {
            args.trust = true;
            continue;
        }
        // A path on its own (the desktop entry's %F, `impulse-app file`): a
        // folder to work in, or a file to open, made absolute so another
        // instance can take it.
        if !flag.starts_with("--") {
            let path = std::path::Path::new(&flag);
            let path = if path.is_absolute() {
                path.to_path_buf()
            } else {
                std::env::current_dir().unwrap_or_default().join(path)
            };
            if path.is_dir() {
                cwd_given = true;
                args.cwd = path.to_string_lossy().into_owned();
            } else {
                args.open.push(path.to_string_lossy().into_owned());
            }
            continue;
        }
        // The snapshot flags without a value (`debug_snapshot`).
        if flag == "--impulse-snapshot-no-lsp" || flag == "--impulse-snapshot-persist" {
            continue;
        }
        match (flag.as_str(), it.next()) {
            ("--theme", Some(v)) => args.theme = Some(v),
            ("--cwd", Some(v)) => {
                cwd_given = true;
                args.cwd = v
            }
            ("--run", Some(v)) => args.commands.push(v),
            ("--open", Some(v)) => args.open.push(v),
            _ => {}
        }
    }
    workbench::trust::share_trust(args.trust_store.clone());
    let launch = Launch {
        cwd: cwd_given.then(|| args.cwd.clone()),
        commands: args.commands.clone(),
        open: args.open.clone(),
    };
    (args, launch)
}

/// `path` from the launch's folder, when it's relative.
#[cfg(target_os = "linux")]
fn absolute(cwd: &str, path: &str) -> String {
    let path = std::path::Path::new(path);
    if path.is_absolute() {
        path.to_string_lossy().into_owned()
    } else {
        std::path::Path::new(cwd)
            .join(path)
            .to_string_lossy()
            .into_owned()
    }
}

fn main() {
    env_logger::init();
    // Install the managed language servers and quit (the smoke checks;
    // the Swift app's flag).
    if std::env::args().any(|a| a == "--install-lsp-servers") {
        match impulse_lsp::managed::install() {
            Ok(bin) => println!("Installed the language servers in {}", bin.display()),
            Err(error) => {
                eprintln!("Error: {error}");
                std::process::exit(1);
            }
        }
        return;
    }
    #[cfg(debug_assertions)]
    debug_snapshot::configure();
    // The login shell's PATH and variables (shell::login), captured off the
    // main thread from the start, and once for the whole app: git commands
    // take the same PATH. Completions, Agent Integration and Pi's folder then
    // never wait for a shell's startup files.
    impulse_git::cli::use_login_path(impulse_kit::shell::login::login_path);
    let _ = std::thread::Builder::new()
        .name("impulse-login-path".into())
        .spawn(impulse_kit::completion::input::warm_cache);
    #[allow(unused_mut)]
    let (mut args, launch) = parse_args();
    #[cfg(debug_assertions)]
    if let Some(config) = debug_snapshot::config() {
        if let Some(cwd) = config.cwd.clone() {
            args.cwd = cwd;
        }
        // Folders aren't asked about in snapshots unless an action wants it
        // (`trust-on`).
        args.trust_store.set_enabled(false);
    }
    // An Impulse already running takes this launch (Linux; macOS runs one
    // app per bundle itself). Not for snapshots, which run on their own.
    #[cfg(target_os = "linux")]
    {
        #[cfg(debug_assertions)]
        let snapshot = debug_snapshot::is_active();
        #[cfg(not(debug_assertions))]
        let snapshot = false;
        if !snapshot {
            let request = workbench::instance::Request {
                cwd: launch.cwd.clone(),
                open: launch.open.iter().map(|p| absolute(&args.cwd, p)).collect(),
                commands: launch.commands.clone(),
            };
            if workbench::instance::forward(&request) {
                return;
            }
            workbench::instance::listen();
        }
    }
    let app = gpui_kit::application().with_assets(Assets);
    // A snapshot on the Mac is an accessory app: no Dock icon (none to
    // bounce), menu bar or place in the app switcher, so nothing of it shows
    // and it can't be switched to by accident (`debug_snapshot`).
    #[cfg(all(debug_assertions, target_os = "macos"))]
    let app = if debug_snapshot::is_active() {
        app.with_windowing(gpui_kit::WindowingRequest::Headless)
    } else {
        app
    };
    // Files the system asks to open (Finder, the Dock): in the front window.
    app.on_open_urls(|urls| {
        let open: Vec<String> = urls
            .iter()
            .filter_map(|url| url.strip_prefix("file://"))
            .map(|path| impulse_kit::uri::uri_to_file_path(&format!("file://{path}")))
            .collect();
        if !open.is_empty() {
            workbench::instance::send(workbench::instance::Request {
                open,
                ..Default::default()
            });
        }
    });
    app.run(move |cx: &mut App| {
        gpui_kit::init(cx);
        ui::links::init(cx);
        settings::base_rules::register();
        settings::store::SettingsStore::init(cx);
        settings::display_options::init(cx);
        settings::theme_watch::init(cx);
        workbench::bind_keys(cx);
        editor::keys::bind_keys(cx);
        editor::vim::bind_keys(cx);
        terminal::view::bind_keys(cx);
        ui::palette::bind_keys(cx);
        terminal::command_editor::bind_keys(cx);
        cx.text_system()
            .add_fonts(bundled_fonts())
            .expect("bundled fonts");
        settings::fonts::init(cx);
        let settings = settings::store::SettingsStore::get(cx).clone();
        workbench::commands::bind_keys(&settings, cx);
        workbench::commands::rebind_on_change(cx);
        workbench::menus::init(cx);
        workbench::session::init(cx);
        settings::notification_sound::preview_on_change(cx);
        terminal::quick_terminal::init(cx);
        git::repository_state::start_auto_fetch(cx);
        settings::update_check::start(cx);
        control::server::start(cx, control::commands::dispatch);
        workbench::instance::serve(cx);
        cx.on_app_quit(|cx| {
            control::server::stop();
            #[cfg(target_os = "linux")]
            workbench::instance::stop();
            terminal::shell_launch::remove_private_dir();
            let servers = workbench::trust::shutdown_servers(cx);
            // Polled once the windows are gone, every terminal closed with
            // them: their shells hang up together, so quitting waits for the
            // slowest rather than all of them in turn. It blocks past
            // GPUI's quit timeout on purpose, as a shell ignoring SIGHUP
            // is killed only then.
            async move {
                let terminals = async { impulse_terminal::wait_for_closed_terminals() };
                futures::future::join(servers, terminals).await;
            }
        })
        .detach();
        // The saved session comes back even when launched to open
        // something, which then opens on top of it (as the Swift app
        // does): otherwise the next quit would save over it.
        let saved = workbench::session::saved(cx);
        // A snapshot opens its own session file, or the default window.
        #[cfg(debug_assertions)]
        let saved = match debug_snapshot::is_active() {
            true => debug_snapshot::session(cx),
            false => saved,
        };
        let mut front = None;
        match saved {
            Some(state) => {
                let active = state.active_window_index.unwrap_or(0).max(0) as usize;
                for (index, window) in state.windows.into_iter().enumerate() {
                    let opened = open_main_window(
                        Args {
                            session: Some(window),
                            theme: args.theme.clone(),
                            cwd: args.cwd.clone(),
                            commands: Vec::new(),
                            open: Vec::new(),
                            trust: args.trust,
                            trust_store: args.trust_store.clone(),
                        },
                        cx,
                    );
                    if index == active {
                        front = opened;
                    }
                }
                let target =
                    front.or_else(|| workbench::session::workbenches(cx).first().map(|w| w.1));
                if let Some(workbench) = target.and_then(|handle| {
                    workbench::session::workbenches(cx)
                        .into_iter()
                        .find(|(_, h)| *h == handle)
                        .map(|(w, _)| w)
                }) {
                    let _ = target.map(|handle| {
                        handle.update(cx, |_, window, cx| {
                            workbench.update(cx, |workbench, cx| {
                                workbench.apply_launch(
                                    launch.cwd.clone(),
                                    launch.commands.clone(),
                                    launch.open.clone(),
                                    window,
                                    cx,
                                )
                            })
                        })
                    });
                }
            }
            None => {
                // No session: the files that were open last time
                // (`open_files`, as the Swift app reopens them).
                let reopen: Vec<String> = if launch.open.is_empty()
                    && settings::store::SettingsStore::get(cx).restore_session
                {
                    settings::store::SettingsStore::get(cx)
                        .open_files
                        .iter()
                        .filter(|p| std::path::Path::new(p).is_file())
                        .cloned()
                        .collect()
                } else {
                    Vec::new()
                };
                #[cfg(debug_assertions)]
                let reopen = if debug_snapshot::is_active() {
                    Vec::new()
                } else {
                    reopen
                };
                let mut args = args;
                args.open.extend(reopen);
                open_main_window(args, cx);
            }
        }
        #[cfg(debug_assertions)]
        if debug_snapshot::is_active() {
            // Never the active app: keys meant for another stay there.
            return debug_snapshot::run(cx);
        }
        cx.activate(true);
        // The window that was in front at quit comes to the front again.
        if let Some(front) = front {
            let _ = front.update(cx, |_, window, _| window.activate_window());
        }
    });
}

/// `gpui_kit::open_window`, but in a debug build's snapshot on macOS the
/// window never shows on screen (`debug_snapshot::open_window`). Every
/// window Impulse opens goes through here.
pub fn open_window<V: gpui_kit::Render>(
    options: WindowOptions,
    cx: &mut App,
    build: impl FnOnce(&mut gpui_kit::Window, &mut App) -> gpui_kit::Entity<V>,
) -> gpui_kit::Result<(gpui_kit::AnyWindowHandle, gpui_kit::Entity<V>)> {
    #[cfg(debug_assertions)]
    if debug_snapshot::is_active() {
        return debug_snapshot::open_window(options, cx, build);
    }
    gpui_kit::open_window(options, cx, build)
}

/// A main window, sized from the settings, or where a restored one was.
pub fn open_main_window(args: Args, cx: &mut App) -> Option<gpui_kit::AnyWindowHandle> {
    let settings = settings::store::SettingsStore::get(cx);
    let (width, height) = (settings.window_width as f32, settings.window_height as f32);
    let saved = args
        .session
        .as_ref()
        .and_then(|s| s.frame.as_deref())
        .and_then(|frame| workbench::session::saved_bounds(frame, cx));
    #[allow(unused_mut)]
    let mut bounds =
        saved.unwrap_or_else(|| Bounds::centered(None, size(px(width), px(height)), cx));
    // Snapshots are the same size run to run, at the screen's top left.
    #[cfg(debug_assertions)]
    if let Some(config) = debug_snapshot::config() {
        bounds = Bounds::new(
            gpui_kit::point(px(0.), px(0.)),
            size(px(config.size.0), px(config.size.1)),
        );
    }
    let opened = open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Impulse".into()),
                appears_transparent: true,
                // The close button's 14-point frame, from the window's top
                // left: where AppKit puts it in the Swift app's window (a
                // transparent titlebar sized by a compact toolbar).
                traffic_light_position: Some(gpui_kit::point(px(12.), px(13.))),
            }),
            // Impulse's own titlebar is the frame (window_frame.rs); a
            // window manager that won't allow it decorates the window.
            window_decorations: cfg!(target_os = "linux")
                .then_some(gpui_kit::WindowDecorations::Client),
            // On macOS too the titlebar's empty stretches move the window
            // (window_frame.rs), so dragging or double-clicking a tab doesn't.
            app_owns_titlebar_drag: cfg!(target_os = "macos"),
            // The desktop entry's name (impulse.desktop): docks and window
            // switchers show its icon (Wayland's app_id, X11's WM_CLASS).
            app_id: Some("impulse".into()),
            ..Default::default()
        },
        cx,
        |window, cx| cx.new(|cx| workbench::Workbench::new(args, window, cx)),
    );
    match opened {
        Ok((handle, _)) => Some(handle),
        Err(error) => {
            log::error!("couldn't open a window: {error}");
            None
        }
    }
}
