//! "Print reference sheet" in the Media panel of a label sheet: whether the
//! selected printer can print it now, the button, and the job.
//!
//! The Media panel sees no printers: the app writes the [`Availability`]
//! into the inspector state each frame, as part of the
//! [`PrinterView`](crate::from_printer::PrinterView), and starts the job
//! ([`PrintDialog::print_reference_sheet`](crate::print_dialog::PrintDialog::print_reference_sheet))
//! when the button recorded a click.

use eframe::egui::{self, Ui};
use egui_phosphor::regular as icon;
use stripsmith_app::{DocId, Failure, PageContent, PrinterKind, plan_page_job};
use stripsmith_mcp::SharedWorkspace;
use stripsmith_model::Template;

use crate::print_dialog::{JobReport, JobResult, page_job_text};
use crate::printer_panel::PrinterPanel;
use crate::state::lock_ws;

/// Text of the button.
pub const LABEL: &str = "Print reference sheet";

/// Whether the reference sheet of the template can print now.
#[derive(Debug, Clone, PartialEq)]
pub enum Availability {
    /// The selected printer takes the job.
    Ready {
        /// Warnings the job will have, `[code]: Headline`.
        warnings: Vec<String>,
    },
    /// A print job is running.
    Printing,
    /// The printer or the template rules the job out, for this reason.
    Unavailable(String),
}

impl Default for Availability {
    fn default() -> Self {
        Self::Unavailable("No printer selected".to_owned())
    }
}

impl Availability {
    /// Checks the label sheet of `template` against the last status of
    /// `panel`'s selected printer, as the job will; `print_busy`: a print
    /// job is running. Contacts no printer.
    pub fn of(panel: &PrinterPanel, print_busy: bool, template: &Template) -> Self {
        let planned = Self::planned(panel, template);
        match planned {
            Ok(_) if print_busy => Self::Printing,
            Ok(warnings) => Self::Ready { warnings },
            Err(reason) => Self::Unavailable(reason),
        }
    }

    /// Plans the job; returns its warnings, or why it cannot print.
    fn planned(panel: &PrinterPanel, template: &Template) -> Result<Vec<String>, String> {
        if !panel.enabled {
            return Err("Printer integration off".to_owned());
        }
        match panel.selected_kind() {
            None => return Err("No printer selected".to_owned()),
            Some(PrinterKind::Ptouch) => {
                return Err("P-touch holds tape, select page printer".to_owned());
            }
            Some(PrinterKind::Page) => {}
        }
        let Some(report) = panel.page_report() else {
            let failed = panel.status.as_ref().and_then(|s| s.result.as_ref().err());
            return Err(failed
                .cloned()
                .unwrap_or_else(|| "Waiting for printer status".to_owned()));
        };
        let caps = report.capabilities.as_ref().map_err(ToString::to_string)?;
        let Some(sheet) = template.media.as_label_sheet() else {
            return Err("Template prints no label sheet".to_owned());
        };
        let mut warnings = Vec::new();
        let content = PageContent::ReferenceSheet(sheet);
        plan_page_job(&report.target.name, content, caps, false, &mut warnings)
            .map_err(|e| e.to_string())?;
        Ok(warnings.iter().map(ToString::to_string).collect())
    }

    /// Returns the hover text: what the button does, or why it is disabled.
    pub fn hover(&self) -> String {
        match self {
            Self::Ready { warnings } => {
                let mut text = "Prints one page on normal paper to compare with a label sheet: \
                                label borders, numbers and positions"
                    .to_owned();
                for w in warnings {
                    text.push('\n');
                    text.push_str(w);
                }
                text
            }
            Self::Printing => "Print job running".to_owned(),
            Self::Unavailable(reason) => reason.clone(),
        }
    }
}

/// Shows the button, with a spinner beside it while a print job runs;
/// returns whether it was clicked while usable.
pub(crate) fn button(ui: &mut Ui, state: &Availability) -> bool {
    ui.horizontal(|ui| {
        let hover = state.hover();
        let clicked = ui
            .add_enabled(
                matches!(state, Availability::Ready { .. }),
                egui::Button::new(format!("{}  {LABEL}", icon::PRINTER)),
            )
            .on_hover_text(&hover)
            .on_disabled_hover_text(&hover)
            .clicked();
        if *state == Availability::Printing {
            ui.spinner();
        }
        clicked
    })
    .inner
}

/// Prints the reference sheet of `template`, the media and name of document
/// `doc` at the click, on `printer`. Waits for the workspace and the
/// printer: for background threads only.
pub(crate) fn run_job(
    printer: &str,
    workspace: &SharedWorkspace,
    doc: &DocId,
    template: Template,
) -> JobReport {
    // The lock ends with the statement, before the printer is contacted.
    let snapshot = lock_ws(workspace).print_snapshot(doc, Vec::new());
    let printed = snapshot.map_err(Failure::from).and_then(|mut snapshot| {
        // A later edit by another client does not change the job.
        snapshot.template = template;
        snapshot.print_reference_sheet(Some(printer), false)
    });
    match printed {
        Ok(out) => JobReport {
            notes: out.notes.iter().map(ToString::to_string).collect(),
            result: JobResult::ReferencePrinted(format!(
                "Reference sheet: {}",
                page_job_text(&out.job)
            )),
            issue_url: None,
        },
        Err(e) => JobReport {
            notes: e.notes.iter().map(ToString::to_string).collect(),
            issue_url: e.error.issue_url(),
            result: JobResult::Failed(e.error.to_string()),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use serde_json::json;
    use stripsmith_app::{
        PageStatus, PageTarget, PrinterEntry, PrinterStateFile, PtouchStatus, PtouchTarget,
        StatusReport,
    };
    use stripsmith_printer::page::MarginsSupported;
    use stripsmith_printer::{PageCapabilities, PrinterState};

    use super::*;
    use crate::status_worker::StatusUpdate;

    fn template(width: f64) -> Template {
        serde_json::from_value(json!({
            "name": "labels",
            "media": {
                "type": "label_sheet", "width": width, "height": 297, "columns": 2, "rows": 4,
                "label_margins": {"left": 7, "right": 7, "top": 7, "bottom": 7}
            },
            "elements": []
        }))
        .unwrap()
    }

    /// A4 in a printer without scaling control, loaded or not.
    fn caps(loaded: bool) -> PageCapabilities {
        let a4 = || vec!["iso_a4_210x297mm".to_owned()];
        PageCapabilities {
            make_and_model: None,
            state: PrinterState::Idle,
            state_reasons: Vec::new(),
            document_formats: vec!["application/pdf".into()],
            media_supported: a4(),
            media_ready: if loaded {
                a4()
            } else {
                vec!["na_letter_8.5x11in".into()]
            },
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
            scaling_modes: Vec::new(),
            sides: Vec::new(),
        }
    }

    /// Returns a panel with the page printer `laser` selected, which last
    /// answered with `result`.
    fn panel(result: Option<Result<StatusReport, String>>) -> PrinterPanel {
        let mut panel = PrinterPanel::new(false, None);
        panel.enabled = true;
        let uri = "ipp://127.0.0.1:9/ipp/print".to_owned();
        let entry = PrinterEntry::Page { uri };
        panel.config.printers.insert("laser".into(), entry);
        panel.selected = Some("laser".into());
        panel.status = result.map(|result| {
            Arc::new(StatusUpdate {
                printer: "laser".into(),
                result,
                at: Instant::now(),
            })
        });
        panel
    }

    fn page_status(capabilities: PageCapabilities) -> StatusReport {
        StatusReport::Page(PageStatus {
            target: PageTarget {
                name: "laser".into(),
                uri: "ipp://127.0.0.1:9/ipp/print".parse().unwrap(),
            },
            capabilities: Ok(capabilities),
        })
    }

    fn unavailable(panel: &PrinterPanel, template: &Template) -> String {
        match Availability::of(panel, false, template) {
            Availability::Unavailable(reason) => reason,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn ready_names_the_warnings_of_the_job() {
        let panel = panel(Some(Ok(page_status(caps(true)))));
        let state = Availability::of(&panel, false, &template(210.0));
        let Availability::Ready { warnings } = &state else {
            panic!("{state:?}");
        };
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].contains("labels may print scaled like reference sheet"),
            "{warnings:?}"
        );
        assert!(state.hover().starts_with("Prints one page on normal paper"));
        assert!(state.hover().ends_with(&warnings[0]));

        let busy = Availability::of(&panel, true, &template(210.0));
        assert_eq!(busy, Availability::Printing);
        assert_eq!(busy.hover(), "Print job running");
    }

    #[test]
    fn reasons_of_the_disabled_button() {
        let t = template(210.0);
        let mut off = panel(Some(Ok(page_status(caps(true)))));
        off.enabled = false;
        assert_eq!(unavailable(&off, &t), "Printer integration off");
        let mut none = panel(None);
        none.selected = None;
        assert_eq!(unavailable(&none, &t), "No printer selected");
        assert_eq!(unavailable(&panel(None), &t), "Waiting for printer status");
        let failed = panel(Some(Err("[io error]: Cannot read status".into())));
        assert_eq!(unavailable(&failed, &t), "[io error]: Cannot read status");
        let ptouch = panel(Some(Ok(StatusReport::Ptouch(PtouchStatus {
            target: PtouchTarget {
                name: "laser".into(),
                uri: "file:///tmp/x.bin".parse().unwrap(),
                device: stripsmith_model::PT_P750W_ID.into(),
            },
            probe: Ok(None),
            state: PrinterStateFile::default(),
            products: Vec::new(),
            model: None,
            warnings: Vec::new(),
        }))));
        assert_eq!(
            unavailable(&ptouch, &t),
            "P-touch holds tape, select page printer"
        );

        // The paper check of the print dialog, without its override.
        let unloaded = unavailable(&panel(Some(Ok(page_status(caps(false))))), &t);
        assert!(unloaded.starts_with("[media mismatch]: "), "{unloaded}");
        let ready = panel(Some(Ok(page_status(caps(true)))));
        let odd = unavailable(&ready, &template(150.0));
        assert!(
            odd.starts_with("[print error]: Unsupported page size"),
            "{odd}"
        );
        // A refused sheet says why even while a job runs.
        assert_eq!(
            Availability::of(&ready, true, &template(150.0)),
            Availability::Unavailable(odd)
        );
    }
}
