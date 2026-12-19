//! MCP endpoint of the GUI: the stripsmith tools over streamable HTTP on
//! 127.0.0.1, on the GUI's own shared workspace, so an AI client edits the
//! open document live.
//!
//! The server runs on a tokio runtime in a background thread. Only a port
//! change, or turning the endpoint off and on, restarts it; printing, the
//! default printer and the root folder are [`SharedOptions`] the running
//! server reads per call, so AI sessions survive those changes. Tool calls
//! lock the workspace per call; a watcher task polls the revisions of the
//! documents and their data rows every [`WATCH_INTERVAL`] (with
//! `try_lock`, so it never waits behind the UI) and wakes the UI on a
//! change.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use eframe::egui;
use stripsmith_app::{DataRows, DocId, Workspace};
use stripsmith_mcp::{ServerOptions, SharedOptions, SharedWorkspace, http_url, serve_http};
use tokio::sync::oneshot;

use crate::prefs::McpPrefs;

/// Interval of the revision watcher.
pub const WATCH_INTERVAL: Duration = Duration::from_millis(200);
/// Time the server gets to end its sessions when it stops.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Returns the command that registers the endpoint with Claude Code for
/// all of the user's projects.
pub fn setup_command(url: &str) -> String {
    format!("claude mcp add --scope user --transport http stripsmith {url}")
}

/// Returns the endpoint URL for `port` on the loopback address.
pub fn url_for(port: u16) -> String {
    http_url(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
}

/// State of the endpoint.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum HostStatus {
    #[default]
    Off,
    Starting,
    /// Serving at the URL.
    Running(String),
    /// Library message of a failed start (port in use).
    Failed(String),
}

/// Endpoint state with the generation of the server it belongs to. Each
/// start and stop begins a new generation; a server thread whose
/// generation is over leaves the state alone, so a server stopped while
/// it was still binding cannot report itself as running.
#[derive(Debug, Default)]
struct Shared {
    generation: u64,
    status: HostStatus,
}

/// The current server: its port and the options its sessions read.
struct Running {
    port: u16,
    /// Last values pushed to `options`; compared each frame so the options
    /// lock is taken only on a change.
    applied: ServerOptions,
    options: SharedOptions,
}

/// MCP endpoint host; at most one server at a time.
#[derive(Default)]
pub struct McpHost {
    shared: Arc<Mutex<Shared>>,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
    running: Option<Running>,
}

impl McpHost {
    /// Returns the endpoint state.
    pub fn status(&self) -> HostStatus {
        self.shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .status
            .clone()
    }

    /// Returns the options of the current server, if one runs.
    pub fn options(&self) -> Option<&SharedOptions> {
        self.running.as_ref().map(|r| &r.options)
    }

    /// Follows `prefs`: starts or stops the server, restarts it on a port
    /// change, and updates the options of the running server in place.
    /// `printer` is the default printer of the print tools.
    pub fn apply(
        &mut self,
        ctx: &egui::Context,
        ws: &SharedWorkspace,
        prefs: &McpPrefs,
        printer: Option<String>,
    ) {
        let root = match prefs.effective_root() {
            Ok(root) => root,
            // Fail closed: no root would serve unrestricted file access.
            Err(reason) if prefs.enabled => {
                self.refuse(reason);
                return;
            }
            Err(_) => None,
        };
        let want = ServerOptions {
            allow_print: prefs.allow_print,
            printer: prefs.allow_print.then_some(printer).flatten(),
            root,
            host_editor: true,
        };
        let port = prefs.enabled.then_some(prefs.port);
        // A refused start leaves a failed state without a server.
        if self.running.is_none() && port.is_none() && self.status() != HostStatus::Off {
            self.stop();
        }
        match (&mut self.running, port) {
            (Some(run), Some(port)) if run.port == port => {
                if run.applied != want {
                    // Printer and root first: a session told that the
                    // print tools appeared reads the new default printer.
                    run.options.set_printer(want.printer.clone());
                    run.options.set_root(want.root.clone());
                    run.options.set_allow_print(want.allow_print);
                    run.applied = want;
                }
            }
            (None, None) => {}
            (_, port) => {
                self.stop();
                if let Some(port) = port {
                    self.start(ctx, ws, port, want);
                }
            }
        }
    }

    /// Stops the server and shows `reason`; a repeated call with the same
    /// reason changes nothing.
    fn refuse(&mut self, reason: String) {
        let failed = HostStatus::Failed(reason);
        if self.running.is_some() || self.status() != failed {
            self.stop();
            self.next_generation(failed);
        }
    }

    fn start(&mut self, ctx: &egui::Context, ws: &SharedWorkspace, port: u16, want: ServerOptions) {
        let generation = self.next_generation(HostStatus::Starting);
        let (tx, rx) = oneshot::channel();
        let status = Status {
            shared: self.shared.clone(),
            generation,
            ctx: ctx.clone(),
        };
        let ws = ws.clone();
        let ctx = ctx.clone();
        let previous = self.thread.take();
        let options = SharedOptions::new(want.clone());
        let server_options = options.clone();
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        self.thread = Some(
            std::thread::Builder::new()
                .name("stripsmith-mcp".to_owned())
                .spawn(move || {
                    // The previous server must release the port first.
                    if let Some(t) = previous {
                        let _ = t.join();
                    }
                    serve(ctx, ws, server_options, addr, &status, rx);
                })
                .expect("spawning a thread succeeds"),
        );
        self.stop = Some(tx);
        self.running = Some(Running {
            port,
            applied: want,
            options,
        });
    }

    /// Stops the server without waiting for it; a later start waits.
    pub fn stop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
        self.running = None;
        self.next_generation(HostStatus::Off);
    }

    /// Ends the current generation and sets the state of the next one.
    fn next_generation(&self, status: HostStatus) -> u64 {
        let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        shared.generation += 1;
        shared.status = status;
        shared.generation
    }
}

impl Drop for McpHost {
    fn drop(&mut self) {
        self.stop();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// State handle of one server thread.
struct Status {
    shared: Arc<Mutex<Shared>>,
    generation: u64,
    ctx: egui::Context,
}

impl Status {
    /// Sets the state while this server's generation is current.
    fn set(&self, value: HostStatus) {
        let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        if shared.generation == self.generation {
            shared.status = value;
            self.ctx.request_repaint();
        }
    }
}

/// Runs the server until `stop` fires or its sender drops.
fn serve(
    ctx: egui::Context,
    ws: SharedWorkspace,
    options: SharedOptions,
    addr: SocketAddr,
    status: &Status,
    stop: oneshot::Receiver<()>,
) {
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("stripsmith-mcp-rt")
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            status.set(HostStatus::Failed(format!(
                "[mcp error]: Cannot start runtime: {e}"
            )));
            return;
        }
    };
    rt.block_on(async {
        let endpoint = match serve_http(ws.clone(), options, addr).await {
            Ok(e) => e,
            Err(e) => {
                status.set(HostStatus::Failed(e));
                return;
            }
        };
        status.set(HostStatus::Running(endpoint.url()));
        let watcher = tokio::spawn(watch(ws, ctx.clone()));
        let _ = stop.await;
        watcher.abort();
        let _ = tokio::time::timeout(SHUTDOWN_TIMEOUT, endpoint.shutdown()).await;
    });
    rt.shutdown_timeout(SHUTDOWN_TIMEOUT);
}

/// State of one open document the watcher compares: id, revision, dirty
/// flag, path and revision of the data rows.
type Seen = (DocId, u64, bool, Option<PathBuf>, Option<u64>);

fn seen(ws: &Workspace) -> Vec<Seen> {
    ws.list()
        .into_iter()
        .map(|d| {
            let rows = ws.rows(&d.id).ok().map(DataRows::revision);
            (d.id, d.revision, d.dirty, d.path, rows)
        })
        .collect()
}

/// Wakes the UI when a document or its data rows change. `try_lock` skips
/// a tick while the UI or a tool call holds the workspace.
async fn watch(ws: SharedWorkspace, ctx: egui::Context) {
    let mut last = None;
    loop {
        tokio::time::sleep(WATCH_INTERVAL).await;
        let seen = ws.try_lock().ok().map(|w| seen(&w));
        if let Some(seen) = seen {
            if last.as_ref().is_some_and(|l| *l != seen) {
                ctx.request_repaint();
            }
            last = Some(seen);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_command_names_endpoint() {
        assert_eq!(
            setup_command(&url_for(7413)),
            "claude mcp add --scope user --transport http stripsmith http://127.0.0.1:7413/mcp"
        );
    }

    /// A change of the data rows alone repaints a window without input.
    #[test]
    fn watcher_wakes_the_ui_on_data_rows() {
        let mut ws = Workspace::new(stripsmith_app::WorkspaceOptions {
            system_fonts: false,
            font_dirs: Vec::new(),
        })
        .unwrap();
        let doc = ws.new_document(12.0, 180, "t").unwrap();
        let ws: SharedWorkspace = Arc::new(Mutex::new(ws));
        let ctx = egui::Context::default();
        let (tx, rx) = std::sync::mpsc::channel();
        ctx.set_request_repaint_callback(move |_| {
            let _ = tx.send(());
        });
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let watcher = rt.spawn(watch(ws.clone(), ctx));
        assert!(rx.recv_timeout(3 * WATCH_INTERVAL).is_err(), "no change");
        ws.lock()
            .unwrap()
            .edit_rows(&doc, |r| r.set_cell(0, "name", "Ada"))
            .unwrap();
        rx.recv_timeout(Duration::from_secs(5))
            .expect("repaint after a change of the rows");
        watcher.abort();
    }

    #[test]
    fn restriction_without_folder_refuses_to_serve() {
        let ctx = egui::Context::default();
        let ws: SharedWorkspace = Arc::new(Mutex::new(
            stripsmith_app::Workspace::new(stripsmith_app::WorkspaceOptions {
                system_fonts: false,
                font_dirs: Vec::new(),
            })
            .unwrap(),
        ));
        let mut prefs = McpPrefs {
            enabled: true,
            restrict_root: true,
            root: None,
            ..McpPrefs::default()
        };
        let mut host = McpHost::default();
        let failed = HostStatus::Failed(crate::prefs::MISSING_ROOT.to_owned());
        for _ in 0..2 {
            host.apply(&ctx, &ws, &prefs, None);
            assert_eq!(host.status(), failed);
            assert!(host.options().is_none(), "no server runs");
        }
        // Switching the endpoint off clears the failure.
        prefs.enabled = false;
        host.apply(&ctx, &ws, &prefs, None);
        assert_eq!(host.status(), HostStatus::Off);
        // The restriction alone does not matter while the endpoint is off.
        host.apply(&ctx, &ws, &prefs, None);
        assert_eq!(host.status(), HostStatus::Off);
    }
}
