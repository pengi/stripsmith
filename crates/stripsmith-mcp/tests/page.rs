//! Page media and page printers through the server. Printing runs against
//! `ippeveprinter` on a local port and skips when it is not installed; no
//! job reaches a real printer or CUPS queue.

mod common;

use common::ippeve::EvePrinter;
use common::{start, text};
use serde_json::{Value, json};
use stripsmith_mcp::ServerOptions;

async fn page_doc(h: &common::Harness, size: &str) -> String {
    let created = h
        .ok("new_template", json!({"page_size": size, "name": "page"}))
        .await;
    let doc = created["doc"].as_str().unwrap().to_owned();
    h.ok(
        "apply_commands",
        json!({"doc": doc, "commands": [
            {"op": "add_field", "field": {"name": "name", "when_missing": {"default": "Ada"}}},
            {"op": "add_element",
             "kind": {"type": "text", "content": "{{ name }}",
                      "font": {"family": "DejaVu Sans"}, "size": 24},
             "position": {"x": 10, "y": 10}, "size": {"width": 80, "height": 15}}
        ]}),
    )
    .await;
    doc
}

#[tokio::test]
async fn new_template_creates_pages() {
    let h = start(ServerOptions::default()).await;
    let a4 = h.ok("new_template", json!({"page_size": "A4"})).await;
    let doc = a4["doc"].as_str().unwrap();
    // 300 dpi, 5 mm margins: 200 mm across, 287 mm down.
    assert_eq!(a4["layout"]["resolution"], 300);
    assert_eq!(a4["layout"]["printable_height"], 287.0);
    assert_eq!(a4["layout"]["content_length"], 200.0);
    let t = h.ok("get_template", json!({"doc": doc})).await;
    assert_eq!(t["template"]["media"]["type"], "page");
    assert_eq!(t["template"]["media"]["width"], 210.0);
    assert_eq!(t["template"]["media"]["output"], "vector");

    let wide = h
        .ok(
            "new_template",
            json!({"page_size": "letter", "landscape": true, "resolution": 150, "output": "raster"}),
        )
        .await;
    let t = h
        .ok(
            "get_template",
            json!({"doc": wide["doc"].as_str().unwrap()}),
        )
        .await;
    let m = &t["template"]["media"];
    assert!(m["width"].as_f64().unwrap() > m["height"].as_f64().unwrap());
    assert_eq!(m["resolution"], 150);
    assert_eq!(m["output"], "raster");

    let custom = h
        .ok("new_template", json!({"page_size": "100x150mm"}))
        .await;
    assert_eq!(custom["layout"]["content_length"], 90.0);

    for bad in [
        json!({}),
        json!({"size": 12, "page_size": "A4"}),
        json!({"page_size": "A44"}),
        json!({"page_size": "A4", "resolution": 5000}),
        json!({"size": 12, "output": "raster"}),
    ] {
        let e = h.err("new_template", bad.clone()).await;
        assert!(e.starts_with("[mcp error]"), "{bad}: {e}");
    }
}

#[tokio::test]
async fn update_media_and_schema_cover_pages() {
    let h = start(ServerOptions::default()).await;
    let doc = h.ok("new_template", json!({"size": 12})).await["doc"]
        .as_str()
        .unwrap()
        .to_owned();
    h.ok(
        "apply_commands",
        json!({"doc": doc, "commands": [
            {"op": "update_media", "properties": {"type": "page", "width": 148, "height": 210}}
        ]}),
    )
    .await;
    let t = h.ok("get_template", json!({"doc": doc})).await;
    assert_eq!(t["template"]["media"]["type"], "page");
    assert_eq!(t["template"]["media"]["height"], 210.0);
    h.ok(
        "apply_commands",
        json!({"doc": doc, "commands": [
            {"op": "update_media", "properties": {"output": "raster"}}
        ]}),
    )
    .await;
    let t = h.ok("get_template", json!({"doc": doc})).await;
    assert_eq!(t["template"]["media"]["output"], "raster");
    let schema = h.ok("get_schema", json!({"which": "template"})).await;
    assert!(schema.to_string().contains("page"));
}

#[tokio::test]
async fn page_sizes_catalogue() {
    let h = start(ServerOptions::default()).await;
    let list = h.ok("list_page_sizes", json!({})).await;
    let sizes = list["sizes"].as_array().unwrap();
    let a4 = sizes.iter().find(|s| s["name"] == "A4").unwrap();
    assert_eq!(a4["pwg_name"], "iso_a4_210x297mm");
    assert_eq!(a4["width_mm"], 210.0);
    assert_eq!(a4["height_mm"], 297.0);
    let letter = sizes.iter().find(|s| s["name"] == "Letter").unwrap();
    assert!((letter["width_mm"].as_f64().unwrap() - 215.9).abs() < 1e-6);
}

#[tokio::test]
async fn page_preview_defaults_to_a_small_image() {
    let h = start(ServerOptions::default()).await;
    let doc = page_doc(&h, "A4").await;
    let r = h.call("render_preview", json!({"doc": doc})).await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    assert!(r.content[0].as_image().is_some());
    let info: Value = serde_json::from_str(&text(&r)).unwrap();
    // 3508 dots long side at 300 dpi, rendered at 2000 px.
    let (w, hgt) = (
        info["width_px"].as_u64().unwrap(),
        info["height_px"].as_u64().unwrap(),
    );
    assert!((1990..=2010).contains(&hgt), "{hgt}");
    assert!(w < hgt);
    assert_eq!(info["length"], 297.0);
    assert_eq!(info["layout"]["content_length"], 200.0);
    assert!(!info["bounds"].as_array().unwrap().is_empty());

    let m = h.ok("measure_labels", json!({"doc": doc})).await;
    assert_eq!(m["labels"][0]["length"], 297.0);
}

async fn preview_info(h: &common::Harness, args: Value) -> Value {
    let r = h.call("render_preview", args).await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    serde_json::from_str(&text(&r)).unwrap()
}

#[tokio::test]
async fn preview_mode_and_pixels_per_mm() {
    let h = start(ServerOptions::default()).await;
    let doc = page_doc(&h, "A4").await;
    // A vector page is smooth at every scale and by default.
    let info = preview_info(&h, json!({"doc": doc})).await;
    assert_eq!(info["mode"], "smooth");
    let info = preview_info(&h, json!({"doc": doc, "scale": 1})).await;
    assert_eq!(info["mode"], "smooth");
    let dots = preview_info(&h, json!({"doc": doc, "scale": 0.5, "mode": "dots"})).await;
    assert_eq!(dots["mode"], "dots");
    let smooth = preview_info(&h, json!({"doc": doc, "scale": 0.5, "mode": "smooth"})).await;
    assert_eq!(smooth["mode"], "smooth");
    // The mode changes nothing else.
    for key in [
        "width_px",
        "height_px",
        "length",
        "layout",
        "elements",
        "bounds",
    ] {
        assert_eq!(dots[key], smooth[key], "{key}");
    }
    let info = preview_info(&h, json!({"doc": doc, "pixels_per_mm": 4})).await;
    assert_eq!(
        (&info["width_px"], &info["height_px"]),
        (&json!(840), &json!(1188))
    );

    let msg = h
        .err(
            "render_preview",
            json!({"doc": doc, "scale": 1, "pixels_per_mm": 4}),
        )
        .await;
    assert!(msg.starts_with("[mcp error]: Invalid arguments:"), "{msg}");
    let msg = h
        .err("render_preview", json!({"doc": doc, "pixels_per_mm": 0}))
        .await;
    assert!(
        msg.starts_with("[workspace error]: Invalid pixels per mm"),
        "{msg}"
    );
    let msg = h
        .err("render_preview", json!({"doc": doc, "pixels_per_mm": 1000}))
        .await;
    assert!(
        msg.starts_with("[workspace error]: Invalid pixels per mm"),
        "{msg}"
    );
}

#[tokio::test]
async fn printing_tools_refuse_sessions_on_page_printers() {
    let Some(eve) = EvePrinter::start("mcp-session") else {
        return;
    };
    let h = start(ServerOptions {
        allow_print: true,
        ..ServerOptions::default()
    })
    .await;
    for tool in ["start_session", "finish_session"] {
        let e = h.err(tool, json!({"printer": eve.uri()})).await;
        assert!(
            e.contains("Unsupported") && e.contains("page printer"),
            "{e}"
        );
    }
    let doc = h.ok("new_template", json!({"size": 12})).await["doc"]
        .as_str()
        .unwrap()
        .to_owned();
    let e = h
        .err("use_loaded_tape", json!({"doc": doc, "printer": eve.uri()}))
        .await;
    assert!(e.contains("page printer"), "{e}");
}

#[tokio::test]
async fn page_printer_status_and_print() {
    let Some(eve) = EvePrinter::start("mcp-print") else {
        return;
    };
    let uri = eve.uri();
    let h = start(ServerOptions {
        allow_print: true,
        ..ServerOptions::default()
    })
    .await;

    let st = h.ok("printer_status", json!({"printer": uri})).await;
    assert_eq!(st["kind"], "page");
    assert_eq!(st["probe"]["state"], "idle");
    assert!(
        st["probe"]["document_formats"]
            .to_string()
            .contains("application/pdf")
    );
    assert!(!st["loaded_media"].as_array().unwrap().is_empty());
    assert!(
        !st["probe"]["supported_media"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // ippeveprinter reports Letter and #10 envelopes loaded.
    let doc = page_doc(&h, "A4").await;
    let rows = json!([{"name": "Ada"}, {"name": "Grace"}]);
    let e = h
        .err(
            "print_auto",
            json!({"doc": doc, "rows": rows, "printer": uri}),
        )
        .await;
    assert!(e.starts_with("[media mismatch]"), "{e}");
    assert!(eve.documents().is_empty());

    let out = h
        .ok(
            "print_auto",
            json!({"doc": doc, "rows": rows, "printer": uri, "allow_media_mismatch": true}),
        )
        .await;
    let job = &out["job"];
    assert_eq!(job["kind"], "page");
    assert_eq!(job["pages"], 2);
    assert_eq!(job["media"], "iso_a4_210x297mm");
    assert_eq!(job["state"], "completed");
    assert_eq!(job["output"], "vector");
    assert_eq!(job["format"], "application/pdf");
    assert_eq!(eve.documents().len(), 1);

    // No session needed, `finish` refused.
    let e = h
        .err(
            "print_labels",
            json!({"doc": doc, "printer": uri, "finish": true, "allow_media_mismatch": true}),
        )
        .await;
    assert!(e.contains("session"), "{e}");
    let again = h
        .ok(
            "print_labels",
            json!({"doc": doc, "printer": uri, "allow_media_mismatch": true}),
        )
        .await;
    assert_eq!(again["job"]["pages"], 1);
}
