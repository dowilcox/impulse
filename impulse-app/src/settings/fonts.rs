//! Font settings that name several families, CSS style ("Fira Code,
//! Menlo"), as the Swift app's Monaco and terminal take them: the first one
//! installed is used, else the first named.

use std::collections::HashSet;
use std::sync::{Arc, OnceLock};

use gpui_kit::{App, SharedString, TextSystem};

static TEXT_SYSTEM: OnceLock<Arc<TextSystem>> = OnceLock::new();

/// Keep what lists the installed fonts (after the bundled ones are added).
pub fn init(cx: &App) {
    let _ = TEXT_SYSTEM.set(cx.text_system().clone());
}

/// The installed families, listed the first time a setting needs them:
/// hundreds of fonts take 10 to 20 ms, and most settings name one family.
fn installed() -> &'static HashSet<String> {
    static INSTALLED: OnceLock<HashSet<String>> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        TEXT_SYSTEM
            .get()
            .map(|fonts| fonts.all_font_names().into_iter().collect())
            .unwrap_or_default()
    })
}

/// The family to draw with for a font setting.
pub fn family(setting: &str) -> SharedString {
    if !setting.contains(',') {
        return SharedString::from(setting.trim().to_string());
    }
    let names: Vec<&str> = setting
        .split(',')
        .map(|name| name.trim().trim_matches(['"', '\'']))
        .filter(|name| !name.is_empty())
        .collect();
    names
        .iter()
        .find(|name| installed().contains(**name))
        .or(names.first())
        .map(|name| SharedString::from(name.to_string()))
        .unwrap_or_default()
}
