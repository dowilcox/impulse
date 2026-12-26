//! Small helpers shared across `impulse-app` views and controllers.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use gpui_kit::{App, FontFeatures};
use impulse_kit::trust::WorkspaceTrust;
use impulse_protocol::ControlResponse;

/// Cached OpenType tabular-figures (`tnum`) feature set for aligned numeric
/// counts, timestamps, and commit badges.
pub(crate) fn tabular_figures() -> FontFeatures {
    static FEATURES: OnceLock<FontFeatures> = OnceLock::new();
    FEATURES
        .get_or_init(|| FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
        .clone()
}

/// Last path component of `path`, falling back to `path` itself when empty
/// or a root path.
pub(crate) fn path_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

/// Canonical repository root for `path` without a trailing slash.
pub(crate) fn repo_root_trimmed(path: &str) -> Option<String> {
    impulse_git::branches::repo_root(path).map(|r| r.trim_end_matches('/').to_string())
}

/// Best-effort reply on a control-socket response channel.
pub(crate) fn send_control_reply(
    reply: &async_channel::Sender<ControlResponse>,
    response: ControlResponse,
) {
    let _ = reply.try_send(response);
}

/// Whether `root` is trusted, or folder trust checks are disabled in settings.
pub(crate) fn is_root_trusted(trust: &WorkspaceTrust, root: &str, cx: &App) -> bool {
    !crate::settings::store::SettingsStore::get(cx).ask_to_trust_folders || trust.is_trusted(root)
}
