//! Page media and page printers through the server. Printing runs against
//! `ippeveprinter` on a local port and skips when it is not installed; no
//! job reaches a real printer or CUPS queue.

mod common;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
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
    assert!(again["job"].get("labels").is_none());

    // A label sheet counts labels beside sheets.
    h.ok(
        "apply_commands",
        json!({"doc": doc, "commands": [
            {"op": "update_media",
             "properties": {"type": "label_sheet", "width": 210, "height": 297,
                            "columns": 1, "rows": 2}}
        ]}),
    )
    .await;
    let rows = json!([{"name": "Ada"}, {"name": "Grace"}, {"name": "Edsger"}]);
    let sheets = h
        .ok(
            "print_auto",
            json!({"doc": doc, "rows": rows, "printer": uri, "allow_media_mismatch": true}),
        )
        .await;
    assert_eq!(sheets["job"]["kind"], "page");
    assert_eq!(
        (&sheets["job"]["labels"], &sheets["job"]["pages"]),
        (&json!(3), &json!(2))
    );
}

/// The reference sheet prints one page with the same checks as labels, for
/// label sheets only.
#[tokio::test]
async fn prints_reference_sheet() {
    const TOOL: &str = "print_reference_sheet";
    let Some(eve) = EvePrinter::start("mcp-reference") else {
        return;
    };
    let uri = eve.uri();
    let h = start(ServerOptions {
        allow_print: true,
        ..ServerOptions::default()
    })
    .await;
    let tools = h.client.peer().list_all_tools().await.unwrap();
    let tool = tools.iter().find(|t| t.name == TOOL).unwrap();
    let hints = tool.annotations.as_ref().unwrap();
    assert_eq!(
        (hints.destructive_hint, hints.open_world_hint),
        (Some(true), Some(true))
    );

    let page = page_doc(&h, "A4").await;
    let e = h.err(TOOL, json!({"doc": page, "printer": uri})).await;
    assert_eq!(
        e,
        "[print error]: Unsupported page media for reference sheet, expected label_sheet media"
    );
    let created = h
        .ok(
            "new_template",
            json!({"label_sheet": {"page_size": "A4"}, "name": "stickers"}),
        )
        .await;
    let doc = created["doc"].as_str().unwrap();
    // ippeveprinter reports Letter and #10 envelopes loaded.
    let e = h.err(TOOL, json!({"doc": doc, "printer": uri})).await;
    assert!(e.starts_with("[media mismatch]"), "{e}");
    let e = h.err(TOOL, json!({"doc": "doc-99", "printer": uri})).await;
    assert_eq!(e, "[workspace error]: Unknown document `doc-99`");
    assert!(eve.documents().is_empty());

    let out = h
        .ok(
            TOOL,
            json!({"doc": doc, "printer": uri, "allow_media_mismatch": true}),
        )
        .await;
    let job = &out["job"];
    assert_eq!(
        (&job["pages"], &job["media"], &job["output"], &job["state"]),
        (
            &json!(1),
            &json!("iso_a4_210x297mm"),
            &json!("vector"),
            &json!("completed")
        )
    );
    assert!(job.get("labels").is_none());
    assert!(
        out["notes"]
            .to_string()
            .contains("Unloaded A4 paper in printer"),
        "{out}"
    );
    assert_eq!(eve.documents().len(), 1);
}

#[tokio::test]
async fn new_template_creates_label_sheets() {
    let h = start(ServerOptions::default()).await;
    let media = async |args: Value| -> (Value, Value) {
        let created = h.ok("new_template", args).await;
        let t = h.ok("get_template", json!({"doc": created["doc"]})).await;
        assert_eq!(t["layout"], created["layout"]);
        (t["template"]["media"].clone(), created["layout"].clone())
    };
    let (m, layout) = media(json!({"label_sheet": {"page_size": "A4"}, "name": "labels"})).await;
    let five = json!({"left": 5.0, "right": 5.0, "top": 5.0, "bottom": 5.0});
    let none = json!({"left": 0.0, "right": 0.0, "top": 0.0, "bottom": 0.0});
    let mut expected = json!({
        "type": "label_sheet", "width": 210.0, "height": 297.0, "columns": 3, "rows": 8,
        "gap": {"x": 0.0, "y": 0.0}, "sheet_margins": none, "label_margins": five,
        "resolution": 300, "output": "vector"
    });
    assert_eq!(m, expected);
    // Labels of 70 × 37.125 mm less 5 mm per side.
    assert_eq!(layout["content_length"], 60.0);
    assert_eq!(layout["printable_height"], 27.12);

    let (m, _) = media(json!({"label_sheet": {"page_size": "A4", "landscape": true}})).await;
    for (key, value) in [
        ("width", json!(297.0)),
        ("height", json!(210.0)),
        ("columns", json!(8)),
        ("rows", json!(3)),
    ] {
        expected[key] = value;
    }
    assert_eq!(m, expected);

    // Columns and rows count in the design view.
    let (m, layout) = media(json!({
        "label_sheet": {"page_size": "100x150mm", "landscape": true, "columns": 2, "rows": 4,
                        "gap": {"x": 2}, "sheet_margins": {"left": 8, "right": 10},
                        "label_margins": {"top": 1}},
        "resolution": 600, "output": "raster"
    }))
    .await;
    assert_eq!(
        (&m["width"], &m["columns"], &m["rows"]),
        (&json!(150.0), &json!(2), &json!(4))
    );
    assert_eq!(m["gap"], json!({"x": 2.0, "y": 0.0}));
    assert_eq!(m["sheet_margins"]["right"], 10.0);
    assert_eq!(
        m["label_margins"],
        json!({"left": 0.0, "right": 0.0, "top": 1.0, "bottom": 0.0})
    );
    assert_eq!(
        (&m["resolution"], &m["output"]),
        (&json!(600), &json!("raster"))
    );
    assert_eq!(layout["content_length"], 65.0);
    assert_eq!(layout["printable_height"], 24.0);

    let sheet = json!({"page_size": "A4"});
    let with = |key: &str, value: Value| {
        let mut s = sheet.clone();
        s[key] = value;
        json!({ "label_sheet": s })
    };
    for (bad, text) in [
        (
            json!({"label_sheet": sheet, "size": 12}),
            "give exactly one of",
        ),
        (
            json!({"label_sheet": sheet, "page_size": "A4"}),
            "give exactly one of",
        ),
        (
            json!({"label_sheet": sheet, "landscape": true}),
            "use `label_sheet.landscape`",
        ),
        (
            json!({"label_sheet": sheet, "resolution": 20}),
            "Unsupported resolution 20",
        ),
        (with("page_size", json!("A44")), "Unknown page size `A44`"),
        (
            with("columns", json!(0)),
            "Invalid `label_sheet.columns` 0, expected 1 or above",
        ),
        (
            with("rows", json!(0)),
            "Invalid `label_sheet.rows` 0, expected 1 or above",
        ),
        (
            with("gap", json!({"y": -1})),
            "Invalid `label_sheet.gap.y` -1, expected 0 or above",
        ),
        (
            with("sheet_margins", json!({"top": -2.5})),
            "Invalid `label_sheet.sheet_margins.top` -2.5, expected 0 or above",
        ),
        (
            with("columns", json!(21)),
            "Missing usable area in label: `label_sheet.label_margins` across width 10 mm, label width 10 mm",
        ),
        (
            with("gap", json!({"x": 105})),
            "Missing space for labels across width",
        ),
    ] {
        let e = h.err("new_template", bad.clone()).await;
        assert!(
            e.starts_with("[mcp error]") && e.contains(text),
            "{bad}: {e}"
        );
    }
    let documents = h.ok("list_documents", json!({})).await;
    assert_eq!(documents["documents"].as_array().unwrap().len(), 3);
}

async fn update_media(h: &common::Harness, doc: &str, properties: Value) -> Value {
    h.ok(
        "apply_commands",
        json!({"doc": doc, "commands": [{"op": "update_media", "properties": properties}]}),
    )
    .await;
    h.ok("get_template", json!({"doc": doc})).await["template"]["media"].clone()
}

/// A patch changes the keys it names; another type starts from its
/// defaults.
#[tokio::test]
async fn update_media_covers_label_sheets() {
    let h = start(ServerOptions::default()).await;
    let doc = page_doc(&h, "A4").await;
    update_media(&h, &doc, json!({"resolution": 600, "output": "raster"})).await;
    let mut expected = update_media(
        &h,
        &doc,
        json!({"type": "label_sheet", "width": 210, "height": 297, "columns": 3, "rows": 8}),
    )
    .await;
    assert_eq!(
        (&expected["resolution"], &expected["output"]),
        (&json!(300), &json!("vector"))
    );
    assert_eq!(expected["label_margins"]["top"], 0.0);
    for (patch, path, value) in [
        (json!({"columns": 4}), "/columns", json!(4)),
        (
            json!({"label_margins": {"top": 2}}),
            "/label_margins/top",
            json!(2.0),
        ),
        (
            json!({"sheet_margins": {"left": 7}}),
            "/sheet_margins/left",
            json!(7.0),
        ),
        (json!({"gap": {"y": 1.5}}), "/gap/y", json!(1.5)),
        (json!({"resolution": 600}), "/resolution", json!(600)),
    ] {
        *expected.pointer_mut(path).unwrap() = value;
        assert_eq!(update_media(&h, &doc, patch).await, expected);
    }
    for (key, value) in [
        ("width", json!(297.0)),
        ("height", json!(210.0)),
        ("columns", json!(8)),
        ("rows", json!(4)),
    ] {
        expected[key] = value;
    }
    let turned = json!({"width": 297, "height": 210, "columns": 8, "rows": 4});
    assert_eq!(update_media(&h, &doc, turned).await, expected);

    let page = json!({"type": "page", "width": 297, "height": 210});
    let page = update_media(&h, &doc, page).await;
    assert_eq!(page["type"], "page");
    assert_eq!(page["margins"]["left"], 5.0);

    let command = h.ok("get_schema", json!({"which": "command"})).await;
    assert!(command.to_string().contains("label_sheet"));
}

fn image_size(r: &rmcp::model::CallToolResult) -> (u32, u32) {
    let png = STANDARD
        .decode(&r.content[0].as_image().unwrap().data)
        .unwrap();
    let img = image::load_from_memory(&png).unwrap();
    (img.width(), img.height())
}

#[tokio::test]
async fn preview_shows_whole_sheets() {
    let h = start(ServerOptions::default()).await;
    let doc = page_doc(&h, "A4").await;
    let rows: Vec<Value> = (1..=7).map(|n| json!({"name": format!("n{n}")})).collect();
    let args = json!({"doc": doc, "sheet": {"rows": rows}});
    let e = h.err("render_preview", args.clone()).await;
    assert_eq!(
        e,
        "[workspace error]: Unsupported page media for sheet preview, expected label_sheet media"
    );
    update_media(
        &h,
        &doc,
        json!({"type": "label_sheet", "width": 210, "height": 297, "columns": 2, "rows": 3}),
    )
    .await;

    let r = h.call("render_preview", args).await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    let info: Value = serde_json::from_str(&text(&r)).unwrap();
    assert_eq!(
        (&info["sheet"], &info["sheets"], &info["labels"]),
        (&json!(1), &json!(2), &json!(7))
    );
    assert_eq!(info["rows"], json!([1, 2, 3, 4, 5, 6]));
    assert_eq!(info["length"], 297.0);
    assert_eq!(info["mode"], "smooth");
    assert_eq!(info["layout"]["content_length"], 105.0);
    assert!(r.structured_content.is_none());
    let (w, hgt) = image_size(&r);
    assert_eq!(
        (&info["width_px"], &info["height_px"]),
        (&json!(w), &json!(hgt))
    );
    assert!((1999..=2001).contains(&hgt), "{hgt}");

    let info = preview_info(
        &h,
        json!({"doc": doc, "sheet": {"rows": rows, "number": 2}, "pixels_per_mm": 2,
               "overlays": true}),
    )
    .await;
    assert_eq!((&info["sheet"], &info["rows"]), (&json!(2), &json!([7])));
    assert_eq!(info["width_px"], 420);
    // Without rows one label shows; without `sheet` the single label does.
    let info = preview_info(&h, json!({"doc": doc, "sheet": {}})).await;
    assert_eq!(info["labels"], 1);
    let label = preview_info(&h, json!({"doc": doc, "data": {"name": "x"}})).await;
    assert!(label.get("sheets").is_none() && label["bounds"].is_array());
    assert_eq!(label["length"], 99.0);

    for (args, message) in [
        (
            json!({"doc": doc, "sheet": {"rows": rows, "number": 3}}),
            "[workspace error]: Invalid sheet number 3, expected 1 to 2",
        ),
        (
            json!({"doc": doc, "sheet": {"number": 0}}),
            "[mcp error]: Invalid `sheet.number` 0, expected 1 or above",
        ),
        (
            json!({"doc": doc, "sheet": {}, "data": {"name": "x"}}),
            "[mcp error]: Invalid arguments: `data` and `sheet` exclude each other, use `sheet.rows`",
        ),
    ] {
        assert_eq!(h.err("render_preview", args).await, message);
    }
}

/// Media without paper and printers without paper refuse before any
/// contact: nothing listens at these addresses.
#[tokio::test]
async fn printer_paper_refusals() {
    let h = start(ServerOptions {
        allow_print: true,
        ..ServerOptions::default()
    })
    .await;
    let tape = h.ok("new_template", json!({"size": 12})).await["doc"].clone();
    let page = h.ok("new_template", json!({"page_size": "A4"})).await["doc"].clone();
    let ipp = "ipp://127.0.0.1:9/ipp/print";
    let ptouch = "tcp://127.0.0.1:9";
    for (doc, printer, start, end) in [
        (
            &tape,
            ipp,
            "[print error]: Unsupported tape media on page printer `",
            "expected page or label_sheet media",
        ),
        (
            &page,
            ptouch,
            "[print error]: Unsupported paper on P-touch printer `",
            "choose a page printer",
        ),
        (&page, ipp, "[printer error]: Cannot reach `", ""),
    ] {
        let e = h
            .err("use_printer_paper", json!({"doc": doc, "printer": printer}))
            .await;
        assert!(e.starts_with(start) && e.ends_with(end), "{e}");
    }
    let t = h.ok("get_template", json!({"doc": page})).await;
    assert_eq!(t["revision"], 0);
}

#[tokio::test]
async fn paper_from_page_printer() {
    let Some(eve) = EvePrinter::start("mcp-paper") else {
        return;
    };
    let h = start(ServerOptions {
        allow_print: true,
        printer: Some(eve.uri()),
        ..ServerOptions::default()
    })
    .await;
    let status = h.ok("printer_status", json!({})).await;
    let supported = status["probe"]["supported_media"].as_array().unwrap();
    let tools = h.client.peer().list_all_tools().await.unwrap();
    let tool = tools
        .iter()
        .find(|t| t.name == "use_printer_paper")
        .unwrap();
    let schema = Value::Object(tool.output_schema.as_deref().unwrap().clone());
    let validator = jsonschema::validator_for(&schema).unwrap();

    for label_sheet in [false, true] {
        let args = if label_sheet {
            json!({"label_sheet": {"page_size": "A4", "landscape": true,
                                   "sheet_margins": {"left": 2}}})
        } else {
            json!({"page_size": "A4", "landscape": true, "resolution": 600})
        };
        let doc = h.ok("new_template", args).await["doc"].clone();
        let e = h
            .err(
                "use_printer_paper",
                json!({"doc": doc, "expected_revision": 4}),
            )
            .await;
        assert!(e.starts_with("[conflict error]"), "{e}");

        let before = h.ok("get_template", json!({"doc": doc})).await;
        let used = h
            .ok(
                "use_printer_paper",
                json!({"doc": doc, "expected_revision": 0}),
            )
            .await;
        let errors: Vec<String> = validator
            .iter_errors(&used)
            .map(|e| format!("{e} at {}", e.instance_path()))
            .collect();
        assert!(errors.is_empty(), "{}", errors.join("\n"));
        assert_eq!(used["changed"], true);
        assert_eq!(used["revision"], 1);
        assert_eq!(used["paper"]["name"], "A4");
        assert!(supported.contains(&used["paper"]), "{used}");
        assert_eq!(used["previous_media"], before["template"]["media"]);
        let after = h.ok("get_template", json!({"doc": doc})).await;
        assert_eq!(after["template"]["media"], used["media"]);
        assert_eq!(after["layout"], used["layout"]);
        let m = &used["media"];
        assert_eq!(m["width"], 297.0);
        assert_eq!(m["resolution"], before["template"]["media"]["resolution"]);

        // The top edge of the sheet is the left edge of a landscape design.
        let printer = &used["paper"]["margins_mm"];
        let mm = |v: &Value| v.as_f64().unwrap();
        assert!(mm(&printer["top"]) > 2.0, "{printer}");
        let (margins, sheet_left) = if label_sheet {
            (&m["label_margins"], 2.0)
        } else {
            (&m["margins"], 0.0)
        };
        assert!((mm(&margins["left"]) + sheet_left - mm(&printer["top"])).abs() < 1e-9);
        assert_eq!(margins["bottom"], printer["left"]);

        let again = h.ok("use_printer_paper", json!({"doc": doc})).await;
        assert_eq!(
            (&again["changed"], &again["revision"]),
            (&json!(false), &json!(1))
        );
        let documents = h.ok("list_documents", json!({})).await;
        let info = documents["documents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["id"] == doc)
            .unwrap();
        assert_eq!(info["undo_label"], "AI: Paper from printer");
        h.ok("undo", json!({"doc": doc})).await;
        let undone = h.ok("get_template", json!({"doc": doc})).await;
        assert_eq!(undone["template"], before["template"]);
    }
    // A size the printer lacks takes its default paper.
    let doc = h.ok("new_template", json!({"page_size": "33x44mm"})).await["doc"].clone();
    let used = h.ok("use_printer_paper", json!({"doc": doc})).await;
    assert_eq!(used["paper"]["name"], "Letter");
}
