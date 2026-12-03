//! Serves the tools over streamable HTTP on an ephemeral port.

use std::path::Path;
use std::sync::{Arc, Mutex};

use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use rmcp::transport::StreamableHttpClientTransport;
use serde_json::json;
use stripsmith_app::{Workspace, WorkspaceOptions};
use stripsmith_mcp::{MCP_PATH, ServerOptions, serve_http};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_endpoint_shares_workspace() {
    let fonts =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../stripsmith-render/tests/fixtures/fonts");
    let mut ws = Workspace::new(WorkspaceOptions {
        system_fonts: false,
        font_dirs: vec![fonts],
    })
    .unwrap();
    let doc = ws.new_document(12.0, "host");
    ws.set_editor(Some(doc.clone())).unwrap();
    let ws = Arc::new(Mutex::new(ws));

    let endpoint = serve_http(
        ws.clone(),
        ServerOptions::default(),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    assert!(endpoint.url().ends_with(MCP_PATH));
    assert_ne!(endpoint.addr.port(), 0);

    let transport = StreamableHttpClientTransport::from_uri(endpoint.url());
    let client = ().serve(transport).await.unwrap();
    let tools = client.peer().list_all_tools().await.unwrap();
    assert!(tools.iter().any(|t| t.name == "apply_commands"));
    assert!(!tools.iter().any(|t| t.name == "print_labels"));

    let args = json!({"doc": doc, "commands": [
        {"op": "add_element", "kind": {"type": "rect"},
         "frame": {"x": 0, "y": 0, "w": 5, "h": 5}}
    ]});
    let r = client
        .call_tool(
            CallToolRequestParams::new("apply_commands")
                .with_arguments(args.as_object().cloned().unwrap()),
        )
        .await
        .unwrap();
    assert_ne!(r.is_error, Some(true));
    assert_eq!(ws.lock().unwrap().template(&doc).unwrap().elements.len(), 1);

    let close = json!({"doc": doc});
    let r = client
        .call_tool(
            CallToolRequestParams::new("close_template")
                .with_arguments(close.as_object().cloned().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(r.is_error, Some(true));

    let _ = client.cancel().await;
    endpoint.shutdown().await;
}
