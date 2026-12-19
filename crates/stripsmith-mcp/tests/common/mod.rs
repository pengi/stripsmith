//! In-process client and server over a duplex pipe.

#[cfg(test)]
pub mod ippeve;

use std::path::Path;
use std::sync::{Arc, Mutex};

use rmcp::model::{CallToolRequestParams, CallToolResult, ContentBlock};
use rmcp::service::RunningService;
use rmcp::{RoleClient, ServiceExt};
use serde_json::{Value, json};
use stripsmith_app::{Workspace, WorkspaceOptions};
use stripsmith_mcp::{ServerOptions, server};

pub struct Harness {
    pub client: RunningService<RoleClient, ()>,
}

/// Starts a server on the DejaVu fixture fonts, without system fonts.
#[allow(dead_code)] // unused by some test crates
pub async fn start(options: ServerOptions) -> Harness {
    let fonts =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../stripsmith-render/tests/fixtures/fonts");
    let ws = Workspace::new(WorkspaceOptions {
        system_fonts: false,
        font_dirs: vec![fonts],
    })
    .unwrap();
    let handler = server(Arc::new(Mutex::new(ws)), options);
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        let running = handler.serve(server_io).await.unwrap();
        running.waiting().await.unwrap();
    });
    Harness {
        client: ().serve(client_io).await.unwrap(),
    }
}

impl Harness {
    pub async fn call(&self, name: &str, args: Value) -> CallToolResult {
        let params = CallToolRequestParams::new(name.to_owned())
            .with_arguments(args.as_object().cloned().unwrap_or_default());
        self.client.call_tool(params).await.unwrap()
    }

    /// Calls a tool that must succeed and parses its first text block.
    pub async fn ok(&self, name: &str, args: Value) -> Value {
        let r = self.call(name, args).await;
        assert_ne!(r.is_error, Some(true), "{name}: {}", text(&r));
        serde_json::from_str(&text(&r)).unwrap()
    }

    /// Calls a tool that must fail and returns its error text.
    #[allow(dead_code)] // unused by some test crates
    pub async fn err(&self, name: &str, args: Value) -> String {
        let r = self.call(name, args).await;
        assert_eq!(r.is_error, Some(true), "{name} succeeded: {}", text(&r));
        text(&r)
    }

    #[allow(dead_code)] // used by one test crate only
    pub async fn tool_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .client
            .peer()
            .list_all_tools()
            .await
            .unwrap()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect();
        names.sort();
        names
    }
}

pub fn text(r: &CallToolResult) -> String {
    r.content
        .iter()
        .find_map(ContentBlock::as_text)
        .map(|t| t.text.clone())
        .unwrap_or_default()
}

/// Commands adding a text and a rect element.
#[allow(dead_code)] // unused by some test crates
pub fn text_and_rect() -> Value {
    json!([
        {"op": "add_field", "field": {"name": "x", "when_missing": {"default": "Hi"}}},
        {"op": "add_element",
         "kind": {"type": "text", "content": "{{ x }}",
                  "font": {"family": "DejaVu Sans"},
                  "size": 12},
         "position": {"x": 0, "y": 0}, "size": {"width": 20, "height": 8}},
        {"op": "add_element", "kind": {"type": "frame", "stroke": {"width": 0.3}},
         "position": {"x": 22, "y": 0}, "size": {"width": 6, "height": 6}}
    ])
}
