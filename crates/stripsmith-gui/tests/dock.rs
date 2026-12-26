//! Panel dock tests on egui_kittest: the default layout, the Panels menu,
//! tab close buttons and the layout stored in the preferences.

mod common;

use common::*;
use eframe::egui::accesskit::Role;
use eframe::egui::{self, ThemePreference};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use stripsmith_gui::StripsmithApp;
use stripsmith_gui::panels::{PanelKind, PanelLayout};
use stripsmith_gui::prefs::Prefs;
use stripsmith_gui::toolbar::PANELS_LABEL;

const CLOSABLE: [PanelKind; 7] = [
    PanelKind::Layers,
    PanelKind::Properties,
    PanelKind::Media,
    PanelKind::Label,
    PanelKind::Fields,
    PanelKind::Fonts,
    PanelKind::Data,
];

/// Returns the rectangle of `kind`'s tab, `None` while the panel is
/// closed.
fn tab(h: &Harness<'_, StripsmithApp>, kind: PanelKind) -> Option<egui::Rect> {
    h.query_by_role_and_label(Role::Tab, &panel_label(kind))
        .map(|n| n.rect())
}

/// Returns a widget only the panel of `kind` draws, with nothing
/// selected.
fn content(h: &Harness<'_, StripsmithApp>, kind: PanelKind) -> Option<egui::Rect> {
    let node = match kind {
        PanelKind::Layers => h.query_by_role_and_label(Role::TreeItem, "Label"),
        PanelKind::Properties => h.query_by_label("Select an element to edit its properties"),
        PanelKind::Media => h.query_by_label("Scale layout"),
        PanelKind::Label => h.query_by_label("Half cut between labels"),
        PanelKind::Fields => h.query_by_label_contains("Add field"),
        PanelKind::Fonts => h.query_by_label_contains("Embed fonts in template"),
        PanelKind::Data => h.query_by_label("Add row"),
        PanelKind::Canvas => unreachable!("the canvas is always shown"),
    };
    node.map(|n| n.rect())
}

/// Asserts that the content of `kind` shows, or does not.
fn assert_content(h: &Harness<'_, StripsmithApp>, kind: PanelKind, shown: bool) {
    assert_eq!(content(h, kind).is_some(), shown, "{kind:?}");
}

#[test]
fn default_layout_shows_every_panel() {
    let mut h = harness(ThemePreference::Light);
    // Media leads its tab group; Label and Fonts show on a click.
    for kind in CLOSABLE {
        assert!(tab(&h, kind).is_some(), "{kind:?}");
        let stacked = matches!(kind, PanelKind::Label | PanelKind::Fonts);
        assert_content(&h, kind, !stacked);
    }
    // The canvas tab names the template.
    let canvas_tab = format!("{}  sample.strip", PanelKind::Canvas.icon());
    h.get_by_role_and_label(Role::Tab, &canvas_tab);
    let editor = &h.state().editor;
    let canvas = editor.canvas.rect.unwrap();
    assert!(canvas.contains_rect(editor.canvas.mapping.unwrap().image_rect()));
    let tab_of = |kind| tab(&h, kind).unwrap();
    let content_of = |kind| content(&h, kind).unwrap();
    // Left column: Layers above Fields.
    for kind in [PanelKind::Layers, PanelKind::Fields] {
        assert!(tab_of(kind).right() <= canvas.left(), "{kind:?}");
        assert!(content_of(kind).right() <= canvas.left(), "{kind:?}");
    }
    assert!(tab_of(PanelKind::Fields).top() > content_of(PanelKind::Layers).bottom());
    assert!(content_of(PanelKind::Fields).top() > tab_of(PanelKind::Fields).bottom());
    // Right column: Properties above Media, Label and Fonts.
    for kind in [PanelKind::Properties, PanelKind::Media] {
        assert!(tab_of(kind).left() >= canvas.right(), "{kind:?}");
        assert!(content_of(kind).left() >= canvas.right(), "{kind:?}");
    }
    let group = tab_of(PanelKind::Media);
    assert!(group.top() > content_of(PanelKind::Properties).bottom());
    for kind in [PanelKind::Label, PanelKind::Fonts] {
        assert_eq!(tab_of(kind).top(), group.top(), "{kind:?}");
        assert!(tab_of(kind).left() > group.left(), "{kind:?}");
    }
    // Data below the canvas.
    assert!(tab_of(PanelKind::Data).top() >= canvas.bottom());
    assert!(content_of(PanelKind::Data).top() >= canvas.bottom());
    // The canvas keeps most of the width.
    assert!(canvas.width() > 600.0, "{canvas:?}");
    // A click on a stacked tab shows its content in the group's place.
    for kind in [PanelKind::Label, PanelKind::Fonts] {
        show_panel(&mut h, kind);
        let shown = content(&h, kind).expect("content after a click");
        assert!(shown.left() >= canvas.right(), "{kind:?}");
        assert!(shown.top() > group.bottom(), "{kind:?}");
        assert_content(&h, PanelKind::Media, false);
    }
}

#[test]
fn panels_menu_closes_and_reopens_panels() {
    let mut h = harness(ThemePreference::Light);
    // Opening a panel makes it the active tab of its group, as a click on
    // its tab does.
    let mut expected = PanelLayout::default();
    for kind in CLOSABLE {
        show_panel(&mut h, kind);
        expected.focus(kind);
        assert_content(&h, kind, true);
        toggle_panel(&mut h, kind);
        assert!(tab(&h, kind).is_none(), "{kind:?}");
        assert_content(&h, kind, false);
        assert!(!h.state().panels.is_open(kind));
        toggle_panel(&mut h, kind);
        assert!(tab(&h, kind).is_some(), "{kind:?}");
        assert_content(&h, kind, true);
        // Each panel came back at its default place.
        assert_eq!(h.state().panels, expected, "{kind:?}");
    }
}

#[test]
fn panels_menu_lists_closable_panels_and_resets() {
    let mut h = harness(ThemePreference::Light);
    toggle_panel(&mut h, PanelKind::Data);
    toggle_panel(&mut h, PanelKind::Layers);
    h.get_by_label(PANELS_LABEL).click();
    h.run();
    for kind in CLOSABLE {
        h.get_by_role_and_label(Role::CheckBox, &panel_label(kind));
    }
    assert!(
        h.query_by_role_and_label(Role::CheckBox, &panel_label(PanelKind::Canvas))
            .is_none()
    );
    h.get_by_label_contains("Reset layout").click();
    h.run();
    assert_eq!(h.state().panels, PanelLayout::default());
    for kind in CLOSABLE {
        assert!(tab(&h, kind).is_some(), "{kind:?}");
    }
    for kind in [PanelKind::Layers, PanelKind::Data] {
        assert_content(&h, kind, true);
    }
}

#[test]
fn tab_close_button_closes_panel_but_not_canvas() {
    let mut h = harness(ThemePreference::Light);
    // One close button per closable tab; the canvas tab has none.
    assert_eq!(h.query_all_by_label("Close tab").count(), CLOSABLE.len());
    let data = tab(&h, PanelKind::Data).unwrap();
    h.get_all_by_label("Close tab")
        .find(|n| data.contains(n.rect().center()))
        .expect("close button on the Data tab")
        .click();
    h.run();
    assert!(!h.state().panels.is_open(PanelKind::Data));
    assert_content(&h, PanelKind::Data, false);
    assert_eq!(
        h.query_all_by_label("Close tab").count(),
        CLOSABLE.len() - 1
    );
}

#[test]
fn stored_layout_restores_on_start() {
    let mut panels = PanelLayout::default();
    panels.close(PanelKind::Data).unwrap();
    let prefs = Prefs {
        panels: panels.clone(),
        ..Prefs::default()
    };
    let h = harness_prefs(
        Some(crates_dir().join("stripsmith-bundle/tests/fixtures/sample.strip")),
        ThemePreference::Light,
        prefs,
    );
    assert!(tab(&h, PanelKind::Data).is_none());
    assert_content(&h, PanelKind::Data, false);
    assert_content(&h, PanelKind::Layers, true);
    assert_eq!(h.state().prefs().panels, panels);
}

#[test]
fn fitted_canvas_follows_its_size() {
    let mut h = harness(ThemePreference::Light);
    let view = |h: &Harness<'_, StripsmithApp>| {
        let editor = &h.state().editor;
        let canvas = editor.canvas.rect.unwrap();
        let label = editor.canvas.mapping.unwrap().image_rect();
        assert!(canvas.contains_rect(label), "{label:?} in {canvas:?}");
        (canvas, editor.view.zoom)
    };
    assert!(h.state().editor.view.fitted);
    let (narrow, zoom) = view(&h);
    // Without the left column the canvas widens and the label grows.
    toggle_panel(&mut h, PanelKind::Layers);
    toggle_panel(&mut h, PanelKind::Fields);
    let (wide, wide_zoom) = view(&h);
    assert!(wide.width() > narrow.width() + 100.0, "{wide:?}");
    assert!(wide_zoom > zoom, "{wide_zoom} vs {zoom}");
    // Back in the narrow canvas it shrinks to fit again.
    toggle_panel(&mut h, PanelKind::Layers);
    toggle_panel(&mut h, PanelKind::Fields);
    let (back, back_zoom) = view(&h);
    assert_eq!(back, narrow);
    assert_eq!(back_zoom, zoom);

    // A zoom the user chose stays when the canvas size changes.
    h.state_mut().editor.view.step(true);
    h.run();
    let chosen = h.state().editor.view.zoom;
    toggle_panel(&mut h, PanelKind::Layers);
    assert!(!h.state().editor.view.fitted);
    assert_eq!(h.state().editor.view.zoom, chosen);
}

#[test]
fn edit_in_progress_applies_when_its_panel_closes() {
    let mut h = harness(ThemePreference::Light);
    show_panel(&mut h, PanelKind::Label);
    let name = h.state().editor.template().name.clone();
    // The Fields panel has "Name" inputs too; the template's shows its name.
    let input = h
        .get_all_by_role_and_label(Role::TextInput, "Name")
        .find(|n| n.value().as_deref() == Some(name.as_str()))
        .expect("template name input")
        .accesskit_node()
        .id();
    h.get_by(|n| n.id() == input).focus();
    h.run();
    h.get_by(|n| n.id() == input).type_text(" 2");
    h.run();
    assert_eq!(
        h.state().editor.template().name,
        name,
        "buffered while typing"
    );
    assert!(h.state().editor.inspector.has_pending());
    h.state_mut().panels.close(PanelKind::Label).unwrap();
    h.run();
    assert!(!h.state().editor.inspector.has_pending());
    assert_eq!(h.state().editor.template().name, format!("{name} 2"));
    assert_eq!(undo_len(&h), 1);
}

/// Drags the tab of `kind` to `to` and drops it there.
fn drop_tab(h: &mut Harness<'_, StripsmithApp>, kind: PanelKind, to: egui::Pos2) {
    // Left of the centre, clear of the close button.
    let from = tab(h, kind).unwrap().center() - egui::vec2(8.0, 0.0);
    drag(h, from, to - from);
}

#[test]
fn panel_dropped_on_the_canvas_returns() {
    let mut h = harness(ThemePreference::Light);
    let canvas = h.state().editor.canvas.rect.unwrap();
    drop_tab(&mut h, PanelKind::Data, canvas.center());
    assert_eq!(h.state().panels, PanelLayout::default());
    // The canvas tab stays in place too.
    let canvas_tab = canvas.left_top() + egui::vec2(50.0, -14.0);
    drag(&mut h, canvas_tab, egui::vec2(-150.0, 500.0));
    assert_eq!(h.state().panels, PanelLayout::default());
}

#[test]
fn panel_dropped_beside_the_canvas_splits_it() {
    let mut h = harness(ThemePreference::Light);
    let canvas = h.state().editor.canvas.rect.unwrap();
    drop_tab(
        &mut h,
        PanelKind::Data,
        egui::pos2(canvas.right() - 60.0, canvas.center().y),
    );
    let narrow = h.state().editor.canvas.rect.unwrap();
    assert!(narrow.width() < canvas.width() - 100.0, "{narrow:?}");
    assert!(tab(&h, PanelKind::Data).unwrap().left() >= narrow.right());
    assert_content(&h, PanelKind::Data, true);
}

#[test]
fn panel_dropped_beside_a_group_keeps_the_group() {
    let mut h = harness(ThemePreference::Light);
    let media = content(&h, PanelKind::Media).unwrap();
    // The lower half of the group, where the drop targets of the group and
    // of its active panel compete.
    drop_tab(
        &mut h,
        PanelKind::Data,
        egui::pos2(1250.0, media.center().y),
    );
    let top = tab(&h, PanelKind::Media).unwrap().top();
    for kind in [PanelKind::Label, PanelKind::Fonts, PanelKind::Data] {
        assert_eq!(tab(&h, kind).unwrap().top(), top, "{kind:?}");
    }
    assert_content(&h, PanelKind::Media, true);
    assert_content(&h, PanelKind::Data, true);
}
