//! The system's display options the app follows, as the Swift app does:
//! Increase Contrast strengthens the chrome's own colors
//! (`ChromePalette::new`'s `increase_contrast`; Swift's `ChromePalette`
//! reads `accessibilityDisplayShouldIncreaseContrast` and re-applies the
//! theme when it changes), Reduce Motion stops spinners
//! (`App::reduce_motion`), and System Appearance reports the OS light/dark
//! preference (`SystemAppearance`) so automatic appearance mode can follow it.
//! On macOS they're read from AppKit (`NSWorkspace` and `NSGlobalDomain`'s
//! `AppleInterfaceStyle`); on Linux, from the XDG Desktop Portal
//! (`org.freedesktop.portal.Settings`) and GNOME's `gsettings`. Where neither
//! is available, Increase Contrast and Reduce Motion are off and System
//! Appearance defaults to dark.
//!
//! Windows observe the `IncreaseContrast` and `SystemAppearance` globals to
//! rebuild their palette.

use std::sync::atomic::Ordering;
#[cfg(not(target_os = "macos"))]
use std::sync::{atomic::AtomicU8, Arc};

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
}
