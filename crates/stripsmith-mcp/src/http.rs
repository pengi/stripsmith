//! Streamable HTTP transport for hosts that serve the tools on a local
//! port (the GUI).

use std::net::SocketAddr;

use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::{ServerOptions, SharedWorkspace, server};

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
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

impl HttpEndpoint {
    /// Returns the endpoint URL.
    pub fn url(&self) -> String {
        http_url(self.addr)
    }

    /// Stops accepting requests, ends all sessions and waits for the
    /// server task.
    pub async fn shutdown(self) {
        self.cancel.cancel();
        let _ = self.task.await;
    }
}

/// Binds `addr` and serves the tools over the shared workspace at
/// [`MCP_PATH`] on the current tokio runtime. Each MCP session gets its own
/// handler over the same workspace.
///
/// Only loopback `Host` headers pass (DNS rebinding), and requests with an
/// `Origin` header are rejected, so web pages in a local browser cannot
/// call the tools.
pub async fn serve_http(
    workspace: SharedWorkspace,
    options: ServerOptions,
    addr: SocketAddr,
) -> Result<HttpEndpoint, String> {
    let cancel = CancellationToken::new();
    let config = StreamableHttpServerConfig::default()
        .enforce_origin_validation()
        .with_cancellation_token(cancel.child_token());
    let service: StreamableHttpService<_, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(server(workspace.clone(), options.clone())),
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
    Ok(HttpEndpoint { addr, cancel, task })
}
