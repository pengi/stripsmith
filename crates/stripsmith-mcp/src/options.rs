//! Options shared by all sessions of a server, changeable while it runs,
//! and the registry of open sessions told about tool-list changes.
//!
//! Tool calls read the options per call. Locks are std locks held only for
//! a copy or a swap, never across an `await`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::Duration;

use rmcp::RoleServer;
use rmcp::service::Peer;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::ServerOptions;

/// Time one session gets to take a `tools/list_changed` notification; a
/// session that does not is dropped from the registry.
const NOTIFY_TIMEOUT: Duration = Duration::from_secs(5);

/// Server options shared by every session, the host and the notifier.
/// `allow_print`, `printer` and `root` change while the server runs;
/// `host_editor` is fixed. Clones share the same state.
#[derive(Debug, Clone)]
pub struct SharedOptions {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    host_editor: bool,
    live: RwLock<Live>,
    sessions: Mutex<Sessions>,
    /// Counts tool-set changes; the notifier and `subscriptions/listen`
    /// streams wait on it. A `watch` keeps only the latest value, so quick
    /// toggles coalesce into one notification, which only asks clients to
    /// list the tools again.
    tool_set: watch::Sender<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Live {
    allow_print: bool,
    printer: Option<String>,
    root: Option<PathBuf>,
}

#[derive(Debug, Default)]
struct Sessions {
    next_id: u64,
    peers: Vec<(u64, Peer<RoleServer>)>,
}

impl From<ServerOptions> for SharedOptions {
    fn from(options: ServerOptions) -> Self {
        Self::new(options)
    }
}

impl SharedOptions {
    /// Returns shared options starting at `options`.
    pub fn new(options: ServerOptions) -> Self {
        let ServerOptions {
            allow_print,
            printer,
            root,
            host_editor,
        } = options;
        Self {
            inner: Arc::new(Inner {
                host_editor,
                live: RwLock::new(Live {
                    allow_print,
                    printer,
                    root,
                }),
                sessions: Mutex::default(),
                tool_set: watch::Sender::new(0),
            }),
        }
    }

    /// Returns the current values.
    pub fn get(&self) -> ServerOptions {
        let live = self.live();
        ServerOptions {
            allow_print: live.allow_print,
            printer: live.printer,
            root: live.root,
            host_editor: self.inner.host_editor,
        }
    }

    /// Returns whether the printer tools are listed and callable.
    pub fn allow_print(&self) -> bool {
        self.read().allow_print
    }

    /// Returns the default printer of the print tools.
    pub fn printer(&self) -> Option<String> {
        self.read().printer.clone()
    }

    /// Returns the directory that confines the file paths of the tools.
    pub fn root(&self) -> Option<PathBuf> {
        self.read().root.clone()
    }

    /// Returns whether the host shows the editor document.
    pub fn host_editor(&self) -> bool {
        self.inner.host_editor
    }

    /// Allows or forbids printing. A change notifies every open session
    /// that the tool list changed. Calls already past the check finish.
    pub fn set_allow_print(&self, allow: bool) {
        let changed = {
            let mut live = self.write();
            std::mem::replace(&mut live.allow_print, allow) != allow
        };
        // After the write: a client that lists the tools on the
        // notification sees the new set.
        if changed {
            self.inner.tool_set.send_modify(|n| *n += 1);
        }
    }

    /// Sets the default printer of the print tools.
    pub fn set_printer(&self, printer: Option<String>) {
        self.write().printer = printer;
    }

    /// Sets the directory that confines the file paths of the tools.
    pub fn set_root(&self, root: Option<PathBuf>) {
        self.write().root = root;
    }

    /// Returns the number of open sessions that receive tool-list
    /// notifications. Closed sessions are dropped first.
    pub fn session_count(&self) -> usize {
        let mut sessions = self.sessions();
        sessions.peers.retain(|(_, p)| !p.is_transport_closed());
        sessions.peers.len()
    }

    /// Registers an initialized session for tool-list notifications.
    pub(crate) fn register(&self, peer: Peer<RoleServer>) {
        let mut sessions = self.sessions();
        sessions.peers.retain(|(_, p)| !p.is_transport_closed());
        let id = sessions.next_id;
        sessions.next_id += 1;
        sessions.peers.push((id, peer));
    }

    /// Returns a receiver that changes with the tool set.
    pub(crate) fn tool_changes(&self) -> watch::Receiver<u64> {
        self.inner.tool_set.subscribe()
    }

    /// Sends `notifications/tools/list_changed` to every registered
    /// session after each tool-set change, until `cancel` fires. Sessions
    /// that are closed or do not take the notification are dropped.
    pub(crate) async fn notify_sessions(self, cancel: CancellationToken) {
        let mut changes = self.tool_changes();
        changes.mark_unchanged();
        loop {
            tokio::select! {
                () = cancel.cancelled() => return,
                changed = changes.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
            }
            changes.mark_unchanged();
            let peers: Vec<_> = self.sessions().peers.clone();
            // Concurrently, so a stalled session does not delay the others.
            let mut sends = JoinSet::new();
            for (id, peer) in peers {
                sends.spawn(async move {
                    let sent = !peer.is_transport_closed()
                        && matches!(
                            tokio::time::timeout(NOTIFY_TIMEOUT, peer.notify_tool_list_changed())
                                .await,
                            Ok(Ok(()))
                        );
                    (id, sent)
                });
            }
            let mut gone = Vec::new();
            while let Some(done) = sends.join_next().await {
                if let Ok((id, false)) = done {
                    gone.push(id);
                }
            }
            if !gone.is_empty() {
                self.sessions().peers.retain(|(id, _)| !gone.contains(id));
            }
        }
    }

    fn live(&self) -> Live {
        self.read().clone()
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, Live> {
        self.inner
            .live
            .read()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Live> {
        self.inner
            .live
            .write()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn sessions(&self) -> MutexGuard<'_, Sessions> {
        self.inner
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}
