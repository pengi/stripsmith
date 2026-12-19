//! Issue feedback: the issue list of the status bar, issues inline in the
//! inspector and the canvas tooltip. Issues come from the preview cache
//! of the current revision ([`crate::canvas::PreviewCache`]).

use eframe::egui::{self, Color32, FontId, RichText, TextFormat, Ui, text::LayoutJob};
use egui_phosphor::regular as icon;
use stripsmith_app::Issue;
use stripsmith_model::{Severity, Template};

use crate::state::Editor;
use crate::theme::{self, Palette};

/// Width of the status bar's issue list, points.
const LIST_WIDTH: f32 = 460.0;

/// Returns the icon of a severity.
pub fn glyph(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => icon::X_CIRCLE,
        Severity::Warning => icon::WARNING,
    }
}

/// Returns the text colour of a severity: red for errors, amber for
/// warnings.
pub fn color(p: &Palette, severity: Severity) -> Color32 {
    match severity {
        Severity::Error => p.error_text,
        Severity::Warning => p.warn,
    }
}

/// Shows issues one per line with their severity icon, wrapped at
/// `width`.
pub fn list(ui: &mut Ui, issues: &[&Issue], width: f32) {
    let p = theme::current(ui);
    ui.set_max_width(width);
    for i in issues {
        ui.add(
            egui::Label::new(
                RichText::new(format!("{}  {}", glyph(i.severity), i.message))
                    .color(color(&p, i.severity)),
            )
            .wrap(),
        );
    }
}

/// Shows the selected element's issues in the inspector, small and
/// coloured by severity.
pub fn inline(ui: &mut Ui, issues: &[&Issue]) {
    if issues.is_empty() {
        return;
    }
    let p = theme::current(ui);
    ui.add_space(2.0);
    for i in issues {
        ui.add(
            egui::Label::new(
                RichText::new(format!("{}  {}", glyph(i.severity), i.message))
                    .small()
                    .color(color(&p, i.severity)),
            )
            .wrap(),
        );
    }
    ui.add_space(2.0);
}

/// Returns the name shown for the element an issue concerns: its name, or
/// its id.
fn element_text(template: &Template, id: &str) -> String {
    template
        .element(id)
        .and_then(|e| e.name().map(str::to_owned))
        .unwrap_or_else(|| id.to_owned())
}

/// Returns one row of the issue list: icon, message and element.
fn row_job(ui: &Ui, p: &Palette, issue: &Issue, element: Option<&str>) -> LayoutJob {
    let font = FontId::proportional(13.0);
    let text = ui.visuals().text_color();
    let mut job = LayoutJob::default();
    job.append(
        &format!("{}  ", glyph(issue.severity)),
        0.0,
        TextFormat::simple(font.clone(), color(p, issue.severity)),
    );
    job.append(&issue.message, 0.0, TextFormat::simple(font.clone(), text));
    if let Some(e) = element {
        job.append(
            &format!("  {}  {e}", icon::ARROW_RIGHT),
            0.0,
            TextFormat::simple(FontId::proportional(12.0), p.text_weak),
        );
    }
    job.wrap.max_width = LIST_WIDTH - 16.0;
    job
}

/// Shows the issue count of the status bar; a click opens the issue list,
/// and a click on an issue selects its element.
pub fn status_button(ui: &mut Ui, editor: &mut Editor) {
    let p = theme::current(ui);
    let issues = editor.preview.issues();
    let n = issues.len();
    let worst = issues.iter().map(|i| i.severity).max_by_key(|s| match s {
        Severity::Warning => 0,
        Severity::Error => 1,
    });
    let (glyph, color) = match worst {
        None => (icon::CHECK_CIRCLE, p.text_weak),
        Some(s) => (glyph(s), color(&p, s)),
    };
    let text = format!("{n} issue{}", if n == 1 { "" } else { "s" });
    let r = ui
        .add(
            egui::Button::new(
                RichText::new(format!("{glyph}  {text}"))
                    .color(color)
                    .size(12.0),
            )
            .frame(false),
        )
        .on_hover_text("Show issues");
    let mut picked = None;
    egui::Popup::menu(&r).width(LIST_WIDTH).show(|ui| {
        ui.set_min_width(LIST_WIDTH);
        if issues.is_empty() {
            ui.label(RichText::new("No issues").color(p.text_weak));
            return;
        }
        let template = editor.template();
        for issue in issues {
            let element = issue
                .element_id
                .as_deref()
                .filter(|id| template.element(id).is_some());
            let name = element.map(|id| element_text(template, id));
            let job = row_job(ui, &p, issue, name.as_deref());
            let mut r = ui.add(
                egui::Button::selectable(false, job)
                    .wrap_mode(egui::TextWrapMode::Wrap)
                    .min_size(egui::vec2(LIST_WIDTH - 8.0, 0.0)),
            );
            if element.is_some() {
                r = r.on_hover_text("Select element");
            }
            if r.clicked()
                && let Some(id) = element
            {
                picked = Some(id.to_owned());
            }
        }
    });
    if let Some(id) = picked {
        editor.selection = vec![id];
    }
}
