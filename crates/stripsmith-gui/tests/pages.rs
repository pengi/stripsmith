//! Page templates: the Tape | Paper choice of the Media panel, the page
//! canvas, the add printer dialog's row kinds, and the print dialog of a
//! page printer against `ippeveprinter` (CUPS' IPP Everywhere test
//! printer, skipped when not installed). No job reaches a real printer or
//! CUPS queue: the printer is addressed by its own local URI.

mod common;

use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command as Process, Stdio};
use std::time::{Duration, Instant};

use common::*;
use eframe::egui::accesskit::Role;
use eframe::egui::{Key, Modifiers, ThemePreference, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use stripsmith_app::{DiscoveredKind, DiscoveredPrinter, Row};
use stripsmith_gui::StripsmithApp;
use stripsmith_gui::panels::PanelKind;
use stripsmith_gui::preview::{Look, VIEW_MARGIN};
use stripsmith_gui::printer_dialogs::AddPrinterDialog;
use stripsmith_gui::printer_panel::MediaSummary;
use stripsmith_gui::toasts::Level;
use stripsmith_model::{
    Command, ElementKind, Field, FontRef, FrameProps, Media, PageOutput, PageSize, TextProps,
};

fn page_of(h: &Harness<'_, StripsmithApp>) -> stripsmith_model::PageMedia {
    h.state()
        .editor
        .template()
        .media
        .as_page()
        .cloned()
        .expect("page media")
}

/// Clicks the selectable label `label` of the Media panel.
fn click_label(h: &mut Harness<'_, StripsmithApp>, label: &str) {
    h.get_by_label(label).click();
    h.run();
}

/// Tape → Paper is one undo step that gives A4 portrait with 5 mm margins
/// at 300 dpi; orientation and size edits keep the margins on the same
/// sheet edges; undo returns to the tape.
#[test]
fn media_panel_switches_to_paper_and_back() {
    let mut h = harness_with(None, ThemePreference::Light);
    show_panel(&mut h, PanelKind::Media);
    let tape = h.state().editor.template().media.clone();
    let before = undo_len(&h);
    click_label(&mut h, "Paper");
    let page = page_of(&h);
    assert_eq!(
        (page.width, page.height, page.resolution),
        (210.0, 297.0, 300)
    );
    assert_eq!(page.margins.top, 5.0);
    assert_eq!(undo_len(&h), before + 1);
    // Tape-only sections are gone.
    assert!(h.query_by_label("Scale layout").is_none());
    h.get_by_label("Top margin");

    // A wider bottom margin moves to the right edge of the landscape
    // design: the design lies turned clockwise on the sheet.
    h.state_mut().editor.apply(vec![Command::UpdateMedia {
        properties: json!({ "margins": { "bottom": 12.0 } })
            .as_object()
            .unwrap()
            .clone(),
    }]);
    h.run();
    click_label(&mut h, "Landscape");
    let page = page_of(&h);
    assert_eq!((page.width, page.height), (297.0, 210.0));
    assert_eq!((page.margins.right, page.margins.bottom), (12.0, 5.0));
    click_label(&mut h, "Portrait");
    assert_eq!(page_of(&h).margins.bottom, 12.0);

    choose(&mut h, "Paper size", "Letter");
    let page = page_of(&h);
    assert!((page.width - 215.9).abs() < 1e-9 && (page.height - 279.4).abs() < 1e-9);

    // Undo the size, the turns, the margin, then the switch itself.
    for _ in 0..4 {
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
    }
    assert!(h.state().editor.template().media.as_page().is_some());
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(h.state().editor.template().media, tape);
    assert_eq!(undo_len(&h), before);

    // Paper → Tape is one step too, back to the default 12 mm tape.
    click_label(&mut h, "Paper");
    click_label(&mut h, "Tape");
    let media = &h.state().editor.template().media;
    assert_eq!(media.as_tape().map(|t| t.size), Some(12.0));
    assert_eq!(undo_len(&h), before + 2);
}

/// The Output choice is one undo step, stays when the page turns, and
/// decides whether a zoomed-in page shows printer dots.
#[test]
fn output_choice_sets_look() {
    let mut h = harness_with(None, ThemePreference::Light);
    show_panel(&mut h, PanelKind::Media);
    click_label(&mut h, "Paper");
    assert!(h.state_mut().editor.apply(vec![add_element(
        ElementKind::Text(TextProps {
            content: "Zoom".into(),
            font: FontRef {
                family: "DejaVu Sans".into(),
                ..FontRef::default()
            },
            ..TextProps::default()
        }),
        [20.0, 20.0, 150.0, 30.0],
    )]));
    h.run();
    assert_eq!(page_of(&h).output, PageOutput::Vector);
    reveal(&mut h, "Raster");
    snapshot(&mut h, "page_media_panel_light");
    let view = &mut h.state_mut().editor.view;
    (view.zoom, view.fitted) = (6.0, false);
    h.run();
    wait_previews(&mut h);
    let look = |h: &Harness<'_, StripsmithApp>| h.state().editor.preview.image().unwrap().look;
    assert!(look(&h).scale() > 1.5, "{:?}", look(&h));
    assert!(matches!(look(&h), Look::Smooth { .. }));

    let before = undo_len(&h);
    click_label(&mut h, "Raster");
    wait_previews(&mut h);
    assert_eq!(page_of(&h).output, PageOutput::Raster);
    assert_eq!(undo_len(&h), before + 1);
    assert_eq!(look(&h), Look::Dots);
    reveal(&mut h, "Landscape");
    click_label(&mut h, "Landscape");
    assert_eq!(page_of(&h).output, PageOutput::Raster);
    for _ in 0..2 {
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
    }
    assert_eq!(page_of(&h).output, PageOutput::Vector);
}

/// An A4 page renders as a scaled-down sheet: the canvas places the
/// content inside the margins, and the switch from tape fits the whole
/// sheet into view, also from a zoom the user chose.
#[test]
fn page_canvas_renders() {
    let mut h = harness_with(None, ThemePreference::Light);
    h.run();
    let view = &mut h.state_mut().editor.view;
    (view.zoom, view.fitted) = (6.0, false);
    let a4 = PageSize::from_pwg("iso_a4_210x297mm").unwrap();
    assert!(h.state_mut().editor.apply(vec![
        Command::SetMedia {
            media: Media::page(a4),
        },
        add_element(
            ElementKind::Text(TextProps {
                content: "Page".into(),
                font: FontRef {
                    family: "DejaVu Sans".into(),
                    ..FontRef::default()
                },
                ..TextProps::default()
            }),
            [20.0, 20.0, 100.0, 30.0],
        ),
    ]));
    h.run();
    let editor = &h.state().editor;
    assert!(
        editor.preview.error().is_none(),
        "{:?}",
        editor.preview.error()
    );
    let m = editor.canvas.mapping.unwrap();
    // A 600 dpi A4 sheet at this zoom rasters smooth, at screen size.
    let image = editor.preview.image().expect("page preview");
    assert!(
        matches!(image.look, Look::Smooth { .. }),
        "{:?}",
        image.look
    );
    let [w, h_px] = image.texture.resolution();
    let canvas = editor.canvas.rect.unwrap().size() * (1.0 + 2.0 * VIEW_MARGIN);
    assert!(
        w as f32 <= canvas.x.ceil() + 2.0 && h_px as f32 <= canvas.y.ceil() + 2.0,
        "{w}x{h_px} over {canvas:?}"
    );
    let rect = editor.canvas.rect.unwrap();
    assert!(rect.contains_rect(m.image_rect()));
    // The content origin sits at the 5 mm margins.
    let inset = m.to_screen(0.0, 0.0) - m.image_rect().min;
    let five = (5.0 * m.points_per_mm()) as f32;
    assert!((inset.x - five).abs() < 0.01 && (inset.y - five).abs() < 0.01);
    snapshot(&mut h, "page_canvas_light");
}

/// A rectangle dragged near the right margin snaps to it and to the
/// horizontal centre, on sheets of either orientation and on tape of a
/// fixed length. A portrait sheet feeds along its height, so the feed
/// length is no horizontal target there.
#[test]
fn moves_snap_to_the_right_margin_and_centre() {
    let a4 = PageSize::from_pwg("iso_a4_210x297mm").unwrap();
    let portrait = Media::page(a4);
    let mut landscape = portrait.as_page().unwrap().clone();
    (landscape.width, landscape.height) = (landscape.height, landscape.width);
    let cases = [
        (Some(Command::SetMedia { media: portrait }), 200.0),
        (
            Some(Command::SetMedia {
                media: Media::Page(landscape),
            }),
            287.0,
        ),
        (None, 0.0),
    ];
    for (media, width) in cases {
        let mut h = harness_with(None, ThemePreference::Light);
        h.run();
        let command = media.unwrap_or_else(|| set_length(80.0));
        assert!(h.state_mut().editor.apply(vec![command]));
        // A longer tape does not refit the view by itself.
        h.state_mut().editor.view.fit_pending = true;
        h.run();
        // Tape margins come from the template.
        let width = if width > 0.0 {
            width
        } else {
            tape_of(&h).fixed_content_length().unwrap()
        };
        let size = width / 10.0;
        assert!(h.state_mut().editor.apply(vec![add_element(
            ElementKind::Frame(FrameProps::rectangle()),
            [width * 0.2, 1.0, size, 5.0],
        )]));
        h.run();
        let id = h.state().editor.template().elements[0].node.id.clone();
        for target in [width, width / 2.0] {
            // The resize handles of a selected small element cover it.
            h.state_mut().editor.selection.clear();
            h.run();
            let f = bounds_of(&h, &id);
            let per_mm = h.state().editor.canvas.mapping.unwrap().points_per_mm();
            // Ends 3 points short of the target; snapping reaches 6.
            let edge = if target == width {
                f.right()
            } else {
                f.x + f.width / 2.0
            };
            let dx = ((target - edge) * per_mm) as f32 - 3.0;
            let start = center_of(&h, &id);
            drag(&mut h, start, vec2(dx, 0.0));
            let f = bounds_of(&h, &id);
            let edge = if target == width {
                f.right()
            } else {
                f.x + f.width / 2.0
            };
            assert!((edge - target).abs() < 0.011, "{width}: {target}, {f:?}");
        }
    }
}

/// Selecting an element larger than a tape shows its size and changes
/// nothing: the panel's fields have no upper size limit.
#[test]
fn tall_elements_keep_their_size_when_selected() {
    let mut h = harness_with(None, ThemePreference::Light);
    h.run();
    let a4 = PageSize::from_pwg("iso_a4_210x297mm").unwrap();
    assert!(h.state_mut().editor.apply(vec![
        Command::SetMedia {
            media: Media::page(a4),
        },
        add_element(
            ElementKind::Text(TextProps {
                content: "Tall".into(),
                ..TextProps::default()
            }),
            [20.0, 120.0, 150.0, 160.0],
        ),
    ]));
    h.run();
    let id = h.state().editor.template().elements[0].node.id.clone();
    let steps = undo_len(&h);
    h.state_mut().editor.selection = vec![id.clone()];
    h.run();
    h.state_mut().editor.selection.clear();
    h.run();
    let f = bounds_of(&h, &id);
    assert_eq!((f.x, f.y, f.width, f.height), (20.0, 120.0, 150.0, 160.0));
    assert_eq!(undo_len(&h), steps);
}

/// Discovered rows show their kind beside the URI; an `ipp://` URI hides
/// the P-touch model controls.
#[test]
fn add_printer_dialog_shows_row_kinds() {
    let mut h = harness_with(None, ThemePreference::Light);
    let row = |name: &str, uri: &str, kind| DiscoveredPrinter {
        name: name.into(),
        host: "host.local".into(),
        uri: uri.into(),
        kind,
    };
    let mut dialog = AddPrinterDialog::default();
    dialog.found = Some(vec![
        row(
            "Label maker",
            "tcp://192.0.2.10:9100",
            DiscoveredKind::Ptouch,
        ),
        row(
            "Laser",
            "ipp://192.0.2.11:631/ipp/print",
            DiscoveredKind::Page,
        ),
        row(
            "Office",
            "ipp://localhost:631/printers/office",
            DiscoveredKind::System { is_default: true },
        ),
    ]);
    h.state_mut().printers.add = Some(dialog);
    h.run();
    for (name, kind, uri) in [
        ("Label maker", "P-touch", "tcp://192.0.2.10:9100"),
        ("Laser", "Page printer", "ipp://192.0.2.11:631/ipp/print"),
        (
            "Office",
            "System printer (default)",
            "ipp://localhost:631/printers/office",
        ),
    ] {
        let node = h.get_by_label_contains(name);
        let text = format!("{:?}", node.accesskit_node());
        assert!(text.contains(kind) && text.contains(uri), "{text}");
    }
    h.get_by_label_contains("Label maker").click();
    h.run();
    h.get_by_label("Detect model");
    h.get_by_label_contains("Laser").click();
    h.run();
    assert_eq!(
        h.state().printers.add.as_ref().unwrap().uri,
        "ipp://192.0.2.11:631/ipp/print"
    );
    assert!(h.query_by_label("Detect model").is_none());
    assert!(h.query_by_label("Fallback device").is_none());
    h.get_by_label("Page printer, reports its model");
}

const CHILD: &str = "STRIPSMITH_GUI_TEST_CHILD";

#[path = "../../stripsmith-printer/tests/support/port.rs"]
mod port;
use port::PortLease;

/// Running ippeveprinter; killed on drop with its spool directory removed.
struct EvePrinter {
    child: Child,
    lease: PortLease,
    spool: PathBuf,
}

impl Drop for EvePrinter {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.spool);
    }
}

fn find_tool(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain(["/usr/sbin", "/usr/local/sbin", "/sbin"].map(PathBuf::from))
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

impl EvePrinter {
    /// Starts ippeveprinter on a free local port without DNS-SD, or
    /// returns `None` when it is not installed.
    fn start(spool: PathBuf) -> Option<Self> {
        let Some(exe) = find_tool("ippeveprinter") else {
            eprintln!("note: ippeveprinter not installed; skipping");
            return None;
        };
        let lease = PortLease::take();
        let port = lease.port();
        std::fs::create_dir_all(&spool).unwrap();
        let log = std::fs::File::create(spool.join("ippeveprinter.log")).unwrap();
        let mut cmd = Process::new(exe);
        // A print command ends each job at once; without one ippeveprinter
        // simulates seconds of printing.
        if let Some(t) = find_tool("true") {
            cmd.arg("-c").arg(t);
        }
        let child = cmd
            .args(["-n", "localhost", "-p", &port.to_string(), "-d"])
            .arg(&spool)
            .args([
                "-k",
                "-r",
                "off",
                "-f",
                "image/pwg-raster,application/pdf",
                "-v",
                "stripsmith test",
            ])
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        let me = Self {
            child,
            lease,
            spool,
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(
                Instant::now() < deadline,
                "[test error]: Missing ippeveprinter listener"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        Some(me)
    }

    fn uri(&self) -> String {
        format!("ipp://127.0.0.1:{}/ipp/print", self.lease.port())
    }

    /// Returns the spooled documents, waiting up to 10 s for one.
    fn documents(&self) -> Vec<PathBuf> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let docs: Vec<PathBuf> = std::fs::read_dir(&self.spool)
                .unwrap()
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "pwg" || x == "pdf"))
                .collect();
            if !docs.is_empty() || Instant::now() > deadline {
                return docs;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Re-runs test `name` in a child process with temporary configuration
/// and state directories; returns the temporary directory inside the
/// child, `None` in the parent after the child passed.
fn in_child(name: &str) -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(CHILD) {
        return Some(PathBuf::from(dir));
    }
    let dir = tempfile::TempDir::new().unwrap();
    let out = Process::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--test-threads", "1"])
        .env(CHILD, dir.path())
        .env("STRIPSMITH_CONFIG_DIR", dir.path().join("config"))
        .env("STRIPSMITH_STATE_DIR", dir.path().join("state"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    None
}

/// The status pill and the print dialog of a page printer: state and
/// model, the paper check before printing (no tape, cut or chain
/// controls), and the printed job as an ok toast.
#[test]
fn page_printer_status_and_print_dialog() {
    let Some(dir) = in_child("page_printer_status_and_print_dialog") else {
        return;
    };
    let Some(eve) = EvePrinter::start(dir.join("spool")) else {
        return;
    };
    let detect = stripsmith_app::DeviceChoice::Detect { fallback: None };
    let added = stripsmith_app::add_printer("laser", &eve.uri(), &detect, true).unwrap();
    assert!(matches!(
        added.added,
        stripsmith_app::AddedPrinter::Page { .. }
    ));
    let mut h = harness_printers(None, ThemePreference::Light);
    let a4 = PageSize::from_pwg("iso_a4_210x297mm").unwrap();
    let editor = &mut h.state_mut().editor;
    assert!(editor.apply(vec![
        Command::SetMedia {
            media: Media::page(a4),
        },
        Command::AddField {
            field: Field::new("x"),
            index: None,
        },
        add_element(
            ElementKind::Text(TextProps {
                content: "{{ x }}".into(),
                font: FontRef {
                    family: "DejaVu Sans".into(),
                    ..FontRef::default()
                },
                ..TextProps::default()
            }),
            [10.0, 10.0, 80.0, 20.0],
        ),
    ]));
    let rows: Vec<Row> = ["Ada", "Grace"]
        .iter()
        .map(|x| serde_json::from_value(json!({ "x": x })).unwrap())
        .collect();
    editor.set_rows(rows);
    wait_for(&mut h, "page status", |a| {
        a.printers.page_report().is_some()
    });
    let summary = h.state().printers.summary.clone().unwrap();
    assert!(summary.tape().is_none());
    assert!(summary.model.is_some(), "{summary:?}");
    // The details show state, model and loaded paper, no tape rows.
    h.get_by_label_contains("Printer: laser").click();
    h.run();
    h.get_by_label("Idle");
    h.get_by_label(summary.model.as_deref().unwrap());
    h.get_by_label("Loaded");
    let MediaSummary::Paper(paper) = &summary.media else {
        panic!("{summary:?}");
    };
    if !paper.loaded.is_empty() {
        h.get_by_label(&paper.loaded.join(", "));
    }
    h.key_press(Key::Escape);
    h.run();

    h.key_press_modifiers(Modifiers::COMMAND, Key::P);
    h.run();
    h.get_by_label("2 pages, A4 portrait");
    assert!(h.query_by_label("Chain printing").is_none());
    assert!(h.query_by_label("Half cut").is_none());
    assert!(h.query_by_label("Tape check").is_none());
    // ippeveprinter reports its loaded paper; A4 needs the override when
    // it holds another size.
    if let Some(r#override) = h.query_by_label("Print on loaded paper anyway") {
        r#override.click();
        h.run();
    }
    h.get_by_label_contains("Ready: A4 as vector PDF");
    h.get_by_role_and_label(Role::Button, "Print").click();
    h.step();
    wait_for(&mut h, "page job", |a| !a.print.busy());
    let toasts: Vec<(Level, String)> = h
        .state()
        .editor
        .toasts
        .iter()
        .map(|t| (t.level, t.text.clone()))
        .collect();
    let printed = toasts
        .iter()
        .find(|(l, _)| *l == Level::Ok)
        .unwrap_or_else(|| panic!("{toasts:?}"));
    assert!(
        printed
            .1
            .starts_with("Printed 2 pages on A4 as vector PDF (job ")
            && printed.1.ends_with(", completed)"),
        "{toasts:?}"
    );
    assert!(!h.state().print.open);
    assert!(!eve.documents().is_empty());
}
