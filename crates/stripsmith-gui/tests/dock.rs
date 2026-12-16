//! Panel dock tests on egui_kittest: the default layout, the Panels menu,
//! tab close buttons and the layout stored in the preferences.

mod common;

use common::*;
use eframe::egui::accesskit::Role;
use eframe::egui::{self, ThemePreference};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use stripsmith_gui::StripsmithApp;
use stripsmith_gui::panels::{PanelKind, PanelLayout};
use stripsmith_gui::prefs::Prefs;
use stripsmith_gui::toolbar::PANELS_LABEL;

const CLOSABLE: [PanelKind; 3] = [PanelKind::Layers, PanelKind::Properties, PanelKind::Data];

/// Returns the rectangle of `kind`'s tab, `None` while the panel is
/// closed.
fn tab(h: &Harness<'_, StripsmithApp>, kind: PanelKind) -> Option<egui::Rect> {
    h.query_by_role_and_label(Role::Tab, &panel_label(kind))
        .map(|n| n.rect())
}

/// Asserts that the content of `kind` shows: a widget only that panel
/// draws.
fn assert_content(h: &Harness<'_, StripsmithApp>, kind: PanelKind, shown: bool) {
    let found = match kind {
        PanelKind::Layers => h.query_by_role_and_label(Role::TreeItem, "Label").is_some(),
        PanelKind::Properties => h.query_by_label("Template").is_some(),
        PanelKind::Data => h.query_by_label("Add row").is_some(),
        PanelKind::Canvas => unreachable!("the canvas is always shown"),
    };
    assert_eq!(found, shown, "{kind:?}");
}

#[test]
fn default_layout_shows_every_panel() {
    let h = harness(ThemePreference::Light);
    for kind in CLOSABLE {
        assert!(tab(&h, kind).is_some(), "{kind:?}");
        assert_content(&h, kind, true);
    }
    // The canvas tab names the template.
    let canvas_tab = format!("{}  sample.strip", PanelKind::Canvas.icon());
    h.get_by_role_and_label(Role::Tab, &canvas_tab);
    let editor = &h.state().editor;
    let canvas = editor.canvas.rect.unwrap();
    assert!(canvas.contains_rect(editor.canvas.mapping.unwrap().image_rect()));
    // Layers on the left, Properties on the right, Data below the canvas.
    assert!(tab(&h, PanelKind::Layers).unwrap().right() <= canvas.left());
    assert!(tab(&h, PanelKind::Properties).unwrap().left() >= canvas.right());
    assert!(tab(&h, PanelKind::Data).unwrap().top() >= canvas.bottom());
    // The canvas keeps most of the width.
    assert!(canvas.width() > 600.0, "{canvas:?}");
}

#[test]
fn panels_menu_closes_and_reopens_panels() {
    let mut h = harness(ThemePreference::Light);
    for kind in CLOSABLE {
        toggle_panel(&mut h, kind);
        assert!(tab(&h, kind).is_none(), "{kind:?}");
        assert_content(&h, kind, false);
        assert!(!h.state().panels.is_open(kind));
        toggle_panel(&mut h, kind);
        assert!(tab(&h, kind).is_some(), "{kind:?}");
        assert_content(&h, kind, true);
    }
    // Each panel came back at its default place.
    assert_eq!(h.state().panels, PanelLayout::default());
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
