//! `impulse`: drives the Impulse window this terminal belongs to (see
//! `impulse_protocol::control`). Bundled with the app and put on PATH
//! inside Impulse terminals. The Rust port of the Swift `ImpulseCLI`, with
//! the same arguments, output and exit codes: 0 when Impulse did it (or the
//! usage was asked for), 1 when it couldn't, 2 for a usage mistake.
//!
//! Agent hooks are configured for an agent everywhere but only mean
//! something inside Impulse, so `impulse hook` is silent and successful
//! outside it, or when Impulse doesn't answer. Antigravity reads every
//! hook's output, so `impulse hook agy` answers `{}` then.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::exit;
use std::sync::Arc;
use std::time::Duration;

use impulse_protocol::args::{self, UsageError};
use impulse_protocol::control::{BRIEF_LIMIT, SOCKET_KEY};
use impulse_protocol::mcp::McpServer;
use impulse_protocol::{ControlClient, Failure};

/// The most `impulse open` copies of something that can only be read here
/// (the editor's own limit).
const OPEN_LIMIT: u64 = 10 * 1024 * 1024;

/// The most of the end of Antigravity's transcript read for its reply.
const TRANSCRIPT_TAIL: u64 = 4 * 1024 * 1024;

fn main() {
    let arguments: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let environment: HashMap<String, String> = std::env::vars_os()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            )
        })
        .collect();
    let cwd = std::env::current_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "/".to_string());
    let is_hook = arguments.first().map(String::as_str) == Some("hook");
    // Antigravity fails a hook whose output isn't JSON it knows: whatever
    // happens, it gets `{}` at least.
    let is_agy_hook = is_hook && arguments.get(1).map(String::as_str) == Some("agy");

    // `impulse mcp`: serve MCP on stdin/stdout until the agent closes
    // stdin. Outside Impulse it still answers (with no tools), so a server
    // registered for every project never shows up as broken.
    if arguments.first().map(String::as_str) == Some("mcp") {
        if matches!(arguments.get(1).map(String::as_str), Some("-h" | "--help")) {
            say("impulse mcp: an MCP server on standard input and output, for agents in Impulse terminals.");
            exit(0);
        }
        serve_mcp(&environment, &cwd);
        exit(0);
    }

    let mut stdin = || {
        let mut data = Vec::new();
        let _ = io::stdin().read_to_end(&mut data);
        Some(data)
    };
    let mut request = match args::request(&arguments, &environment, &cwd, &mut stdin) {
        Ok(request) => request,
        Err(UsageError { message, .. }) if is_agy_hook => {
            let _ = writeln!(io::stderr(), "{message}");
            agy_nothing();
        }
        Err(UsageError { message, is_help }) => {
            let wants_help = is_help
                || arguments
                    .first()
                    .is_none_or(|first| ["-h", "--help", "help"].contains(&first.as_str()));
            if wants_help {
                say(&message);
                exit(0);
            }
            fail(&message, 2);
        }
    };

    let Some(socket_path) = environment.get(SOCKET_KEY) else {
        if is_agy_hook {
            agy_nothing();
        }
        if is_hook {
            exit(0);
        }
        fail(
            "impulse: not running inside an Impulse terminal (IMPULSE_SOCKET isn't set)",
            1,
        );
    };

    // A pipe (`impulse open <(git show HEAD:x)`, fish's `psub`), a device,
    // or anything in /dev can only be read here: in the app, /dev/fd/63
    // would be one of its own files, whatever this one is. What it holds
    // opens from a temporary file instead.
    if request.command == "open" {
        if let Some(path) = request.arguments.get("path").cloned() {
            // A path that can't be looked at is left to the app to report.
            let regular_or_folder = std::fs::metadata(&path)
                .map(|meta| meta.is_file() || meta.is_dir())
                .unwrap_or(true);
            let resolved = std::fs::canonicalize(&path)
                .map(|real| real.to_string_lossy().into_owned())
                .unwrap_or_else(|_| path.clone());
            let in_dev = [&path, &resolved]
                .iter()
                .any(|p| p.as_str() == "/dev" || p.starts_with("/dev/"));
            if in_dev || !regular_or_folder {
                if request.wait {
                    fail(
                        &format!(
                            "impulse edit: {path} can't be edited in place; impulse open shows a copy"
                        ),
                        1,
                    );
                }
                let copy = temporary_copy(&path);
                request
                    .arguments
                    .insert("path".into(), copy.to_string_lossy().into_owned());
            }
        }
    }

    // `impulse tasks new --brief-file notes.md` and `tasks send --file
    // note.md`: the text travels in the request (the app may not be able to
    // read the file, and it shouldn't be read twice).
    for (key, into, verb) in [
        ("briefFile", "brief", "tasks new"),
        ("messageFile", "message", "tasks send"),
    ] {
        if let Some(path) = request.arguments.remove(key) {
            let text = read_limited(&path, verb);
            if into == "message" && text.trim().is_empty() {
                fail(&format!("impulse {verb}: {path} is empty"), 1);
            }
            request.arguments.insert(into.into(), text);
        }
    }

    // Antigravity's Stop names its transcript: what it said last is the
    // reply to a message another agent sent it. Read here, where the file
    // is the agent's (the app may not see the same one).
    if let Some(path) = request.arguments.remove("transcriptPath") {
        if !request.arguments.contains_key("message") {
            if let Some(reply) = transcript_tail(&path)
                .and_then(|text| args::agy_transcript_reply(&text, BRIEF_LIMIT))
            {
                request.arguments.insert("message".into(), reply);
            }
        }
    }

    if request.arguments.remove("followEvents").is_some() {
        follow_events(request, socket_path);
    }

    // An `edit` (or a `tasks wait`) waits here until it completes.
    let reply = match ControlClient::new(socket_path.clone()).send(&request) {
        Ok(reply) => reply,
        Err(failure) => {
            if is_agy_hook {
                agy_nothing();
            }
            if is_hook {
                exit(0);
            }
            match failure {
                Failure::Unreachable => {
                    fail("impulse: couldn't reach Impulse (is it still running?)", 1)
                }
                Failure::NoAnswer => fail("impulse: no answer from Impulse", 1),
            }
        }
    };
    if is_agy_hook {
        match reply.message.as_deref().filter(|m| !m.is_empty()) {
            Some(message) if reply.ok => {
                say(message);
                exit(0);
            }
            Some(message) => {
                let _ = writeln!(io::stderr(), "{message}");
                agy_nothing();
            }
            None => agy_nothing(),
        }
    }
    if let Some(message) = reply.message.as_deref().filter(|m| !m.is_empty()) {
        if reply.ok {
            say(message);
        } else {
            let _ = writeln!(io::stderr(), "{message}");
        }
    }
    exit(if reply.ok { 0 } else { 1 });
}

/// Antigravity's hook answer when Impulse has nothing to say.
fn agy_nothing() -> ! {
    say("{}");
    exit(0);
}

/// The end of a transcript (all of it when it's short enough), from the
/// first whole line, as text.
fn transcript_tail(path: &str) -> Option<String> {
    let mut file = File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let length = file.metadata().ok()?.len();
    let start = length.saturating_sub(TRANSCRIPT_TAIL);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut data = Vec::new();
    file.take(TRANSCRIPT_TAIL).read_to_end(&mut data).ok()?;
    if start > 0 {
        // Partway into a line: it starts after the next newline.
        let first = data.iter().position(|b| *b == b'\n')? + 1;
        data.drain(..first);
    }
    Some(String::from_utf8_lossy(&data).into_owned())
}

/// A line on standard output.
fn say(text: &str) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{text}");
    let _ = out.flush();
}

fn fail(message: &str, code: i32) -> ! {
    let _ = writeln!(io::stderr(), "{message}");
    exit(code);
}

/// Continuously long-polls `impulse tasks events --follow`, advancing `cursor`
/// after each batch and streaming events to stdout (NDJSON when `--json`).
fn follow_events(mut request: impulse_protocol::ControlRequest, socket_path: &str) -> ! {
    use impulse_protocol::agent_tools::AgentEventsAnswer;
    use std::time::Instant;

    let json_mode = request.arguments.contains_key("json");
    let total_timeout: Option<f64> = request
        .arguments
        .get("timeout")
        .and_then(|t| t.parse::<f64>().ok())
        .filter(|t| t.is_finite() && *t > 0.0);
    let started = Instant::now();
    request.wait = true;
    request.arguments.insert("waitEvents".into(), "1".into());

    loop {
        if let Some(limit) = total_timeout {
            let elapsed = started.elapsed().as_secs_f64();
            if elapsed >= limit {
                exit(0);
            }
            let remaining = (limit - elapsed).clamp(0.1, 30.0);
            request
                .arguments
                .insert("timeout".into(), format!("{remaining:.3}"));
        } else {
            request.arguments.insert("timeout".into(), "30".into());
        }

        let reply = match ControlClient::new(socket_path).send(&request) {
            Ok(reply) => reply,
            Err(Failure::Unreachable) => {
                fail("impulse: couldn't reach Impulse (is it still running?)", 1)
            }
            Err(Failure::NoAnswer) => fail("impulse: no answer from Impulse", 1),
        };
        if !reply.ok {
            if let Some(msg) = reply.message.as_deref().filter(|m| !m.is_empty()) {
                let _ = writeln!(io::stderr(), "{msg}");
            }
            exit(1);
        }
        if let Some(bytes) = &reply.data {
            if let Some(answer) = AgentEventsAnswer::from_data(bytes) {
                request
                    .arguments
                    .insert("cursor".into(), answer.cursor.to_string());
                if answer.dropped_older {
                    let _ = writeln!(
                        io::stderr(),
                        "impulse: older lifecycle events were dropped (cursor reset to {})",
                        answer.cursor
                    );
                }
                let mut out = io::stdout().lock();
                for event in &answer.events {
                    let line = if json_mode {
                        event.compact_json()
                    } else {
                        event.line()
                    };
                    if writeln!(out, "{line}").is_err() || out.flush().is_err() {
                        exit(0);
                    }
                }
                continue;
            }
        }
        exit(0);
    }
}

fn serve_mcp(environment: &HashMap<String, String>, cwd: &str) {
    let server = McpServer::standard(
        environment,
        cwd,
        &app_version(),
        // Lines come from several threads; the lock keeps each whole.
        Arc::new(|line: &[u8]| {
            let mut out = io::stdout().lock();
            let _ = out.write_all(line);
            let _ = out.flush();
        }),
    );
    let mut input = io::stdin().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        match input.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => server.handle(&line),
        }
    }
    server.finish(Duration::from_secs(2));
}

/// The app's version, from the bundle this tool is in
/// (`Contents/Resources/bin/impulse`); outside one, this build's.
fn app_version() -> String {
    let bundled = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .ok()
        .and_then(|exe| {
            let contents = exe.parent()?.parent()?.parent()?.to_path_buf();
            std::fs::read_to_string(contents.join("Info.plist")).ok()
        })
        .and_then(|plist| plist_string(&plist, "CFBundleShortVersionString"));
    bundled.unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

/// A string value from an XML property list.
fn plist_string(plist: &str, key: &str) -> Option<String> {
    let after_key = &plist[plist.find(&format!("<key>{key}</key>"))?..];
    let start = after_key.find("<string>")? + "<string>".len();
    let end = after_key[start..].find("</string>")?;
    Some(after_key[start..start + end].trim().to_string())
}

/// The contents of `path` in a new temporary file (same name), for the
/// editor; up to its 10 MB limit.
fn temporary_copy(path: &str) -> PathBuf {
    let unreadable = || -> ! { fail(&format!("impulse open: couldn't read {path}"), 1) };
    let file = File::open(path).unwrap_or_else(|_| unreadable());
    let mut data = Vec::new();
    if file.take(OPEN_LIMIT + 1).read_to_end(&mut data).is_err() {
        unreadable();
    }
    if data.len() as u64 > OPEN_LIMIT {
        fail(&format!("impulse open: {path} holds more than 10 MB"), 1);
    }
    let no_file = || -> ! { fail("impulse open: couldn't make a temporary file", 1) };
    let directory = tempfile::Builder::new()
        .prefix("impulse-open-")
        .rand_bytes(6)
        .tempdir()
        .unwrap_or_else(|_| no_file())
        .keep();
    let name = Path::new(path)
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_else(|| "file".into());
    let copy = directory.join(name);
    if std::fs::write(&copy, &data).is_err() {
        no_file();
    }
    copy
}

/// A file of at most 16 KB, as text, or the command fails naming `verb`.
fn read_limited(path: &str, verb: &str) -> String {
    let unreadable = || -> ! { fail(&format!("impulse {verb}: couldn't read {path}"), 1) };
    let file = File::open(path).unwrap_or_else(|_| unreadable());
    let mut data = Vec::new();
    if file
        .take(BRIEF_LIMIT as u64 + 1)
        .read_to_end(&mut data)
        .is_err()
    {
        unreadable();
    }
    if data.len() > BRIEF_LIMIT {
        fail(&format!("impulse {verb}: {path} holds more than 16 KB"), 1);
    }
    String::from_utf8_lossy(&data).into_owned()
}
