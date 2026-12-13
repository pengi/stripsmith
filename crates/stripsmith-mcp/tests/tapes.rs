//! Tape catalogue and detected tape through the server.
//!
//! The catalogue reads `STRIPSMITH_CONFIG_DIR` and the probe hook reads
//! `STRIPSMITH_FAKE_PROBE`; setting them in-process needs `unsafe` in
//! edition 2024, so the test re-runs itself as a child process.

mod common;

use std::path::Path;
use std::process::Command as Process;

use common::start;
use serde_json::json;
use stripsmith_mcp::ServerOptions;
use stripsmith_printer::PrinterUri;

const CHILD: &str = "STRIPSMITH_TEST_CHILD";

#[test]
fn products_and_detected_tape() {
    if std::env::var_os(CHILD).is_none() {
        let dir = tempfile::TempDir::new().unwrap();
        let config = dir.path().join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            config.join("tapes.toml"),
            "[[tape]]\ncode = \"X-9\"\nwidth_mm = 9\nmedia = \"laminated\"\n\
             tape_color = \"yellow\"\ntext_color = \"black\"\n",
        )
        .unwrap();
        let out = Process::new(std::env::current_exe().unwrap())
            .args(["--exact", "products_and_detected_tape", "--nocapture"])
            .env(CHILD, dir.path())
            .env("STRIPSMITH_STATE_DIR", dir.path().join("state"))
            .env("STRIPSMITH_CONFIG_DIR", &config)
            .env(
                "STRIPSMITH_FAKE_PROBE",
                "state=idle,tape=9:laminated:yellow:black",
            )
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    let dir = std::env::var_os(CHILD).unwrap();
    let uri = PrinterUri::File {
        path: Path::new(&dir).join("dump.bin"),
    }
    .to_string();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        // Read-only: available without --allow-print.
        let h = start(ServerOptions::default()).await;
        let all = h.ok("list_tape_products", json!({})).await;
        // Built-in list (139) plus one user entry.
        assert_eq!(all["products"].as_array().unwrap().len(), 140);
        let tubes = h
            .ok("list_tape_products", json!({"search": "heat-shrink 2:1"}))
            .await;
        let codes: Vec<_> = tubes["products"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["code"].as_str().unwrap())
            .collect();
        assert_eq!(codes.len(), 5);
        let tubes3 = h
            .ok("list_tape_products", json!({"search": "heat-shrink 3:1"}))
            .await;
        assert_eq!(tubes3["products"].as_array().unwrap().len(), 10);
        let hse241 = tubes["products"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["code"] == "HSe-241")
            .unwrap();
        assert_eq!(hse241["family"], "heat_shrink_2to1");
        assert_eq!(hse241["width_mm"], 17.7);
        assert_eq!(hse241["length_m"], 1.5);

        let h = start(ServerOptions {
            allow_print: true,
            printer: Some(uri),
            ..ServerOptions::default()
        })
        .await;
        let status = h.ok("printer_status", json!({})).await;
        let probe = &status["probe"];
        assert_eq!(probe["loaded_width_mm"], 9.0);
        assert_eq!(
            probe["detected_tape"],
            json!({"size": 9.0, "material": {"type": "laminated",
                   "color": "yellow", "text_color": "black"}})
        );
        let products = probe["detected_products"].as_array().unwrap();
        assert!(products.contains(&json!("TZe-621")), "{products:?}");
        assert!(products.contains(&json!("X-9")), "{products:?}");
    });
}
