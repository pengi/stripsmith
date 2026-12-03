//! MCP endpoint of the GUI: the stripsmith tools over streamable HTTP on
//! 127.0.0.1, on the GUI's own shared workspace, so an AI client edits the
//! open document live.
//!
//! The server runs on a tokio runtime in a background thread. Tool calls
//! lock the workspace per call; a watcher task polls the workspace
//! revisions every [`WATCH_INTERVAL`] (with `try_lock`, so it never waits
//! behind the UI) and wakes the UI on a change.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use eframe::egui;
use stripsmith_mcp::{ServerOptions, SharedWorkspace, http_url, serve_http};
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

/// Settings the running server was started with.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Running {
    port: u16,
    allow_print: bool,
    printer: Option<String>,
    root: Option<PathBuf>,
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

    /// Starts, restarts or stops the server to follow `prefs`. `printer`
    /// is the default printer of the print tools.
    pub fn apply(
        &mut self,
        ctx: &egui::Context,
        ws: &SharedWorkspace,
        prefs: &McpPrefs,
        printer: Option<String>,
    ) {
        let want = prefs.enabled.then(|| Running {
            port: prefs.port,
            allow_print: prefs.allow_print,
            printer: prefs.allow_print.then_some(printer).flatten(),
            root: prefs.effective_root(),
        });
        if want == self.running {
            return;
        }
        self.stop();
        if let Some(r) = want {
            self.start(ctx, ws, r);
        }
    }

    fn start(&mut self, ctx: &egui::Context, ws: &SharedWorkspace, run: Running) {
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
        let options = ServerOptions {
            allow_print: run.allow_print,
            printer: run.printer.clone(),
            root: run.root.clone(),
            host_editor: true,
        };
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, run.port));
        self.thread = Some(
            std::thread::Builder::new()
                .name("stripsmith-mcp".to_owned())
                .spawn(move || {
                    // The previous server must release the port first.
                    if let Some(t) = previous {
                        let _ = t.join();
                    }
                    serve(ctx, ws, options, addr, &status, rx);
                })
                .expect("spawning a thread succeeds"),
        );
        self.stop = Some(tx);
        self.running = Some(run);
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
    options: ServerOptions,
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

/// Wakes the UI when a document changes. `try_lock` skips a tick while
/// the UI or a tool call holds the workspace.
async fn watch(ws: SharedWorkspace, ctx: egui::Context) {
    let mut last = None;
    loop {
        tokio::time::sleep(WATCH_INTERVAL).await;
        let seen = match ws.try_lock() {
            Ok(w) => Some(
                w.list()
                    .iter()
                    .map(|d| (d.id.clone(), d.revision, d.dirty, d.path.clone()))
                    .collect::<Vec<_>>(),
            ),
            Err(_) => None,
        };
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
}
