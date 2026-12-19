//! Page and label sheet templates: the Tape | Paper | Label sheet choice and
//! the rows of the Media panel, the canvas, the positions in the data panel, the add printer dialog's row kinds, and the print dialog of a
//! page printer against `ippeveprinter` (CUPS' IPP Everywhere test
//! printer, skipped when not installed). No job reaches a real printer or
//! CUPS queue: the printer is addressed by its own local URI.

mod common;

use std::net::TcpStream;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::process::{Child, Command as Process, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use eframe::egui::accesskit::Role;
use eframe::egui::{Key, Modifiers, ThemePreference, pos2, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::{Harness, SnapshotResults};
use serde_json::json;
use stripsmith_app::{
    DiscoveredKind, DiscoveredPrinter, PageStatus, PageTarget, PrinterEntry, Row, SHEET_ALLOCATOR,
    StatusReport,
};
use stripsmith_gui::StripsmithApp;
use stripsmith_gui::panels::PanelKind;
use stripsmith_gui::preview::{Look, VIEW_MARGIN};
use stripsmith_gui::print_dialog::RowChoice;
use stripsmith_gui::printer_dialogs::AddPrinterDialog;
use stripsmith_gui::printer_panel::MediaSummary;
use stripsmith_gui::state::lock_ws;
use stripsmith_gui::status_worker::StatusUpdate;
use stripsmith_gui::toasts::Level;
use stripsmith_model::{
    Axis, Command, ElementKind, Field, FontRef, FrameProps, LabelSheetMedia, Media, Padding,
    PageOutput, PageSize, TextProps,
};
use stripsmith_printer::page::MarginsSupported;
use stripsmith_printer::{PageCapabilities, PrinterState};
use stripsmith_render::{SheetLayout, allocate_cells};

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
        (page.paper.width, page.paper.height, page.paper.resolution),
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
    assert_eq!((page.paper.width, page.paper.height), (297.0, 210.0));
    assert_eq!((page.margins.right, page.margins.bottom), (12.0, 5.0));
    click_label(&mut h, "Portrait");
    assert_eq!(page_of(&h).margins.bottom, 12.0);

    choose(&mut h, "Paper size", "Letter");
    let page = page_of(&h);
    assert!((page.paper.width - 215.9).abs() < 1e-9 && (page.paper.height - 279.4).abs() < 1e-9);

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

fn sheet_of(h: &Harness<'_, StripsmithApp>) -> LabelSheetMedia {
    h.state()
        .editor
        .template()
        .media
        .as_label_sheet()
        .cloned()
        .expect("label sheet media")
}

/// Returns an A4 sheet of 3 × 8 labels with another value in every margin
/// and gap.
fn labels_a4() -> LabelSheetMedia {
    serde_json::from_value::<Media>(json!(
        {"type": "label_sheet", "width": 210, "height": 297, "columns": 3, "rows": 8,
         "gap": {"x": 2, "y": 1},
         "sheet_margins": {"left": 4, "right": 6, "top": 10, "bottom": 12},
         "label_margins": {"left": 1, "right": 2, "top": 3, "bottom": 4}}
    ))
    .unwrap()
    .as_label_sheet()
    .cloned()
    .unwrap()
}

fn set_media(h: &mut Harness<'_, StripsmithApp>, media: Media) {
    assert!(
        h.state_mut()
            .editor
            .apply(vec![Command::SetMedia { media }])
    );
    h.run();
}

/// Asserts that the size row `label` of the Media panel reads `size`.
fn assert_size(h: &Harness<'_, StripsmithApp>, label: &str, size: &str) {
    let labels: Vec<_> = h
        .get_all_by_label(size)
        .filter_map(|n| n.accesskit_node().label())
        .collect();
    assert!(labels.iter().any(|l| l == label), "{size}: {labels:?}");
}

/// Types `value` into the number field `label` of the Media panel.
fn enter(h: &mut Harness<'_, StripsmithApp>, label: &str, value: &str) {
    reveal_field(h, label);
    number_field(h, label).click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    h.event(eframe::egui::Event::Text(value.to_owned()));
    h.run();
    h.key_press(Key::Enter);
    h.run();
}

fn number_field<'a>(h: &'a Harness<'_, StripsmithApp>, label: &'a str) -> egui_kittest::Node<'a> {
    h.get_all_by_label(label)
        .find(|n| {
            matches!(
                n.accesskit_node().role(),
                Role::SpinButton | Role::TextInput
            )
        })
        .unwrap_or_else(|| panic!("number field {label}"))
}

fn reveal_field(h: &mut Harness<'_, StripsmithApp>, label: &str) {
    number_field(h, label).scroll_to_me();
    h.run();
}

/// Adds field `x`, a text that shows it, and `n` rows of values.
fn add_rows(h: &mut Harness<'_, StripsmithApp>, n: usize) {
    let editor = &mut h.state_mut().editor;
    assert!(editor.apply(vec![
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
            [2.0, 2.0, 40.0, 12.0],
        ),
    ]));
    editor.set_rows(
        (1..=n)
            .map(|i| serde_json::from_value(json!({ "x": format!("No {i}") })).unwrap())
            .collect(),
    );
    h.run();
}

/// Paper and Label sheet convert into each other on the same paper, each
/// switch one undo step; from tape, Label sheet takes the paper a switch to
/// Paper takes.
#[test]
fn media_panel_switches_to_label_sheet_and_back() {
    let mut h = harness_with(None, ThemePreference::Light);
    show_panel(&mut h, PanelKind::Media);
    let tape = h.state().editor.template().media.clone();
    let before = undo_len(&h);
    click_label(&mut h, "Label sheet");
    let sheet = sheet_of(&h);
    assert_eq!((sheet.paper.width, sheet.paper.height), (210.0, 297.0));
    assert_eq!((sheet.columns.get(), sheet.rows.get()), (3, 8));
    assert_eq!(sheet.label_margins, Padding::uniform(5.0));
    assert!(sheet.sheet_margins.is_zero());
    assert_eq!(undo_len(&h), before + 1);
    assert!(h.query_by_label("Top margin").is_none());
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(h.state().editor.template().media, tape);

    // Resolution, output and paper stay, the margins add up.
    let mut sheet = labels_a4();
    sheet.paper.resolution = 600;
    sheet.paper.output = PageOutput::Raster;
    set_media(&mut h, Media::LabelSheet(sheet.clone()));
    let before = undo_len(&h);
    click_label(&mut h, "Paper");
    assert_eq!(page_of(&h), sheet.to_page());
    assert_eq!(undo_len(&h), before + 1);
    click_label(&mut h, "Label sheet");
    assert_eq!(sheet_of(&h), sheet.to_page().to_label_sheet());
    assert_eq!(undo_len(&h), before + 2);
    for _ in 0..2 {
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
    }
    assert_eq!(sheet_of(&h), sheet);

    click_label(&mut h, "Tape");
    let media = &h.state().editor.template().media;
    assert_eq!(media.as_tape().map(|t| t.size), Some(12.0));
}

/// Every row of a label sheet edits its own value as one undo step, and
/// stops where a label would have no usable area.
#[test]
fn label_sheet_rows_edit() {
    let mut h = harness_with(None, ThemePreference::Light);
    show_panel(&mut h, PanelKind::Media);
    set_media(&mut h, Media::LabelSheet(labels_a4()));
    assert_size(&h, "Label size", "65.33 × 33.5 mm");
    assert_size(&h, "Usable size", "62.33 × 26.5 mm");

    type Set = fn(&mut LabelSheetMedia);
    let n = |v| NonZeroU32::new(v).unwrap();
    let edits: [(&str, &str, Set); 12] = [
        ("Labels across", "4", |s| {
            s.columns = NonZeroU32::new(4).unwrap()
        }),
        ("Labels down", "7", |s| s.rows = NonZeroU32::new(7).unwrap()),
        ("Horizontal gap", "2.5", |s| s.gap.x = 2.5),
        ("Vertical gap", "1.5", |s| s.gap.y = 1.5),
        ("Top sheet margin", "10.5", |s| s.sheet_margins.top = 10.5),
        ("Bottom sheet margin", "11", |s| {
            s.sheet_margins.bottom = 11.0
        }),
        ("Left sheet margin", "5", |s| s.sheet_margins.left = 5.0),
        ("Right sheet margin", "7", |s| s.sheet_margins.right = 7.0),
        ("Top label margin", "1.25", |s| s.label_margins.top = 1.25),
        ("Bottom label margin", "2.25", |s| {
            s.label_margins.bottom = 2.25
        }),
        ("Left label margin", "3.25", |s| s.label_margins.left = 3.25),
        ("Right label margin", "4.25", |s| {
            s.label_margins.right = 4.25
        }),
    ];
    let mut expected = labels_a4();
    for (label, value, set) in edits {
        let before = undo_len(&h);
        enter(&mut h, label, value);
        set(&mut expected);
        assert_eq!(sheet_of(&h), expected, "{label}");
        assert_eq!(undo_len(&h), before + 1, "{label}");
    }
    for (label, _, _) in edits {
        let before = sheet_of(&h);
        enter(&mut h, label, "900");
        let s = sheet_of(&h);
        assert_ne!(s, before, "{label}");
        assert!(
            s.usable_size(Axis::X) > 0.9 && s.usable_size(Axis::Y) > 0.9,
            "{label}: {s:?}"
        );
        set_media(&mut h, Media::LabelSheet(before));
    }

    // One label along an axis has no gap to edit.
    let mut single = labels_a4();
    single.columns = n(1);
    set_media(&mut h, Media::LabelSheet(single));
    let disabled = |label: &str| number_field(&h, label).accesskit_node().is_disabled();
    assert!(disabled("Horizontal gap") && !disabled("Vertical gap"));
}

/// Orientation turns grid, gap and margins with the sheet.
#[test]
fn label_sheet_turns() {
    let mut h = harness_with(None, ThemePreference::Light);
    show_panel(&mut h, PanelKind::Media);
    set_media(&mut h, Media::LabelSheet(labels_a4()));
    let before = undo_len(&h);
    click_label(&mut h, "Landscape");
    assert_eq!(sheet_of(&h), labels_a4().turned());
    assert_eq!(undo_len(&h), before + 1);
    click_label(&mut h, "Portrait");
    assert_eq!(sheet_of(&h), labels_a4());

    choose(&mut h, "Paper size", "A5");
    let sheet = sheet_of(&h);
    assert_eq!((sheet.paper.width, sheet.paper.height), (148.0, 210.0));
    assert_eq!(sheet.gap, labels_a4().gap);
}

/// The canvas shows one label with the size and margins the renderer uses,
/// in both orientations; labels without usable area show why.
#[test]
fn label_sheet_canvas_matches_render() {
    let mut h = harness_with(None, ThemePreference::Light);
    h.run();
    add_rows(&mut h, 1);
    for sheet in [labels_a4(), labels_a4().turned()] {
        set_media(&mut h, Media::LabelSheet(sheet.clone()));
        let editor = &h.state().editor;
        assert!(editor.preview.error().is_none());
        let m = editor.canvas.mapping.unwrap();
        let dots = SheetLayout::new(&sheet, 300).unwrap().label().size_dots();
        assert_eq!(
            (m.layout.width_px as usize, m.layout.height_px as usize),
            dots
        );
        // Fitted to the label, not to the sheet.
        let canvas = editor.canvas.rect.unwrap();
        assert!(canvas.contains_rect(m.image_rect()));
        assert!((m.image_rect().size() / canvas.size()).max_elem() > 0.6);
        let inset = m.to_screen(0.0, 0.0) - m.image_rect().min;
        let pt = m.points_per_mm();
        let margins = sheet.label_margins;
        assert!((f64::from(inset.x) - margins.left * pt).abs() < 0.01);
        assert!((f64::from(inset.y) - margins.top * pt).abs() < 0.01);
        // The raster of the visible label ends with the image.
        let window = editor.preview.image().unwrap().window;
        assert!((window.max.x - m.layout.width_px).abs() < 4.0);
        assert!((window.max.y - m.layout.height_px).abs() < 4.0);
    }

    // A drag near the right label margin snaps to it.
    set_media(&mut h, Media::LabelSheet(labels_a4()));
    let id = h.state().editor.template().elements[0].node.id.clone();
    let width = labels_a4().usable_size(Axis::X);
    let per_mm = h.state().editor.canvas.mapping.unwrap().points_per_mm();
    let dx = ((width - bounds_of(&h, &id).right()) * per_mm) as f32 - 3.0;
    let start = center_of(&h, &id);
    drag(&mut h, start, vec2(dx, 0.0));
    assert!((bounds_of(&h, &id).right() - width).abs() < 0.011);

    let mut none = labels_a4();
    none.label_margins = Padding::uniform(40.0);
    set_media(&mut h, Media::LabelSheet(none));
    assert!(h.state().editor.canvas.mapping.is_none());
    for kind in [PanelKind::Label, PanelKind::Data, PanelKind::Media] {
        show_panel(&mut h, kind);
    }
    // The margins go down from there.
    enter(&mut h, "Top label margin", "0");
    assert_eq!(sheet_of(&h).label_margins.top, 0.0);
}

/// The data panel names the cell the allocator gives each row, and the
/// status bar counts labels and sheets.
#[test]
fn label_sheet_positions() {
    let mut h = harness_with(None, ThemePreference::Light);
    h.run();
    let mut sheet = labels_a4();
    sheet.columns = NonZeroU32::new(2).unwrap();
    sheet.rows = NonZeroU32::new(2).unwrap();
    set_media(&mut h, Media::LabelSheet(sheet.clone()));
    add_rows(&mut h, 5);
    h.get_by_label("Position");
    let cells = allocate_cells(5, sheet.grid(), &SHEET_ALLOCATOR).unwrap();
    for cell in &cells {
        let text = format!(
            "Sheet {}, column {}, row {}",
            cell.sheet + 1,
            cell.column + 1,
            cell.row + 1
        );
        h.get_by_label(&text);
    }
    h.get_by_label_contains("5 labels on 2 sheets");
    h.get_by_label_contains("A4 portrait");
    // The Layers panel shows the size of the design.
    h.get_by_role_and_label(Role::Image, "99 × 137 mm");

    set_media(&mut h, Media::Page(sheet.to_page()));
    h.get_by_label("Page");
    h.get_by_label_contains("5 pages");
}

/// Selects a page printer that holds A4 and cannot print within 6.35 mm of
/// the long edges and 4.23 mm of the short ones. Printer integration stays
/// off: nothing contacts the address.
fn fake_page_printer(h: &mut Harness<'_, StripsmithApp>) {
    let name = "laser";
    let uri = "ipp://127.0.0.1:9/ipp/print";
    let a4 = || vec!["iso_a4_210x297mm".to_owned()];
    let capabilities = PageCapabilities {
        make_and_model: Some("Laser 1000".into()),
        state: PrinterState::Idle,
        state_reasons: Vec::new(),
        document_formats: vec!["application/pdf".into()],
        media_supported: a4(),
        media_ready: a4(),
        media_default: a4().pop(),
        media_col_supported: vec!["media-size".into()],
        media_col_database: Vec::new(),
        media_col_ready: Vec::new(),
        margins_supported: MarginsSupported {
            top: vec![423],
            bottom: vec![423],
            left: vec![635],
            right: vec![635],
        },
        resolutions: Vec::new(),
        resolution_default: None,
        pwg_raster_resolutions: Vec::new(),
        pwg_raster_types: Vec::new(),
        color_modes: Vec::new(),
        scaling_modes: vec!["none".into()],
        sides: Vec::new(),
    };
    let panel = &mut h.state_mut().printers;
    panel
        .config
        .printers
        .insert(name.into(), PrinterEntry::Page { uri: uri.into() });
    panel.selected = Some(name.into());
    panel.status = Some(Arc::new(StatusUpdate {
        printer: name.into(),
        result: Ok(StatusReport::Page(PageStatus {
            target: PageTarget {
                name: name.into(),
                uri: uri.parse().unwrap(),
            },
            capabilities: Ok(capabilities),
        })),
        at: Instant::now(),
    }));
    h.run();
}

/// "Paper from printer" keeps grid, gap and sheet margins, and gives the
/// labels the part of the printer's margins the sheet margins do not cover;
/// without room for that the button is disabled and says why.
#[test]
fn label_sheet_paper_from_printer() {
    const BUTTON: &str = "Paper from printer";
    let mut h = harness_with(None, ThemePreference::Light);
    show_panel(&mut h, PanelKind::Media);
    let mut sheet = labels_a4();
    sheet.sheet_margins.top = 0.0;
    set_media(&mut h, Media::LabelSheet(sheet.clone()));
    let button = |h: &Harness<'_, StripsmithApp>| {
        let node = h.get_by_label_contains(BUTTON);
        (node.rect().center(), node.accesskit_node().is_disabled())
    };
    h.get_by_label_contains(BUTTON).scroll_to_me();
    h.run();
    assert!(button(&h).1);

    fake_page_printer(&mut h);
    h.get_by_label_contains(BUTTON).scroll_to_me();
    h.run();
    assert!(!button(&h).1);
    let before = undo_len(&h);
    h.get_by_label_contains(BUTTON).click();
    h.run();
    let expected = LabelSheetMedia {
        label_margins: Padding {
            left: 6.35 - 4.0,
            right: 6.35 - 6.0,
            top: 4.23,
            bottom: 0.0,
        },
        ..sheet.clone()
    };
    let got = sheet_of(&h);
    assert_eq!((got.grid(), got.gap), (sheet.grid(), sheet.gap));
    assert_eq!(got.sheet_margins, sheet.sheet_margins);
    for (a, b) in got
        .label_margins
        .values()
        .into_iter()
        .zip(expected.label_margins.values())
    {
        assert!((a - b).abs() < 1e-9, "{got:?}");
    }
    assert_eq!(undo_len(&h), before + 1);

    // Labels of 7 mm have no room for margins of 12.7 mm.
    let narrow = LabelSheetMedia::new(
        sheet.paper,
        NonZeroU32::new(30).unwrap(),
        NonZeroU32::new(8).unwrap(),
    );
    set_media(&mut h, Media::LabelSheet(narrow.clone()));
    h.get_by_label_contains(BUTTON).scroll_to_me();
    h.run();
    let (pos, disabled) = button(&h);
    assert!(disabled);
    h.hover_at(pos);
    h.run();
    h.get_by_label_contains("[media error]: Missing usable area in label");
    assert_eq!(sheet_of(&h), narrow);

    // A switch from tape takes the printer's paper.
    click_first(&mut h, "Tape");
    click_first(&mut h, "Label sheet");
    assert_eq!(sheet_of(&h).paper.width, 210.0);
}

/// Scrolls to and clicks the first widget labelled `label`.
fn click_first(h: &mut Harness<'_, StripsmithApp>, label: &str) {
    reveal(h, label);
    click_label(h, label);
}

/// The print dialog shows whole sheets: their number follows the rows of
/// the job, and each names the labels on it.
#[test]
fn print_dialog_shows_sheets() {
    let mut results = SnapshotResults::new();
    for (theme, name) in [
        (ThemePreference::Light, "label_sheet_print_dialog_light"),
        (ThemePreference::Dark, "label_sheet_print_dialog_dark"),
    ] {
        let mut h = harness_with(None, theme);
        h.run();
        let mut sheet = labels_a4();
        sheet.label_margins = Padding::uniform(2.5);
        set_media(&mut h, Media::LabelSheet(sheet));
        add_rows(&mut h, 47);
        fake_page_printer(&mut h);
        h.state_mut().open_print_dialog();
        h.run();
        h.get_by_label("47 labels on 2 sheets, A4 portrait");
        h.get_by_role_and_label(Role::Image, "Sheet 1, 24 labels");
        h.get_by_role_and_label(Role::Image, "Sheet 2, 23 labels");
        h.get_by_label_contains("Ready: A4 as vector PDF");
        snapshot(&mut h, name);
        results.extend(h.take_snapshot_results());

        let pos = h.get_by_label("Sheet 2, 23 labels").rect().center();
        h.hover_at(pos);
        h.run();
        assert!(h.get_all_by_label("Sheet 2, 23 labels").count() > 1);

        let d = &mut h.state_mut().print;
        (d.rows, d.from, d.to) = (RowChoice::Range, 3, 27);
        h.run();
        h.get_by_label("25 labels on 2 sheets, A4 portrait");
        h.get_by_role_and_label(Role::Image, "Sheet 2, 1 label");
        h.state_mut().print.rows = RowChoice::Selected;
        h.run();
        h.get_by_label("1 label on 1 sheet, A4 portrait");
        h.get_by_role_and_label(Role::Image, "Sheet 1, 1 label");
        let sheets = h.query_all_by_role(Role::Image);
        let sheets = sheets.filter_map(|n| n.accesskit_node().label());
        assert!(!sheets.into_iter().any(|l| l.starts_with("Sheet 2,")));

        // A change of the grid places the labels again.
        h.state_mut().print.rows = RowChoice::All;
        assert!(h.state_mut().editor.apply(vec![Command::UpdateMedia {
                    properties: json!({ "columns": 1, "rows": 4 })
                        .as_object()
                        .unwrap()
                        .clone(),
                }]));
        h.run();
        h.get_by_label("47 labels on 12 sheets, A4 portrait");
        h.get_by_role_and_label(Role::Image, "Sheet 8, 4 labels");
        h.get_by_label("+4 more");
    }
}

/// Without a printer, the template's media decides between the paper and
/// the tape settings of the print dialog.
#[test]
fn print_dialog_without_printer_follows_the_media() {
    let mut h = harness_with(None, ThemePreference::Light);
    h.run();
    add_rows(&mut h, 2);
    h.state_mut().open_print_dialog();
    h.run();
    h.get_by_label("TAPE CHECK");
    h.get_by_label("Half cut");
    let sheet = labels_a4();
    for media in [Media::Page(sheet.to_page()), Media::LabelSheet(sheet)] {
        set_media(&mut h, media);
        h.run();
        h.get_by_label("PAPER CHECK");
        h.get_by_label_contains("No printer selected");
        for label in ["TAPE CHECK", "Half cut", "Chain printing"] {
            assert!(h.query_by_label(label).is_none(), "{label}");
        }
    }
}

/// Frames with the print dialog of a label sheet skip a held workspace; the
/// worker renders the sheets once it is free.
#[test]
fn sheet_previews_wait_outside_the_frame() {
    let mut h = harness_background(ThemePreference::Light);
    set_media(&mut h, Media::LabelSheet(labels_a4()));
    let rows: Vec<Row> = (0..30)
        .map(|i| serde_json::from_value(json!({ "name": format!("No {i}") })).unwrap())
        .collect();
    h.state_mut().editor.set_rows(rows);
    wait_previews(&mut h);
    fake_page_printer(&mut h);
    let workspace = h.state().editor.workspace.clone();
    let ws = lock_ws(&workspace);
    h.state_mut().open_print_dialog();
    h.step();
    h.step();
    h.get_by_label("30 labels on 2 sheets, A4 portrait");
    let shown = |h: &Harness<'_, StripsmithApp>| {
        h.query_by_role_and_label(Role::Image, "Sheet 2, 6 labels")
            .is_some()
    };
    assert!(!shown(&h));
    drop(ws);
    wait_previews(&mut h);
    assert!(shown(&h));
}

/// Returns whether the button "Print reference sheet" is shown disabled;
/// `None` without the button.
fn reference_button(h: &Harness<'_, StripsmithApp>) -> Option<bool> {
    h.query_by_label_contains(REFERENCE)
        .map(|n| n.accesskit_node().is_disabled())
}

const REFERENCE: &str = "Print reference sheet";

/// Scrolls to the button, hovers it, and checks for a tooltip with `text`.
fn assert_reference_hover(h: &mut Harness<'_, StripsmithApp>, text: &str) {
    h.get_by_label_contains(REFERENCE).scroll_to_me();
    h.run_steps(3);
    let pos = h.get_by_label_contains(REFERENCE).rect().center();
    h.hover_at(pos);
    // Not `run`: a spinner beside the button repaints without end.
    h.run_steps(20);
    h.get_by_label_contains(text);
    h.hover_at(pos2(5.0, 5.0));
    h.run_steps(3);
}

/// The Media panel offers the reference sheet for label sheets only,
/// disabled with the reason while printer integration is off.
#[test]
fn reference_sheet_button_needs_a_label_sheet_and_a_printer() {
    let mut h = harness_with(None, ThemePreference::Light);
    show_panel(&mut h, PanelKind::Media);
    assert_eq!(reference_button(&h), None);
    let a4 = PageSize::from_pwg("iso_a4_210x297mm").unwrap();
    set_media(&mut h, Media::page(a4));
    assert_eq!(reference_button(&h), None);
    set_media(&mut h, Media::LabelSheet(labels_a4()));
    assert_eq!(reference_button(&h), Some(true));
    assert_reference_hover(&mut h, "Printer integration off");
}

#[test]
fn label_sheet_media_panel_snapshots() {
    let mut results = SnapshotResults::new();
    for (theme, name) in [
        (ThemePreference::Light, "label_sheet_media_panel_light"),
        (ThemePreference::Dark, "label_sheet_media_panel_dark"),
    ] {
        let mut h = harness_with(None, theme);
        // Tall enough for the whole panel.
        h.set_size(vec2(1280.0, 2300.0));
        h.run();
        set_media(&mut h, Media::LabelSheet(labels_a4()));
        add_rows(&mut h, 26);
        show_panel(&mut h, PanelKind::Media);
        snapshot(&mut h, name);
        results.extend(h.take_snapshot_results());
    }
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
    assert_eq!(page_of(&h).paper.output, PageOutput::Vector);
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
    assert_eq!(page_of(&h).paper.output, PageOutput::Raster);
    assert_eq!(undo_len(&h), before + 1);
    assert_eq!(look(&h), Look::Dots);
    reveal(&mut h, "Landscape");
    click_label(&mut h, "Landscape");
    assert_eq!(page_of(&h).paper.output, PageOutput::Raster);
    for _ in 0..2 {
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
    }
    assert_eq!(page_of(&h).paper.output, PageOutput::Vector);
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
    let landscape = portrait.as_page().unwrap().turned();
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
    assert!(h.query_by_label("TAPE CHECK").is_none());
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

    // The same rows on a label sheet: labels, not pages, and one sheet.
    let media: Media = serde_json::from_value(json!(
        {"type": "label_sheet", "width": 210, "height": 297, "columns": 2, "rows": 4,
         "label_margins": {"left": 7, "right": 7, "top": 7, "bottom": 7}}
    ))
    .unwrap();
    assert!(
        h.state_mut()
            .editor
            .apply(vec![Command::SetMedia { media }])
    );
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::P);
    h.run();
    h.get_by_label("2 labels on 1 sheet, A4 portrait");
    h.get_by_label("Sheet 1, 2 labels");
    if let Some(r#override) = h.query_by_label("Print on loaded paper anyway") {
        r#override.click();
        h.run();
    }
    h.get_by_label_contains("Ready: A4 as vector PDF");
    h.get_by_role_and_label(Role::Button, "Print").click();
    h.step();
    wait_for(&mut h, "label sheet job", |a| !a.print.busy());
    let toasts: Vec<String> = h
        .state()
        .editor
        .toasts
        .iter()
        .map(|t| t.text.clone())
        .collect();
    assert!(
        toasts
            .iter()
            .any(|t| t.starts_with("Printed 2 labels on 1 sheet of A4 as vector PDF (job ")),
        "{toasts:?}"
    );
}

/// Returns a letter label sheet with margins wider than the printer's.
fn labels_letter() -> Media {
    serde_json::from_value(json!(
        {"type": "label_sheet", "width": 215.9, "height": 279.4, "columns": 2, "rows": 4,
         "label_margins": {"left": 7, "right": 7, "top": 7, "bottom": 7}}
    ))
    .unwrap()
}

/// The button prints one page in the background: disabled with a spinner
/// meanwhile, then a toast, and the print dialog stays as it is. Frames do
/// not wait for a held workspace. Paper the printer does not hold, and a
/// printer that does not answer, disable the button with the reason.
#[test]
fn reference_sheet_prints_in_the_background() {
    let Some(dir) = in_child("reference_sheet_prints_in_the_background") else {
        return;
    };
    let Some(eve) = EvePrinter::start(dir.join("spool")) else {
        return;
    };
    let detect = stripsmith_app::DeviceChoice::Detect { fallback: None };
    // Port 9 of the local host refuses connections.
    let gone = "ipp://127.0.0.1:9/ipp/print";
    stripsmith_app::add_printer("gone", gone, &detect, false).unwrap();
    stripsmith_app::add_printer("laser", &eve.uri(), &detect, true).unwrap();
    let mut h = harness_printers(None, ThemePreference::Light);
    show_panel(&mut h, PanelKind::Media);
    set_media(&mut h, Media::LabelSheet(labels_a4()));
    wait_for(&mut h, "page status", |a| {
        a.printers.page_report().is_some()
    });
    // ippeveprinter holds letter, not A4.
    assert_eq!(reference_button(&h), Some(true));
    assert_reference_hover(
        &mut h,
        "[media mismatch]: Unloaded A4 paper in printer `laser`",
    );

    set_media(&mut h, labels_letter());
    assert_eq!(reference_button(&h), Some(false));
    assert_reference_hover(&mut h, "Prints one page on normal paper");
    // Rows do not matter, not even missing values.
    let mut field = Field::new("x");
    field.when_missing = serde_json::from_value(json!("required")).unwrap();
    assert!(
        h.state_mut()
            .editor
            .apply(vec![Command::AddField { field, index: None }])
    );
    h.run();
    let undo = undo_len(&h);

    let workspace = h.state().editor.workspace.clone();
    let ws = lock_ws(&workspace);
    h.get_by_label_contains(REFERENCE).click();
    h.run_steps(5);
    assert!(h.state().print.busy());
    assert_eq!(reference_button(&h), Some(true));
    assert_reference_hover(&mut h, "Print job running");
    drop(ws);
    // Opened while the job runs, the print dialog stays open after it.
    h.state_mut().open_print_dialog();
    wait_for(&mut h, "reference sheet job", |a| !a.print.busy());
    assert!(h.state().print.open);
    h.state_mut().print.open = false;
    let toasts: Vec<(Level, String)> = h
        .state()
        .editor
        .toasts
        .iter()
        .map(|t| (t.level, t.text.clone()))
        .collect();
    let ok = toasts.iter().find(|(l, _)| *l == Level::Ok);
    let (_, text) = ok.unwrap_or_else(|| panic!("{toasts:?}"));
    assert!(
        text.starts_with("Reference sheet: Printed 1 page on Letter as vector PDF (job ")
            && text.ends_with(", completed)"),
        "{toasts:?}"
    );
    assert!(
        !toasts.iter().any(|(l, _)| *l == Level::Error),
        "{toasts:?}"
    );
    assert_eq!(eve.documents().len(), 1);
    assert_eq!(undo_len(&h), undo);
    h.run_steps(5);
    assert_eq!(reference_button(&h), Some(false));

    h.state_mut().printers.select(Some("gone".into()));
    wait_for(&mut h, "failed status", |a| a.printers.status.is_some());
    assert_eq!(reference_button(&h), Some(true));
    assert_reference_hover(&mut h, "Cannot");
}
