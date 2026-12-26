//! The system's display options the app follows, as the Swift app does:
//! Increase Contrast strengthens the chrome's own colors
//! (`ChromePalette::new`'s `increase_contrast`; Swift's `ChromePalette`
//! reads `accessibilityDisplayShouldIncreaseContrast` and re-applies the
//! theme when it changes), Reduce Motion stops spinners
//! (`App::reduce_motion`), and System Appearance reports the OS light/dark
//! preference (`SystemAppearance`) so automatic appearance mode can follow it.
//! On macOS they're read from AppKit (`NSWorkspace` and `NSGlobalDomain`'s
//! `AppleInterfaceStyle`); on Linux, from the XDG Desktop Portal
//! (`org.freedesktop.portal.Settings`) and GNOME's `gsettings`, alongside
//! AT-SPI's `org.a11y.Status.ScreenReaderEnabled` so `screen_reader_active`
//! distinguishes an active screen reader from `IsEnabled` alone. Where neither
//! is available, Increase Contrast and Reduce Motion are off and System
//! Appearance defaults to dark.
//!
//! Windows observe the `IncreaseContrast` and `SystemAppearance` globals to
//! rebuild their palette.

#[cfg(any(not(target_os = "macos"), test))]
use std::sync::atomic::AtomicU8;
use std::sync::atomic::Ordering;
#[cfg(not(target_os = "macos"))]
use std::sync::Arc;

use gpui_kit::{App, Global};

pub struct IncreaseContrast(pub bool);

impl Global for IncreaseContrast {}

/// Whether the chrome should use its stronger colors.
pub fn increase_contrast(cx: &App) -> bool {
    cx.try_global::<IncreaseContrast>().is_some_and(|c| c.0)
}

/// The OS's light/dark appearance preference.
pub struct SystemAppearance {
    pub is_light: bool,
}

impl Global for SystemAppearance {}

/// Whether the OS currently prefers a light appearance.
pub fn system_is_light(cx: &App) -> bool {
    cx.try_global::<SystemAppearance>()
        .is_some_and(|a| a.is_light)
}

/// Reduce Motion, for drawing code without the app at hand.
static REDUCE_MOTION: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether spinners and other non-essential animation stay still.
pub fn reduce_motion() -> bool {
    REDUCE_MOTION.load(Ordering::Relaxed)
}

#[cfg(any(not(target_os = "macos"), test))]
const SCREEN_READER_UNKNOWN: u8 = 0;
#[cfg(any(not(target_os = "macos"), test))]
const SCREEN_READER_DISABLED: u8 = 1;
#[cfg(any(not(target_os = "macos"), test))]
const SCREEN_READER_ENABLED: u8 = 2;

#[cfg(any(not(target_os = "macos"), test))]
fn screen_reader_state_from_option(enabled: Option<bool>) -> u8 {
    match enabled {
        None => SCREEN_READER_UNKNOWN,
        Some(false) => SCREEN_READER_DISABLED,
        Some(true) => SCREEN_READER_ENABLED,
    }
}

#[cfg(any(not(target_os = "macos"), test))]
fn linux_screen_reader_allows_active(state: u8) -> bool {
    state != SCREEN_READER_DISABLED
}

#[cfg(any(not(target_os = "macos"), test))]
fn apply_linux_screen_reader_state(slot: &AtomicU8, next: u8) -> bool {
    let prev = slot.swap(next, Ordering::Relaxed);
    linux_screen_reader_allows_active(prev) != linux_screen_reader_allows_active(next)
}

/// Linux AT-SPI `org.a11y.Status.ScreenReaderEnabled` (distinct from
/// `IsEnabled`, which desktop toolkits and utilities turn on without Orca).
/// Stored as a 3-state `AtomicU8` (`Unknown` / `Disabled` / `Enabled`) so
/// missing `gdbus`/`gsettings` or slow startup timeouts fail open instead of
/// disabling AccessKit de-caching and terminal `AccessibleText`.
#[cfg(not(target_os = "macos"))]
static LINUX_SCREEN_READER_STATE: AtomicU8 = AtomicU8::new(SCREEN_READER_UNKNOWN);

/// Whether an assistive screen reader is actively attached to `window`.
#[cfg(target_os = "macos")]
pub(crate) fn screen_reader_active(window: &gpui_kit::Window) -> bool {
    window.is_a11y_active()
}

/// Whether an assistive screen reader is actively attached to `window`.
///
/// On Linux (`accesskit_unix`), `window.is_a11y_active()` becomes `true`
/// whenever `org.a11y.Status.IsEnabled` is `true` (enabled by toolkits, zoom,
/// and password managers even with no screen reader running), so we also check
/// `ScreenReaderEnabled` and fail open when its state is unknown.
#[cfg(not(target_os = "macos"))]
pub(crate) fn screen_reader_active(window: &gpui_kit::Window) -> bool {
    window.is_a11y_active()
        && linux_screen_reader_allows_active(LINUX_SCREEN_READER_STATE.load(Ordering::Relaxed))
}

#[cfg(any(not(target_os = "macos"), test))]
const BIT_INCREASE_CONTRAST: u8 = 1 << 0;
#[cfg(any(not(target_os = "macos"), test))]
const BIT_REDUCE_MOTION: u8 = 1 << 1;
#[cfg(any(not(target_os = "macos"), test))]
const BIT_SYSTEM_IS_LIGHT: u8 = 1 << 2;

/// The display options, as bits (1: increase contrast, 2: reduce motion, 4: light appearance).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Options {
    increase_contrast: bool,
    reduce_motion: bool,
    system_is_light: bool,
}

#[cfg(any(not(target_os = "macos"), test))]
impl Options {
    fn bits(self) -> u8 {
        let mut bits = 0u8;
        if self.increase_contrast {
            bits |= BIT_INCREASE_CONTRAST;
        }
        if self.reduce_motion {
            bits |= BIT_REDUCE_MOTION;
        }
        if self.system_is_light {
            bits |= BIT_SYSTEM_IS_LIGHT;
        }
        bits
    }

    fn from_bits(bits: u8) -> Self {
        Options {
            increase_contrast: bits & BIT_INCREASE_CONTRAST != 0,
            reduce_motion: bits & BIT_REDUCE_MOTION != 0,
            system_is_light: bits & BIT_SYSTEM_IS_LIGHT != 0,
        }
    }
}

/// Read the options and follow their changes.
pub fn init(cx: &mut App) {
    #[cfg(not(target_os = "macos"))]
    follow_screen_reader(cx);

    let Some(options) = read() else {
        cx.set_global(IncreaseContrast(false));
        cx.set_global(SystemAppearance { is_light: false });
        return;
    };
    apply(options, cx);
    // Followed off the main thread, which only hears of changes.
    let (changed, changes) = async_channel::unbounded();
    follow(options, changed);
    cx.spawn(async move |cx| {
        while let Ok(options) = changes.recv().await {
            cx.update(|cx| apply(options, cx));
        }
    })
    .detach();
}

fn apply(options: Options, cx: &mut App) {
    if increase_contrast(cx) != options.increase_contrast || !cx.has_global::<IncreaseContrast>() {
        cx.set_global(IncreaseContrast(options.increase_contrast));
    }
    if system_is_light(cx) != options.system_is_light || !cx.has_global::<SystemAppearance>() {
        cx.set_global(SystemAppearance {
            is_light: options.system_is_light,
        });
    }
    if cx.reduce_motion() != options.reduce_motion {
        REDUCE_MOTION.store(options.reduce_motion, Ordering::Relaxed);
        cx.set_reduce_motion(options.reduce_motion);
        cx.refresh_windows();
    }
}

/// Match the macOS window's `NSWindow.appearance` (titlebar, traffic lights,
/// menus, scrollbars) to the active theme's lightness.
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
pub fn sync_window_appearance(window: &gpui_kit::Window, is_light: bool) {
    use objc::runtime::{Class, Object};
    use objc::{msg_send, sel, sel_impl};

    let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else {
        return;
    };
    let raw_window_handle::RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return;
    };
    objc::rc::autoreleasepool(|| {
        let (Some(appearance_class), Some(string_class)) =
            (Class::get("NSAppearance"), Class::get("NSString"))
        else {
            return;
        };
        let name_cstr = if is_light {
            c"NSAppearanceNameAqua"
        } else {
            c"NSAppearanceNameDarkAqua"
        };
        // SAFETY: `appkit.ns_view` is the window's live NSView on the main thread;
        // `window`, `stringWithUTF8String:`, `appearanceNamed:`, and `setAppearance:`
        // are standard AppKit/Foundation methods.
        unsafe {
            let ns_view = appkit.ns_view.as_ptr() as *mut Object;
            let ns_window: *mut Object = msg_send![ns_view, window];
            if ns_window.is_null() {
                return;
            }
            let name: *mut Object =
                msg_send![string_class, stringWithUTF8String: name_cstr.as_ptr()];
            if name.is_null() {
                return;
            }
            let appearance: *mut Object = msg_send![appearance_class, appearanceNamed: name];
            if appearance.is_null() {
                return;
            }
            let _: () = msg_send![ns_window, setAppearance: appearance];
        }
    });
}

/// Match the native window appearance to the active theme's lightness.
/// Only needed on macOS; no-op on other platforms.
#[cfg(not(target_os = "macos"))]
pub fn sync_window_appearance(_window: &gpui_kit::Window, _is_light: bool) {}

/// Poll AppKit's flags (cheap property reads) and send what changes.
#[cfg(target_os = "macos")]
fn follow(mut seen: Options, changed: async_channel::Sender<Options>) {
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(2));
        let Some(options) = read().filter(|options| *options != seen) else {
            continue;
        };
        seen = options;
        if changed.send_blocking(options).is_err() {
            return;
        }
    });
}

#[cfg(not(target_os = "macos"))]
fn configure_monitor_command(command: &mut std::process::Command) {
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt as _;
        // SAFETY: prctl is async-signal-safe; it only asks for SIGTERM
        // when the app (the parent) exits.
        unsafe {
            command.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn update_bit(
    shared: &AtomicU8,
    bit: u8,
    set: bool,
    changed: &async_channel::Sender<Options>,
) -> bool {
    let before = if set {
        shared.fetch_or(bit, Ordering::Relaxed)
    } else {
        shared.fetch_and(!bit, Ordering::Relaxed)
    };
    let now = if set { before | bit } else { before & !bit };
    now == before || changed.send_blocking(Options::from_bits(now)).is_ok()
}

/// Follow AT-SPI `org.a11y.Status.ScreenReaderEnabled` off the main thread so
/// `screen_reader_active` never blocks startup and updates windows live.
#[cfg(not(target_os = "macos"))]
fn follow_screen_reader(cx: &mut App) {
    use std::io::BufRead as _;

    let (tx, rx) = async_channel::unbounded::<u8>();
    cx.spawn(async move |cx| {
        while let Ok(state) = rx.recv().await {
            if apply_linux_screen_reader_state(&LINUX_SCREEN_READER_STATE, state) {
                cx.update(|cx| cx.refresh_windows());
            }
        }
    })
    .detach();

    std::thread::spawn(move || {
        let a11y_raw = read_a11y_screen_reader_raw();
        let initial = a11y_raw
            .as_deref()
            .and_then(parse_a11y_screen_reader_get)
            .or_else(read_gsettings_screen_reader);
        if tx
            .send_blocking(screen_reader_state_from_option(initial))
            .is_err()
        {
            return;
        }

        // Only monitor `org.a11y.Bus` when the initial probe succeeded; if the
        // bus name is absent, fall back directly to `gsettings monitor` rather
        // than blocking indefinitely in `gdbus monitor` on an unowned name.
        if a11y_raw.is_some() {
            let mut command = std::process::Command::new("gdbus");
            command.args([
                "monitor",
                "--session",
                "--dest",
                "org.a11y.Bus",
                "--object-path",
                "/org/a11y/bus",
            ]);
            configure_monitor_command(&mut command);
            if let Ok(mut child) = command.spawn() {
                let mut receiver_dropped = false;
                if let Some(stdout) = child.stdout.take() {
                    for line in std::io::BufReader::new(stdout)
                        .lines()
                        .map_while(Result::ok)
                    {
                        let Some(event) = parse_a11y_monitor_line(&line) else {
                            continue;
                        };
                        let state = match event {
                            A11yMonitorEvent::Changed(val) => {
                                screen_reader_state_from_option(Some(val))
                            }
                            A11yMonitorEvent::Invalidated | A11yMonitorEvent::OwnerAppeared => {
                                screen_reader_state_from_option(read_a11y_screen_reader())
                            }
                            A11yMonitorEvent::OwnerLost => {
                                screen_reader_state_from_option(read_gsettings_screen_reader())
                            }
                        };
                        if tx.send_blocking(state).is_err() {
                            receiver_dropped = true;
                            break;
                        }
                    }
                }
                let _ = child.kill();
                let _ = child.wait();
                if receiver_dropped || tx.is_closed() {
                    return;
                }
            }
        }

        // Fallback when `org.a11y.Bus` is unavailable or `gdbus` exited early.
        let mut fallback = std::process::Command::new("gsettings");
        fallback.args([
            "monitor",
            "org.gnome.desktop.a11y.applications",
            "screen-reader-enabled",
        ]);
        configure_monitor_command(&mut fallback);
        let Ok(mut child) = fallback.spawn() else {
            return;
        };
        if let Some(stdout) = child.stdout.take() {
            for line in std::io::BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
            {
                let Some(val) = parse_gsettings_bool(&line) else {
                    continue;
                };
                if tx
                    .send_blocking(screen_reader_state_from_option(Some(val)))
                    .is_err()
                {
                    break;
                }
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    });
}

/// Monitor GNOME `gsettings` keys and the XDG Desktop Portal `SettingChanged`
/// signal, each printing a line as its value changes (rather than polling
/// subprocesses every few seconds). They end with the app.
#[cfg(not(target_os = "macos"))]
fn follow(seen: Options, changed: async_channel::Sender<Options>) {
    use std::io::BufRead as _;

    let shared = Arc::new(AtomicU8::new(seen.bits()));

    // Boolean gsettings monitors.
    let bool_keys = [
        (
            "org.gnome.desktop.a11y.interface",
            "high-contrast",
            BIT_INCREASE_CONTRAST,
            false,
        ),
        (
            "org.gnome.desktop.interface",
            "enable-animations",
            BIT_REDUCE_MOTION,
            true,
        ),
    ];
    for (schema, key, bit, inverted) in bool_keys {
        let (shared, changed) = (shared.clone(), changed.clone());
        std::thread::spawn(move || {
            let mut command = std::process::Command::new("gsettings");
            command.args(["monitor", schema, key]);
            configure_monitor_command(&mut command);
            let Ok(mut child) = command.spawn() else {
                return;
            };
            if let Some(stdout) = child.stdout.take() {
                // "high-contrast: true"
                for line in std::io::BufReader::new(stdout)
                    .lines()
                    .map_while(Result::ok)
                {
                    let on = line.rsplit(':').next().map(str::trim) == Some("true");
                    if !update_bit(&shared, bit, on != inverted, &changed) {
                        break;
                    }
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        });
    }

    // GNOME color-scheme monitor.
    {
        let (shared, changed) = (shared.clone(), changed.clone());
        std::thread::spawn(move || {
            let mut command = std::process::Command::new("gsettings");
            command.args(["monitor", "org.gnome.desktop.interface", "color-scheme"]);
            configure_monitor_command(&mut command);
            let Ok(mut child) = command.spawn() else {
                return;
            };
            if let Some(stdout) = child.stdout.take() {
                // "color-scheme: 'prefer-dark'"
                for line in std::io::BufReader::new(stdout)
                    .lines()
                    .map_while(Result::ok)
                {
                    let Some(is_light) = parse_gsettings_color_scheme(&line) else {
                        continue;
                    };
                    if !update_bit(&shared, BIT_SYSTEM_IS_LIGHT, is_light, &changed) {
                        break;
                    }
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        });
    }

    // XDG Desktop Portal monitor for org.freedesktop.appearance changes.
    {
        let (shared, changed) = (shared.clone(), changed.clone());
        std::thread::spawn(move || {
            let mut command = std::process::Command::new("gdbus");
            command.args([
                "monitor",
                "--session",
                "--dest",
                "org.freedesktop.portal.Desktop",
                "--object-path",
                "/org/freedesktop/portal/desktop",
            ]);
            configure_monitor_command(&mut command);
            let Ok(mut child) = command.spawn() else {
                return;
            };
            if let Some(stdout) = child.stdout.take() {
                for line in std::io::BufReader::new(stdout)
                    .lines()
                    .map_while(Result::ok)
                {
                    let Some(setting) = parse_portal_setting_changed(&line) else {
                        continue;
                    };
                    let keep_going = match setting {
                        PortalSetting::ColorScheme(scheme) => {
                            let is_light =
                                scheme.or_else(read_gsettings_color_scheme).unwrap_or(false);
                            update_bit(&shared, BIT_SYSTEM_IS_LIGHT, is_light, &changed)
                        }
                        PortalSetting::Contrast(high) => {
                            update_bit(&shared, BIT_INCREASE_CONTRAST, high, &changed)
                        }
                    };
                    if !keep_going {
                        break;
                    }
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        });
    }
}

/// Read `AppleInterfaceStyle` from `NSGlobalDomain` in `NSUserDefaults`.
/// Safe to call from any thread; caller must provide an active autorelease pool.
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
unsafe fn read_system_is_light() -> bool {
    use objc::runtime::{Class, Object, BOOL, YES};
    use objc::{msg_send, sel, sel_impl};

    let (Some(defaults_class), Some(string_class)) =
        (Class::get("NSUserDefaults"), Class::get("NSString"))
    else {
        return false;
    };
    let defaults: *mut Object = msg_send![defaults_class, standardUserDefaults];
    if defaults.is_null() {
        return false;
    }
    let domain_name: *mut Object =
        msg_send![string_class, stringWithUTF8String: c"NSGlobalDomain".as_ptr()];
    if domain_name.is_null() {
        return false;
    }
    let domain: *mut Object = msg_send![defaults, persistentDomainForName: domain_name];
    if domain.is_null() {
        return false;
    }
    let key: *mut Object =
        msg_send![string_class, stringWithUTF8String: c"AppleInterfaceStyle".as_ptr()];
    if key.is_null() {
        return false;
    }
    let style: *mut Object = msg_send![domain, objectForKey: key];
    if style.is_null() {
        // macOS omits `AppleInterfaceStyle` in Light mode and sets it to "Dark" in Dark mode.
        return true;
    }
    let is_string: BOOL = msg_send![style, isKindOfClass: string_class];
    if is_string != YES {
        return true;
    }
    let dark: *mut Object = msg_send![string_class, stringWithUTF8String: c"Dark".as_ptr()];
    if dark.is_null() {
        return false;
    }
    let is_dark: BOOL = msg_send![style, isEqualToString: dark];
    is_dark != YES
}

/// The options now, or `None` where the system has none to read.
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
fn read() -> Option<Options> {
    use objc::runtime::{Class, Object, BOOL, YES};
    use objc::{msg_send, sel, sel_impl};

    objc::rc::autoreleasepool(|| {
        let class = Class::get("NSWorkspace")?;
        // SAFETY: `sharedWorkspace` and the BOOL properties are plain getters
        // on AppKit's shared object, which lives for the whole process;
        // `read_system_is_light` runs inside this autorelease pool.
        unsafe {
            let workspace: *mut Object = msg_send![class, sharedWorkspace];
            if workspace.is_null() {
                return None;
            }
            let contrast: BOOL = msg_send![workspace, accessibilityDisplayShouldIncreaseContrast];
            let motion: BOOL = msg_send![workspace, accessibilityDisplayShouldReduceMotion];
            let system_is_light = read_system_is_light();
            Some(Options {
                increase_contrast: contrast == YES,
                reduce_motion: motion == YES,
                system_is_light,
            })
        }
    })
}

#[cfg(any(not(target_os = "macos"), test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PortalSetting {
    /// `Some(true)` = prefer light (2), `Some(false)` = prefer dark (1), `None` = no preference (0).
    ColorScheme(Option<bool>),
    /// `true` = high contrast (1), `false` = normal (0).
    Contrast(bool),
}

#[cfg(any(not(target_os = "macos"), test))]
fn extract_portal_u32(s: &str) -> Option<u32> {
    let mut inner = s.trim();
    loop {
        let prev = inner;
        if let Some(s) = inner.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
            inner = s.trim().trim_end_matches(',').trim();
        } else if let Some(s) = inner.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
            inner = s.trim();
        }
        if inner == prev {
            break;
        }
    }
    let num = if let Some(rest) = inner.strip_prefix("uint32") {
        let trimmed = rest.trim_start();
        if trimmed.len() == rest.len() {
            return None;
        }
        trimmed
    } else {
        inner
    };
    num.parse::<u32>().ok()
}

/// Parse XDG Desktop Portal `org.freedesktop.appearance` `color-scheme`:
/// `1` = prefer dark (`Some(false)`), `2` = prefer light (`Some(true)`),
/// `0` (no preference) or unrecognized = `None`.
#[cfg(any(not(target_os = "macos"), test))]
fn parse_portal_color_scheme(s: &str) -> Option<bool> {
    match extract_portal_u32(s)? {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    }
}

/// Parse XDG Desktop Portal `org.freedesktop.appearance` `contrast`:
/// `1` = high contrast (`Some(true)`), `0` = normal (`Some(false)`),
/// unrecognized = `None`.
#[cfg(any(not(target_os = "macos"), test))]
fn parse_portal_contrast(s: &str) -> Option<bool> {
    match extract_portal_u32(s)? {
        1 => Some(true),
        0 => Some(false),
        _ => None,
    }
}

/// Parse GNOME `org.gnome.desktop.interface color-scheme` output from either
/// `gsettings get` (`'prefer-dark'`) or `gsettings monitor`
/// (`color-scheme: 'prefer-dark'`).
#[cfg(any(not(target_os = "macos"), test))]
fn parse_gsettings_color_scheme(s: &str) -> Option<bool> {
    let raw = s.rsplit(':').next()?.trim();
    let value = raw
        .strip_prefix('\'')
        .and_then(|v| v.strip_suffix('\''))
        .unwrap_or(raw);
    match value {
        "prefer-dark" => Some(false),
        "prefer-light" | "default" => Some(true),
        _ => None,
    }
}

/// Parse a `gdbus monitor` line for `org.freedesktop.portal.Settings.SettingChanged`
/// in the `org.freedesktop.appearance` namespace.
#[cfg(any(not(target_os = "macos"), test))]
fn parse_portal_setting_changed(line: &str) -> Option<PortalSetting> {
    let (_, after_sig) = line.split_once("org.freedesktop.portal.Settings.SettingChanged")?;
    let args = after_sig.trim().strip_prefix('(')?.strip_suffix(')')?;
    let mut parts = args.splitn(3, ',');
    let namespace = parts.next()?.trim().trim_matches(['\'', '"']);
    if namespace != "org.freedesktop.appearance" {
        return None;
    }
    let key = parts.next()?.trim().trim_matches(['\'', '"']);
    let value = parts.next()?.trim();
    match key {
        "color-scheme" => {
            let scheme = match extract_portal_u32(value)? {
                1 => Some(false),
                2 => Some(true),
                0 => None,
                _ => return None,
            };
            Some(PortalSetting::ColorScheme(scheme))
        }
        "contrast" => Some(PortalSetting::Contrast(parse_portal_contrast(value)?)),
        _ => None,
    }
}

#[cfg(any(not(target_os = "macos"), test))]
fn parse_variant_bool(s: &str) -> Option<bool> {
    let mut inner = s.trim();
    if !inner.starts_with('<') || !inner.ends_with('>') {
        return None;
    }
    while let Some(s) = inner.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
        inner = s.trim();
    }
    let val = if let Some(rest) = inner.strip_prefix("boolean") {
        let trimmed = rest.trim_start();
        if trimmed.len() == rest.len() {
            return None;
        }
        trimmed
    } else {
        inner
    };
    match val {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// Parse `gdbus call ... Properties.Get org.a11y.Status ScreenReaderEnabled`
/// output (`(<true>,)`, `(<false>,)`, `(<boolean true>,)`).
#[cfg(any(not(target_os = "macos"), test))]
fn parse_a11y_screen_reader_get(s: &str) -> Option<bool> {
    let mut inner = s.trim();
    if !inner.starts_with('(') || !inner.ends_with(')') {
        return None;
    }
    while let Some(s) = inner.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        inner = s.trim().trim_end_matches(',').trim();
    }
    parse_variant_bool(inner)
}

#[cfg(any(not(target_os = "macos"), test))]
fn split_top_level_commas(s: &str) -> impl Iterator<Item = &str> {
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut depth: usize = 0;
    let mut start = 0;
    let bytes = s.as_bytes();
    let mut idx = 0;
    let mut done = false;

    std::iter::from_fn(move || {
        if done {
            return None;
        }
        while idx < bytes.len() {
            let b = bytes[idx];
            idx += 1;
            if let Some(q) = quote {
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == q {
                    quote = None;
                }
                continue;
            }
            match b {
                b'\'' | b'"' => quote = Some(b),
                b'(' | b'[' | b'{' | b'<' => depth += 1,
                b')' | b']' | b'}' | b'>' => depth = depth.saturating_sub(1),
                b',' if depth == 0 => {
                    let part = &s[start..idx - 1];
                    start = idx;
                    return Some(part);
                }
                _ => {}
            }
        }
        done = true;
        if quote.is_some() || depth != 0 {
            return None;
        }
        Some(&s[start..])
    })
}

/// Parse a `gdbus monitor` line for `org.freedesktop.DBus.Properties.PropertiesChanged`
/// on `org.a11y.Status`:
/// - `Some(Some(val))` when `ScreenReaderEnabled` is in the changed dict,
/// - `Some(None)` when `ScreenReaderEnabled` is only in the invalidated array,
/// - `None` otherwise.
#[cfg(any(not(target_os = "macos"), test))]
fn parse_a11y_screen_reader_changed(line: &str) -> Option<Option<bool>> {
    let (_, after_sig) = line.split_once("org.freedesktop.DBus.Properties.PropertiesChanged")?;
    let args = after_sig.trim().strip_prefix('(')?.strip_suffix(')')?;
    let mut parts = split_top_level_commas(args);
    let iface = parts.next()?.trim().trim_matches(['\'', '"']);
    if iface != "org.a11y.Status" {
        return None;
    }
    let changed_raw = parts.next()?.trim();
    let invalidated_raw = parts.next()?.trim().trim_end_matches(',').trim();
    if parts.next().is_some() {
        return None;
    }

    let changed_dict = changed_raw
        .strip_prefix("@a{sv}")
        .map(str::trim)
        .unwrap_or(changed_raw)
        .strip_prefix('{')?
        .strip_suffix('}')?
        .trim();
    if !changed_dict.is_empty() {
        for entry in split_top_level_commas(changed_dict) {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            let (k, v) = entry.split_once(':')?;
            let key = k.trim().trim_matches(['\'', '"']);
            if key == "ScreenReaderEnabled" {
                return Some(Some(parse_variant_bool(v.trim())?));
            }
        }
    }

    let invalidated_arr = invalidated_raw
        .strip_prefix("@as")
        .map(str::trim)
        .unwrap_or(invalidated_raw)
        .strip_prefix('[')?
        .strip_suffix(']')?
        .trim();
    if !invalidated_arr.is_empty() {
        for item in split_top_level_commas(invalidated_arr) {
            let key = item.trim().trim_matches(['\'', '"']);
            if key == "ScreenReaderEnabled" {
                return Some(None);
            }
        }
    }

    None
}

#[cfg(any(not(target_os = "macos"), test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum A11yMonitorEvent {
    Changed(bool),
    Invalidated,
    OwnerAppeared,
    OwnerLost,
}

#[cfg(any(not(target_os = "macos"), test))]
fn parse_a11y_monitor_line(line: &str) -> Option<A11yMonitorEvent> {
    if let Some(change) = parse_a11y_screen_reader_changed(line) {
        return Some(match change {
            Some(val) => A11yMonitorEvent::Changed(val),
            None => A11yMonitorEvent::Invalidated,
        });
    }
    if line.contains("is now owned by") {
        return Some(A11yMonitorEvent::OwnerAppeared);
    }
    if line.contains("does not have an owner") {
        return Some(A11yMonitorEvent::OwnerLost);
    }
    None
}

/// Parse a boolean value from `gsettings get` (`true`/`false`) or
/// `gsettings monitor` (`key: true`/`key: false`).
#[cfg(any(not(target_os = "macos"), test))]
fn parse_gsettings_bool(s: &str) -> Option<bool> {
    match s.rsplit(':').next()?.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

#[cfg(not(target_os = "macos"))]
fn read_gsettings_screen_reader() -> Option<bool> {
    read_gsettings_raw(
        "org.gnome.desktop.a11y.applications",
        "screen-reader-enabled",
    )
    .as_deref()
    .and_then(parse_gsettings_bool)
}

#[cfg(not(target_os = "macos"))]
fn read_a11y_screen_reader_raw() -> Option<String> {
    let output = std::process::Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--timeout",
            "1",
            "--dest",
            "org.a11y.Bus",
            "--object-path",
            "/org/a11y/bus",
            "--method",
            "org.freedesktop.DBus.Properties.Get",
            "org.a11y.Status",
            "ScreenReaderEnabled",
        ])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(not(target_os = "macos"))]
fn read_a11y_screen_reader() -> Option<bool> {
    read_a11y_screen_reader_raw()
        .as_deref()
        .and_then(parse_a11y_screen_reader_get)
        .or_else(read_gsettings_screen_reader)
}

#[cfg(not(target_os = "macos"))]
fn read_portal_raw(key: &str) -> Option<String> {
    let output = std::process::Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--timeout",
            "1",
            "--dest",
            "org.freedesktop.portal.Desktop",
            "--object-path",
            "/org/freedesktop/portal/desktop",
            "--method",
            "org.freedesktop.portal.Settings.Read",
            "org.freedesktop.appearance",
            key,
        ])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(not(target_os = "macos"))]
fn read_gsettings_raw(schema: &str, key: &str) -> Option<String> {
    let output = std::process::Command::new("gsettings")
        .args(["get", schema, key])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(not(target_os = "macos"))]
fn read_gsettings_color_scheme() -> Option<bool> {
    read_gsettings_raw("org.gnome.desktop.interface", "color-scheme")
        .and_then(|s| parse_gsettings_color_scheme(&s))
}

#[cfg(not(target_os = "macos"))]
fn read() -> Option<Options> {
    let gsettings_bool = |schema: &str, key: &str| -> Option<bool> {
        read_gsettings_raw(schema, key).map(|s| s.trim() == "true")
    };

    let gsettings_contrast = gsettings_bool("org.gnome.desktop.a11y.interface", "high-contrast");
    let animations = gsettings_bool("org.gnome.desktop.interface", "enable-animations");

    let portal_scheme_raw = read_portal_raw("color-scheme");
    let portal_scheme = portal_scheme_raw
        .as_deref()
        .and_then(parse_portal_color_scheme);
    let gsettings_scheme = if portal_scheme.is_none() {
        read_gsettings_color_scheme()
    } else {
        None
    };

    // If the first portal query failed or timed out, skip the second so startup
    // pays at most one 1s D-Bus timeout.
    let portal_contrast = if gsettings_contrast.is_none() && portal_scheme_raw.is_some() {
        read_portal_raw("contrast")
            .as_deref()
            .and_then(parse_portal_contrast)
    } else {
        None
    };

    if gsettings_contrast.is_none()
        && animations.is_none()
        && portal_scheme_raw.is_none()
        && gsettings_scheme.is_none()
        && portal_contrast.is_none()
    {
        return None;
    }

    Some(Options {
        increase_contrast: gsettings_contrast.or(portal_contrast).unwrap_or(false),
        reduce_motion: animations.is_some_and(|on| !on),
        system_is_light: portal_scheme.or(gsettings_scheme).unwrap_or(false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_portal_color_scheme_values() {
        assert_eq!(parse_portal_color_scheme("(<<uint32 1>>,)"), Some(false));
        assert_eq!(parse_portal_color_scheme("(<<uint32 2>>,)\n"), Some(true));
        assert_eq!(parse_portal_color_scheme("(<<uint32 0>>,)"), None);
        assert_eq!(parse_portal_color_scheme("(<uint32 1>,)"), Some(false));
        assert_eq!(parse_portal_color_scheme("(<uint32 2>,)"), Some(true));
        assert_eq!(parse_portal_color_scheme("(<<uint32 3>>,)"), None);
        assert_eq!(parse_portal_color_scheme("(<<'dark'>>,)"), None);
        assert_eq!(parse_portal_color_scheme("malformed"), None);
        assert_eq!(parse_portal_color_scheme(""), None);
    }

    #[test]
    fn parse_portal_contrast_values() {
        assert_eq!(parse_portal_contrast("(<<uint32 1>>,)"), Some(true));
        assert_eq!(parse_portal_contrast("(<<uint32 0>>,)\n"), Some(false));
        assert_eq!(parse_portal_contrast("(<uint32 1>,)"), Some(true));
        assert_eq!(parse_portal_contrast("(<<uint32 2>>,)"), None);
        assert_eq!(parse_portal_contrast("malformed"), None);
        assert_eq!(parse_portal_contrast(""), None);
    }

    #[test]
    fn parse_gsettings_color_scheme_values() {
        assert_eq!(parse_gsettings_color_scheme("'prefer-dark'"), Some(false));
        assert_eq!(parse_gsettings_color_scheme("'prefer-light'\n"), Some(true));
        assert_eq!(parse_gsettings_color_scheme("'default'"), Some(true));
        assert_eq!(
            parse_gsettings_color_scheme("color-scheme: 'prefer-dark'"),
            Some(false)
        );
        assert_eq!(
            parse_gsettings_color_scheme("color-scheme: 'prefer-light'"),
            Some(true)
        );
        assert_eq!(
            parse_gsettings_color_scheme("color-scheme: 'default'"),
            Some(true)
        );
        assert_eq!(parse_gsettings_color_scheme("'unknown'"), None);
        assert_eq!(parse_gsettings_color_scheme(""), None);
    }

    #[test]
    fn parse_portal_setting_changed_signals() {
        assert_eq!(
            parse_portal_setting_changed(
                "/org/freedesktop/portal/desktop: org.freedesktop.portal.Settings.SettingChanged ('org.freedesktop.appearance', 'color-scheme', <uint32 1>)"
            ),
            Some(PortalSetting::ColorScheme(Some(false)))
        );
        assert_eq!(
            parse_portal_setting_changed(
                "/org/freedesktop/portal/desktop: org.freedesktop.portal.Settings.SettingChanged ('org.freedesktop.appearance', 'color-scheme', <uint32 2>)"
            ),
            Some(PortalSetting::ColorScheme(Some(true)))
        );
        assert_eq!(
            parse_portal_setting_changed(
                "/org/freedesktop/portal/desktop: org.freedesktop.portal.Settings.SettingChanged ('org.freedesktop.appearance', 'color-scheme', <uint32 0>)"
            ),
            Some(PortalSetting::ColorScheme(None))
        );
        assert_eq!(
            parse_portal_setting_changed(
                "/org/freedesktop/portal/desktop: org.freedesktop.portal.Settings.SettingChanged ('org.freedesktop.appearance', 'contrast', <uint32 1>)"
            ),
            Some(PortalSetting::Contrast(true))
        );
        assert_eq!(
            parse_portal_setting_changed(
                "/org/freedesktop/portal/desktop: org.freedesktop.portal.Settings.SettingChanged ('org.freedesktop.appearance', 'contrast', <uint32 0>)"
            ),
            Some(PortalSetting::Contrast(false))
        );
        // Unrelated namespace, key, or signal.
        assert_eq!(
            parse_portal_setting_changed(
                "/org/freedesktop/portal/desktop: org.freedesktop.portal.Settings.SettingChanged ('org.gnome.desktop.interface', 'color-scheme', <'prefer-dark'>)"
            ),
            None
        );
        assert_eq!(
            parse_portal_setting_changed(
                "/org/freedesktop/portal/desktop: org.freedesktop.portal.Settings.SettingChanged ('org.freedesktop.appearance', 'accent-color', <(0.2, 0.5, 0.9)>)"
            ),
            None
        );
        assert_eq!(
            parse_portal_setting_changed(
                "/org/freedesktop/portal/desktop: org.freedesktop.portal.NetworkMonitor.changed ()"
            ),
            None
        );
        assert_eq!(
            parse_portal_setting_changed(
                "Monitoring signals on object /org/freedesktop/portal/desktop owned by :1.42"
            ),
            None
        );
    }

    #[test]
    fn options_bits_round_trip() {
        for bits in 0u8..8u8 {
            let options = Options::from_bits(bits);
            assert_eq!(options.bits(), bits);
            assert_eq!(options.increase_contrast, bits & 1 != 0);
            assert_eq!(options.reduce_motion, bits & 2 != 0);
            assert_eq!(options.system_is_light, bits & 4 != 0);
        }
    }

    #[test]
    fn parse_a11y_screen_reader_get_values() {
        assert_eq!(parse_a11y_screen_reader_get("(<true>,)"), Some(true));
        assert_eq!(parse_a11y_screen_reader_get("(<false>,)\n"), Some(false));
        assert_eq!(
            parse_a11y_screen_reader_get("(<boolean true>,)"),
            Some(true)
        );
        assert_eq!(
            parse_a11y_screen_reader_get("(<boolean false>,)\n"),
            Some(false)
        );
        assert_eq!(parse_a11y_screen_reader_get("(<<true>>,)"), Some(true));
        assert_eq!(parse_a11y_screen_reader_get("(true,)"), None);
        assert_eq!(parse_a11y_screen_reader_get("<true>"), None);
        assert_eq!(parse_a11y_screen_reader_get("(<uint32 1>,)"), None);
        assert_eq!(parse_a11y_screen_reader_get("(<booleantrue>,)"), None);
        assert_eq!(parse_a11y_screen_reader_get("malformed"), None);
        assert_eq!(parse_a11y_screen_reader_get(""), None);
    }

    #[test]
    fn parse_a11y_screen_reader_changed_signals() {
        // Single-key changed dicts.
        assert_eq!(
            parse_a11y_screen_reader_changed(
                "/org/a11y/bus: org.freedesktop.DBus.Properties.PropertiesChanged ('org.a11y.Status', {'ScreenReaderEnabled': <true>}, @as [])"
            ),
            Some(Some(true))
        );
        assert_eq!(
            parse_a11y_screen_reader_changed(
                "/org/a11y/bus: org.freedesktop.DBus.Properties.PropertiesChanged ('org.a11y.Status', {'ScreenReaderEnabled': <false>}, [])"
            ),
            Some(Some(false))
        );
        assert_eq!(
            parse_a11y_screen_reader_changed(
                "/org/a11y/bus: org.freedesktop.DBus.Properties.PropertiesChanged ('org.a11y.Status', {'ScreenReaderEnabled': <boolean true>}, @as [])"
            ),
            Some(Some(true))
        );
        // Multi-key changed dicts alongside IsEnabled.
        assert_eq!(
            parse_a11y_screen_reader_changed(
                "/org/a11y/bus: org.freedesktop.DBus.Properties.PropertiesChanged ('org.a11y.Status', {'IsEnabled': <true>, 'ScreenReaderEnabled': <false>}, @as [])"
            ),
            Some(Some(false))
        );
        assert_eq!(
            parse_a11y_screen_reader_changed(
                "/org/a11y/bus: org.freedesktop.DBus.Properties.PropertiesChanged ('org.a11y.Status', {'ScreenReaderEnabled': <boolean true>, 'IsEnabled': <true>}, [])"
            ),
            Some(Some(true))
        );
        // IsEnabled-only dict returns None.
        assert_eq!(
            parse_a11y_screen_reader_changed(
                "/org/a11y/bus: org.freedesktop.DBus.Properties.PropertiesChanged ('org.a11y.Status', {'IsEnabled': <true>}, @as [])"
            ),
            None
        );
        // Invalidated array without changed dict entry returns Some(None).
        assert_eq!(
            parse_a11y_screen_reader_changed(
                "/org/a11y/bus: org.freedesktop.DBus.Properties.PropertiesChanged ('org.a11y.Status', @a{sv} {}, ['ScreenReaderEnabled'])"
            ),
            Some(None)
        );
        assert_eq!(
            parse_a11y_screen_reader_changed(
                "/org/a11y/bus: org.freedesktop.DBus.Properties.PropertiesChanged ('org.a11y.Status', {}, ['IsEnabled', 'ScreenReaderEnabled'])"
            ),
            Some(None)
        );
        // Invalidated IsEnabled-only returns None.
        assert_eq!(
            parse_a11y_screen_reader_changed(
                "/org/a11y/bus: org.freedesktop.DBus.Properties.PropertiesChanged ('org.a11y.Status', @a{sv} {}, ['IsEnabled'])"
            ),
            None
        );
        // Unrelated interfaces, signals, and malformed lines.
        assert_eq!(
            parse_a11y_screen_reader_changed(
                "/org/a11y/bus: org.freedesktop.DBus.Properties.PropertiesChanged ('org.a11y.Bus', {'ScreenReaderEnabled': <true>}, @as [])"
            ),
            None
        );
        assert_eq!(
            parse_a11y_screen_reader_changed(
                "/org/a11y/bus: org.freedesktop.DBus.Properties.PropertiesChanged ('org.a11y.Status', {'ScreenReaderEnabled': <uint32 1>}, @as [])"
            ),
            None
        );
        assert_eq!(
            parse_a11y_screen_reader_changed(
                "/org/a11y/bus: org.freedesktop.DBus.Properties.PropertiesChanged ('org.a11y.Status', {'ScreenReaderEnabled': <true>)"
            ),
            None
        );
        assert_eq!(
            parse_a11y_screen_reader_changed(
                "Monitoring signals on object /org/a11y/bus owned by :1.15"
            ),
            None
        );
        assert_eq!(parse_a11y_screen_reader_changed(""), None);
    }

    #[test]
    fn linux_screen_reader_three_state_transitions() {
        assert_eq!(screen_reader_state_from_option(None), SCREEN_READER_UNKNOWN);
        assert_eq!(
            screen_reader_state_from_option(Some(false)),
            SCREEN_READER_DISABLED
        );
        assert_eq!(
            screen_reader_state_from_option(Some(true)),
            SCREEN_READER_ENABLED
        );

        // Unknown fails open so missing gdbus/gsettings or slow startup doesn't
        // disable AccessKit de-caching or terminal AccessibleText.
        assert!(linux_screen_reader_allows_active(SCREEN_READER_UNKNOWN));
        assert!(!linux_screen_reader_allows_active(SCREEN_READER_DISABLED));
        assert!(linux_screen_reader_allows_active(SCREEN_READER_ENABLED));

        let slot = AtomicU8::new(SCREEN_READER_UNKNOWN);
        // Unknown -> Enabled: effective active state stays true (no refresh).
        assert!(!apply_linux_screen_reader_state(
            &slot,
            SCREEN_READER_ENABLED
        ));
        assert_eq!(slot.load(Ordering::Relaxed), SCREEN_READER_ENABLED);

        // Enabled -> Disabled: effective state flips true -> false (refresh).
        assert!(apply_linux_screen_reader_state(
            &slot,
            SCREEN_READER_DISABLED
        ));
        assert_eq!(slot.load(Ordering::Relaxed), SCREEN_READER_DISABLED);

        // Disabled -> Disabled: no change.
        assert!(!apply_linux_screen_reader_state(
            &slot,
            SCREEN_READER_DISABLED
        ));

        // Disabled -> Unknown (owner lost, gsettings unavailable): fails open (refresh).
        assert!(apply_linux_screen_reader_state(
            &slot,
            SCREEN_READER_UNKNOWN
        ));
        assert!(linux_screen_reader_allows_active(
            slot.load(Ordering::Relaxed)
        ));

        // Unknown -> Disabled -> Enabled: both flip effective state.
        assert!(apply_linux_screen_reader_state(
            &slot,
            SCREEN_READER_DISABLED
        ));
        assert!(apply_linux_screen_reader_state(
            &slot,
            SCREEN_READER_ENABLED
        ));
    }

    #[test]
    fn parse_a11y_monitor_line_events() {
        assert_eq!(
            parse_a11y_monitor_line(
                "/org/a11y/bus: org.freedesktop.DBus.Properties.PropertiesChanged ('org.a11y.Status', {'ScreenReaderEnabled': <true>}, @as [])"
            ),
            Some(A11yMonitorEvent::Changed(true))
        );
        assert_eq!(
            parse_a11y_monitor_line(
                "/org/a11y/bus: org.freedesktop.DBus.Properties.PropertiesChanged ('org.a11y.Status', @a{sv} {}, ['ScreenReaderEnabled'])"
            ),
            Some(A11yMonitorEvent::Invalidated)
        );
        assert_eq!(
            parse_a11y_monitor_line("The name org.a11y.Bus is now owned by :1.42"),
            Some(A11yMonitorEvent::OwnerAppeared)
        );
        assert_eq!(
            parse_a11y_monitor_line("The name org.a11y.Bus does not have an owner"),
            Some(A11yMonitorEvent::OwnerLost)
        );
        assert_eq!(
            parse_a11y_monitor_line("Monitoring signals on object /org/a11y/bus owned by :1.15"),
            None
        );
    }

    #[test]
    fn parse_gsettings_bool_values() {
        assert_eq!(parse_gsettings_bool("true"), Some(true));
        assert_eq!(parse_gsettings_bool("false\n"), Some(false));
        assert_eq!(
            parse_gsettings_bool("screen-reader-enabled: true"),
            Some(true)
        );
        assert_eq!(
            parse_gsettings_bool("screen-reader-enabled: false"),
            Some(false)
        );
        assert_eq!(parse_gsettings_bool("screen-reader-enabled: maybe"), None);
        assert_eq!(parse_gsettings_bool(""), None);
    }
}
