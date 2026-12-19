//! MCP server over a [`stripsmith_app::Workspace`].
//!
//! [`server`] wraps a shared workspace in a [`StripsmithServer`], which
//! implements the rmcp `ServerHandler`. The binary serves it on stdio
//! ([`serve_stdio`]); a GUI can host the same tools on its own workspace by
//! passing the handle it already holds and any rmcp transport to
//! `ServiceExt::serve`, or over streamable HTTP with [`serve_http`].
//!
//! Tool failures are `is_error` results whose text is the library's
//! `[code]: message`, followed by the warnings gathered before the
//! failure, one per line; request-level problems use `[mcp error]`.
//!
//! Every session reads [`SharedOptions`] per call, so a host changes
//! `allow_print`, `printer` and `root` without restarting the server.
//! Toggling `allow_print` adds or removes the printer tools and sends
//! `notifications/tools/list_changed` to the open sessions.

mod document_tools;
mod http;
mod options;
mod print_tools;
mod util;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::model::{
    CacheScope, CallToolRequestParams, CallToolResponse, Implementation, ListToolsResult,
    PaginatedRequestParams, ProtocolVersion, ResultType, ServerCapabilities, ServerConfig,
    SubscriptionFilter, Tool,
};
use rmcp::service::{NotificationContext, RequestContext, SubscriptionContext};
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};
use stripsmith_app::{DocId, Workspace};
use tokio::sync::watch;

pub use http::{HttpEndpoint, MCP_PATH, http_url, serve_http};
pub use options::SharedOptions;
pub use util::ToolError;

/// Workspace handle shared between the server and its host.
pub type SharedWorkspace = Arc<Mutex<Workspace>>;

/// Behaviour switches of the server.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerOptions {
    /// Lists the printer tools and accepts their calls. Without it a
    /// client can design and preview but not spend tape.
    pub allow_print: bool,
    /// Printer name or URI used when a print tool gets none.
    pub printer: Option<String>,
    /// Confines the file paths of open, save, list, asset and data row
    /// tools to this directory.
    pub root: Option<PathBuf>,
    /// A host editor window shows the workspace's editor document
    /// ([`Workspace::editor`]).
    pub host_editor: bool,
}

const INSTRUCTIONS: &str = "\
Designs and prints labels for Brother P-touch tape printers. Units are mm. \
A template's `media` holds the tape: `size`, `printable` size, `length`, \
`margins`, `resolution`, `material`; change it with update_media. \
Coordinates: x runs along the feed, y across it, from the top-left of the \
printable area; new_template, get_template and render_preview report its \
height (`layout`). Elements in a free parent (the top level, a frame \
without layout) have a `position` relative to the parent's top-left \
corner; every element has a `size`. \
Workflow: open_template or new_template returns a document id; change it \
with apply_commands (one undo step per call; get_schema `command` lists \
every command); call render_preview to look at the result and fix issues; \
save_template writes it. Elements are text, barcode, qr, image, frame and \
line; a frame is a box with optional outline (`stroke` {`width`}) and \
fill, drawn as a rectangle, and the only element that holds children; text can use `{{ field }}` placeholders filled from `data`. \
A field with `when_missing` `required` needs a value in every printed row \
(blank text counts as none): previews show the placeholder in a red frame \
and a `missing_value` issue, and printing refuses the whole job. \
Data rows: each open document has data rows beside its template, one label \
per row. Those of the `editor` document are the rows of the editor's Data \
panel: the user sees a change live, and the print dialog prints them. A \
request to add names, rows or data to the open document means \
set_data_rows (`mode` `append` adds, `replace` needs `expected_revision` \
from get_data_rows when the rows hold values); show_data_row picks the row \
shown on the label. Rows are session data, not saved in the template: the \
user keeps them as CSV/JSON files (save_data_rows writes a CSV, \
set_data_rows `path` reads one). This is by design; do not suggest storing \
rows in a template. Rendering and print tools take rows per call (`data`, \
`rows`) and never read the document's: pass the rows of get_data_rows to \
them. \
list_tape_products gives the tape of a cassette by order code (e.g. TZe-241). \
Page media (`media.type` `page`: `width`, `height`, `margins`, `resolution` \
in mm and dots per inch, `output` `vector` or `raster`) designs for ordinary \
page printers; \
new_template `page_size` creates one (list_page_sizes names the common \
sizes), x runs across the page and y down it, the printable area is inside \
the margins, and a page printer prints one page per data row. \
Label sheet media (`media.type` `label_sheet`: `width`, `height`, \
`resolution` and `output` of the paper, `columns`, `rows`, `gap`, \
`sheet_margins`, `label_margins`) is paper with a grid of equal labels: \
the template designs one label, the printable area is inside the margins of \
that label, and each data row prints one label, left to right, then down, \
then on the next sheet. new_template `label_sheet` creates one, from a grid or a saved `preset`. \
The user's saved layouts are list_label_sheet_presets, \
save_label_sheet_preset (from a document), delete_label_sheet_preset and \
use_label_sheet_preset (on a document); a preset is a copy, templates keep \
their layout. \
render_preview shows one label, or a whole sheet with `sheet` {`rows`, \
`number`}. \
Editor window: the document listed with `pinned: true` is open in the \
stripsmith editor, and the id `editor` names it in every tool. The user \
sees each change live and undoes it there; it cannot be closed. Its \
`selection` lists the element ids the user selected, so \"this\" or \"the \
selected\" refers to them. show_in_editor (when available) puts a new or \
opened document into the window. Pass `expected_revision` from the last \
read to apply_commands so the user's edits are not overwritten, and give \
each change a short `label` for the user's undo history; the server adds \
the `AI: ` prefix, so do not include it. \
QR size: `quiet_zone` (blank modules inside the box, 0-4) and \
`module_size` (printer dots per module, or fit_box) on qr elements; \
render_preview `elements` reports the resulting modules, dots per module \
and size. \
Frames arrange their children with an auto `layout` (`direction` \
horizontal or vertical); elements size each axis (`size` `width`, \
`height`) as fixed mm, hug or fill. These resolve per data row; \
measure_labels and render_preview return each row's length and the \
resolved box {x, y, width, height} of every element. Values that come \
from the layout (placements when leaving an auto-layout frame, \
auto_layout bounds) are optional in apply_commands: the server computes \
them from the label laid out for `row`. \
Printer tools exist only while printing is allowed (`stripsmith-mcp \
--allow-print`, or \"Allow AI to print\" in the editor settings, which \
the user can toggle at any time: the server then sends \
`notifications/tools/list_changed`); they consume tape or paper, so confirm \
with the user before printing. Page printers (ipp:// URIs) take print_labels \
or print_auto without sessions; printer_status lists their loaded and \
supported paper, use_printer_paper sets a page printer's paper size and \
margins on a page or label sheet document, and print_reference_sheet prints \
a page on normal paper to compare with a label sheet before labels print.";

/// Server handler exposing the stripsmith tools.
#[derive(Clone)]
pub struct StripsmithServer {
    pub(crate) workspace: SharedWorkspace,
    pub(crate) options: SharedOptions,
    /// Document and editor tools; always available.
    tool_router: ToolRouter<Self>,
    /// Printer tools; available while `options` allows printing.
    print_router: ToolRouter<Self>,
    /// Tool-set changes seen as of the handler's creation. rmcp
    /// acknowledges a `subscriptions/listen` request before it calls
    /// `listen`; a receiver taken there could miss a change in between,
    /// while one older than the request at worst reports a change twice.
    tool_changes: watch::Receiver<u64>,
}

/// Returns a server over `workspace`. Printer tools are listed and callable
/// only while `options` allows printing; `show_in_editor` exists only with
/// `host_editor`. Pass a [`SharedOptions`] to change the options later.
pub fn server(workspace: SharedWorkspace, options: impl Into<SharedOptions>) -> StripsmithServer {
    let options = options.into();
    let mut tool_router = StripsmithServer::document_router();
    if options.host_editor() {
        tool_router += StripsmithServer::editor_router();
    }
    StripsmithServer {
        workspace,
        tool_changes: options.tool_changes(),
        options,
        tool_router,
        print_router: StripsmithServer::print_router(),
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
    pub(crate) fn printer(&self, printer: &Option<String>) -> Option<String> {
        printer.clone().or_else(|| self.options.printer())
    }

    /// Returns the directory confining client paths.
    pub(crate) fn root(&self) -> Option<PathBuf> {
        self.options.root()
    }

    /// Returns the tools available now, sorted by name.
    fn tools(&self) -> Vec<Tool> {
        let mut tools = self.tool_router.list_all();
        if self.options.allow_print() {
            tools.extend(self.print_router.list_all());
        }
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        tools
    }
}

impl ServerHandler for StripsmithServer {
    fn get_info(&self) -> ServerConfig {
        let capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_tool_list_changed()
            .build();
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new(
                "stripsmith-mcp",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(INSTRUCTIONS)
    }

    /// Checks `allow_print` once, when the call starts: a print that passed
    /// the check finishes even if printing is turned off meanwhile.
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if self.print_router.has_route(&request.name) {
            if !self.options.allow_print() {
                let error = ToolError::Mcp(format!(
                    "Cannot call `{}`: printing not allowed by host",
                    request.name
                ));
                return Ok(util::error_result(&error).into());
            }
            let tcc = ToolCallContext::new(self, request, context);
            return self.print_router.call(tcc).await;
        }
        let tcc = ToolCallContext::new(self, request, context);
        self.tool_router.call(tcc).await
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let cache_hints = context
            .protocol_version()
            .is_some_and(|v| v >= ProtocolVersion::V_2026_07_28);
        Ok(ListToolsResult {
            result_type: Some(ResultType::COMPLETE),
            tools: self.tools(),
            meta: None,
            next_cursor: None,
            // The set changes with `allow_print`: no caching.
            ttl_ms: cache_hints.then_some(0),
            cache_scope: cache_hints.then_some(CacheScope::Public),
        })
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tool_router.get(name).cloned().or_else(|| {
            self.options
                .allow_print()
                .then(|| self.print_router.get(name).cloned())
                .flatten()
        })
    }

    async fn on_initialized(&self, context: NotificationContext<RoleServer>) {
        self.options.register(context.peer);
    }

    fn accepted_subscription_filter(
        &self,
        _requested: &SubscriptionFilter,
    ) -> Option<SubscriptionFilter> {
        Some(SubscriptionFilter::builder().tools_list_changed().build())
    }

    /// Streams tool-list changes on a `subscriptions/listen` request
    /// (protocol 2026-07-28, which has no sessions to notify).
    async fn listen(&self, context: SubscriptionContext) -> Result<(), ErrorData> {
        let mut changes = self.tool_changes.clone();
        loop {
            tokio::select! {
                () = context.cancelled() => return Ok(()),
                changed = changes.changed() => {
                    if changed.is_err() {
                        return Ok(());
                    }
                }
            }
            if context.sink().notify_tool_list_changed().await.is_err() {
                return Ok(());
            }
        }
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
