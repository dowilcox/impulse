//! Language servers: started on first use (one client per server and
//! folder, shared by every workspace that needs it), only in a trusted
//! folder, and adapted to GPUI Kit's editor providers. The protocol itself
//! is `impulse-lsp`.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use futures::future::{FutureExt, Shared};
use gpui_kit::component::input::{
    CodeActionProvider, CompletionProvider, DefinitionProvider, EditorState, HoverProvider, Rope,
    RopeExt,
};
use gpui_kit::{App, Entity, EntityInputHandler, SharedString, Task, Window};
use impulse_kit::trust::WorkspaceTrust;
use impulse_lsp::completion::{filter_completions, typed_prefix};
use impulse_lsp::config::{
    default_init_options, detect_project_root, global_config_path, project_config_folder,
};
use impulse_lsp::{path_uri, resolve_command, LspClient, LspConfig, ServerEvent};
use lsp_types::request::{
    CodeActionRequest, CodeActionResolveRequest, Completion, ExecuteCommand, Formatting,
    GotoDefinition, HoverRequest,
};
use lsp_types::{
    CompletionContext, CompletionParams, CompletionResponse, GotoDefinitionParams,
    GotoDefinitionResponse, HoverParams, LocationLink, Position, TextDocumentIdentifier,
    TextDocumentPositionParams, Uri,
};

type ClientTask = Shared<Task<Result<Arc<LspClient>, String>>>;

/// A server by its id and the folder it works in.
type Key = (String, PathBuf);

/// One workspace's way to the language servers. The servers themselves are
/// the app's, shared by every workspace in every window that needs the
/// same server in the same folder (as the Swift `LSPRegistry.shared`); a
/// server stops once no workspace uses it.
pub struct LspHub {
    /// The workspace folder: the root when a file has no project root.
    root: PathBuf,
    trust: Arc<WorkspaceTrust>,
    /// Where this workspace hears from the servers it uses.
    events: async_channel::Sender<ServerEvent>,
}

/// The running servers and what's known about the others.
#[derive(Default)]
struct Registry {
    clients: HashMap<Key, Running>,
    /// Not started again before this: a missing command (looked for again
    /// after 15 seconds) or a crash (the restart delay).
    unavailable_until: HashMap<Key, Instant>,
    /// Recent crashes per server: how many, and the last one.
    crashes: HashMap<Key, (usize, Instant)>,
}

struct Running {
    task: ClientTask,
    /// What it was started with (command, arguments, options), to tell
    /// when lsp.json changes it.
    started_with: String,
    /// The workspaces it serves: each gets its events.
    subscribers: Rc<RefCell<Vec<async_channel::Sender<ServerEvent>>>>,
}

thread_local! {
    static REGISTRY: RefCell<Registry> = RefCell::default();
}

/// How long a missing command is trusted to stay missing.
const START_RETRY: Duration = Duration::from_secs(15);
/// The delays before a crashed server comes back: longer each time it
/// crashes again within five minutes (the Swift registry's).
const RESTART_DELAYS: [u64; 4] = [2, 10, 30, 120];

/// A server for a document: its id and its (starting) client.
pub struct ServerFor {
    pub id: String,
    pub client: ClientTask,
}

impl LspHub {
    /// Servers run project code (build scripts, proc macros), so they only
    /// start for files in a trusted folder.
    pub fn new(
        root: PathBuf,
        trust: Arc<WorkspaceTrust>,
    ) -> (Rc<Self>, async_channel::Receiver<ServerEvent>) {
        let (events, receiver) = async_channel::unbounded();
        (
            Rc::new(Self {
                root,
                trust,
                events,
            }),
            receiver,
        )
    }

    /// Whether any installed server would serve `path` in `language` if its
    /// folder were trusted (starts nothing).
    pub fn has_servers(path: &Path, language: &str) -> bool {
        config_in(path.parent().unwrap_or(path), None)
            .servers_for(language)
            .into_iter()
            .any(|(_, server)| resolve_command(&server.command).is_some())
    }

    /// The servers for `path` in `language`, started if they aren't
    /// running: those its project's `lsp.json` (or the global one, or the
    /// defaults) name and that are installed, each in the file's project
    /// root, which is never above the trusted folder. Empty outside trusted
    /// folders.
    pub fn servers_for(&self, path: &Path, language: &str, cx: &App) -> Vec<ServerFor> {
        let Some(ceiling) = self.trust.trusting_folder(&path.to_string_lossy()) else {
            return Vec::new();
        };
        let config = config_in(path.parent().unwrap_or(path), Some(&ceiling));
        let root = detect_project_root(path, &config.root_markers, Some(&ceiling))
            .unwrap_or_else(|| self.root.clone());
        config
            .servers_for(language)
            .into_iter()
            .filter_map(|(id, server)| {
                let key = (id.clone(), root.clone());
                REGISTRY.with_borrow_mut(|registry| {
                    if let Some(running) = registry.clients.get(&key) {
                        self.subscribe(&running.subscribers);
                        return Some(ServerFor {
                            id: id.clone(),
                            client: running.task.clone(),
                        });
                    }
                    if registry
                        .unavailable_until
                        .get(&key)
                        .is_some_and(|until| Instant::now() < *until)
                    {
                        return None;
                    }
                    let Some(command) = resolve_command(&server.command) else {
                        registry
                            .unavailable_until
                            .insert(key, Instant::now() + START_RETRY);
                        let _ = self.events.try_send(ServerEvent::Unavailable {
                            message: impulse_lsp::managed::missing_command_message(
                                &id,
                                &server.command,
                            ),
                            server: id.clone(),
                        });
                        return None;
                    };
                    registry.unavailable_until.remove(&key);
                    let options = server
                        .initialization_options
                        .clone()
                        .or_else(|| default_init_options(&id, None));
                    // The server's events, passed on to every workspace it
                    // serves.
                    let subscribers = Rc::new(RefCell::new(vec![self.events.clone()]));
                    let (events, received) = async_channel::unbounded::<ServerEvent>();
                    let forward = subscribers.clone();
                    cx.spawn(async move |_| {
                        while let Ok(event) = received.recv().await {
                            forward
                                .borrow_mut()
                                .retain(|s| s.try_send(event.clone()).is_ok());
                        }
                    })
                    .detach();
                    let started_with = signature(&server);
                    let (name, root) = (id.clone(), root.clone());
                    let task = cx
                        .background_executor()
                        .spawn(async move {
                            LspClient::start(&name, &command, &server.args, options, &root, events)
                                .await
                        })
                        .shared();
                    registry.clients.insert(
                        key,
                        Running {
                            task: task.clone(),
                            started_with,
                            subscribers,
                        },
                    );
                    Some(ServerFor {
                        id: id.clone(),
                        client: task,
                    })
                })
            })
            .collect()
    }

    /// Hear from a server this workspace now uses too.
    fn subscribe(&self, subscribers: &RefCell<Vec<async_channel::Sender<ServerEvent>>>) {
        let mut subscribers = subscribers.borrow_mut();
        if !subscribers.iter().any(|s| s.same_channel(&self.events)) {
            subscribers.push(self.events.clone());
        }
    }
}

/// The workspace is done with its servers: those no other workspace uses
/// stop.
impl Drop for LspHub {
    fn drop(&mut self) {
        let unused: Vec<ClientTask> = REGISTRY.with_borrow_mut(|registry| {
            let keys: Vec<Key> = registry
                .clients
                .iter_mut()
                .filter_map(|(key, running)| {
                    let mut subscribers = running.subscribers.borrow_mut();
                    subscribers.retain(|s| !s.same_channel(&self.events) && !s.is_closed());
                    subscribers.is_empty().then(|| key.clone())
                })
                .collect();
            keys.iter()
                .filter_map(|key| registry.clients.remove(key))
                .map(|running| running.task)
                .collect()
        });
        shut_down(unused);
    }
}

/// Stop servers no one tracks any more, once each has started if it's
/// still starting: one left starting would run on, unseen.
fn shut_down(tasks: Vec<ClientTask>) {
    if tasks.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        for task in tasks {
            if let Ok(client) = futures::executor::block_on(task) {
                futures::executor::block_on(client.shutdown());
            }
        }
    });
}

impl LspHub {
    /// Trust was taken away: stop every server working in a folder that
    /// isn't trusted now, whichever workspace started it (one may serve
    /// files of a folder restricted inside a workspace still trusted).
    pub fn stop_untrusted(trust: &WorkspaceTrust) {
        let stopped: Vec<ClientTask> = REGISTRY.with_borrow_mut(|registry| {
            let keys: Vec<Key> = registry
                .clients
                .keys()
                .filter(|(_, root)| !trust.is_trusted(&root.to_string_lossy()))
                .cloned()
                .collect();
            keys.iter()
                .filter_map(|key| registry.clients.remove(key))
                .map(|running| running.task)
                .collect()
        });
        shut_down(stopped);
    }
}

/// What a server is started with, compared when lsp.json changes.
fn signature(server: &impulse_lsp::config::ServerConfig) -> String {
    serde_json::json!([server.command, server.args, server.initialization_options]).to_string()
}

/// The config that applies in `folder` (its project's lsp.json, the global
/// one, the defaults). A project's file counts only inside `ceiling`, the
/// trusted folder; without one, inside the folder trusting `folder`.
fn config_in(folder: &Path, ceiling: Option<&str>) -> LspConfig {
    let ceiling = ceiling.map(str::to_string).or_else(|| {
        crate::workbench::trust::shared_trust()
            .and_then(|trust| trust.trusting_folder(&folder.to_string_lossy()))
    });
    LspConfig::load(
        global_config_path().as_deref(),
        project_config_folder(folder, ceiling.as_deref()).as_deref(),
    )
}

/// Each folder's lsp.json files with their modification times; under the
/// empty path, the global one's.
pub type ConfigStamp = BTreeMap<PathBuf, Vec<(PathBuf, Option<SystemTime>)>>;

/// The lsp.json files that apply to files in `folders`, to notice when one
/// changes. Reads the disk: off the main thread.
pub fn config_stamp(folders: Vec<PathBuf>) -> ConfigStamp {
    let stamped = |paths: Vec<PathBuf>| {
        paths
            .into_iter()
            .map(|path| {
                let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
                (path, modified)
            })
            .collect::<Vec<_>>()
    };
    let mut stamp = ConfigStamp::new();
    stamp.insert(
        PathBuf::new(),
        stamped(global_config_path().into_iter().collect()),
    );
    for folder in folders {
        let ceiling = crate::workbench::trust::shared_trust()
            .and_then(|trust| trust.trusting_folder(&folder.to_string_lossy()));
        let files = project_config_folder(&folder, ceiling.as_deref())
            .map(|project| impulse_lsp::config::project_config_paths(&project).to_vec())
            .unwrap_or_default();
        stamp.insert(folder, stamped(files));
    }
    stamp
}

/// Adds `folder`'s lsp.json files, and the global one, to `known` as they
/// are now, where they aren't there. Where the files are read: it costs a
/// few `stat`s more, once for each folder.
pub fn note_config(known: &mut ConfigStamp, folder: PathBuf) {
    for (folder, files) in config_stamp(vec![folder]) {
        known.entry(folder).or_insert(files);
    }
}

/// An lsp.json was written, made or removed between the two, in a folder
/// that's in both.
pub fn config_changed(before: &ConfigStamp, now: &ConfigStamp) -> bool {
    before
        .iter()
        .any(|(folder, files)| now.get(folder).is_some_and(|now| now != files))
}

impl LspHub {
    /// The server ids lsp.json names for `language` at `path`, whether or
    /// not they're installed or running.
    pub fn configured(path: &Path, language: &str) -> Vec<String> {
        config_in(path.parent().unwrap_or(path), None)
            .servers_for(language)
            .into_iter()
            .map(|(id, _)| id)
            .collect()
    }

    /// lsp.json changed: stop the servers whose command, arguments or
    /// options changed, or that it no longer names, so they start again
    /// with the new ones when next needed (Swift's `restartServers`), and
    /// forget which commands were missing. Returns the ids stopped (none
    /// when another window already did it).
    pub fn reconfigure(cx: &App) -> Vec<String> {
        let stopped: Vec<(Key, ClientTask)> = REGISTRY.with_borrow_mut(|registry| {
            registry.unavailable_until.clear();
            let changed: Vec<Key> = registry
                .clients
                .iter()
                .filter(|((id, root), running)| {
                    config_in(root, None)
                        .servers
                        .get(id)
                        .map(signature)
                        .as_ref()
                        != Some(&running.started_with)
                })
                .map(|(key, _)| key.clone())
                .collect();
            changed
                .into_iter()
                .filter_map(|key| {
                    registry.crashes.remove(&key);
                    let running = registry.clients.remove(&key)?;
                    Some((key, running.task))
                })
                .collect()
        });
        let mut ids = Vec::new();
        for ((id, _), task) in stopped {
            log::info!("language server {id} configuration changed; restarting it");
            cx.background_executor()
                .spawn(async move {
                    if let Ok(client) = task.await {
                        client.shutdown().await;
                    }
                })
                .detach();
            ids.push(id);
        }
        ids.sort();
        ids.dedup();
        ids
    }

    /// A server's process ended on its own: forget it, and say how long to
    /// wait before starting it again (longer each time it keeps crashing).
    /// Every workspace it served hears of it; the crash counts once.
    pub fn server_exited(&self, server: &str, root: &Path) -> Duration {
        let key = (server.to_string(), root.to_path_buf());
        REGISTRY.with_borrow_mut(|registry| {
            let now = Instant::now();
            if registry.clients.remove(&key).is_none() {
                // Another workspace counted it already.
                return registry
                    .unavailable_until
                    .get(&key)
                    .map(|until| until.saturating_duration_since(now))
                    .unwrap_or_default();
            }
            let crash = registry.crashes.entry(key.clone()).or_insert((0, now));
            if now.duration_since(crash.1) > Duration::from_secs(300) {
                crash.0 = 0;
            }
            crash.0 += 1;
            crash.1 = now;
            let delay =
                Duration::from_secs(RESTART_DELAYS[(crash.0 - 1).min(RESTART_DELAYS.len() - 1)]);
            registry.unavailable_until.insert(key, now + delay);
            delay
        })
    }

    /// Every server that has started, to shut down at quit.
    pub fn running() -> Vec<Arc<LspClient>> {
        REGISTRY.with_borrow(|registry| {
            registry
                .clients
                .values()
                .filter_map(|running| running.task.clone().now_or_never()?.ok())
                .collect()
        })
    }
}

/// One open document's link to its server: what it last sent, and the
/// providers GPUI Kit's editor calls.
/// What Go to Type Definition, Implementations and Declaration ask for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Navigation {
    Definition,
    TypeDefinition,
    Implementation,
    Declaration,
}

pub struct DocumentLink {
    pub client: Arc<LspClient>,
    pub uri: Uri,
    pub path: PathBuf,
    /// The workbench's handler for edits that reach other files.
    pub apply_edit: RefCell<Option<crate::editor::tab::ApplyEdit>>,
    /// What the server has of the document, shared by every editor of the
    /// file (in any window) that this server serves.
    doc: Rc<SharedDocument>,
    closed: std::cell::Cell<bool>,
    /// The server's last diagnostics for the document: code actions are
    /// asked with those they could fix.
    pub diagnostics: RefCell<Vec<lsp_types::Diagnostic>>,
}

/// One open document on one server: its version and text, and how many
/// editors hold it (didClose goes out when the last one closes).
struct SharedDocument {
    version: RefCell<i32>,
    sent: RefCell<Rope>,
    holders: std::cell::Cell<usize>,
}

thread_local! {
    /// Open documents by server and URI, so the same file in two windows
    /// opens once and its versions only go up.
    static DOCUMENTS: RefCell<HashMap<(usize, String), Rc<SharedDocument>>> =
        RefCell::default();
}

impl DocumentLink {
    pub fn open(
        client: Arc<LspClient>,
        path: &Path,
        language: &str,
        text: &Rope,
    ) -> Option<Rc<Self>> {
        let uri = path_uri(path)?;
        let key = (Arc::as_ptr(&client) as usize, uri.as_str().to_string());
        let existing = DOCUMENTS.with(|docs| docs.borrow().get(&key).cloned());
        let doc = match existing {
            Some(doc) => {
                doc.holders.set(doc.holders.get() + 1);
                doc
            }
            None => {
                client.did_open(uri.clone(), language, 1, text.to_string());
                let doc = Rc::new(SharedDocument {
                    version: RefCell::new(1),
                    sent: RefCell::new(text.clone()),
                    holders: std::cell::Cell::new(1),
                });
                DOCUMENTS.with(|docs| docs.borrow_mut().insert(key, doc.clone()));
                doc
            }
        };
        let link = Rc::new(Self {
            client,
            uri,
            path: path.to_path_buf(),
            apply_edit: RefCell::default(),
            doc,
            closed: std::cell::Cell::new(false),
            diagnostics: RefCell::default(),
        });
        // Another editor of the file opened it: this one's text, if it
        // differs, is the server's now.
        link.sync(text);
        Some(link)
    }

    /// Send the text if it changed since it was last sent, so a request is
    /// never answered against old text.
    pub fn sync(&self, text: &Rope) {
        if *self.doc.sent.borrow() == *text {
            return;
        }
        let version = {
            let mut version = self.doc.version.borrow_mut();
            *version += 1;
            *version
        };
        log::debug!("didChange v{version} {}", self.uri.as_str());
        let old = self.doc.sent.borrow().to_string();
        self.client
            .did_change_from(self.uri.clone(), version, &old, &text.to_string());
        *self.doc.sent.borrow_mut() = text.clone();
    }

    pub fn version(&self) -> i32 {
        *self.doc.version.borrow()
    }

    pub fn saved(&self) {
        self.client.did_save(self.uri.clone());
    }

    /// This editor is done with the document; the server is told once the
    /// last editor holding it is.
    pub fn closed(&self) {
        if self.closed.replace(true) {
            return;
        }
        let holders = self.doc.holders.get().saturating_sub(1);
        self.doc.holders.set(holders);
        if holders == 0 {
            let key = (
                Arc::as_ptr(&self.client) as usize,
                self.uri.as_str().to_string(),
            );
            DOCUMENTS.with(|docs| docs.borrow_mut().remove(&key));
            self.client.did_close(self.uri.clone());
        }
    }

    /// The server's edits to the text, then formatting the document.
    pub fn format(
        &self,
        text: &Rope,
        tab_size: usize,
        insert_spaces: bool,
        cx: &App,
    ) -> Task<Result<Vec<lsp_types::TextEdit>, String>> {
        self.sync(text);
        let params = lsp_types::DocumentFormattingParams {
            text_document: TextDocumentIdentifier {
                uri: self.uri.clone(),
            },
            options: lsp_types::FormattingOptions {
                tab_size: tab_size as u32,
                insert_spaces,
                // Only what Monaco sends: the rest is the server's own
                // configuration's.
                ..Default::default()
            },
            work_done_progress_params: Default::default(),
        };
        let client = self.client.clone();
        cx.background_executor().spawn(async move {
            Ok(client
                .request::<Formatting>(params)
                .await?
                .unwrap_or_default())
        })
    }

    /// Where the symbol at `offset` is and what it's called, if it can be
    /// renamed (`prepareRename`, when the server offers it).
    pub fn prepare_rename(
        &self,
        text: &Rope,
        offset: usize,
        cx: &App,
    ) -> Task<Result<Option<lsp_types::PrepareRenameResponse>, String>> {
        let params = self.at(text, offset);
        let client = self.client.clone();
        let prepares = matches!(
            client.capabilities().rename_provider,
            Some(lsp_types::OneOf::Right(lsp_types::RenameOptions {
                prepare_provider: Some(true),
                ..
            }))
        );
        cx.background_executor().spawn(async move {
            if !prepares {
                return Ok(None);
            }
            client
                .request::<lsp_types::request::PrepareRenameRequest>(params)
                .await
        })
    }

    pub fn rename(
        &self,
        text: &Rope,
        offset: usize,
        new_name: String,
        cx: &App,
    ) -> Task<Result<Option<lsp_types::WorkspaceEdit>, String>> {
        let params = lsp_types::RenameParams {
            text_document_position: self.at(text, offset),
            new_name,
            work_done_progress_params: Default::default(),
        };
        let client = self.client.clone();
        cx.background_executor()
            .spawn(async move { client.request::<lsp_types::request::Rename>(params).await })
    }

    pub fn references(
        &self,
        text: &Rope,
        offset: usize,
        cx: &App,
    ) -> Task<Result<Vec<lsp_types::Location>, String>> {
        let params = lsp_types::ReferenceParams {
            text_document_position: self.at(text, offset),
            context: lsp_types::ReferenceContext {
                include_declaration: true,
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        };
        let client = self.client.clone();
        cx.background_executor().spawn(async move {
            Ok(client
                .request::<lsp_types::request::References>(params)
                .await?
                .unwrap_or_default())
        })
    }

    /// Where the symbol at `offset` has its type defined, is implemented or
    /// is declared (Monaco's Go to Type Definition, Implementations and
    /// Declaration).
    pub fn navigate(
        &self,
        kind: Navigation,
        text: &Rope,
        offset: usize,
        cx: &App,
    ) -> Task<Result<Vec<lsp_types::Location>, String>> {
        use lsp_types::request::{
            GotoDeclaration, GotoDefinition, GotoImplementation, GotoTypeDefinition,
        };
        let params = GotoDefinitionParams {
            text_document_position_params: self.at(text, offset),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        };
        let client = self.client.clone();
        cx.background_executor().spawn(async move {
            let response = match kind {
                Navigation::Definition => client.request::<GotoDefinition>(params).await?,
                Navigation::TypeDefinition => client.request::<GotoTypeDefinition>(params).await?,
                Navigation::Implementation => client.request::<GotoImplementation>(params).await?,
                Navigation::Declaration => client.request::<GotoDeclaration>(params).await?,
            };
            Ok(match response {
                Some(GotoDefinitionResponse::Scalar(location)) => vec![location],
                Some(GotoDefinitionResponse::Array(locations)) => locations,
                Some(GotoDefinitionResponse::Link(links)) => links
                    .into_iter()
                    .map(|l| lsp_types::Location::new(l.target_uri, l.target_selection_range))
                    .collect(),
                None => Vec::new(),
            })
        })
    }

    /// The signature of the call the cursor is in (Monaco's parameter hints).
    pub fn signature_help(
        &self,
        text: &Rope,
        offset: usize,
        cx: &App,
    ) -> Task<Result<Option<lsp_types::SignatureHelp>, String>> {
        let params = lsp_types::SignatureHelpParams {
            context: None,
            text_document_position_params: self.at(text, offset),
            work_done_progress_params: Default::default(),
        };
        let client = self.client.clone();
        cx.background_executor().spawn(async move {
            client
                .request::<lsp_types::request::SignatureHelpRequest>(params)
                .await
        })
    }

    /// The other places the symbol at `offset` appears in this file, as
    /// byte ranges, and whether each is written there (Monaco's document
    /// highlights).
    pub fn document_highlights(
        &self,
        text: &Rope,
        offset: usize,
        cx: &App,
    ) -> Task<Result<Vec<Highlight>, String>> {
        let params = lsp_types::DocumentHighlightParams {
            text_document_position_params: self.at(text, offset),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        };
        let client = self.client.clone();
        let source = text.to_string();
        cx.background_executor().spawn(async move {
            let highlights = client
                .request::<lsp_types::request::DocumentHighlightRequest>(params)
                .await?
                .unwrap_or_default();
            let utf32 = client.uses_utf32();
            let offset = |p| impulse_lsp::edits::offset_of(&source, p, utf32);
            Ok(highlights
                .into_iter()
                .map(|h| {
                    let write = h.kind == Some(lsp_types::DocumentHighlightKind::WRITE);
                    (offset(h.range.start)..offset(h.range.end), write)
                })
                .filter(|(range, _)| range.start < range.end)
                .collect())
        })
    }

    /// Whether the server draws inlay hints (`inlayHintProvider`).
    pub fn has_inlay_hints(&self) -> bool {
        self.client
            .capabilities()
            .inlay_hint_provider
            .is_some_and(|provider| !matches!(provider, lsp_types::OneOf::Left(false)))
    }

    /// The server's inlay hints for the lines `rows` (Monaco's inlay hints
    /// provider): byte offsets in `text`, their labels (a label in parts
    /// joined) and whether each has room before and after it.
    pub fn inlay_hints(
        &self,
        text: &Rope,
        rows: std::ops::Range<usize>,
        cx: &App,
    ) -> Task<Result<Vec<InlayHintAt>, String>> {
        self.sync(text);
        let last = text.lines_len().saturating_sub(1);
        let first = rows.start.min(last);
        let start = text.line_start_offset(first);
        let end = text.line_end_offset(rows.end.saturating_sub(1).clamp(first, last));
        let params = lsp_types::InlayHintParams {
            text_document: TextDocumentIdentifier {
                uri: self.uri.clone(),
            },
            range: lsp_types::Range::new(self.position(text, start), self.position(text, end)),
            work_done_progress_params: Default::default(),
        };
        let client = self.client.clone();
        let source = text.to_string();
        cx.background_executor().spawn(async move {
            let hints = client
                .request::<lsp_types::request::InlayHintRequest>(params)
                .await?
                .unwrap_or_default();
            let utf32 = client.uses_utf32();
            Ok(hints
                .into_iter()
                .map(|hint| {
                    let label = match hint.label {
                        lsp_types::InlayHintLabel::String(label) => label,
                        lsp_types::InlayHintLabel::LabelParts(parts) => {
                            parts.into_iter().map(|part| part.value).collect()
                        }
                    };
                    InlayHintAt {
                        offset: impulse_lsp::edits::offset_of(&source, hint.position, utf32),
                        label,
                        padding_left: hint.padding_left.unwrap_or(false),
                        padding_right: hint.padding_right.unwrap_or(false),
                    }
                })
                .collect())
        })
    }

    /// The file's symbols in document order (the palette's @ mode).
    pub fn document_symbols(
        &self,
        text: &Rope,
        cx: &App,
    ) -> Task<Result<Vec<impulse_kit::document_symbols::OutlineSymbol>, String>> {
        self.sync(text);
        let params = lsp_types::DocumentSymbolParams {
            text_document: TextDocumentIdentifier {
                uri: self.uri.clone(),
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        };
        let client = self.client.clone();
        cx.background_executor().spawn(async move {
            let response = client
                .request::<lsp_types::request::DocumentSymbolRequest>(params)
                .await?;
            let json = serde_json::to_vec(&response).map_err(|e| e.to_string())?;
            Ok(impulse_kit::document_symbols::parse(&json))
        })
    }

    /// The project's symbols matching `query`, each with its file (the
    /// palette's # mode).
    pub fn workspace_symbols(
        &self,
        query: String,
        cx: &App,
    ) -> Task<Result<Vec<(impulse_kit::document_symbols::OutlineSymbol, String)>, String>> {
        let params = lsp_types::WorkspaceSymbolParams {
            query,
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        };
        let client = self.client.clone();
        cx.background_executor().spawn(async move {
            let response = client
                .request::<lsp_types::request::WorkspaceSymbolRequest>(params)
                .await?;
            let json = serde_json::to_vec(&response).map_err(|e| e.to_string())?;
            Ok(impulse_kit::document_symbols::parse_workspace(&json))
        })
    }

    /// The LSP position of a byte offset, in the server's encoding.
    fn position(&self, text: &Rope, offset: usize) -> Position {
        let chars = text.offset_to_position(offset);
        if self.client.uses_utf32() {
            return chars;
        }
        let line = text.slice_line(chars.line as usize);
        let byte = line.char_to_byte_idx(chars.character as usize);
        Position::new(chars.line, line.byte_to_utf16_idx(byte) as u32)
    }

    fn at(&self, text: &Rope, offset: usize) -> TextDocumentPositionParams {
        self.sync(text);
        TextDocumentPositionParams {
            text_document: TextDocumentIdentifier {
                uri: self.uri.clone(),
            },
            position: self.position(text, offset),
        }
    }
}

/// A UTF-16 position in `text` as the editor's (characters into the line).
fn utf16_to_chars(text: &Rope, position: Position) -> Position {
    let row = position.line as usize;
    if row >= text.lines_len() {
        return position;
    }
    let line = text.slice_line(row).to_string();
    let mut units = 0u32;
    let mut chars = 0u32;
    for c in line.chars() {
        if units >= position.character {
            break;
        }
        units += c.len_utf16() as u32;
        chars += 1;
    }
    Position::new(position.line, chars)
}

fn failed(error: String) -> anyhow::Error {
    anyhow::anyhow!(error)
}

impl CompletionProvider for DocumentLink {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        trigger: CompletionContext,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<CompletionResponse>> {
        let params = CompletionParams {
            text_document_position: self.at(text, offset),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
            context: Some(trigger),
        };
        // What's typed of the word at the cursor narrows the server's list.
        let line_start = text.line_start_offset(text.offset_to_point(offset).row);
        let prefix = typed_prefix(&text.slice(line_start..offset).to_string()).to_string();
        let client = self.client.clone();
        let text = text.clone();
        cx.background_executor().spawn(async move {
            let items = match client.request::<Completion>(params).await.map_err(failed)? {
                Some(CompletionResponse::Array(items)) => items,
                Some(CompletionResponse::List(list)) => list.items,
                None => Vec::new(),
            };
            let items = filter_completions(items, &prefix);
            // As the editor applies them: one edit each, in characters,
            // auto-imports included.
            let items = impulse_lsp::completion::editor_completions(
                items,
                &text.to_string(),
                offset,
                prefix.len(),
                client.uses_utf32(),
            );
            Ok(CompletionResponse::Array(items))
        })
    }

    fn is_completion_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        let triggers = self
            .client
            .capabilities()
            .completion_provider
            .and_then(|c| c.trigger_characters)
            .unwrap_or_default();
        new_text.chars().all(|c| c.is_alphanumeric() || c == '_')
            || triggers.iter().any(|t| t == new_text)
    }
}

impl HoverProvider for DocumentLink {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<Option<lsp_types::Hover>>> {
        let params = HoverParams {
            text_document_position_params: self.at(text, offset),
            work_done_progress_params: Default::default(),
        };
        let client = self.client.clone();
        let text = text.clone();
        cx.background_executor().spawn(async move {
            let mut hover = client
                .request::<HoverRequest>(params)
                .await
                .map_err(failed)?;
            // GPUI Kit reads the range's columns as characters.
            if !client.uses_utf32() {
                if let Some(hover) = &mut hover {
                    hover.range = hover.range.map(|r| {
                        lsp_types::Range::new(
                            utf16_to_chars(&text, r.start),
                            utf16_to_chars(&text, r.end),
                        )
                    });
                }
            }
            Ok(hover)
        })
    }
}

impl DefinitionProvider for DocumentLink {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<Vec<LocationLink>>> {
        let params = GotoDefinitionParams {
            text_document_position_params: self.at(text, offset),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        };
        let client = self.client.clone();
        let (text, uri) = (text.clone(), self.uri.clone());
        cx.background_executor().spawn(async move {
            let mut links = match client
                .request::<GotoDefinition>(params)
                .await
                .map_err(failed)?
            {
                Some(GotoDefinitionResponse::Link(links)) => links,
                Some(GotoDefinitionResponse::Scalar(location)) => vec![link(location)],
                Some(GotoDefinitionResponse::Array(locations)) => {
                    locations.into_iter().map(link).collect()
                }
                None => Vec::new(),
            };
            // GPUI Kit reads this document's columns as characters.
            if !client.uses_utf32() {
                let chars = |p: Position| utf16_to_chars(&text, p);
                let range =
                    |r: lsp_types::Range| lsp_types::Range::new(chars(r.start), chars(r.end));
                for link in &mut links {
                    link.origin_selection_range = link.origin_selection_range.map(range);
                    if link.target_uri == uri {
                        link.target_range = range(link.target_range);
                        link.target_selection_range = range(link.target_selection_range);
                    }
                }
            }
            Ok(links)
        })
    }
}

impl CodeActionProvider for DocumentLink {
    fn id(&self) -> SharedString {
        self.client.name.clone().into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: std::ops::Range<usize>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<Vec<lsp_types::CodeAction>>> {
        let text = state.read(cx).text().clone();
        self.sync(&text);
        let (start, end) = (
            self.position(&text, range.start),
            self.position(&text, range.end),
        );
        // The diagnostics the range touches, so quick fixes show.
        let key = |p: &lsp_types::Position| (p.line, p.character);
        let diagnostics = self
            .diagnostics
            .borrow()
            .iter()
            .filter(|d| key(&d.range.start) <= key(&end) && key(&d.range.end) >= key(&start))
            .cloned()
            .collect();
        let params = lsp_types::CodeActionParams {
            text_document: TextDocumentIdentifier {
                uri: self.uri.clone(),
            },
            range: lsp_types::Range::new(start, end),
            context: lsp_types::CodeActionContext {
                diagnostics,
                only: None,
                trigger_kind: Some(lsp_types::CodeActionTriggerKind::INVOKED),
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        };
        let client = self.client.clone();
        cx.background_executor().spawn(async move {
            let actions = client.request::<CodeActionRequest>(params).await;
            log::debug!(
                "code actions: {:?}",
                actions.as_ref().map(|a| a.as_ref().map_or(0, Vec::len))
            );
            let actions = actions.map_err(failed)?;
            Ok(actions
                .unwrap_or_default()
                .into_iter()
                .map(|action| match action {
                    lsp_types::CodeActionOrCommand::CodeAction(action) => action,
                    lsp_types::CodeActionOrCommand::Command(command) => lsp_types::CodeAction {
                        title: command.title.clone(),
                        command: Some(command),
                        ..Default::default()
                    },
                })
                .collect())
        })
    }

    fn perform_code_action(
        &self,
        state: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _push_to_history: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<()>> {
        let client = self.client.clone();
        let uri = self.uri.clone();
        let utf32 = client.uses_utf32();
        let handler = self.apply_edit.borrow().clone();
        let origin = self.path.clone();
        window.spawn(cx, async move |cx| {
            // Servers may leave the edit out until the action is picked.
            let action = if action.edit.is_none() && action.data.is_some() {
                client
                    .request::<CodeActionResolveRequest>(action.clone())
                    .await
                    .unwrap_or(action)
            } else {
                action
            };
            if let Some(edit) = &action.edit {
                match handler {
                    // Across files, asking first when it reaches far.
                    Some(handler) => {
                        let pending = crate::editor::workspace_edits::PendingEdit {
                            edit: impulse_lsp::workspace_edit::WorkspaceEdit::from(edit),
                            utf32,
                            origin,
                            server_root: client.root.clone(),
                            title: action.title.clone(),
                        };
                        cx.update(|window, cx| handler(pending, window, cx))?;
                    }
                    None => {
                        let (here, _) = edits_for(edit, &uri);
                        cx.update(|window, cx| apply_edits(&state, &here, utf32, window, cx))?;
                    }
                }
            }
            if let Some(command) = action.command {
                let params = lsp_types::ExecuteCommandParams {
                    command: command.command,
                    arguments: command.arguments.unwrap_or_default(),
                    work_done_progress_params: Default::default(),
                };
                client
                    .request::<ExecuteCommand>(params)
                    .await
                    .map_err(failed)?;
            }
            Ok(())
        })
    }
}

/// A workspace edit's text edits for `uri`, and how many it has for other
/// files.
fn edits_for(edit: &lsp_types::WorkspaceEdit, uri: &Uri) -> (Vec<lsp_types::TextEdit>, usize) {
    let mut here = Vec::new();
    let mut elsewhere = 0;
    for (target, edits) in edit.changes.iter().flatten() {
        if target == uri {
            here.extend(edits.iter().cloned());
        } else {
            elsewhere += edits.len();
        }
    }
    let document_edits: Vec<&lsp_types::TextDocumentEdit> = match &edit.document_changes {
        Some(lsp_types::DocumentChanges::Edits(edits)) => edits.iter().collect(),
        Some(lsp_types::DocumentChanges::Operations(operations)) => operations
            .iter()
            .filter_map(|op| match op {
                lsp_types::DocumentChangeOperation::Edit(edit) => Some(edit),
                lsp_types::DocumentChangeOperation::Op(_) => {
                    elsewhere += 1;
                    None
                }
            })
            .collect(),
        None => Vec::new(),
    };
    for document in document_edits {
        let edits = document.edits.iter().map(|edit| match edit {
            lsp_types::OneOf::Left(edit) => edit.clone(),
            lsp_types::OneOf::Right(annotated) => annotated.text_edit.clone(),
        });
        if document.text_document.uri == *uri {
            here.extend(edits);
        } else {
            elsewhere += edits.count();
        }
    }
    (here, elsewhere)
}

/// Apply a server's edits to an editor as one change (one undo step), only
/// over the span that changed so the cursor stays put outside it.
pub fn apply_edits(
    state: &Entity<EditorState>,
    edits: &[lsp_types::TextEdit],
    utf32: bool,
    window: &mut Window,
    cx: &mut App,
) {
    if edits.is_empty() {
        return;
    }
    state.update(cx, |state, cx| {
        let old = state.value().to_string();
        let Some(new) = impulse_lsp::edits::apply_text_edits(&old, edits, utf32) else {
            log::warn!("a language server sent overlapping edits; nothing was changed");
            return;
        };
        let (range, replacement) = impulse_lsp::edits::changed_span(&old, &new);
        if range.is_empty() && replacement.is_empty() {
            return;
        }
        let utf16 = |byte: usize| old[..byte].encode_utf16().count();
        state.replace_text_in_range(
            Some(utf16(range.start)..utf16(range.end)),
            replacement,
            window,
            cx,
        );
    });
}

/// A `Location` as the `LocationLink` GPUI Kit navigates to.
fn link(location: lsp_types::Location) -> LocationLink {
    LocationLink {
        origin_selection_range: None,
        target_uri: location.uri,
        target_range: location.range,
        target_selection_range: location.range,
    }
}

/// A document highlight: its range, and whether it's a write.
type Highlight = (std::ops::Range<usize>, bool);

/// An inlay hint from the server, at a byte offset of the text it was asked
/// for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlayHintAt {
    pub offset: usize,
    pub label: String,
    pub padding_left: bool,
    pub padding_right: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folders_lsp_json_made_written_or_removed_is_a_change() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("impulse-lsp-stamp-{}", std::process::id()));
        let (a, b) = (root.join("a"), root.join("b"));
        for folder in [&a, &b] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(b.join(".impulse-lsp.json"), "{}").unwrap();
        let none = config_stamp(vec![a.clone()]);
        // A file opened in another folder changes nothing.
        let both = config_stamp(vec![a.clone(), b.clone()]);
        assert!(!config_changed(&ConfigStamp::new(), &none));
        assert!(!config_changed(&none, &both) && !config_changed(&both, &none));
        std::fs::write(a.join(".impulse-lsp.json"), "{}").unwrap();
        let made = config_stamp(vec![a.clone(), b.clone()]);
        assert!(config_changed(&both, &made));
        let file = std::fs::File::options()
            .write(true)
            .open(a.join(".impulse-lsp.json"))
            .unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH).unwrap();
        let written = config_stamp(vec![a.clone()]);
        assert!(config_changed(&made, &written));
        std::fs::remove_file(a.join(".impulse-lsp.json")).unwrap();
        assert!(config_changed(&written, &config_stamp(vec![a])));

        // A folder's files are known from when they were first read, also
        // when they change before anything else looked.
        let mut known = config_stamp(Vec::new());
        note_config(&mut known, b.clone());
        std::fs::write(b.join(".impulse-lsp.json"), "{}").unwrap();
        note_config(&mut known, b.clone());
        let now = config_stamp(vec![b.clone()]);
        assert!(config_changed(&known, &now));
        // With its last file closed and another opened later, too.
        known.extend(now);
        known.extend(config_stamp(Vec::new()));
        std::fs::remove_file(b.join(".impulse-lsp.json")).unwrap();
        note_config(&mut known, b.clone());
        assert!(config_changed(&known, &config_stamp(vec![b])));
        std::fs::remove_dir_all(root).unwrap();
    }
}
