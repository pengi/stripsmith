//! Tape check legend: one row each for print width, tape type, colour and
//! printer resolution, with an icon, a short text and the details in the
//! hover text. Shared by the print dialog, the printer popup and the
//! inspector's warnings.

use eframe::egui::{self, Color32, RichText, Ui};
use egui_phosphor::regular as icon;
use stripsmith_app::{CheckState, TapeCheckRow, TapeChecks};

use crate::theme::{self, Palette};

/// Which check a legend row shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    Width,
    Type,
    Colour,
    Resolution,
}

impl Check {
    fn name(self) -> &'static str {
        match self {
            Check::Width => "Width",
            Check::Type => "Type",
            Check::Colour => "Colour",
            Check::Resolution => "Resolution",
        }
    }
}

/// Returns the short text of a row, e.g. `Width ok` or `Wrong colour`.
pub fn row_text(check: Check, state: CheckState) -> String {
    let name = check.name();
    match state {
        // The label prints, only at another resolution.
        CheckState::Wrong if check == Check::Resolution => "Other resolution".to_owned(),
        CheckState::Ok => format!("{name} ok"),
        CheckState::Wrong => format!("Wrong {}", name.to_lowercase()),
        CheckState::Unconfirmed => format!("{name} unconfirmed"),
        CheckState::NotChecked => format!("{name} not checked"),
        CheckState::Unknown => format!("{name} unknown"),
    }
}

/// Returns whether a row blocks printing: only another print width does.
fn blocks(check: Check, state: CheckState) -> bool {
    check == Check::Width && state == CheckState::Wrong
}

/// Returns the icon and colour of a row: red for a block, amber for an
/// overridable difference, green when satisfied, muted otherwise.
fn look(p: &Palette, check: Check, state: CheckState) -> (&'static str, Color32) {
    match state {
        CheckState::Ok => (icon::CHECK_CIRCLE, p.ok),
        _ if blocks(check, state) => (icon::X_CIRCLE, p.error_text),
        CheckState::Wrong | CheckState::Unconfirmed => (icon::WARNING, p.warn),
        CheckState::NotChecked => (icon::MINUS_CIRCLE, p.text_weak),
        CheckState::Unknown => (icon::QUESTION, p.text_weak),
    }
}

/// Returns the icon and colour of a row that differs: red for a block,
/// amber for another or unconfirmed value; `None` for a row that does
/// not warn (ok, not checked, unknown).
pub fn alert(p: &Palette, check: Check, state: CheckState) -> Option<(&'static str, Color32)> {
    matches!(state, CheckState::Wrong | CheckState::Unconfirmed).then(|| look(p, check, state))
}

/// Returns the alert of the worst of `rows`: a block before an amber row.
pub fn worst_alert(
    p: &Palette,
    rows: &[(Check, &TapeCheckRow)],
) -> Option<(&'static str, Color32)> {
    rows.iter()
        .find(|(k, r)| blocks(*k, r.state))
        .or_else(|| rows.iter().find(|(k, r)| alert(p, *k, r.state).is_some()))
        .and_then(|(k, r)| alert(p, *k, r.state))
}

/// Returns a row as one line of text: its short text and its details.
pub fn row_line(check: Check, row: &TapeCheckRow) -> String {
    format!("{}: {}", row_text(check, row.state), row.detail)
}

fn rows(c: &TapeChecks) -> [(Check, &TapeCheckRow); 4] {
    [
        (Check::Width, &c.width),
        (Check::Type, &c.media),
        (Check::Colour, &c.colour),
        (Check::Resolution, &c.resolution),
    ]
}

/// Returns whether the loaded tape itself differs: a red or amber width,
/// type or colour row. Another resolution is a property of the printer,
/// not of the tape.
pub fn tape_differs(c: &TapeChecks) -> bool {
    rows(c).iter().any(|(k, r)| {
        *k != Check::Resolution && matches!(r.state, CheckState::Wrong | CheckState::Unconfirmed)
    })
}

/// Returns whether a row is red: the loaded tape has another print width.
pub fn has_block(c: &TapeChecks) -> bool {
    rows(c).iter().any(|(k, r)| blocks(*k, r.state))
}

/// Returns whether a row is amber: a type, colour or resolution differs, or
/// type or colour is unconfirmed.
pub fn has_warning(c: &TapeChecks) -> bool {
    rows(c).iter().any(|(k, r)| {
        !blocks(*k, r.state) && matches!(r.state, CheckState::Wrong | CheckState::Unconfirmed)
    })
}

/// Shows the legend rows; each row's hover text holds its details.
pub fn show(ui: &mut Ui, c: &TapeChecks) {
    let p = theme::current(ui);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        for (check, row) in rows(c) {
            let (glyph, color) = look(&p, check, row.state);
            ui.add(egui::Label::new(
                RichText::new(format!("{glyph}  {}", row_text(check, row.state))).color(color),
            ))
            .on_hover_text(&row.detail);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(state: CheckState) -> TapeCheckRow {
        TapeCheckRow {
            state,
            detail: String::new(),
        }
    }

    #[test]
    fn texts_and_levels() {
        assert_eq!(row_text(Check::Width, CheckState::Ok), "Width ok");
        assert_eq!(row_text(Check::Width, CheckState::Wrong), "Wrong width");
        assert_eq!(row_text(Check::Colour, CheckState::Wrong), "Wrong colour");
        assert_eq!(
            row_text(Check::Type, CheckState::NotChecked),
            "Type not checked"
        );
        let mut c = TapeChecks {
            width: row(CheckState::Ok),
            media: row(CheckState::NotChecked),
            colour: row(CheckState::Wrong),
            resolution: row(CheckState::Ok),
        };
        assert!(has_warning(&c) && !has_block(&c));
        c.width = row(CheckState::Wrong);
        assert!(has_block(&c));
        c.colour = row(CheckState::Ok);
        assert!(!has_warning(&c));
        // Another resolution warns, never blocks.
        c.width = row(CheckState::Ok);
        c.resolution = row(CheckState::Wrong);
        assert!(has_warning(&c) && !has_block(&c));
        assert!(!tape_differs(&c));
        assert_eq!(
            row_text(Check::Resolution, CheckState::Wrong),
            "Other resolution"
        );
    }

    #[test]
    fn worst_alert_prefers_block() {
        let p = theme::palette(egui::Theme::Light);
        let (ok, wrong, open) = (
            row(CheckState::Ok),
            row(CheckState::Wrong),
            row(CheckState::Unconfirmed),
        );
        let off = row(CheckState::NotChecked);
        assert_eq!(
            worst_alert(&p, &[(Check::Width, &ok), (Check::Colour, &off)]),
            None
        );
        assert_eq!(
            worst_alert(&p, &[(Check::Type, &open), (Check::Width, &ok)]),
            Some((icon::WARNING, p.warn))
        );
        assert_eq!(
            worst_alert(&p, &[(Check::Colour, &wrong), (Check::Width, &wrong)]),
            Some((icon::X_CIRCLE, p.error_text))
        );
    }
}
