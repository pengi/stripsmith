//! Serves the tools over streamable HTTP on an ephemeral port.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rmcp::model::{CallToolRequestParams, ProtocolVersion, ServerNotification, SubscriptionFilter};
use rmcp::service::{ClientLifecycleMode, ClientServiceExt, NotificationContext, RunningService};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::{ClientHandler, RoleClient, ServiceExt};
use serde_json::json;
use stripsmith_app::{Workspace, WorkspaceOptions};
use stripsmith_mcp::{MCP_PATH, ServerOptions, serve_http};
use tokio::time::timeout;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_endpoint_shares_workspace() {
    let fonts =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../stripsmith-render/tests/fixtures/fonts");
    let mut ws = Workspace::new(WorkspaceOptions {
        system_fonts: false,
        font_dirs: vec![fonts],
    })
    .unwrap();
    let doc = ws.new_document(12.0, 180, "host").unwrap();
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
        {"op": "add_element", "kind": {"type": "frame", "stroke": {"width": 0.3}},
         "position": {"x": 0, "y": 0}, "size": {"width": 5, "height": 5}}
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

/// Client that reports `notifications/tools/list_changed`.
#[derive(Clone)]
struct Listener {
    changes: tokio::sync::mpsc::UnboundedSender<()>,
}

impl ClientHandler for Listener {
    async fn on_tool_list_changed(&self, _context: NotificationContext<RoleClient>) {
        let _ = self.changes.send(());
    }
}

async fn names(client: &RunningService<RoleClient, Listener>) -> Vec<String> {
    client
        .peer()
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn print_toggle_notifies_open_session() {
    let ws = Workspace::new(WorkspaceOptions {
        system_fonts: false,
        font_dirs: Vec::new(),
    })
    .unwrap();
    let ws = Arc::new(Mutex::new(ws));
    let endpoint = serve_http(ws, ServerOptions::default(), "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let options = endpoint.options().clone();

    let (tx, mut changes) = tokio::sync::mpsc::unbounded_channel();
    let transport = StreamableHttpClientTransport::from_uri(endpoint.url());
    let client = Listener { changes: tx }.serve(transport).await.unwrap();
    let info = client.peer().peer_info().unwrap();
    let tools = info.capabilities.tools.as_ref().unwrap();
    assert_eq!(tools.list_changed, Some(true));

    let before = names(&client).await;
    assert!(before.iter().any(|n| n == "apply_commands"));
    assert!(!before.iter().any(|n| n == "print_labels"), "{before:?}");
    let args = json!({"doc": "doc-1"});
    let refused = client
        .call_tool(
            CallToolRequestParams::new("print_auto")
                .with_arguments(args.as_object().cloned().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(refused.is_error, Some(true));
    assert_eq!(
        refused.content[0].as_text().unwrap().text,
        "[mcp error]: Cannot call `print_auto`: printing not allowed by host"
    );

    // The session registers once initialized; wait for it, then flip.
    wait_until(|| options.session_count() == 1).await;
    options.set_allow_print(true);
    timeout(Duration::from_secs(5), changes.recv())
        .await
        .expect("list_changed after allowing print")
        .unwrap();
    let after = names(&client).await;
    for tool in [
        "printer_status",
        "print_labels",
        "print_auto",
        "print_reference_sheet",
        "finish_session",
    ] {
        assert!(after.iter().any(|n| n == tool), "{tool}: {after:?}");
    }

    // Setting the same value again changes nothing.
    options.set_allow_print(true);
    options.set_allow_print(false);
    timeout(Duration::from_secs(5), changes.recv())
        .await
        .expect("list_changed after forbidding print")
        .unwrap();
    assert_eq!(names(&client).await, before);
    assert!(
        timeout(Duration::from_millis(200), changes.recv())
            .await
            .is_err(),
        "one notification per change"
    );

    // Printer and root change without a notification.
    options.set_printer(Some("label-printer".to_owned()));
    options.set_root(Some(std::env::temp_dir()));
    assert!(
        timeout(Duration::from_millis(200), changes.recv())
            .await
            .is_err()
    );
    assert_eq!(options.get().printer.as_deref(), Some("label-printer"));

    // A closed session leaves the registry.
    let _ = client.cancel().await;
    wait_until(|| options.session_count() == 0).await;
    endpoint.shutdown().await;
}

/// Protocol 2026-07-28 has no sessions: a `subscriptions/listen` stream
/// carries the tool-list changes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn print_toggle_reaches_listen_subscription() {
    let ws = Workspace::new(WorkspaceOptions {
        system_fonts: false,
        font_dirs: Vec::new(),
    })
    .unwrap();
    let endpoint = serve_http(
        Arc::new(Mutex::new(ws)),
        ServerOptions::default(),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let transport = StreamableHttpClientTransport::from_uri(endpoint.url());
    let lifecycle = ClientLifecycleMode::Discover {
        preferred_versions: vec![ProtocolVersion::V_2026_07_28],
    };
    let client = ().serve_with_lifecycle(transport, lifecycle).await.unwrap();
    let filter = SubscriptionFilter::builder().tools_list_changed().build();
    let mut subscription = client.peer().listen(filter).await.unwrap();
    assert_eq!(subscription.acknowledged().tools_list_changed, Some(true));

    endpoint.options().set_allow_print(true);
    let note = timeout(Duration::from_secs(5), subscription.next())
        .await
        .expect("list_changed on the subscription")
        .unwrap();
    assert!(
        matches!(
            note,
            Some(ServerNotification::ToolListChangedNotification(_))
        ),
        "{note:?}"
    );
    let tools = client.peer().list_all_tools().await.unwrap();
    assert!(tools.iter().any(|t| t.name == "print_labels"));
    drop(subscription);
    let _ = client.cancel().await;
    endpoint.shutdown().await;
}

/// Polls `done` every 10 ms for up to 5 s.
async fn wait_until(done: impl Fn() -> bool) {
    for _ in 0..500 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("condition not met within 5 s");
}
