//! MCP endpoint of the GUI: an AI client over streamable HTTP edits the
//! document open in the editor.

mod common;

use std::time::Duration;

use common::*;
use eframe::egui::ThemePreference;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use rmcp::RoleClient;
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, ContentBlock};
use rmcp::service::RunningService;
use rmcp::transport::StreamableHttpClientTransport;
use serde_json::{Value, json};
use stripsmith_gui::StripsmithApp;
use stripsmith_gui::mcp_host::HostStatus;
use stripsmith_gui::prefs::McpPrefs;
use stripsmith_gui::settings::COPIED;
use stripsmith_gui::toasts::Level;

/// Starts the endpoint on an ephemeral port and returns its URL.
fn start(h: &mut Harness<'_, StripsmithApp>, allow_print: bool) -> String {
    h.state_mut().mcp_prefs = McpPrefs {
        enabled: true,
        port: 0,
        allow_print,
        ..McpPrefs::default()
    };
    h.step();
    wait_for(h, "endpoint", |a| {
        matches!(
            a.mcp.status(),
            HostStatus::Running(_) | HostStatus::Failed(_)
        )
    });
    match h.state().mcp.status() {
        HostStatus::Running(url) => url,
        other => panic!("{other:?}"),
    }
}

async fn connect(url: &str) -> RunningService<RoleClient, ()> {
    ().serve(StreamableHttpClientTransport::from_uri(url.to_owned()))
        .await
        .unwrap()
}

async fn call(client: &RunningService<RoleClient, ()>, name: &str, args: Value) -> Value {
    let r = client
        .call_tool(
            CallToolRequestParams::new(name.to_owned())
                .with_arguments(args.as_object().cloned().unwrap_or_default()),
        )
        .await
        .unwrap();
    let text = r
        .content
        .iter()
        .find_map(ContentBlock::as_text)
        .map(|t| t.text.clone())
        .unwrap_or_default();
    assert_ne!(r.is_error, Some(true), "{name}: {text}");
    serde_json::from_str(&text).unwrap()
}

async fn tool_names(client: &RunningService<RoleClient, ()>) -> Vec<String> {
    client
        .peer()
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect()
}

/// Returns the number of open MCP sessions of the running endpoint.
fn sessions(h: &Harness<'_, StripsmithApp>) -> usize {
    h.state().mcp.options().map_or(0, |o| o.session_count())
}

#[test]
fn ai_edits_arrive_in_the_editor() {
    let mut h = harness_with(None, ThemePreference::Light);
    let url = start(&mut h, false);
    assert!(
        url.starts_with("http://127.0.0.1:") && url.ends_with("/mcp"),
        "{url}"
    );
    let doc = h.state().editor.doc.to_string();
    let revision = h.state().editor.info().revision;
    let undo = undo_len(&h);

    let rt = tokio::runtime::Runtime::new().unwrap();
    let client = rt.block_on(connect(&url));
    let names = rt.block_on(tool_names(&client));
    assert!(names.iter().any(|n| n == "apply_commands"));
    assert!(!names.iter().any(|n| n == "print_labels"), "{names:?}");

    let docs = rt.block_on(call(&client, "list_documents", json!({})));
    assert_eq!(docs["documents"][0]["id"], doc);
    assert_eq!(docs["documents"][0]["pinned"], true);

    let commands = json!([{"op": "add_element", "kind": {"type": "frame", "stroke": {"width": 0.3}},
                           "position": {"x": 1, "y": 1}, "size": {"width": 5, "height": 5}}]);
    rt.block_on(call(
        &client,
        "apply_commands",
        json!({"doc": doc, "commands": commands}),
    ));
    wait_for(&mut h, "AI edit in the editor", |a| {
        a.editor.info().revision != revision
    });
    assert_eq!(h.state().editor.template().elements.len(), 1);
    assert_eq!(undo_len(&h), undo + 1, "one undo step");
    // The user undoes the AI's edit in the editor.
    h.state_mut().editor.undo();
    assert!(h.state().editor.template().elements.is_empty());

    // Print tools appear when allowed, on the same server and session.
    assert_eq!(sessions(&h), 1);
    assert_eq!(start(&mut h, true), url, "no restart");
    let names = rt.block_on(tool_names(&client));
    assert!(names.iter().any(|n| n == "print_labels"), "{names:?}");

    // Restricting the root folder applies live as well.
    let dir = tempfile::tempdir().unwrap();
    h.state_mut().mcp_prefs.restrict_root = true;
    h.state_mut().mcp_prefs.root = Some(dir.path().to_owned());
    h.step();
    assert_eq!(h.state().mcp.status(), HostStatus::Running(url.clone()));
    let options = h.state().mcp.options().unwrap().get();
    assert_eq!(options.root.as_deref(), Some(dir.path()));
    assert!(options.allow_print);
    let args = json!({"dir": "/"});
    let r = rt
        .block_on(
            client.call_tool(
                CallToolRequestParams::new("list_templates")
                    .with_arguments(args.as_object().cloned().unwrap()),
            ),
        )
        .unwrap();
    assert_eq!(r.is_error, Some(true), "outside root");
    h.state_mut().mcp_prefs.allow_print = false;
    h.step();
    let names = rt.block_on(tool_names(&client));
    assert!(!names.iter().any(|n| n == "print_labels"), "{names:?}");
    assert_eq!(sessions(&h), 1, "session survives option changes");
    rt.block_on(async { client.cancel().await.unwrap() });

    h.state_mut().mcp_prefs.enabled = false;
    h.step();
    assert_eq!(h.state().mcp.status(), HostStatus::Off);
    std::thread::sleep(Duration::from_millis(50));
}

/// The user's request "add three names to the data set": the rows land in
/// the Data panel, and the user's edits read back over MCP.
#[test]
fn ai_sets_the_data_rows_of_the_panel() {
    let mut h = harness(ThemePreference::Light);
    let url = start(&mut h, false);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let client = rt.block_on(connect(&url));
    let set = rt.block_on(call(
        &client,
        "set_data_rows",
        json!({"doc": "editor", "shown_row": 2, "rows": [
            {"name": "Tomtenissen"}, {"name": "Pepparkaksgumman"}, {"name": "Lussekatten Lisa"}
        ]}),
    ));
    assert_eq!(set["row_count"], 3);
    wait_for(&mut h, "AI rows in the panel", |a| {
        a.editor.rows().count() == 3
    });
    h.run();
    h.get_by_label("3 rows");
    h.get_by_label("Preview of row 3");
    let editor = &mut h.state_mut().editor;
    assert_eq!(editor.preview.data().unwrap()["name"], "Pepparkaksgumman");
    assert!(!editor.is_dirty());

    // The user removes a row; the revision the client holds is stale.
    editor.remove_row();
    let read = rt.block_on(call(&client, "get_data_rows", json!({"doc": "editor"})));
    assert_eq!(
        read["rows"],
        json!([{"name": "Tomtenissen"}, {"name": "Lussekatten Lisa"}])
    );
    assert_eq!(read["shown_row"], 2);
    assert_ne!(read["revision"], set["revision"]);
    rt.block_on(async { client.cancel().await.unwrap() });

    h.state_mut().mcp_prefs.enabled = false;
    h.step();
    std::thread::sleep(Duration::from_millis(50));
}

#[test]
fn copy_setup_command_confirms_with_toast() {
    let mut h = harness_with(None, ThemePreference::Light);
    start(&mut h, false);
    h.run();
    // The status bar indicator's menu.
    h.get_by_label_contains("MCP").click();
    h.run();
    h.get_by_label_contains("Copy setup command").click();
    h.run();
    assert_eq!(h.state().editor.toasts.texts(Level::Info), [COPIED]);

    // The settings dialog copies the same way, without a label of its own.
    h.state_mut().editor.toasts.clear();
    h.state_mut().settings.open = true;
    h.run();
    h.get_by_label_contains("Copy setup command").click();
    h.run();
    assert!(h.state().settings.open, "the dialog stays open");
    assert_eq!(h.state().editor.toasts.texts(Level::Info), [COPIED]);
    assert!(h.query_by_label("Copied").is_none());
    h.get_by_label(COPIED);

    h.state_mut().mcp_prefs.enabled = false;
    h.step();
    std::thread::sleep(Duration::from_millis(50));
}
