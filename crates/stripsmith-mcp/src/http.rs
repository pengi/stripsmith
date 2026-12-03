//! Streamable HTTP transport for hosts that serve the tools on a local
//! port (the GUI).

use std::net::SocketAddr;

use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::{SharedOptions, SharedWorkspace, server};

/// URL path of the MCP endpoint.
pub const MCP_PATH: &str = "/mcp";

/// Returns the endpoint URL of a server bound to `addr`.
pub fn http_url(addr: SocketAddr) -> String {
    format!("http://{addr}{MCP_PATH}")
}

/// MCP endpoint serving in the background of a tokio runtime.
#[derive(Debug)]
pub struct HttpEndpoint {
    /// Bound address; port 0 in the request resolves to the actual port.
    pub addr: SocketAddr,
    options: SharedOptions,
    cancel: CancellationToken,
    task: JoinHandle<()>,
    notifier: JoinHandle<()>,
}

impl HttpEndpoint {
    /// Returns the endpoint URL.
    pub fn url(&self) -> String {
        http_url(self.addr)
    }

    /// Returns the options all sessions read; changes apply to open
    /// sessions.
    pub fn options(&self) -> &SharedOptions {
        &self.options
    }

    /// Stops accepting requests, ends all sessions and waits for the
    /// server task.
    pub async fn shutdown(self) {
        self.cancel.cancel();
        let _ = self.task.await;
        let _ = self.notifier.await;
    }
}

/// Binds `addr` and serves the tools over the shared workspace at
/// [`MCP_PATH`] on the current tokio runtime. Each MCP session gets its own
/// handler over the same workspace and the same `options`; a background
/// task tells the open sessions when the tool set changes.
///
/// Only loopback `Host` headers pass (DNS rebinding), and requests with an
/// `Origin` header are rejected, so web pages in a local browser cannot
/// call the tools.
pub async fn serve_http(
    workspace: SharedWorkspace,
    options: impl Into<SharedOptions>,
    addr: SocketAddr,
) -> Result<HttpEndpoint, String> {
    let options = options.into();
    let cancel = CancellationToken::new();
    let config = StreamableHttpServerConfig::default()
        .enforce_origin_validation()
        .with_cancellation_token(cancel.child_token());
    let handler_options = options.clone();
    let service: StreamableHttpService<_, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(server(workspace.clone(), handler_options.clone())),
        Default::default(),
        config,
    );
    let router = axum::Router::new().nest_service(MCP_PATH, service);
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("[mcp error]: Cannot listen on {addr}: {e}"))?;
    let addr = listener
        .local_addr()
        .map_err(|e| format!("[mcp error]: Cannot read bound address: {e}"))?;
    let stop = cancel.clone();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move { stop.cancelled_owned().await })
            .await;
    });
    let notifier = tokio::spawn(options.clone().notify_sessions(cancel.child_token()));
    Ok(HttpEndpoint {
        addr,
        options,
        cancel,
        task,
        notifier,
    })
}
