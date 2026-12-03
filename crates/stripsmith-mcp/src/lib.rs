//! MCP server over a [`stripsmith_app::Workspace`].
//!
//! [`server`] wraps a shared workspace in a [`StripsmithServer`], which
//! implements the rmcp `ServerHandler`. The binary serves it on stdio
//! ([`serve_stdio`]); a GUI can host the same tools on its own workspace by
//! passing the handle it already holds and any rmcp transport to
//! `ServiceExt::serve`, or over streamable HTTP with [`serve_http`].
//!
//! Tool failures are `is_error` results whose text is the library's
//! `[code]: message`; request-level problems use `[mcp error]`.

mod document_tools;
mod http;
mod print_tools;
mod util;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::{ServerHandler, ServiceExt, tool_handler};
use stripsmith_app::{DocId, Workspace};

pub use http::{HttpEndpoint, MCP_PATH, http_url, serve_http};
pub use util::ToolError;

/// Workspace handle shared between the server and its host.
pub type SharedWorkspace = Arc<Mutex<Workspace>>;

/// Behaviour switches of the server.
#[derive(Debug, Clone, Default)]
pub struct ServerOptions {
    /// Registers the printer tools. Without it a client can design and
    /// preview but not spend tape.
    pub allow_print: bool,
    /// Printer name or URI used when a print tool gets none.
    pub printer: Option<String>,
    /// Confines the file paths of open, save, list and asset tools to this
    /// directory.
    pub root: Option<PathBuf>,
    /// A host editor window shows the workspace's editor document
    /// ([`Workspace::editor`]).
    pub host_editor: bool,
}

const INSTRUCTIONS: &str = "\
Designs and prints labels for Brother P-touch tape printers. Units are mm. \
Coordinates: x runs along the tape, y across it, from the top-left of the \
printable area; new_template, get_template and render_preview report its \
height (`layout`). \
Workflow: open_template or new_template returns a document id; change it \
with apply_commands (one undo step per call; get_schema `command` lists \
every command); call render_preview to look at the result and fix issues; \
save_template writes it. Elements are text, barcode, qr, image, rect and \
line; text can use `{{ field }}` placeholders filled from `data`. \
Templates hold layout and fields only: data rows come with each call \
(`data`, `rows`) or from CSV/JSON files the user keeps. This is by design; \
do not suggest storing rows in a template. \
list_tape_products gives the tape of a cassette by order code (e.g. TZe-241). \
Editor window: the document listed with `pinned: true` is open in the \
stripsmith editor, and the id `editor` names it in every tool. The user \
sees each change live and undoes it there; it cannot be closed. Its \
`selection` lists the element ids the user selected, so \"this\" or \"the \
selected\" refers to them. show_in_editor (when available) puts a new or \
opened document into the window. Pass `expected_revision` from the last \
read to apply_commands so the user's edits are not overwritten, and give \
each change a short `label` for the user's undo history. \
QR size: `quiet_zone` (blank modules inside the frame, 0-4) and \
`module_dots` (fixed dots per module) on qr elements; render_preview \
`elements` reports the resulting modules, dots per module and size. \
Printer tools exist only when printing is allowed (`stripsmith-mcp \
--allow-print`, or \"Allow AI to print\" in the editor settings); they \
consume tape, so confirm with the user before printing.";

/// Server handler exposing the stripsmith tools.
#[derive(Clone)]
pub struct StripsmithServer {
    pub(crate) workspace: SharedWorkspace,
    pub(crate) options: Arc<ServerOptions>,
    tool_router: ToolRouter<Self>,
}

/// Returns a server over `workspace`. Printer tools are registered only
/// when `options.allow_print` is set, `show_in_editor` only when
/// `options.host_editor` is.
pub fn server(workspace: SharedWorkspace, options: ServerOptions) -> StripsmithServer {
    let mut tool_router = StripsmithServer::document_router();
    if options.host_editor {
        tool_router += StripsmithServer::editor_router();
    }
    if options.allow_print {
        tool_router += StripsmithServer::print_router();
    }
    StripsmithServer {
        workspace,
        options: Arc::new(options),
        tool_router,
    }
}

impl StripsmithServer {
    /// Locks the workspace. A panic in an earlier call poisons the mutex;
    /// the workspace stays consistent because commands apply atomically.
    pub(crate) fn lock(&self) -> MutexGuard<'_, Workspace> {
        self.workspace
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn doc_id(doc: &str) -> DocId {
        DocId::from(doc)
    }

    /// Returns the explicit printer, else the configured default.
    pub(crate) fn printer<'a>(&'a self, printer: &'a Option<String>) -> Option<&'a str> {
        printer.as_deref().or(self.options.printer.as_deref())
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for StripsmithServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "stripsmith-mcp",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(INSTRUCTIONS)
    }
}

/// Serves `server` on stdin and stdout until the client disconnects.
pub async fn serve_stdio(server: StripsmithServer) -> Result<(), String> {
    let running = server
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|e| format!("[mcp error]: Cannot start server: {e}"))?;
    running
        .waiting()
        .await
        .map(|_| ())
        .map_err(|e| format!("[mcp error]: Server stopped: {e}"))
}
