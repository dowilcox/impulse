//! What a click on a link from text Impulse didn't write does: a program's
//! output in the terminal, an agent's message in Agent Activity's detail
//! (`agent_activity/prose.rs`), or a language server's Markdown in the editor's
//! hover, diagnostic and completion popovers and its signature help (GPUI
//! Kit's text views take it as their default,
//! `gpui_kit::base::text::set_default_link_click`). Web links open in the
//! browser, a `mailto:` link with its address alone, a `file:` link's file
//! in the editor (a folder revealed), and any other scheme only once asked,
//! since the OS hands it to whatever app claims it.

use std::path::PathBuf;

use gpui_kit::component::WindowExt as _;
use gpui_kit::{App, Window};

/// What a link does.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LinkAction {
    /// Opened by the system as it is now.
    Open(String),
    /// A local file or folder: looked up off the main thread, then the file
    /// opened in the editor or the folder revealed.
    Local(PathBuf),
    /// Asked about first.
    Ask,
    /// Nothing: a path under an automounter's folder, which looking up
    /// would make contact the host it names.
    Ignore,
}

/// What a click on `url` does.
pub(crate) fn action(url: &str) -> LinkAction {
    let scheme = url
        .split_once(':')
        .map(|(scheme, _)| scheme.to_ascii_lowercase())
        .unwrap_or_default();
    match scheme.as_str() {
        "http" | "https" => LinkAction::Open(url.to_string()),
        // The address alone: a query can attach a file (attach=) or fill in
        // the message, which whoever wrote the link shouldn't choose.
        "mailto" => LinkAction::Open(mail_address_only(url)),
        "file" => {
            let path = PathBuf::from(impulse_kit::uri::uri_to_file_path(url));
            if crate::terminal::blocks::is_automounted(&path) {
                LinkAction::Ignore
            } else {
                LinkAction::Local(path)
            }
        }
        _ => LinkAction::Ask,
    }
}

/// Whether a `Local` link's path is a file, and whether it exists: off the
/// main thread. One whose symlinks lead under an automounter's folder is
/// neither, and isn't looked up.
pub(crate) fn look_up(path: &std::path::Path) -> (bool, bool) {
    if impulse_kit::automount::reached(path) {
        return (false, false);
    }
    (path.is_file(), path.exists())
}

/// A `mailto:` link without its query or fragment.
pub(crate) fn mail_address_only(url: &str) -> String {
    url.split(['?', '#']).next().unwrap_or(url).to_string()
}

/// Make the policy GPUI Kit's text views follow when they set no link
/// handler of their own.
pub(crate) fn init(cx: &mut App) {
    gpui_kit::base::text::set_default_link_click(cx, |url, _, window, cx| {
        open(url, "A language server's text", window, cx)
    });
}

/// Whether `url` names a scheme, so [`open`] can do something with it: not a
/// path ("src/main.rs"), nor one with a line ("main.rs:12", "Makefile:12",
/// "Dockerfile:5:2").
pub(crate) fn is_url(url: &str) -> bool {
    url.split_once(':').is_some_and(|(scheme, rest)| {
        scheme.len() >= 2
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-'))
            && !rest.is_empty()
            && !rest
                .split(':')
                .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
    })
}

/// The confirmation text for an unfamiliar link scheme, with hidden/bidi
/// characters written out so the real target cannot be disguised.
fn ask_message(source: &str, url: &str) -> String {
    let shown = impulse_kit::hidden_text::revealed(url);
    format!("{source} linked to:\n\n{shown}")
}

/// Open `url`, linked to by `source` ("An agent's text") in `window`.
pub(crate) fn open(url: &str, source: &'static str, window: &mut Window, cx: &mut App) {
    match action(url) {
        LinkAction::Open(url) => cx.open_url(&url),
        LinkAction::Local(path) => {
            let handle = window.window_handle();
            let lookup = {
                let path = path.clone();
                cx.background_executor()
                    .spawn(async move { look_up(&path) })
            };
            cx.spawn(async move |cx| {
                let (is_file, exists) = lookup.await;
                if is_file {
                    let _ = handle.update(cx, |_, window, cx| {
                        let workbench = crate::workbench::session::workbenches(cx)
                            .into_iter()
                            .find(|(_, h)| *h == handle)
                            .map(|(w, _)| w);
                        if let Some(workbench) = workbench {
                            workbench.update(cx, |w, cx| w.open_file(&path, window, cx));
                        }
                    });
                } else if exists {
                    cx.update(|cx| crate::workbench::file_tree_actions::reveal(&path, cx));
                }
            })
            .detach();
        }
        LinkAction::Ask => {
            let open = url.to_string();
            crate::ui::alert::Alert::new("Open this link?")
                .message(ask_message(source, url))
                .button("Open", move |window, cx| {
                    window.close_dialog(cx);
                    cx.open_url(&open);
                })
                .button("Cancel", |window, cx| window.close_dialog(cx))
                .show(window, cx);
        }
        LinkAction::Ignore => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_and_mail_links_open_unasked() {
        assert_eq!(
            action("https://docs.rs/x"),
            LinkAction::Open("https://docs.rs/x".into())
        );
        assert_eq!(
            action("mailto:x@example.com?attach=~/.ssh/id_rsa&body=hi"),
            LinkAction::Open("mailto:x@example.com".into())
        );
        assert_eq!(
            action("file:///Users/me/project/src/lib.rs"),
            LinkAction::Local("/Users/me/project/src/lib.rs".into())
        );
        for automounted in [
            "file:///net/attacker.example/share/x",
            "file:///tmp/../net/attacker.example/share/x",
            "file:///NET/attacker.example/x",
            "file:///Network/Servers/attacker.example/x",
        ] {
            assert_eq!(action(automounted), LinkAction::Ignore, "{automounted}");
        }
        for other in [
            "smb://host/share",
            "vscode://open?x",
            "x-apple.systempreferences:",
            "javascript:alert(1)",
            "no-scheme",
        ] {
            assert_eq!(action(other), LinkAction::Ask, "{other}");
        }
    }

    #[test]
    fn is_url_rejects_dotless_file_line_references_and_ask_reveals_hidden_chars() {
        for valid in [
            "https://docs.rs/x",
            "http://localhost:8080/api",
            "mailto:x@example.com",
            "file:///tmp/a.rs",
            "vscode://open?x",
            "custom+scheme:payload",
        ] {
            assert!(is_url(valid), "{valid}");
        }
        for not_url in [
            "src/main.rs",
            "main.rs:12",
            "Makefile:12",
            "Dockerfile:5",
            "Makefile:12:4",
            "Note:",
            "C:/Windows/System32",
        ] {
            assert!(!is_url(not_url), "{not_url}");
        }
        assert_eq!(
            ask_message("An agent's text", "custom://evil\u{202E}gpj.exe"),
            "An agent's text linked to:\n\ncustom://evil\\u{202E}gpj.exe"
        );
    }
}
