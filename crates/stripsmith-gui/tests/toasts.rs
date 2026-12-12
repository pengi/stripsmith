//! Toasts: errors of failed operations, dismissal, expiry, the layer above
//! modal dialogs, and the look of the stack.

mod common;

use std::path::Path;

use common::*;
use eframe::egui::{Id, LayerId, Order, ThemePreference, ViewportId};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use stripsmith_gui::StripsmithApp;
use stripsmith_gui::files;
use stripsmith_gui::toasts::{DISMISS, Level, Link, SHORT_LIFETIME};

const IO_ERROR: &str = "[io error]: Cannot read `/home/user/labels/archive/2026/shelf-labels/drawer-12.strip`: No such file or directory";

fn toasts(h: &Harness<'_, StripsmithApp>) -> Vec<(Level, String)> {
    h.state()
        .editor
        .toasts
        .iter()
        .map(|t| (t.level, t.text.clone()))
        .collect()
}

#[test]
fn failed_open_shows_error_toast_until_dismissed() {
    let mut h = harness_with(None, ThemePreference::Light);
    let opened = files::open_path(
        &mut h.state_mut().editor,
        Path::new("/nonexistent/stripsmith/missing.strip"),
    );
    assert!(!opened);
    h.run();
    let errors = h.state().editor.toasts.errors();
    assert_eq!(errors.len(), 1, "{errors:?}");
    let text = errors[0].to_owned();
    h.get_by_label(&text);
    // Errors do not expire.
    h.run_steps(40);
    h.get_by_label(&text);

    h.get_by_label(DISMISS).click();
    h.run();
    assert!(h.state().editor.toasts.is_empty());
    assert!(h.query_by_label(&text).is_none());
}

#[test]
fn transient_toast_expires_without_input() {
    let mut h = harness_with(None, ThemePreference::Light);
    h.remove_cursor();
    h.state_mut().editor.toasts.push(Level::Ok, "Copied");
    h.run();
    h.get_by_label("Copied");
    // A repaint is due at the expiry, without further input.
    let delay = h.output().viewport_output[&ViewportId::ROOT].repaint_delay;
    assert!(
        delay.as_secs_f64() <= SHORT_LIFETIME,
        "repaint after {delay:?}"
    );
    // The harness advances its clock by a quarter second per step.
    h.run_steps((SHORT_LIFETIME * 4.0) as usize + 2);
    assert!(h.state().editor.toasts.is_empty());
    assert!(h.query_by_label("Copied").is_none());
}

#[test]
fn duplicate_report_shows_one_toast() {
    let mut h = harness_with(None, ThemePreference::Light);
    h.state_mut().editor.report(IO_ERROR);
    h.state_mut().editor.report(IO_ERROR);
    h.run();
    assert_eq!(toasts(&h), [(Level::Error, IO_ERROR.to_owned())]);
    assert_eq!(h.get_all_by_label(DISMISS).count(), 1);
}

#[test]
fn toast_above_modal_takes_clicks() {
    let mut h = harness_with(None, ThemePreference::Light);
    // A modal opened after the toast comes to the top of its order, so
    // only a higher order keeps the toast above it.
    h.state_mut().editor.report(IO_ERROR);
    h.run();
    h.state_mut().settings.open = true;
    h.run();

    let toast_layer = LayerId::new(Order::Tooltip, Id::unique("toasts"));
    let (modal, above) = h.ctx.memory(|m| {
        (
            m.top_modal_layer(),
            m.is_above_modal_layer(toast_layer) && m.allows_interaction(toast_layer),
        )
    });
    assert!(modal.is_some(), "settings modal open");
    assert!(above, "toasts above the modal layer");

    h.get_by_label(DISMISS).click();
    h.run();
    assert!(
        h.state().editor.toasts.is_empty(),
        "click reached the toast"
    );
    assert!(h.state().settings.open, "modal stays open");
}

fn snapshot_stack(theme: ThemePreference, name: &str) {
    let mut h = harness(theme);
    let toasts = &mut h.state_mut().editor.toasts;
    toasts.push(Level::Ok, "Saved /home/user/labels/name-tag.strip");
    toasts.push(
        Level::Warning,
        "Tape 12 mm black on white differs from the 9 mm tape in the printer",
    );
    toasts.push_with_link(
        Level::Error,
        "[printer error]: Unsupported printer model PT-E920BT",
        Some(Link::issue(
            "https://github.com/example/stripsmith/issues/new",
        )),
    );
    h.remove_cursor();
    h.run();
    common::snapshot(&mut h, name);
}

#[test]
fn snapshot_toasts_light() {
    snapshot_stack(ThemePreference::Light, "toasts_light");
}

#[test]
fn snapshot_toasts_dark() {
    snapshot_stack(ThemePreference::Dark, "toasts_dark");
}

#[test]
fn toast_stack_sits_in_canvas_corner() {
    let mut h = harness(ThemePreference::Light);
    h.state_mut().editor.report(IO_ERROR);
    h.run();
    let canvas = h.state().editor.canvas.rect.expect("canvas laid out");
    let dismiss = h.get_by_label(DISMISS).rect();
    assert!(canvas.contains_rect(dismiss), "{dismiss:?} in {canvas:?}");
    assert!(canvas.right() - dismiss.right() < 40.0, "{dismiss:?}");
    assert!(canvas.bottom() - dismiss.bottom() < 120.0, "{dismiss:?}");
}
