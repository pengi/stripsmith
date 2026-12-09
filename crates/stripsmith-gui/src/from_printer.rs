//! "Tape from printer" in the Target tape section: the printer state the
//! inspector shows, the button beside the product row, the result line
//! under it, the evaluation of the status that answers a click, and the
//! warnings of the template against the loaded tape.
//!
//! The inspector sees no printers; the app writes a [`PrinterView`] into
//! the inspector state each frame and acts on the request the button
//! records (see `StripsmithApp`).

use std::time::Instant;

use eframe::egui::{self, Color32, CornerRadius, RichText, Sense, Ui, WidgetInfo, vec2};
use egui_phosphor::regular as icon;
use stripsmith_app::{AppError, PrinterTape, TapeCheckRow, TapeChecks, printer_tape};
use stripsmith_model::{DeviceProfile, TapeSpec, Template};

use crate::printer_panel::{self, PrinterPanel};
use crate::products::Outlines;
use crate::status_worker::StatusUpdate;
use crate::tape_legend::{self, Check};
use crate::theme::{self, HeadingIcon, Palette};

/// Icon of the button: a tray with an arrow into it, read as "take from
/// the printer".
pub const ICON: &str = icon::TRAY_ARROW_DOWN;
/// Accessible label of the button.
pub const LABEL: &str = "Tape from printer";
/// Accessible label of the warning beside the Target tape heading.
pub const TAPE_WARNING: &str = "Tape warning";
/// Accessible label of the warning beside the Resolution heading.
pub const RESOLUTION_WARNING: &str = "Resolution warning";

/// State of the selected printer, as far as the "Tape from printer" button
/// and the warnings need it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PrinterView {
    /// Selected printer name.
    pub printer: Option<String>,
    /// Resolution of the printer's profile: the model of the last status,
    /// else the configured device.
    pub dpi: Option<u32>,
    /// Why the button cannot be used now; `None` when it can.
    pub disabled: Option<String>,
    /// A click waits for the printer's answer.
    pub waiting: bool,
    /// Checks of the template against the last status; `None` without a
    /// status that allows them (none yet, offline, stopped).
    pub checks: Option<TapeChecks>,
    /// Loaded tape as the last status reports it, e.g. `12 mm laminated,
    /// black on yellow`.
    pub loaded: Option<String>,
}

/// Warnings of the template against the selected printer: icons beside
/// the Target tape and Resolution headings, and outlines of the controls
/// whose value differs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Warnings {
    pub tape: Option<HeadingIcon>,
    pub resolution: Option<HeadingIcon>,
    pub outlines: Outlines,
    pub resolution_outline: Option<Color32>,
}

impl PrinterView {
    /// Returns the view of `panel`'s selected printer; `print_busy`: a print
    /// job is running.
    pub fn of(panel: &PrinterPanel, print_busy: bool) -> Self {
        let summary = panel
            .summary
            .as_ref()
            .filter(|_| panel.enabled && panel.selected.is_some());
        let disabled = if !panel.enabled {
            Some("Printer integration off".to_owned())
        } else if panel.selected.is_none() {
            Some("No printer selected".to_owned())
        } else if let Some(m) = panel.unsupported_model() {
            Some(m.to_string())
        } else if print_busy {
            Some("Print job running".to_owned())
        } else {
            panel
                .task
                .as_ref()
                .map(|t| format!("{} in progress", t.label))
        };
        Self {
            printer: panel.selected.clone(),
            dpi: panel.profile().map(|p| p.dpi()),
            disabled,
            waiting: panel.tape_request.is_some(),
            checks: summary.and_then(|s| s.checks.clone()),
            loaded: summary
                .and_then(|s| s.tape.as_deref())
                .map(printer_panel::short_tape),
        }
    }

    /// Returns the warnings in palette `p`: the worst of the width, type
    /// and colour rows beside Target tape, another resolution beside
    /// Resolution. Rows that are ok, not checked or unknown never warn.
    pub fn warnings(&self, p: &Palette) -> Warnings {
        let Some(c) = &self.checks else {
            return Warnings::default();
        };
        let first = format!(
            "{} has {}",
            self.printer.as_deref().unwrap_or("The printer"),
            self.loaded.as_deref().unwrap_or("unknown tape")
        );
        let icon = |label: &str, rows: &[(Check, &TapeCheckRow)]| {
            let (glyph, color) = tape_legend::worst_alert(p, rows)?;
            let lines: Vec<String> = std::iter::once(first.clone())
                .chain(rows.iter().map(|(k, r)| tape_legend::row_line(*k, r)))
                .collect();
            Some(HeadingIcon {
                glyph,
                color,
                label: label.to_owned(),
                hover: lines.join("\n"),
            })
        };
        let outline =
            |k: Check, r: &TapeCheckRow| tape_legend::alert(p, k, r.state).map(|(_, color)| color);
        Warnings {
            tape: icon(
                TAPE_WARNING,
                &[
                    (Check::Width, &c.width),
                    (Check::Type, &c.media),
                    (Check::Colour, &c.colour),
                ],
            ),
            resolution: icon(RESOLUTION_WARNING, &[(Check::Resolution, &c.resolution)]),
            outlines: Outlines {
                kind: outline(Check::Type, &c.media),
                width: outline(Check::Width, &c.width),
                colour: outline(Check::Colour, &c.colour),
            },
            resolution_outline: outline(Check::Resolution, &c.resolution),
        }
    }

    /// Returns the hover text of the usable button.
    fn hover(&self) -> String {
        let name = self.printer.as_deref().unwrap_or("the printer");
        if self.waiting {
            return format!("Waiting for {name}\nClick to cancel");
        }
        let dpi = match self.dpi {
            Some(d) => format!("{d} dpi"),
            None => "resolution".to_owned(),
        };
        format!("Use the tape loaded in {name}\nAsks the printer, sets tape and {dpi}")
    }
}

/// Colour of a result line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineLevel {
    Ok,
    Warn,
    Error,
}

/// Result line under the product row. It belongs to the template's tape
/// and resolution at the time it was set; a change of either clears it.
#[derive(Debug, Clone, PartialEq)]
pub struct TapeLine {
    pub level: LineLevel,
    pub text: String,
    /// Full message behind a shortened `text`.
    pub hover: Option<String>,
    tape: TapeSpec,
    dpi: u32,
}

impl TapeLine {
    /// Returns a line for template `t` as it is now.
    pub fn new(level: LineLevel, text: String, hover: Option<String>, t: &Template) -> Self {
        Self {
            level,
            text,
            hover,
            tape: t.tape.clone(),
            dpi: t.dpi,
        }
    }

    /// Returns whether the line still describes `t`.
    pub fn is_current(&self, t: &Template) -> bool {
        self.tape == t.tape && self.dpi == t.dpi
    }
}

/// Shows the button in a square of `size` points; returns whether it was
/// clicked while usable.
pub(crate) fn button(ui: &mut Ui, view: &PrinterView, size: f32) -> bool {
    let p = theme::current(ui);
    let enabled = view.disabled.is_none();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), sense);
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, enabled, LABEL));
    // Screen readers get the hover text: the reason when disabled.
    let description = view.disabled.clone().unwrap_or_else(|| view.hover());
    ui.ctx()
        .accesskit_node_builder(response.id, |n| n.set_description(description));
    if ui.is_rect_visible(rect) {
        let r = CornerRadius::same(theme::RADIUS);
        let (fill, stroke) = if !enabled {
            (p.panel, egui::Stroke::new(1.0, p.border))
        } else if view.waiting {
            (p.surface, egui::Stroke::new(1.0, p.accent))
        } else if response.hovered() {
            (p.hover, ui.style().interact(&response).bg_stroke)
        } else {
            (p.surface, ui.style().interact(&response).bg_stroke)
        };
        ui.painter().rect_filled(rect, r, fill);
        ui.painter()
            .rect_stroke(rect, r, stroke, egui::StrokeKind::Inside);
        if view.waiting && enabled {
            egui::Spinner::new().size(20.0).color(p.accent).paint_at(
                ui,
                egui::Rect::from_center_size(rect.center(), vec2(20.0, 20.0)),
            );
        } else {
            let color = if enabled {
                p.accent
            } else {
                p.text_weak.gamma_multiply(0.6)
            };
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                ICON,
                egui::FontId::proportional(22.0),
                color,
            );
        }
    }
    let clicked = response.clicked();
    // A disabled button senses hover only, so its reason shows as a
    // plain hover text.
    response.on_hover_text(view.disabled.clone().unwrap_or_else(|| view.hover()));
    clicked && enabled
}

/// Shows a result line in small text.
pub(crate) fn line(ui: &mut Ui, line: &TapeLine) {
    let p = theme::current(ui);
    let (glyph, color) = match line.level {
        LineLevel::Ok => (icon::CHECK, p.ok),
        LineLevel::Warn => (icon::WARNING, p.warn),
        LineLevel::Error => (icon::WARNING_CIRCLE, p.error_text),
    };
    let label = ui.add(
        egui::Label::new(
            RichText::new(format!("{glyph} {}", line.text))
                .small()
                .color(color),
        )
        .wrap(),
    );
    if let Some(h) = &line.hover {
        label.on_hover_text(h);
    }
}

/// What a status answer means for a "Tape from printer" request.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    /// Known tape: adapt the template to it and the printer's resolution.
    Apply {
        tape: TapeSpec,
        profile: Box<DeviceProfile>,
    },
    /// The printer reports a width (or nothing) but no colours: the user
    /// confirms the tape first.
    Confirm(Option<f64>),
    /// Nothing changes; `text` is the line, `hover` the full message.
    Failed { text: String, hover: Option<String> },
}

/// Returns whether `update` answers a request for `printer` made at
/// `since`: a status of that printer polled after the click. Older ones
/// were on their way before the request.
pub fn answers(update: &StatusUpdate, printer: &str, since: Instant) -> bool {
    update.printer == printer && update.at > since
}

/// Evaluates the status that answers a request.
pub fn answer(update: &StatusUpdate) -> Answer {
    let report = match &update.result {
        Ok(r) => r,
        Err(e) => {
            return Answer::Failed {
                text: e.clone(),
                hover: None,
            };
        }
    };
    match printer_tape(report) {
        Ok((profile, PrinterTape::Known { spec, .. })) => Answer::Apply {
            tape: spec,
            profile: Box::new(profile),
        },
        Ok((_, PrinterTape::WidthOnly(w))) => Answer::Confirm(Some(w)),
        Ok((_, PrinterTape::Unknown)) => Answer::Confirm(None),
        Err(e) => {
            let full = e.to_string();
            match &e {
                // The probe failure repeats the headline at length.
                AppError::PrinterUnavailable {
                    headline,
                    detail: Some(_),
                } if headline.starts_with("Cannot reach") => Answer::Failed {
                    text: format!("[printer error]: {headline}"),
                    hover: Some(full),
                },
                _ => Answer::Failed {
                    text: full,
                    hover: None,
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use stripsmith_app::{PrinterStateFile, StatusReport, Target};
    use stripsmith_model::Color;
    use stripsmith_printer::{PrinterState, ProbeResult, ProbeSource};

    fn update(probe: Option<ProbeResult>, at: Instant) -> StatusUpdate {
        StatusUpdate {
            printer: "p".into(),
            result: Ok(StatusReport {
                target: Target {
                    name: "p".into(),
                    uri: "file:///tmp/x.bin".parse().unwrap(),
                    device: stripsmith_model::PT_P750W_ID.into(),
                },
                probe: Ok(probe),
                state: PrinterStateFile::default(),
                products: Vec::new(),
                model: None,
                warnings: Vec::new(),
            }),
            at,
        }
    }

    #[test]
    fn only_newer_status_of_the_printer_answers() {
        let click = Instant::now();
        let before = update(None, click - Duration::from_millis(5));
        let after = update(None, click + Duration::from_millis(5));
        assert!(!answers(&before, "p", click));
        assert!(answers(&after, "p", click));
        assert!(!answers(&after, "q", click));
    }

    #[test]
    fn hover_texts() {
        let mut view = PrinterView {
            printer: Some("p750w".into()),
            dpi: Some(180),
            disabled: None,
            waiting: false,
            ..PrinterView::default()
        };
        assert_eq!(
            view.hover(),
            "Use the tape loaded in p750w\nAsks the printer, sets tape and 180 dpi"
        );
        view.waiting = true;
        assert_eq!(view.hover(), "Waiting for p750w\nClick to cancel");
    }

    #[test]
    fn warnings_by_check_state() {
        use stripsmith_app::CheckState;
        let p = theme::palette(egui::Theme::Light);
        let row = |state, detail: &str| TapeCheckRow {
            state,
            detail: detail.to_owned(),
        };
        let mut view = PrinterView {
            printer: Some("p750w".into()),
            loaded: Some("12 mm laminated, black on yellow".into()),
            checks: Some(TapeChecks {
                width: row(CheckState::Ok, "Same width"),
                media: row(CheckState::NotChecked, "Not enforced"),
                colour: row(CheckState::Wrong, "Expected white tape, loaded yellow"),
                resolution: row(CheckState::Ok, "Same resolution"),
            }),
            ..PrinterView::default()
        };
        let w = view.warnings(&p);
        let tape = w.tape.unwrap();
        assert_eq!((tape.glyph, tape.color), (icon::WARNING, p.warn));
        assert_eq!(
            tape.hover,
            "p750w has 12 mm laminated, black on yellow\n\
             Width ok: Same width\n\
             Type not checked: Not enforced\n\
             Wrong colour: Expected white tape, loaded yellow"
        );
        assert_eq!(w.resolution, None);
        assert_eq!(
            w.outlines,
            Outlines {
                colour: Some(p.warn),
                ..Outlines::default()
            }
        );

        let c = view.checks.as_mut().unwrap();
        c.width = row(CheckState::Wrong, "Expected 12 mm");
        c.resolution = row(CheckState::Wrong, "Other dpi");
        let w = view.warnings(&p);
        assert_eq!(w.tape.unwrap().glyph, icon::X_CIRCLE);
        assert_eq!(w.outlines.width, Some(p.error_text));
        assert_eq!(w.resolution.unwrap().label, RESOLUTION_WARNING);
        assert_eq!(w.resolution_outline, Some(p.warn));

        view.checks = None;
        assert_eq!(view.warnings(&p), Warnings::default());
    }

    #[test]
    fn answers_by_reported_tape() {
        let now = Instant::now();
        let mut probe = ProbeResult::new(PrinterState::Idle, ProbeSource::Snmp);
        let tape = TapeSpec::laminated(9.0, Color::Yellow, Color::Black);
        probe.loaded_tape = Some(tape.clone());
        probe.loaded_width_mm = Some(9.0);
        let Answer::Apply { tape: got, profile } = answer(&update(Some(probe.clone()), now)) else {
            panic!("apply expected");
        };
        assert_eq!((got, profile.dpi()), (tape, 180));

        probe.loaded_tape = None;
        assert_eq!(
            answer(&update(Some(probe.clone()), now)),
            Answer::Confirm(Some(9.0))
        );
        assert_eq!(answer(&update(None, now)), Answer::Confirm(None));

        probe.state = PrinterState::Stopped;
        probe.reasons = vec!["cover-open".into()];
        assert_eq!(
            answer(&update(Some(probe), now)),
            Answer::Failed {
                text: "[printer error]: Stopped printer `p`: cover open".into(),
                hover: None
            }
        );
    }
}
