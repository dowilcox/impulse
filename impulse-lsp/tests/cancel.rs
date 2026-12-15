//! Requests nobody waits for any more are cancelled, against a stand-in
//! server: a shell script that answers `initialize` and the first request
//! after it, and writes down everything it's sent.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::time::{Duration, Instant};

use futures::executor::block_on;
use futures::FutureExt as _;
use impulse_lsp::{path_uri, LspClient};
use lsp_types::request::HoverRequest;
use lsp_types::{HoverParams, Position, TextDocumentIdentifier, TextDocumentPositionParams};

const SERVER: &str = r#"#!/bin/sh
answer() {
    printf 'Content-Length: %s\r\n\r\n%s' "${#1}" "$1"
}
answer '{"jsonrpc":"2.0","id":1,"result":{"capabilities":{}}}'
# Once it was asked.
sleep 1
answer '{"jsonrpc":"2.0","id":2,"result":null}'
exec cat > received
"#;

/// Waits until the server was sent `text`; all it was sent.
fn received(dir: &Path, text: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let all = std::fs::read_to_string(dir.join("received")).unwrap_or_default();
        if all.contains(text) {
            return all;
        }
        assert!(Instant::now() < deadline, "no {text} in {all}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_dropped_request_is_cancelled_and_an_answered_one_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let command = dir.path().join("server");
    std::fs::write(&command, SERVER).unwrap();
    std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (events, _receiver) = async_channel::unbounded();
    let client = block_on(LspClient::start(
        "stand-in",
        &command,
        &[],
        None,
        dir.path(),
        events,
    ))
    .unwrap();
    let hover = || {
        client.request::<HoverRequest>(HoverParams {
            text_document_position_params: TextDocumentPositionParams::new(
                TextDocumentIdentifier::new(path_uri(&dir.path().join("a.rs")).unwrap()),
                Position::new(0, 0),
            ),
            work_done_progress_params: Default::default(),
        })
    };

    assert_eq!(block_on(hover()), Ok(None));
    let mut dropped = Box::pin(hover());
    assert!(dropped.as_mut().now_or_never().is_none(), "it waits");
    drop(dropped);

    let all = received(dir.path(), "$/cancelRequest");
    let cancelled: Vec<&str> = all
        .split("Content-Length")
        .filter(|message| message.contains("$/cancelRequest"))
        .collect();
    assert_eq!(cancelled.len(), 1);
    assert!(cancelled[0].contains(r#""id":3"#), "{}", cancelled[0]);
    client.kill();
}
