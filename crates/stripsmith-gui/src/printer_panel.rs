//! Printer selection and status: configured printers (shared with the
//! CLI's `config.toml`), the status pill of the toolbar with its details
//! popup, the tape comparison with the template, and the print session.
//!
//! Printer operations (status, tape confirmation, finish) run off the UI
//! thread: status through [`StatusWorker`], the others as [`Task`]s. Their
//! results show as toasts: the result, one warning with the notes, and the
//! error of a failure. Errors of the Add printer and Confirm loaded tape
//! dialogs show in the dialog instead, which stays open.

use std::sync::Arc;
use std::time::Instant;

use eframe::egui::{self, Color32, CornerRadius, RichText, Sense, Stroke, StrokeKind, Ui, vec2};
use egui_phosphor::regular as icon;
use stripsmith_app::{
    AppError, Config, FinishAction, PageStatus, PrinterKind, PrinterStateFile, PtouchStatus,
    Session, StatusReport, TapeChecks, TapeSource, UnsupportedModel, describe_page_size,
    describe_spec, plan_page_job, tape_check,
};
use stripsmith_model::{
    Cassette, DeviceProfile, Media, PageMedia, TapeProduct, Template, device_profile,
};
use stripsmith_printer::error::{Mm, describe_reasons};
use stripsmith_printer::{PrinterState, ProbeResult};

use crate::printer_dialogs::{AddPrinterDialog, ConfirmTapeDialog};
use crate::state::{Editor, template_cassette};
use crate::status_worker::{StatusUpdate, StatusWorker};
use crate::task::Task;
use crate::toasts::{self, Message, Toasts};
use crate::{tape_legend, theme};

/// Severity of the pill colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Ready and the tape matches.
    Ok,
    /// Needs attention: tape type or colour differs, unconfirmed tape,
    /// printer resolution differs from the template's.
    Warn,
    /// Stopped or failing, or the loaded tape has another print width.
    Error,
    /// Unknown, offline or nothing to compare.
    Neutral,
}

/// Comparison of the loaded tape with the template's target tape.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum TapeMatch {
    /// Nothing to compare: no tape information.
    #[default]
    Unknown,
    /// The loaded tape satisfies the template's requirements.
    Match,
    /// The loaded tape differs in print width or enforced attributes; the
    /// legend of [`Summary::checks`] names which.
    Mismatch {
        /// `Switch tape to TZe-231 / 12 mm laminated, black on white`.
        switch_to: String,
        /// Tape to adapt the template to.
        loaded: Cassette,
    },
    /// Printing refuses before comparing (tape colours unconfirmed); the
    /// library message.
    Unconfirmed(String),
}

/// Session state from the printer's state file.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionInfo {
    pub session: Option<Session>,
    /// A chained label waits in the printer.
    pub chain_open: bool,
}

/// What the pill and the print dialog show about the selected printer.
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    /// Overall colour: printer state and media comparison.
    pub level: Level,
    /// Colour of the printer state alone.
    pub state_level: Level,
    /// `Idle`, `Stopped: cover open`, `Offline or asleep`, …
    pub state: String,
    /// Error or detail behind the state, for the tooltip.
    pub detail: Option<String>,
    /// Model the printer reports, e.g. `Brother PT-P750W (status code
    /// 68h)`; `None` when it reports none.
    pub model: Option<String>,
    /// Link that requests support for an unsupported model.
    pub issue_url: Option<String>,
    /// Status warnings: a detected model other than the configured one,
    /// tape conflicts, `[code warning]: Headline`.
    pub warnings: Vec<String>,
    /// Loaded media of the printer's kind.
    pub media: MediaSummary,
}

/// Loaded media of a P-touch or a page printer.
#[derive(Debug, Clone, PartialEq)]
pub enum MediaSummary {
    Tape(Box<TapeSummary>),
    Paper(PaperSummary),
}

/// Loaded tape of a P-touch, its comparison with the template, and the
/// print session.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TapeSummary {
    /// Loaded tape with its source, e.g. `12 mm laminated, black on white
    /// (detected)`.
    pub tape: Option<String>,
    /// Product codes of the detected tape.
    pub products: Vec<String>,
    pub tape_match: TapeMatch,
    /// Width, type and colour checks for the legend; `None` before a tape
    /// check could run.
    pub checks: Option<TapeChecks>,
    /// The printer serves no status block: the user confirms the tape.
    pub needs_confirmation: bool,
    pub session: Option<SessionInfo>,
    /// Battery level, where the model reports one.
    pub battery: Option<String>,
    /// Extended error of the status block, where set.
    pub extended_error: Option<String>,
}

/// Loaded paper of a page printer and its comparison with the template.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PaperSummary {
    /// Loaded paper sizes by display name (`A4`); empty when the printer
    /// reports none.
    pub loaded: Vec<String>,
    pub paper_match: PaperMatch,
}

/// Comparison of a page printer's paper with the template's page.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum PaperMatch {
    /// Nothing to compare: no capabilities, or printer stopped.
    #[default]
    Unknown,
    /// The printer takes the page; `paper` names it, e.g. `A4`.
    Match { paper: String },
    /// The paper is not loaded; printing needs the override. Library
    /// message.
    NotLoaded(String),
    /// Printing refuses: tape media, or a size the printer does not take.
    /// Library message.
    Refused(String),
}

impl Summary {
    fn plain(level: Level, state: &str, kind: PrinterKind) -> Self {
        Self {
            level,
            state_level: level,
            state: state.to_owned(),
            detail: None,
            model: None,
            issue_url: None,
            warnings: Vec::new(),
            media: match kind {
                PrinterKind::Ptouch => MediaSummary::Tape(Box::default()),
                PrinterKind::Page => MediaSummary::Paper(PaperSummary::default()),
            },
        }
    }

    /// Returns the tape part; `None` for a page printer.
    pub fn tape(&self) -> Option<&TapeSummary> {
        match &self.media {
            MediaSummary::Tape(t) => Some(t),
            MediaSummary::Paper(_) => None,
        }
    }

    /// Returns the tape comparison; [`TapeMatch::Unknown`] for a page
    /// printer.
    pub fn tape_match(&self) -> &TapeMatch {
        const UNKNOWN: &TapeMatch = &TapeMatch::Unknown;
        self.tape().map_or(UNKNOWN, |t| &t.tape_match)
    }

    /// Returns the tape checks for the legend; `None` for a page printer.
    pub fn checks(&self) -> Option<&TapeChecks> {
        self.tape().and_then(|t| t.checks.as_ref())
    }

    /// Returns the session state; `None` for a page printer.
    pub fn session(&self) -> Option<&SessionInfo> {
        self.tape().and_then(|t| t.session.as_ref())
    }
}

/// Returns the human state of a probe answer and whether it blocks
/// printing.
fn state_text(s: &ProbeResult) -> (String, Level) {
    let blocking = s.blocking_reasons();
    if s.state == PrinterState::Stopped || !blocking.is_empty() {
        let reasons = if blocking.is_empty() {
            &s.reasons
        } else {
            &blocking
        };
        return (
            format!("Stopped: {}", describe_reasons(reasons)),
            Level::Error,
        );
    }
    common_state_text(s.state)
}

/// Returns the human state of a printer that is not stopped.
fn common_state_text(state: PrinterState) -> (String, Level) {
    match state {
        PrinterState::Idle => ("Idle".to_owned(), Level::Ok),
        PrinterState::Processing => ("Printing".to_owned(), Level::Ok),
        _ => ("State unknown".to_owned(), Level::Neutral),
    }
}

/// Returns `TZe-231 / 12 mm laminated, black on white`: codes of
/// catalogue products holding the target tape, then the enforced
/// attributes.
fn switch_text(t: &Template, catalogue: &[TapeProduct]) -> String {
    let Some(tape) = template_cassette(t) else {
        return "Switch tape".to_owned();
    };
    let codes: Vec<&str> = catalogue
        .iter()
        .filter(|p| p.matches(&tape))
        .map(|p| p.code.as_str())
        .take(2)
        .collect();
    let target = t.media.enforce().describe_target(&tape);
    if codes.is_empty() {
        format!("Switch tape to {target}")
    } else {
        format!("Switch tape to {} / {target}", codes.join(", "))
    }
}

/// Returns the template's media for the details popup: the target tape,
/// or the page size and orientation.
pub fn template_media_text(t: &Template) -> String {
    if let Some(page) = t.media.as_page() {
        return page_text(page);
    }
    match t.media.brother_tape() {
        Ok(tape) => describe_spec(&tape.cassette()),
        Err(e) => e.to_string(),
    }
}

/// Returns `A4 portrait` or `100 × 150 mm landscape`.
pub fn page_text(page: &PageMedia) -> String {
    let shape = if page.width > page.height {
        "landscape"
    } else {
        "portrait"
    };
    format!("{} {shape}", describe_page_size(page.width, page.height))
}

/// Evaluates a status update of a printer of `kind` for template `t`.
/// `catalogue` names the target tape's products.
pub fn evaluate(
    update: Option<&StatusUpdate>,
    kind: PrinterKind,
    t: &Template,
    catalogue: &[TapeProduct],
) -> Summary {
    let Some(update) = update else {
        return Summary::plain(Level::Neutral, "Checking…", kind);
    };
    match &update.result {
        Ok(StatusReport::Ptouch(r)) => evaluate_ptouch(r, t, catalogue),
        Ok(StatusReport::Page(r)) => evaluate_page(r, t),
        Err(e) => {
            let mut s = Summary::plain(Level::Error, "Unavailable", kind);
            s.detail = Some(e.clone());
            s
        }
    }
}

/// Evaluates the capabilities of a page printer for template `t`: its
/// state, and whether it takes and holds the template's page.
fn evaluate_page(report: &PageStatus, t: &Template) -> Summary {
    let caps = match &report.capabilities {
        Ok(c) => c,
        Err(e) => {
            let mut s = Summary::plain(Level::Neutral, "Offline or asleep", PrinterKind::Page);
            s.detail = Some(e.to_string());
            return s;
        }
    };
    let reasons: Vec<String> = caps
        .state_reasons
        .iter()
        .filter(|r| r.as_str() != "none")
        .cloned()
        .collect();
    let (state, state_level) = if caps.state == PrinterState::Stopped {
        (
            format!("Stopped: {}", describe_reasons(&reasons)),
            Level::Error,
        )
    } else {
        common_state_text(caps.state)
    };
    let mut summary = Summary::plain(state_level, &state, PrinterKind::Page);
    summary.model = caps.make_and_model.clone();
    if !reasons.is_empty() && state_level != Level::Error {
        summary.detail = Some(describe_reasons(&reasons));
    }
    let mut warnings = Vec::new();
    let paper_match = if state_level == Level::Error {
        PaperMatch::Unknown
    } else {
        match &t.media {
            Media::Page(page) => {
                match plan_page_job(&report.target.name, page, caps, false, &mut warnings) {
                    Ok(_) => PaperMatch::Match {
                        paper: describe_page_size(page.width, page.height),
                    },
                    Err(e) if e.is_overridable() => PaperMatch::NotLoaded(e.to_string()),
                    Err(e) => PaperMatch::Refused(e.to_string()),
                }
            }
            other => PaperMatch::Refused(
                AppError::Print(format!(
                    "Unsupported {} media on page printer `{}`, expected page media",
                    other.type_name(),
                    report.target.name
                ))
                .to_string(),
            ),
        }
    };
    summary.level = match paper_match {
        PaperMatch::Refused(_) => Level::Error,
        PaperMatch::NotLoaded(_) if state_level == Level::Ok => Level::Warn,
        _ => state_level,
    };
    summary.warnings = warnings.iter().map(ToString::to_string).collect();
    summary.media = MediaSummary::Paper(PaperSummary {
        loaded: report.loaded_media(),
        paper_match,
    });
    summary
}

/// Evaluates the status of a P-touch for template `t`.
fn evaluate_ptouch(report: &PtouchStatus, t: &Template, catalogue: &[TapeProduct]) -> Summary {
    let session = Some(SessionInfo {
        session: report.state.session.clone(),
        chain_open: report.state.chain_open,
    });
    let with_session = |mut s: Summary| {
        if let MediaSummary::Tape(tape) = &mut s.media {
            tape.session = session.clone();
        }
        s
    };
    let probe = match &report.probe {
        Ok(p) => p.as_ref(),
        Err(e) => {
            let mut s = Summary::plain(Level::Neutral, "Offline or asleep", PrinterKind::Ptouch);
            s.detail = Some(e.to_string());
            return with_session(s);
        }
    };
    let (state, mut level) = match probe {
        Some(p) => state_text(p),
        None => ("No status channel".to_owned(), Level::Neutral),
    };
    let cassette = probe.and_then(|p| p.cassette.as_ref());
    let model = match &report.model {
        Some(Ok(d)) => Some(d.describe()),
        Some(Err(m)) => {
            let mut s = Summary::plain(Level::Error, "Unsupported model", PrinterKind::Ptouch);
            s.detail = Some(AppError::UnsupportedModel(m.clone()).to_string());
            s.issue_url = m.issue_url();
            return with_session(s);
        }
        None => None,
    };
    let profile: Option<DeviceProfile> = report.profile().or_else(|| t.reference_profile());
    let mut tape = TapeSummary {
        tape: None,
        products: report.products.iter().map(|p| p.code.clone()).collect(),
        tape_match: TapeMatch::Unknown,
        checks: None,
        needs_confirmation: probe.is_none_or(|p| p.loaded_tape.is_none()),
        session: session.clone(),
        battery: cassette.and_then(|c| c.battery).map(|b| b.to_string()),
        extended_error: cassette
            .and_then(|c| c.extended_error)
            .map(|e| e.to_string()),
    };
    let mut summary = Summary {
        level,
        state_level: level,
        state,
        detail: None,
        model,
        issue_url: None,
        warnings: report.warnings.iter().map(ToString::to_string).collect(),
        media: MediaSummary::Tape(Box::default()),
    };
    let finish = |mut summary: Summary, tape: TapeSummary| {
        summary.media = MediaSummary::Tape(Box::new(tape));
        summary
    };
    if level == Level::Error {
        // A stopped printer reports no reliable tape.
        return finish(summary, tape);
    }
    let Some(profile) = profile else {
        return finish(summary, tape);
    };
    // Media other than Brother tape has no tape to check.
    let check = match tape_check(t, &profile, probe, &report.state) {
        Ok(check) => check,
        Err(e) => {
            summary.detail = Some(e.to_string());
            return finish(summary, tape);
        }
    };
    tape.checks = Some(check.checks.clone());
    match check.loaded {
        Err(e) => {
            tape.tape = probe
                .and_then(|p| p.loaded_width_mm)
                .map(|w| format!("{} mm, colours unconfirmed", Mm(w)));
            tape.tape_match = TapeMatch::Unconfirmed(e.to_string());
            level = Level::Warn;
        }
        Ok(loaded) => {
            let known_width = probe.and_then(|p| p.loaded_width_mm).is_some();
            let source = match loaded.source {
                TapeSource::Detected => "detected",
                TapeSource::Confirmed => "confirmed",
                TapeSource::Assumed => "assumed",
            };
            tape.tape = match loaded.source {
                TapeSource::Assumed if known_width => {
                    Some(format!("{} mm, colours unknown", Mm(loaded.spec.size)))
                }
                TapeSource::Assumed => None,
                _ => Some(format!("{} ({source})", describe_spec(&loaded.spec))),
            };
            if loaded.source != TapeSource::Assumed || known_width {
                let c = &check.checks;
                if tape_legend::tape_differs(c) {
                    level = if tape_legend::has_block(c) {
                        Level::Error
                    } else {
                        Level::Warn
                    };
                    tape.tape_match = TapeMatch::Mismatch {
                        switch_to: switch_text(t, catalogue),
                        loaded: loaded.spec,
                    };
                } else {
                    // Another resolution prints, so it only warns.
                    if tape_legend::has_warning(c) && level == Level::Ok {
                        level = Level::Warn;
                    }
                    tape.tape_match = TapeMatch::Match;
                }
            } else {
                level = Level::Neutral;
            }
        }
    }
    summary.level = level;
    finish(summary, tape)
}

/// Action the printer UI asks the app to perform on the document.
#[derive(Debug, Clone, PartialEq)]
pub enum PanelAction {
    /// Makes the loaded tape the target tape and the selected printer's
    /// resolution the template's (one undo step).
    AdaptTemplate(Cassette),
    /// Opens the print dialog.
    OpenPrintDialog,
}

/// Configured printers, the selection and its status.
pub struct PrinterPanel {
    /// Printer integration is on: the configuration is read and the
    /// selected printer polled. Off in tests that must not touch the
    /// user's configuration.
    pub enabled: bool,
    pub config: Config,
    /// Failure to read `config.toml`, library message.
    pub config_error: Option<String>,
    /// Selected printer name.
    pub selected: Option<String>,
    worker: Option<StatusWorker>,
    /// Newest status of the selected printer.
    pub status: Option<Arc<StatusUpdate>>,
    pub add: Option<AddPrinterDialog>,
    pub confirm: Option<ConfirmTapeDialog>,
    /// Session operation in progress; its result shows as toasts.
    pub task: Option<Task<Vec<Message>>>,
    /// Click time of a "Tape from printer" request waiting for a status
    /// polled after it.
    pub tape_request: Option<Instant>,
    /// Last status against the current template, for the pill and the
    /// Media panel's warnings; [`Self::evaluate_status`] sets it once per
    /// frame. `None` with printer integration off.
    pub summary: Option<Summary>,
}

impl PrinterPanel {
    /// Returns the panel; with `enabled` it reads the configuration and
    /// selects `preferred` if configured, else the default printer.
    pub fn new(enabled: bool, preferred: Option<String>) -> Self {
        let mut panel = Self {
            enabled,
            config: Config::default(),
            config_error: None,
            selected: None,
            worker: None,
            status: None,
            add: None,
            confirm: None,
            task: None,
            tape_request: None,
            summary: None,
        };
        if enabled {
            panel.reload_config();
            panel.selected = preferred
                .filter(|p| panel.config.printers.contains_key(p))
                .or_else(|| panel.default_choice());
        }
        panel
    }

    fn default_choice(&self) -> Option<String> {
        self.config
            .default_printer
            .clone()
            .filter(|d| self.config.printers.contains_key(d))
            .or_else(|| self.config.printers.keys().next().cloned())
    }

    /// Reads `config.toml` again; keeps the selection when it still exists.
    pub fn reload_config(&mut self) {
        match Config::load() {
            Ok(c) => {
                self.config = c;
                self.config_error = None;
            }
            Err(e) => self.config_error = Some(e.to_string()),
        }
        if self
            .selected
            .as_ref()
            .is_some_and(|s| !self.config.printers.contains_key(s))
        {
            self.select(self.default_choice());
        }
    }

    /// Selects a printer and polls it at once.
    pub fn select(&mut self, name: Option<String>) {
        if name != self.selected {
            self.selected = name.clone();
            self.status = None;
            self.tape_request = None;
            if let Some(w) = &self.worker {
                w.select(name);
            }
        }
    }

    /// Evaluates the last status against template `t` into
    /// [`Self::summary`]; `catalogue` names the target tape's products.
    pub fn evaluate_status(&mut self, t: &Template, catalogue: &[TapeProduct]) {
        self.summary = self.enabled.then(|| match self.selected_kind() {
            None => Summary::plain(Level::Neutral, "No printer", PrinterKind::Ptouch),
            Some(kind) => evaluate(self.status.as_deref(), kind, t, catalogue),
        });
    }

    /// Asks the worker for a status at once.
    pub fn refresh(&self) {
        if let Some(w) = &self.worker {
            w.refresh();
        }
    }

    /// Starts the worker, drains its results and finished operations, and
    /// adapts the poll interval to the window focus. Call once per frame.
    /// Returns the action of a finished tape confirmation that also adapts
    /// the template.
    pub fn update(&mut self, ctx: &egui::Context, toasts: &mut Toasts) -> Option<PanelAction> {
        if !self.enabled {
            return None;
        }
        let worker = self
            .worker
            .get_or_insert_with(|| StatusWorker::spawn(ctx.clone(), self.selected.clone()));
        worker.set_focused(ctx.input(|i| i.viewport().focused.unwrap_or(true)));
        if let Some(update) = worker.latest()
            && Some(&update.printer) == self.selected.as_ref()
        {
            self.status = Some(update);
        }
        if let Some(result) = self.task.as_ref().and_then(Task::poll) {
            self.task = None;
            match result {
                Ok(messages) => toasts.extend(messages),
                Err(e) => toasts.push(toasts::Level::Error, e),
            }
            self.refresh();
        }
        if let Some(d) = &mut self.add
            && let Some(added) = d.poll()
        {
            self.add = None;
            self.reload_config();
            toasts.extend(added.messages);
            self.select(Some(added.name));
        }
        let mut action = None;
        if let Some(d) = &mut self.confirm
            && let Some(result) = d.poll()
        {
            toasts.extend(result.messages);
            match result.tape {
                Ok(spec) => {
                    if d.adapt_template {
                        action = Some(PanelAction::AdaptTemplate(spec));
                    }
                    self.confirm = None;
                    self.refresh();
                }
                // Dialog-scoped: the error shows in the dialog.
                Err(e) => d.error = Some(e),
            }
        }
        action
    }

    /// Returns the kind of the selected printer: from its last status,
    /// else from the configuration. `None` without a selection.
    pub fn selected_kind(&self) -> Option<PrinterKind> {
        let name = self.selected.as_ref()?;
        match self.report() {
            Some(StatusReport::Ptouch(_)) => Some(PrinterKind::Ptouch),
            Some(StatusReport::Page(_)) => Some(PrinterKind::Page),
            None => Some(
                self.config
                    .printers
                    .get(name)
                    .map_or(PrinterKind::Ptouch, |e| e.kind()),
            ),
        }
    }

    /// Returns the last status report of the selected printer.
    fn report(&self) -> Option<&StatusReport> {
        self.status
            .as_ref()
            .filter(|u| self.selected.as_ref() == Some(&u.printer))
            .and_then(|u| u.result.as_ref().ok())
    }

    /// Returns the last status of the selected printer when it is a
    /// P-touch.
    pub fn ptouch_report(&self) -> Option<&PtouchStatus> {
        match self.report()? {
            StatusReport::Ptouch(r) => Some(r),
            StatusReport::Page(_) => None,
        }
    }

    /// Returns the last status of the selected printer when it is a page
    /// printer.
    pub fn page_report(&self) -> Option<&PageStatus> {
        match self.report()? {
            StatusReport::Page(r) => Some(r),
            StatusReport::Ptouch(_) => None,
        }
    }

    /// Returns the selected P-touch's state file from the last status.
    pub fn state_file(&self) -> Option<&PrinterStateFile> {
        self.ptouch_report().map(|r| &r.state)
    }

    /// Returns the probe answer of the last status, `None` when the
    /// printer has no status channel or the probe failed.
    pub fn probe(&self) -> Option<&ProbeResult> {
        self.ptouch_report()
            .and_then(|r| r.probe.as_ref().ok())
            .and_then(Option::as_ref)
    }

    /// Returns the device profile printing uses on the selected P-touch:
    /// the model of the last status, else the configured one. `None` for
    /// a page printer.
    pub fn profile(&self) -> Option<DeviceProfile> {
        let name = self.selected.as_ref()?;
        if self.selected_kind()? == PrinterKind::Page {
            return None;
        }
        if let Some(report) = self.ptouch_report() {
            return report.profile();
        }
        let device = self
            .config
            .printers
            .get(name)
            .and_then(|p| p.device().map(str::to_owned))
            .unwrap_or_else(|| stripsmith_model::PT_P750W_ID.to_owned());
        device_profile(&device)
    }

    /// Returns the unsupported model the last status of the selected
    /// printer reports.
    pub fn unsupported_model(&self) -> Option<&UnsupportedModel> {
        self.ptouch_report()
            .and_then(|r| r.model.as_ref())
            .and_then(|m| m.as_ref().err())
    }

    /// Returns whether a session is open on the selected printer.
    pub fn session_open(&self) -> bool {
        self.state_file().is_some_and(|s| s.session.is_some())
    }

    /// Runs `finish` for the selected printer in the background.
    pub fn finish(&mut self, ctx: &egui::Context, defer: bool) {
        let Some(name) = self.selected.clone() else {
            return;
        };
        self.task = Some(Task::spawn(
            ctx,
            "Finishing session",
            move || match stripsmith_app::finish(Some(&name), defer) {
                Ok(out) => {
                    let s = &out.session;
                    let plural = |n: u64| if n == 1 { "" } else { "s" };
                    let mut text = format!(
                        "Session finished: {} label{} in {} job{}",
                        s.labels_printed,
                        plural(s.labels_printed),
                        s.jobs,
                        plural(s.jobs)
                    );
                    match out.action {
                        FinishAction::FedAndCut => text.push_str(", last label cut"),
                        FinishAction::Deferred => {
                            text.push_str(", last label stays in the printer");
                        }
                        FinishAction::Nothing => {}
                    }
                    std::iter::once(Message::new(toasts::Level::Ok, text))
                        .chain(Message::warnings(&out.warnings))
                        .collect()
                }
                Err(f) => Message::failure(&f),
            },
        ));
    }
}

fn level_color(p: &theme::Palette, level: Level) -> Color32 {
    match level {
        Level::Ok => p.ok,
        Level::Warn => p.warn,
        Level::Error => p.error_text,
        Level::Neutral => p.text_weak,
    }
}

/// Short media text of the pill: product code, else width and colours of
/// the tape; the paper size, or the paper mismatch.
fn pill_media(summary: &Summary, t: &Template) -> Option<String> {
    let tape = match &summary.media {
        MediaSummary::Tape(tape) => tape,
        MediaSummary::Paper(paper) => {
            return match &paper.paper_match {
                PaperMatch::Match { paper } => Some(paper.clone()),
                PaperMatch::NotLoaded(_) => Some("Paper not loaded".to_owned()),
                PaperMatch::Refused(_) => Some("Paper unsupported".to_owned()),
                PaperMatch::Unknown => None,
            };
        }
    };
    match &tape.tape_match {
        TapeMatch::Match | TapeMatch::Mismatch { .. } => Some(
            tape.products
                .first()
                .cloned()
                .or_else(|| tape.tape.as_ref().map(|s| short_tape(s)))
                .or_else(|| template_cassette(t).map(|c| format!("{} mm", Mm(c.size))))
                .unwrap_or_default(),
        ),
        TapeMatch::Unconfirmed(_) => Some("Tape unconfirmed".to_owned()),
        TapeMatch::Unknown => None,
    }
}

/// Drops the source suffix of a tape description.
pub(crate) fn short_tape(s: &str) -> String {
    s.split(" (").next().unwrap_or(s).to_owned()
}

/// Shows the status pill of [`PrinterPanel::summary`]; a click opens the
/// details popup. Returns an action for the document.
pub fn pill(ui: &mut Ui, editor: &mut Editor, panel: &mut PrinterPanel) -> Option<PanelAction> {
    if !panel.enabled {
        return None;
    }
    let p = theme::current(ui);
    if panel.summary.is_none() {
        let catalogue = editor
            .products
            .products()
            .map(<[_]>::to_vec)
            .unwrap_or_default();
        panel.evaluate_status(editor.template(), &catalogue);
    }
    let summary = panel.summary.clone()?;
    let mut text = panel.selected.clone().unwrap_or_default();
    for part in [
        Some(summary.state.clone()),
        pill_media(&summary, editor.template()),
    ]
    .into_iter()
    .flatten()
    {
        if !text.is_empty() {
            text.push_str("  ·  ");
        }
        text.push_str(&part);
    }
    let matched = match &summary.media {
        MediaSummary::Tape(t) => match t.tape_match {
            TapeMatch::Match => Some(true),
            TapeMatch::Mismatch { .. } | TapeMatch::Unconfirmed(_) => Some(false),
            TapeMatch::Unknown => None,
        },
        MediaSummary::Paper(p) => match p.paper_match {
            PaperMatch::Match { .. } => Some(true),
            PaperMatch::NotLoaded(_) | PaperMatch::Refused(_) => Some(false),
            PaperMatch::Unknown => None,
        },
    };
    let glyph = match (matched, summary.level) {
        (_, Level::Error) => icon::WARNING_OCTAGON,
        (Some(true), _) => icon::CHECK_CIRCLE,
        (Some(false), _) => icon::WARNING,
        (None, _) => icon::PRINTER,
    };
    let color = level_color(&p, summary.level);
    let galley = ui.painter().layout_no_wrap(
        format!("{glyph}  {text}"),
        egui::FontId::proportional(12.5),
        p.text,
    );
    let size = vec2(galley.size().x + 34.0, 26.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Printer: {text}"))
    });
    let fill = if response.hovered() {
        p.hover
    } else {
        p.surface
    };
    let radius = CornerRadius::same(13);
    ui.painter().rect_filled(rect, radius, fill);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, color.gamma_multiply(0.6)),
        StrokeKind::Inside,
    );
    ui.painter()
        .circle_filled(rect.left_center() + vec2(12.0, 0.0), 4.0, color);
    ui.painter().galley(
        rect.left_center() + vec2(22.0, -galley.size().y / 2.0),
        galley,
        p.text,
    );
    let response = match &summary.detail {
        Some(d) => response.on_hover_text(d),
        None => response.on_hover_text("Printer status and selection"),
    };
    let mut action = None;
    egui::Popup::menu(&response)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(380.0);
            action = details(ui, editor, panel, &summary);
        });
    action
}

/// Shows the details popup: status, tape comparison, session, printers.
fn details(
    ui: &mut Ui,
    editor: &mut Editor,
    panel: &mut PrinterPanel,
    summary: &Summary,
) -> Option<PanelAction> {
    let p = theme::current(ui);
    let ctx = ui.ctx().clone();
    let mut action = None;
    if let Some(name) = panel.selected.clone() {
        ui.horizontal(|ui| {
            ui.label(RichText::new(icon::PRINTER).size(16.0).color(p.accent));
            ui.label(RichText::new(&name).family(theme::semibold()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button(format!("{}  Refresh", icon::ARROWS_CLOCKWISE))
                    .clicked()
                {
                    panel.refresh();
                }
            });
        });
        egui::Grid::new("printer-status-grid")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.label(RichText::new("Status").color(p.text_weak));
                ui.label(RichText::new(&summary.state).color(level_color(&p, summary.state_level)));
                ui.end_row();
                if let Some(d) = &summary.detail {
                    ui.label("");
                    ui.vertical(|ui| {
                        ui.add(
                            egui::Label::new(RichText::new(d).small().color(p.text_weak)).wrap(),
                        );
                        if let Some(url) = &summary.issue_url {
                            crate::printer_dialogs::issue_link(ui, url);
                        }
                    });
                    ui.end_row();
                }
                if let Some(m) = &summary.model {
                    ui.label(RichText::new("Model").color(p.text_weak));
                    ui.add(egui::Label::new(m).wrap());
                    ui.end_row();
                }
                match &summary.media {
                    MediaSummary::Tape(tape) => tape_rows(ui, &p, tape),
                    MediaSummary::Paper(paper) => {
                        ui.label(RichText::new("Loaded").color(p.text_weak));
                        let loaded = if paper.loaded.is_empty() {
                            "Unknown".to_owned()
                        } else {
                            paper.loaded.join(", ")
                        };
                        ui.add(egui::Label::new(loaded).wrap());
                        ui.end_row();
                    }
                }
                ui.label(RichText::new("Template").color(p.text_weak));
                ui.add(egui::Label::new(template_media_text(editor.template())).wrap());
                ui.end_row();
            });
        for w in &summary.warnings {
            ui.add(egui::Label::new(RichText::new(w).small().color(p.warn)).wrap());
        }
        ui.add_space(4.0);
        match &summary.media {
            MediaSummary::Tape(tape) => {
                if let Some(a) = tape_notes(ui, editor, panel, &name, tape) {
                    action = Some(a);
                }
            }
            MediaSummary::Paper(paper) => match &paper.paper_match {
                PaperMatch::NotLoaded(msg) => note(ui, &p, |ui| {
                    ui.add(egui::Label::new(RichText::new(msg).color(p.warn)).wrap());
                }),
                PaperMatch::Refused(msg) => note(ui, &p, |ui| {
                    ui.add(egui::Label::new(RichText::new(msg).color(p.error_text)).wrap());
                }),
                PaperMatch::Match { .. } | PaperMatch::Unknown => {}
            },
        }
        ui.add_space(4.0);
        ui.separator();
        if let Some(tape) = summary.tape() {
            session_rows(ui, &ctx, panel, tape);
            ui.separator();
        }
    }
    printers_list(ui, panel);
    if ui
        .button(format!("{}  Print…", icon::PRINTER))
        .on_hover_text("Ctrl+P")
        .clicked()
    {
        action = Some(PanelAction::OpenPrintDialog);
        ui.close();
    }
    action
}

/// Shows the grid rows of a P-touch's loaded tape: battery, error and
/// tape.
fn tape_rows(ui: &mut Ui, p: &theme::Palette, tape: &TapeSummary) {
    if let Some(b) = &tape.battery {
        ui.label(RichText::new("Battery").color(p.text_weak));
        ui.label(b);
        ui.end_row();
    }
    if let Some(e) = &tape.extended_error {
        ui.label(RichText::new("Error").color(p.text_weak));
        ui.add(egui::Label::new(RichText::new(e).color(p.error_text)).wrap());
        ui.end_row();
    }
    ui.label(RichText::new("Loaded").color(p.text_weak));
    let mut loaded = tape.tape.clone().unwrap_or_else(|| "Unknown".to_owned());
    if !tape.products.is_empty() {
        loaded.push_str(&format!(" — {}", tape.products.join(", ")));
    }
    ui.add(egui::Label::new(loaded).wrap());
    ui.end_row();
}

/// Shows the tape legend, the mismatch note with its adapt button and the
/// tape confirmation button of a P-touch. Returns the action of a click.
fn tape_notes(
    ui: &mut Ui,
    editor: &Editor,
    panel: &mut PrinterPanel,
    name: &str,
    tape: &TapeSummary,
) -> Option<PanelAction> {
    let p = theme::current(ui);
    let mut action = None;
    if let Some(c) = &tape.checks
        && tape.tape_match != TapeMatch::Unknown
    {
        tape_legend::show(ui, c);
        ui.add_space(4.0);
    }
    match &tape.tape_match {
        TapeMatch::Match => {}
        TapeMatch::Mismatch { switch_to, loaded } => {
            note(ui, &p, |ui| {
                ui.add(egui::Label::new(RichText::new(switch_to).family(theme::semibold())).wrap());
                if ui
                    .button(format!(
                        "{}  Adapt template to loaded tape",
                        icon::MAGIC_WAND
                    ))
                    .on_hover_text(if editor.inspector.scale_on_width_change {
                        "Sets the target tape and the printer's resolution, scales the layout (Scale layout is on)"
                    } else {
                        "Sets the target tape and the printer's resolution; the layout keeps its size"
                    })
                    .clicked()
                {
                    action = Some(PanelAction::AdaptTemplate(loaded.clone()));
                    ui.close();
                }
            });
        }
        TapeMatch::Unconfirmed(msg) => {
            note(ui, &p, |ui| {
                ui.add(egui::Label::new(RichText::new(msg).color(p.warn)).wrap());
            });
        }
        TapeMatch::Unknown => {}
    }
    let stopped = panel
        .summary
        .as_ref()
        .is_some_and(|s| s.state_level == Level::Error);
    if tape.needs_confirmation
        && !stopped
        && ui
            .button(format!("{}  Confirm loaded tape…", icon::SCROLL))
            .on_hover_text("The printer reports no cassette details: pick the loaded tape")
            .clicked()
    {
        let width = panel.probe().and_then(|s| s.loaded_width_mm);
        let target = template_cassette(editor.template()).unwrap_or_default();
        panel.confirm = Some(ConfirmTapeDialog::new(name.to_owned(), width, &target));
        ui.close();
    }
    action
}

/// Frames a warning note.
fn note(ui: &mut Ui, p: &theme::Palette, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(p.warn_fill)
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Menus lay out justified, which would space out wrapped text.
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), add);
        });
}

/// Returns `Session open, 3 labels, last label in printer`; `None` without
/// session or waiting label.
pub fn session_text(info: &SessionInfo) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(s) = &info.session {
        parts.push("Session open".to_owned());
        parts.push(format!(
            "{} label{}",
            s.labels_printed,
            if s.labels_printed == 1 { "" } else { "s" }
        ));
    }
    if info.chain_open {
        parts.push(if info.session.is_some() {
            "last label in printer".to_owned()
        } else {
            "Last label waits in printer".to_owned()
        });
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn session_rows(ui: &mut Ui, ctx: &egui::Context, panel: &mut PrinterPanel, tape: &TapeSummary) {
    let p = theme::current(ui);
    let info = tape.session.clone();
    match info.as_ref().and_then(session_text) {
        Some(text) => {
            ui.label(text);
        }
        None => {
            ui.label(RichText::new("No session").color(p.text_weak));
        }
    }
    if info.as_ref().is_some_and(|i| i.session.is_some()) {
        session_buttons(ui, ctx, panel);
    }
    if let Some(t) = &panel.task {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(&t.label);
        });
    }
}

/// Shows "Finish" and "Finish later" for an open session.
pub fn session_buttons(ui: &mut Ui, ctx: &egui::Context, panel: &mut PrinterPanel) {
    let busy = panel.task.is_some();
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!busy, egui::Button::new("Finish"))
            .on_hover_text(
                "Cut the last label, end the session; a blank stays in the printer as lead-in",
            )
            .clicked()
        {
            panel.finish(ctx, false);
        }
        if ui
            .add_enabled(!busy, egui::Button::new("Finish later"))
            .on_hover_text(
                "End the session, keep the last label in the printer: the next print cuts it",
            )
            .clicked()
        {
            panel.finish(ctx, true);
        }
    });
}

fn printers_list(ui: &mut Ui, panel: &mut PrinterPanel) {
    let p = theme::current(ui);
    theme::section_heading(ui, "Printers");
    if let Some(e) = &panel.config_error {
        ui.add(egui::Label::new(RichText::new(e).color(p.error_text)).wrap());
    }
    let names: Vec<(String, String, PrinterKind)> = panel
        .config
        .printers
        .iter()
        .map(|(n, e)| (n.clone(), e.uri().to_owned(), e.kind()))
        .collect();
    if names.is_empty() {
        ui.label(RichText::new("No printers configured").color(p.text_weak));
    }
    let default = panel.config.default_printer.clone();
    let mut pick = None;
    for (name, uri, kind) in &names {
        let selected = panel.selected.as_ref() == Some(name);
        let star = if default.as_ref() == Some(name) {
            format!("  {}", icon::STAR)
        } else {
            String::new()
        };
        let r = ui
            .add(
                egui::Button::selectable(selected, format!("{name}{star}"))
                    .shortcut_text(RichText::new(short_uri(uri)).small()),
            )
            .on_hover_text({
                let kind = match kind {
                    PrinterKind::Ptouch => "P-touch",
                    PrinterKind::Page => "Page printer",
                };
                if star.is_empty() {
                    format!("{kind}: {uri}")
                } else {
                    format!("{kind}: {uri}\nDefault printer")
                }
            });
        if r.clicked() {
            pick = Some(name.clone());
        }
    }
    if let Some(name) = pick {
        panel.select(Some(name));
    }
    ui.horizontal(|ui| {
        if ui.button(format!("{}  Add printer…", icon::PLUS)).clicked() {
            panel.add = Some(AddPrinterDialog::default());
            ui.close();
        }
        let sel = panel.selected.clone();
        let is_default = sel.is_some() && sel == default;
        if ui
            .add_enabled(
                sel.is_some() && !is_default,
                egui::Button::new("Set default"),
            )
            .on_hover_text("Default printer of the CLI, MCP server and new sessions")
            .clicked()
            && let Some(name) = &sel
        {
            set_default(panel, name);
        }
        if ui
            .add_enabled(sel.is_some(), egui::Button::new("Remove"))
            .on_hover_text("Remove the selected printer from the configuration")
            .clicked()
            && let Some(name) = &sel
        {
            match stripsmith_app::remove_printer(name) {
                Ok(()) => {
                    panel.selected = None;
                    panel.reload_config();
                    let next = panel.default_choice();
                    panel.select(next);
                }
                Err(e) => panel.config_error = Some(e.to_string()),
            }
        }
    });
}

fn set_default(panel: &mut PrinterPanel, name: &str) {
    let result = Config::load().and_then(|mut c| {
        c.default_printer = Some(name.to_owned());
        c.save()
    });
    match result {
        Ok(()) => panel.reload_config(),
        Err(e) => panel.config_error = Some(e.to_string()),
    }
}

/// Shortens a URI for the printer list: host or file name.
fn short_uri(uri: &str) -> String {
    let rest = uri.split_once("://").map_or(uri, |(_, r)| r);
    if uri.starts_with("file://") {
        return rest.rsplit('/').next().unwrap_or(rest).to_owned();
    }
    rest.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use stripsmith_app::{CheckState, PtouchTarget};
    use stripsmith_model::Color;
    use stripsmith_printer::ProbeSource;

    fn report(probe: Option<ProbeResult>) -> StatusUpdate {
        StatusUpdate {
            printer: "p".into(),
            result: Ok(StatusReport::Ptouch(PtouchStatus {
                target: PtouchTarget {
                    name: "p".into(),
                    uri: "file:///tmp/x.bin".parse().unwrap(),
                    device: stripsmith_model::PT_P750W_ID.into(),
                },
                probe: Ok(probe),
                state: PrinterStateFile::default(),
                products: Vec::new(),
                model: None,
                warnings: Vec::new(),
            })),
            at: Instant::now(),
        }
    }

    fn evaluate_ptouch_update(
        update: Option<&StatusUpdate>,
        t: &Template,
        catalogue: &[TapeProduct],
    ) -> Summary {
        evaluate(update, PrinterKind::Ptouch, t, catalogue)
    }

    #[test]
    fn evaluates_match_mismatch_and_stop() {
        let t = stripsmith_app::new_template("t", 12.0, 180).unwrap();
        let mut probe = ProbeResult::new(PrinterState::Idle, ProbeSource::Snmp);
        probe.loaded_tape = Some(Cassette::laminated(12.0, Color::White, Color::Black));
        probe.loaded_width_mm = Some(12.0);
        let s = evaluate_ptouch_update(Some(&report(Some(probe.clone()))), &t, &[]);
        assert_eq!(
            (s.level, s.tape_match().clone()),
            (Level::Ok, TapeMatch::Match)
        );

        // Another print width: red.
        probe.loaded_tape = Some(Cassette::laminated(9.0, Color::Yellow, Color::Black));
        probe.loaded_width_mm = Some(9.0);
        let s = evaluate_ptouch_update(Some(&report(Some(probe.clone()))), &t, &[]);
        assert_eq!(s.level, Level::Error);
        let TapeMatch::Mismatch { switch_to, .. } = s.tape_match().clone() else {
            panic!("mismatch expected");
        };
        assert_eq!(switch_to, "Switch tape to 12 mm laminated, black on white");
        let c = s.checks().unwrap();
        assert_eq!(
            (c.width.state, c.colour.state),
            (CheckState::Wrong, CheckState::Wrong)
        );

        // Same width, other colour: amber.
        probe.loaded_tape = Some(Cassette::laminated(12.0, Color::Yellow, Color::Black));
        probe.loaded_width_mm = Some(12.0);
        let s = evaluate_ptouch_update(Some(&report(Some(probe.clone()))), &t, &[]);
        assert_eq!(s.level, Level::Warn);
        assert!(matches!(s.tape_match(), TapeMatch::Mismatch { .. }));

        probe.state = PrinterState::Stopped;
        probe.reasons = vec!["cover-open".into()];
        let s = evaluate_ptouch_update(Some(&report(Some(probe))), &t, &[]);
        assert_eq!(
            (s.level, s.state.as_str()),
            (Level::Error, "Stopped: cover open")
        );

        let s = evaluate_ptouch_update(Some(&report(None)), &t, &[]);
        assert!(s.tape().unwrap().needs_confirmation);
        assert_eq!(s.tape_match(), &TapeMatch::Unknown);
    }

    #[test]
    fn session_texts() {
        let open = SessionInfo {
            session: Some(Session {
                started_at: String::new(),
                labels_printed: 3,
                jobs: 1,
            }),
            chain_open: true,
        };
        assert_eq!(
            session_text(&open).unwrap(),
            "Session open, 3 labels, last label in printer"
        );
        let none = SessionInfo {
            session: None,
            chain_open: false,
        };
        assert!(session_text(&none).is_none());
        assert_eq!(short_uri("file:///tmp/a/dump.bin"), "dump.bin");
        assert_eq!(short_uri("tcp://host:9100"), "host:9100");
    }
}
