//! Printer operations: status, loaded tape, sessions and printing.
//!
//! Each operation resolves the printer by name or URI, takes the printer
//! lock where it changes state, and returns a structured outcome. Warnings
//! collected before a failing step are dropped with the error.

use std::borrow::Cow;

use serde::Serialize;
use stripsmith_model::{
    Cassette, Color, DeviceProfile, Material, MaterialType, Severity, TapeFamily, TapeMedia,
    TapeMismatch, TapeProduct, Template, device_profile, page_display_name, validate, widths_match,
};
use stripsmith_printer::error::{Mm, describe_reasons};
use stripsmith_printer::{
    BrotherPt, CutMode, Error as PrinterError, JobOptions, Label, PageCapabilities, Printer,
    PrinterState, ProbeResult, page_capabilities,
};
use stripsmith_render::{RenderedLabel, Renderer, Resources};

use crate::data::Row;
use crate::error::{AppError, Failure, Result};
use crate::issue::{Issue, Note, Warning, row_tag};
use crate::model::{
    DetectedModel, UnsupportedModel, detect_model, effective_profile, mismatch_warning,
};
use crate::page_print::{PageJob, SHEET_ALLOCATOR, print_page};
use crate::state::{ConfirmedTape, PrinterStateFile, PrinterStore, Session, now_utc};
use crate::tapes::tape_products;
use crate::target::{PageTarget, PtouchTarget, Target, open, resolve};

fn session_missing(name: &str) -> AppError {
    AppError::Session(format!(
        "Missing session for printer `{name}`: run `stripsmith start` or use `stripsmith auto`"
    ))
}

/// Formats a confirmed tape as `12 mm laminated, black on white (confirmed …)`.
pub fn describe_tape(t: &ConfirmedTape) -> String {
    format!(
        "{} mm {}, {} on {} (confirmed {})",
        Mm(t.width_mm),
        t.media,
        t.text_color,
        t.tape_color,
        t.confirmed_at
    )
}

/// Returns the cassette of a confirmed tape.
pub fn confirmed_spec(t: &ConfirmedTape) -> Cassette {
    Cassette {
        size: t.width_mm,
        material: Material {
            r#type: t.media.clone(),
            color: t.tape_color.clone(),
            text_color: t.text_color.clone(),
        },
    }
}

/// Formats a cassette as `12 mm laminated, black on white`.
pub fn describe_spec(t: &Cassette) -> String {
    let m = &t.material;
    format!(
        "{} mm {}, {} on {}",
        Mm(t.size),
        m.r#type,
        m.text_color,
        m.color
    )
}

/// Warns when the detected tape and the confirmed tape of the same width
/// disagree; the detected one wins.
fn conflict_warning(detected: &Cassette, state: &PrinterStateFile) -> Option<Warning> {
    let confirmed = state.tape.as_ref()?;
    let spec = confirmed_spec(confirmed);
    let same = widths_match(spec.size, detected.size) && spec.material == detected.material;
    (!same).then(|| {
        Warning::new(
            "tape",
            format!(
                "Detected {} differs from confirmed {}: using detected tape",
                describe_spec(detected),
                describe_spec(&spec)
            ),
        )
    })
}

// ---- probing -----------------------------------------------------------

/// Probes and refuses a stopped or blocked printer. `None`: no status
/// channel (`file://`).
fn probe_ready(
    printer: &mut BrotherPt,
    warnings: &mut Vec<Warning>,
) -> Result<Option<ProbeResult>> {
    let Some(status) = printer.probe()? else {
        return Ok(None);
    };
    let blocking = status.blocking_reasons();
    if status.state == PrinterState::Stopped || !blocking.is_empty() {
        return Err(PrinterError::Stopped {
            reasons: if blocking.is_empty() {
                status.reasons
            } else {
                blocking
            },
        }
        .into());
    }
    let w = status.warning_reasons();
    if !w.is_empty() {
        warnings.push(Warning::new(
            "printer",
            format!("Printer reports {}", describe_reasons(&w)),
        ));
    }
    Ok(Some(status))
}

/// Probes like [`probe_ready`] and switches the driver to the model the
/// printer reports, warning when it differs from the configured one.
/// Refuses a model the printer tables lack.
fn probe_model(
    printer: &mut BrotherPt,
    warnings: &mut Vec<Warning>,
) -> Result<Option<ProbeResult>> {
    let status = probe_ready(printer, warnings)?;
    let configured = printer.profile().clone();
    let profile = effective_profile(&configured, status.as_ref(), warnings)
        .map_err(AppError::UnsupportedModel)?;
    if profile.id != configured.id {
        printer.set_profile(profile);
    }
    Ok(status)
}

/// Returns the detected width, warning when the probe cannot tell.
fn detected_width(status: Option<&ProbeResult>, warnings: &mut Vec<Warning>) -> Option<f64> {
    match status {
        None => {
            warnings.push(Warning::new(
                "tape",
                "Cannot detect tape width: no status channel, width check skipped",
            ));
            None
        }
        Some(s) => {
            if s.loaded_width_mm.is_none() {
                warnings.push(Warning::new(
                    "tape",
                    "Cannot detect tape width: width check skipped",
                ));
            }
            s.loaded_width_mm
        }
    }
}

/// Clears an open chain when the tape width changed, since the printer
/// cannot cut the last label once the tape is out.
fn check_chain_swap(
    state: &mut PrinterStateFile,
    status: Option<&ProbeResult>,
    warnings: &mut Vec<Warning>,
) {
    let detected = status.and_then(|s| s.loaded_width_mm);
    // A tube and a flat tape of one width (9 mm) are a swap too.
    let family_changed = match (
        &state.chain_media,
        status.and_then(|s| s.loaded_tape.as_ref()),
    ) {
        (Some(was), Some(now)) => was.family() != now.material.r#type.family(),
        _ => false,
    };
    if let (true, Some(was), Some(now)) = (state.chain_open, state.chain_tape_width_mm, detected)
        && (!widths_match(was, now) || family_changed)
    {
        warnings.push(Warning::new(
            "tape",
            format!(
                "Tape changed with label in printer: last label on {} mm tape uncut",
                Mm(was)
            ),
        ));
        state.chain_open = false;
        state.chain_tape_width_mm = None;
        state.chain_media = None;
    }
}

fn confirmed_for(state: &PrinterStateFile, width: f64) -> Option<&ConfirmedTape> {
    state
        .tape
        .as_ref()
        .filter(|t| widths_match(t.width_mm, width))
}

// ---- status and tape ---------------------------------------------------

/// Printer state as seen by [`status`], per printer kind.
#[derive(Debug)]
pub enum StatusReport {
    Ptouch(PtouchStatus),
    Page(PageStatus),
}

impl StatusReport {
    /// Returns the printer name (configuration name or sanitized URI).
    pub fn name(&self) -> &str {
        match self {
            Self::Ptouch(r) => &r.target.name,
            Self::Page(r) => &r.target.name,
        }
    }

    pub fn warnings(&self) -> &[Warning] {
        match self {
            Self::Ptouch(r) => &r.warnings,
            Self::Page(_) => &[],
        }
    }

    /// Returns the P-touch report; a page printer fails with
    /// `[print error]: Unsupported <what> on page printer `name``.
    pub fn into_ptouch(self, what: &str) -> Result<PtouchStatus> {
        match self {
            Self::Ptouch(r) => Ok(r),
            Self::Page(r) => Err(AppError::Print(format!(
                "Unsupported {what} on page printer `{}`",
                r.target.name
            ))),
        }
    }
}

/// State of a P-touch printer as seen by [`status`].
#[derive(Debug)]
pub struct PtouchStatus {
    pub target: PtouchTarget,
    /// Probe answer; `Ok(None)` when the connection has no status channel.
    /// A probe failure does not hide the local state.
    pub probe: std::result::Result<Option<ProbeResult>, PrinterError>,
    /// Confirmed tape, open chain and session from the state file.
    pub state: PrinterStateFile,
    /// Catalogue products that hold the detected tape.
    pub products: Vec<TapeProduct>,
    /// Model the printer reports; `None` without probe answer or when the
    /// answer names no model.
    pub model: Option<std::result::Result<DetectedModel, UnsupportedModel>>,
    /// Catalogue problems, detected/confirmed tape conflicts and a
    /// detected model other than the configured one.
    pub warnings: Vec<Warning>,
}

impl PtouchStatus {
    /// Returns the profile printing uses: the detected model's, else the
    /// configured one. `None` for an unsupported model.
    pub fn profile(&self) -> Option<DeviceProfile> {
        match &self.model {
            Some(Ok(d)) => d.profile(),
            Some(Err(_)) => None,
            None => device_profile(&self.target.device),
        }
    }
}

/// State of a page printer as seen by [`status`].
#[derive(Debug)]
pub struct PageStatus {
    pub target: PageTarget,
    /// Capabilities the printer reports: state, reasons, model, media.
    pub capabilities: std::result::Result<PageCapabilities, PrinterError>,
}

impl PageStatus {
    /// Returns the loaded paper sizes (`media-ready`) by display name
    /// (`A4`), else by PWG name; empty when the printer cannot be read or
    /// reports none.
    pub fn loaded_media(&self) -> Vec<String> {
        let Ok(caps) = &self.capabilities else {
            return Vec::new();
        };
        let mut out: Vec<String> = Vec::new();
        let names = caps.media_ready.iter().cloned().chain(
            caps.media_col_ready
                .iter()
                .filter_map(|c| c.size_name.clone()),
        );
        for name in names {
            let shown = page_display_name(&name).unwrap_or(name);
            if !out.contains(&shown) {
                out.push(shown);
            }
        }
        out
    }
}

/// Probes the printer and reads its local state without taking the lock.
/// A page printer reports its capabilities; it has no local state.
pub fn status(printer: Option<&str>) -> Result<StatusReport> {
    match resolve(printer, None)? {
        Target::Ptouch(target) => ptouch_status(target).map(StatusReport::Ptouch),
        Target::Page(target) => Ok(StatusReport::Page(PageStatus {
            capabilities: page_capabilities(&target.uri),
            target,
        })),
    }
}

fn ptouch_status(target: PtouchTarget) -> Result<PtouchStatus> {
    let state = PrinterStore::unlocked(&target.name).load()?;
    let mut driver = open(&target)?;
    let probe = driver.probe();
    let mut warnings = Vec::new();
    let model = match &probe {
        Ok(Some(p)) => detect_model(p).transpose(),
        _ => None,
    };
    if let Some(Ok(d)) = &model {
        warnings.extend(mismatch_warning(driver.profile(), d));
    }
    let mut products = Vec::new();
    if let Ok(Some(tape)) = probe
        .as_ref()
        .map(|p| p.as_ref().and_then(|s| s.loaded_tape.as_ref()))
    {
        warnings.extend(conflict_warning(tape, &state));
        match tape_products() {
            Ok(c) => products = c.matching(tape).cloned().collect(),
            Err(e) => warnings.push(Warning::new(
                "tape",
                format!("Cannot read tape catalogue: {}", strip_code(&e.to_string())),
            )),
        }
    }
    Ok(PtouchStatus {
        target,
        probe,
        state,
        products,
        model,
        warnings,
    })
}

/// Removes a leading `[error code]: ` for nesting one message in another.
pub(crate) fn strip_code(msg: &str) -> &str {
    match msg.strip_prefix('[').and_then(|m| m.split_once("]: ")) {
        Some((_, rest)) => rest,
        None => msg,
    }
}

/// Returns the lowercase name of a printer state, as shown to users.
pub fn state_name(state: PrinterState) -> &'static str {
    match state {
        PrinterState::Idle => "idle",
        PrinterState::Processing => "processing",
        PrinterState::Stopped => "stopped",
        PrinterState::Unknown => "unknown",
    }
}

/// Returns the tape the user confirmed for the printer.
pub fn tape_show(printer: Option<&str>) -> Result<Option<ConfirmedTape>> {
    let target = resolve(printer, None)?.into_ptouch("tape")?;
    Ok(PrinterStore::unlocked(&target.name).load()?.tape)
}

/// Loaded tape of a printer as its status reports it, for adapting a
/// template to the printer.
#[derive(Debug, Clone, PartialEq)]
pub enum PrinterTape {
    /// Width, type and colours known: detected from the status block, or
    /// confirmed for the reported width (for any width when the printer
    /// reports none).
    Known { spec: Cassette, source: TapeSource },
    /// The printer reports only a width, and no tape of that width is
    /// confirmed.
    WidthOnly(f64),
    /// The printer reports no tape, and none is confirmed.
    Unknown,
}

/// Returns the device profile and the loaded tape of `report`, for adapting
/// a template to the printer. Fails with [`AppError::PrinterUnavailable`]
/// when the probe failed or the printer is stopped, and with
/// [`AppError::UnsupportedModel`] for a model the printer tables lack.
pub fn printer_tape(report: &PtouchStatus) -> Result<(DeviceProfile, PrinterTape)> {
    let name = &report.target.name;
    let probe = match &report.probe {
        Ok(p) => p.as_ref(),
        Err(e) => {
            return Err(AppError::PrinterUnavailable {
                headline: format!("Cannot reach `{name}`"),
                detail: Some(strip_code(&e.to_string()).to_owned()),
            });
        }
    };
    if let Some(p) = probe {
        let blocking = p.blocking_reasons();
        if p.state == PrinterState::Stopped || !blocking.is_empty() {
            let reasons = if blocking.is_empty() {
                &p.reasons
            } else {
                &blocking
            };
            return Err(AppError::PrinterUnavailable {
                headline: format!("Stopped printer `{name}`"),
                detail: (!reasons.is_empty()).then(|| describe_reasons(reasons)),
            });
        }
    }
    if let Some(Err(m)) = &report.model {
        return Err(AppError::UnsupportedModel(m.clone()));
    }
    let profile = report
        .profile()
        .ok_or_else(|| AppError::Config(format!("Unknown device `{}`", report.target.device)))?;
    let width = probe.and_then(|p| p.loaded_width_mm);
    let tape = match (probe.and_then(|p| p.loaded_tape.as_ref()), width) {
        (Some(t), _) => PrinterTape::Known {
            spec: t.clone(),
            source: TapeSource::Detected,
        },
        (None, Some(w)) => match confirmed_for(&report.state, w) {
            Some(c) => PrinterTape::Known {
                spec: Cassette {
                    size: w,
                    ..confirmed_spec(c)
                },
                source: TapeSource::Confirmed,
            },
            None => PrinterTape::WidthOnly(w),
        },
        (None, None) => match &report.state.tape {
            Some(c) => PrinterTape::Known {
                spec: confirmed_spec(c),
                source: TapeSource::Confirmed,
            },
            None => PrinterTape::Unknown,
        },
    };
    Ok((profile, tape))
}

/// Loaded tape to confirm. Absent values come from `product`, else
/// `template_tape`, else the detected tape and width, else the defaults:
/// laminated, black on white.
#[derive(Debug, Clone, Default)]
pub struct TapeSetRequest {
    pub width_mm: Option<f64>,
    pub media: Option<MaterialType>,
    pub tape_color: Option<Color>,
    pub text_color: Option<Color>,
    /// Target tape of a template; supplies media and colours, and the width
    /// when the printer reports none.
    pub template_tape: Option<Cassette>,
    /// Catalogue product code (e.g. `TZe-241`); supplies width, media and
    /// colours.
    pub product: Option<String>,
}

/// Result of [`tape_set`].
#[derive(Debug, Clone, Serialize)]
pub struct TapeSetOutcome {
    pub tape: ConfirmedTape,
    pub warnings: Vec<Warning>,
}

/// Returns the catalogue product with `code`, ignoring case.
pub fn find_product(code: &str) -> Result<TapeProduct> {
    tape_products()?.find(code).cloned().ok_or_else(|| {
        AppError::usage(format!(
            "Unknown tape product `{code}`: see `stripsmith tapes list`"
        ))
    })
}

/// Stores the loaded tape for the printer. Refuses a width that differs
/// from the detected one.
pub fn tape_set(
    printer: Option<&str>,
    req: TapeSetRequest,
) -> std::result::Result<TapeSetOutcome, Failure> {
    let mut warnings = Vec::new();
    match tape_set_into(printer, req, &mut warnings) {
        Ok(tape) => Ok(TapeSetOutcome { tape, warnings }),
        Err(e) => Err(Failure::from_warnings(e, warnings)),
    }
}

fn tape_set_into(
    printer: Option<&str>,
    req: TapeSetRequest,
    warnings: &mut Vec<Warning>,
) -> Result<ConfirmedTape> {
    let target = resolve(printer, None)?.into_ptouch("tape")?;
    let product = req.product.as_deref().map(find_product).transpose()?;
    let store = PrinterStore::lock(&target.name)?;
    let mut state = store.load()?;
    let mut driver = open(&target)?;
    let requested_width = req.width_mm.or(product.as_ref().map(|p| p.width_mm));
    let status = match probe_ready(&mut driver, warnings) {
        Ok(status) => status,
        // The width of a stopped printer is unknown; storing a fallback
        // would confirm a tape nobody read.
        Err(AppError::Printer(PrinterError::Stopped { reasons })) if requested_width.is_none() => {
            return Err(AppError::TapeRead(format!(
                "Cannot read tape width: printer stopped ({})",
                describe_reasons(&reasons)
            )));
        }
        Err(e) => return Err(e),
    };
    let detected = status.as_ref().and_then(|s| s.loaded_width_mm);
    let detected_tape = status.as_ref().and_then(|s| s.loaded_tape.clone());
    let base = product
        .as_ref()
        .map(TapeProduct::spec)
        .or_else(|| req.template_tape.clone())
        .or_else(|| detected_tape.clone());
    let base = base.as_ref();
    let width_mm = match (requested_width, detected) {
        (Some(w), Some(d)) if !widths_match(w, d) => {
            return Err(AppError::Tape(format!(
                "Expected {} mm tape, loaded {} mm",
                Mm(w),
                Mm(d)
            )));
        }
        (Some(w), _) => w,
        (None, Some(d)) => d,
        (None, None) => match base {
            Some(t) => t.size,
            None => {
                return Err(AppError::usage(
                    "Missing --width: printer reports no tape width",
                ));
            }
        },
    };
    if let (None, Some(t)) = (requested_width, req.template_tape.as_ref())
        && !widths_match(t.size, width_mm)
    {
        return Err(AppError::Tape(format!(
            "Expected {} mm tape, loaded {} mm",
            Mm(t.size),
            Mm(width_mm)
        )));
    }
    let tape = ConfirmedTape {
        width_mm,
        media: req.media.unwrap_or_else(|| {
            base.map_or_else(MaterialType::default, |t| t.material.r#type.clone())
        }),
        tape_color: req
            .tape_color
            .unwrap_or_else(|| base.map_or(Color::White, |t| t.material.color.clone())),
        text_color: req
            .text_color
            .unwrap_or_else(|| base.map_or(Color::Black, |t| t.material.text_color.clone())),
        confirmed_at: now_utc(),
    };
    state.tape = Some(tape.clone());
    if let Some(d) = &detected_tape {
        warnings.extend(conflict_warning(d, &state));
    }
    store.save(&state)?;
    Ok(tape)
}

// ---- start / finish ----------------------------------------------------

/// Tape found at session start.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DetectedTape {
    /// Width, media and colours read from the printer's status block.
    Detected(Cassette),
    /// Detected width matches the confirmed tape.
    Confirmed(ConfirmedTape),
    /// Width detected, but media and colours not confirmed for it.
    Unconfirmed { width_mm: f64 },
}

/// Result of [`start`].
#[derive(Debug, Clone, Serialize)]
pub struct StartOutcome {
    /// Printer name (configuration name or sanitized URI).
    pub printer: String,
    /// Session that was already active; nothing else changed.
    pub already_active: Option<Session>,
    /// `None` when the printer cannot report the width.
    pub detected: Option<DetectedTape>,
    /// A label from an earlier session waits in the printer; the first
    /// label pushes it out and cuts it.
    pub chain_open: bool,
    pub warnings: Vec<Warning>,
}

/// Opens a print session. An active session stays as it is. Page printers
/// have no sessions: they refuse with [`AppError::Print`].
pub fn start(printer: Option<&str>) -> std::result::Result<StartOutcome, Failure> {
    let mut warnings = Vec::new();
    match start_into(printer, &mut warnings) {
        Ok(mut out) => {
            out.warnings = warnings;
            Ok(out)
        }
        Err(e) => Err(Failure::from_warnings(e, warnings)),
    }
}

/// Runs [`start`]; the warnings go to `warnings`, not to the outcome.
fn start_into(printer: Option<&str>, warnings: &mut Vec<Warning>) -> Result<StartOutcome> {
    let target = resolve(printer, None)?.into_ptouch("session")?;
    let store = PrinterStore::lock(&target.name)?;
    let mut state = store.load()?;
    let mut out = StartOutcome {
        printer: target.name.clone(),
        already_active: None,
        detected: None,
        chain_open: false,
        warnings: Vec::new(),
    };
    if let Some(s) = &state.session {
        out.already_active = Some(s.clone());
        return Ok(out);
    }
    let mut driver = open(&target)?;
    let status = probe_model(&mut driver, warnings)?;
    let detected = detected_width(status.as_ref(), warnings);
    check_chain_swap(&mut state, status.as_ref(), warnings);
    let detected_tape = status.as_ref().and_then(|s| s.loaded_tape.clone());
    if let Some(t) = &detected_tape {
        warnings.extend(conflict_warning(t, &state));
    }
    out.detected = match detected_tape {
        Some(t) => Some(DetectedTape::Detected(t)),
        None => detected.map(|w| match confirmed_for(&state, w) {
            Some(t) => DetectedTape::Confirmed(t.clone()),
            None => DetectedTape::Unconfirmed { width_mm: w },
        }),
    };
    out.chain_open = state.chain_open;
    state.session = Some(Session {
        started_at: now_utc(),
        labels_printed: 0,
        jobs: 0,
    });
    store.save(&state)?;
    Ok(out)
}

/// What [`finish`] did with the last label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishAction {
    /// Cut the last label at its end with a chained blank page; the blank
    /// stays in the printer as lead-in of the next job.
    FedAndCut,
    /// Left the last label in the printer; the next job pushes it out.
    Deferred,
    /// No label waited in the printer, or the tape was swapped.
    Nothing,
}

/// Result of [`finish`].
#[derive(Debug, Clone, Serialize)]
pub struct FinishOutcome {
    pub printer: String,
    /// The session that ended.
    pub session: Session,
    pub action: FinishAction,
    pub warnings: Vec<Warning>,
}

/// Ends the session. Without `defer`, cuts a label left by a chained job
/// with a chained blank page that stays in the printer as lead-in; no chain
/// is open afterwards. Page printers refuse with [`AppError::Print`].
pub fn finish(printer: Option<&str>, defer: bool) -> std::result::Result<FinishOutcome, Failure> {
    let mut warnings = Vec::new();
    match finish_into(printer, defer, &mut warnings) {
        Ok(mut out) => {
            out.warnings = warnings;
            Ok(out)
        }
        Err(e) => Err(Failure::from_warnings(e, warnings)),
    }
}

/// Runs [`finish`]; the warnings go to `warnings`, not to the outcome.
fn finish_into(
    printer: Option<&str>,
    defer: bool,
    warnings: &mut Vec<Warning>,
) -> Result<FinishOutcome> {
    let target = resolve(printer, None)?.into_ptouch("session")?;
    let store = PrinterStore::lock(&target.name)?;
    let mut state = store.load()?;
    let session = state
        .session
        .clone()
        .ok_or_else(|| session_missing(&target.name))?;
    let mut action = FinishAction::Nothing;
    if state.chain_open && !defer {
        let mut driver = open(&target)?;
        let status = probe_model(&mut driver, warnings)?;
        detected_width(status.as_ref(), warnings);
        check_chain_swap(&mut state, status.as_ref(), warnings);
        if let (true, Some(width)) = (state.chain_open, state.chain_tape_width_mm) {
            let mut opts = JobOptions::new(width);
            // The media of the chained job selects the geometry (tube or
            // flat tape) of the finish page.
            opts.media = state
                .chain_media
                .clone()
                .or_else(|| {
                    status
                        .as_ref()
                        .and_then(|s| s.loaded_tape.as_ref())
                        .map(|t| t.material.r#type.clone())
                })
                .or_else(|| confirmed_for(&state, width).map(|t| t.media.clone()));
            let report = driver.finish(&opts)?;
            warnings.extend(report.warnings.iter().map(|w| Warning::new("printer", w)));
            state.chain_open = false;
            state.chain_tape_width_mm = None;
            state.chain_media = None;
            action = FinishAction::FedAndCut;
        }
    } else if state.chain_open {
        action = FinishAction::Deferred;
    }
    state.session = None;
    store.save(&state)?;
    Ok(FinishOutcome {
        printer: target.name,
        session,
        action,
        warnings: Vec::new(),
    })
}

// ---- loaded tape -------------------------------------------------------

/// Where the tape of a [`LoadedTape`] comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TapeSource {
    /// Read from the printer's status block.
    Detected,
    /// Confirmed by the user for the detected (or the template's) width.
    Confirmed,
    /// Neither detected nor confirmed: the template's tape at the detected
    /// width, so only the width is checked.
    Assumed,
}

/// Tape a print job is checked against.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LoadedTape {
    pub spec: Cassette,
    pub source: TapeSource,
    /// Media sent to the printer for its own check; for a tube template
    /// also its geometry.
    pub media: Option<MaterialType>,
}

/// Resolves the tape printing checks `template` against, from a probe
/// answer (`None`: no status channel) and the printer's state file. The
/// status block is the first source; the confirmed tape counts only
/// without one. Refuses with [`AppError::TapeUnconfirmed`] when the
/// template enforces media or colours, the printer reports only a width
/// and no tape of that width is confirmed; with `allow_tape_mismatch` it
/// warns instead and assumes the template's tape at that width. Fails
/// with the model's error for media other than horizontal
/// `brother_ptouch` tape.
pub fn loaded_tape(
    template: &Template,
    status: Option<&ProbeResult>,
    state: &PrinterStateFile,
    allow_tape_mismatch: bool,
    warnings: &mut Vec<Warning>,
) -> Result<LoadedTape> {
    let target = template.media.brother_tape()?;
    let (loaded, unconfirmed) = resolve_tape(target, status, state, warnings);
    match unconfirmed {
        Some(e) if !allow_tape_mismatch => Err(e),
        Some(_) => {
            warnings.push(Warning::new(
                "tape",
                format!(
                    "Unconfirmed tape colours for {} mm tape: colours not checked",
                    Mm(loaded.spec.size)
                ),
            ));
            Ok(loaded)
        }
        None => Ok(loaded),
    }
}

/// Resolves the loaded tape as [`loaded_tape`] does for the template's
/// `target` tape; the error is the refusal of unconfirmed colours, which an
/// override may skip.
fn resolve_tape(
    target: &TapeMedia,
    status: Option<&ProbeResult>,
    state: &PrinterStateFile,
    warnings: &mut Vec<Warning>,
) -> (LoadedTape, Option<AppError>) {
    let cassette = target.cassette();
    let detected = detected_width(status, warnings);
    let detected_tape = status.and_then(|s| s.loaded_tape.clone());
    let width = detected.unwrap_or(cassette.size);
    let confirmed = confirmed_for(state, width);
    let (spec, source, media) = match &detected_tape {
        Some(t) => {
            warnings.extend(conflict_warning(t, state));
            (
                t.clone(),
                TapeSource::Detected,
                Some(t.material.r#type.clone()),
            )
        }
        None => match confirmed {
            Some(t) => (
                Cassette {
                    size: width,
                    ..confirmed_spec(t)
                },
                TapeSource::Confirmed,
                Some(t.media.clone()),
            ),
            None => (
                Cassette {
                    size: width,
                    ..cassette.clone()
                },
                TapeSource::Assumed,
                None,
            ),
        },
    };
    // A tube template needs its media in the job for the tube geometry,
    // even when nothing detected or confirmed it.
    let material = &cassette.material.r#type;
    let media = media.or_else(|| (material.family() != TapeFamily::Tape).then(|| material.clone()));
    let m = &target.common.enforce.material;
    let enforces = m.r#type || m.color || m.text_color;
    let width_ok = widths_match(width, cassette.size);
    // Colours unknown, not known to be wrong: the same override as an
    // attribute mismatch lets the print proceed.
    let unconfirmed = (detected_tape.is_none()
        && detected.is_some()
        && confirmed.is_none()
        && enforces
        && width_ok)
        .then(|| {
            AppError::TapeUnconfirmed(format!(
                "Unconfirmed tape colours for {} mm tape: run `stripsmith tape set` or allow mismatch",
                Mm(width)
            ))
        });
    (
        LoadedTape {
            spec,
            source,
            media,
        },
        unconfirmed,
    )
}

/// Tape check of a template against a printer, without contacting it.
#[derive(Debug)]
pub struct TapeCheck {
    /// Loaded tape, or the refusal of [`loaded_tape`] without override.
    pub loaded: Result<LoadedTape>,
    /// Model validation against the loaded tape (with unconfirmed colours,
    /// the template's tape at the detected width). Error severity refuses
    /// the job; `tape_attribute_mismatch` refuses it without override.
    pub issues: Vec<Issue>,
    pub warnings: Vec<Warning>,
    /// Width, type and colour of the loaded tape, one result each.
    pub checks: TapeChecks,
}

/// Result of one tape check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    /// The loaded tape satisfies the template.
    Ok,
    /// The loaded tape differs. A width refuses the print; type and colour
    /// refuse it unless the print allows tape mismatches.
    Wrong,
    /// Enforced, but the printer reports only a width and nothing is
    /// confirmed; refuses unless the print allows tape mismatches.
    Unconfirmed,
    /// The template does not enforce it.
    NotChecked,
    /// The loaded tape is unknown (no status channel); printing does not
    /// check it.
    Unknown,
}

/// One tape check with its explanation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TapeCheckRow {
    pub state: CheckState,
    /// Template and loaded values, or the mismatch and what to switch to.
    pub detail: String,
}

/// Tape checks of a template against the loaded tape: print width
/// (refuses), type and colour (refuse unless overridden), and the
/// printer's resolution (warns only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TapeChecks {
    pub width: TapeCheckRow,
    /// Media: laminated, fabric, heat-shrink tube, …
    pub media: TapeCheckRow,
    /// Tape and text colour.
    pub colour: TapeCheckRow,
    /// Template resolution against the printer's: [`CheckState::Ok`] or
    /// [`CheckState::Wrong`]. A difference never refuses the print; the
    /// label prints at the printer's resolution.
    pub resolution: TapeCheckRow,
}

impl TapeChecks {
    /// Returns the checks of the template's `target` tape against `loaded`
    /// on `profile`. `unconfirmed`: the printer reports only a width and
    /// the colours refuse printing until confirmed.
    fn new(
        target: &TapeMedia,
        profile: &DeviceProfile,
        loaded: &LoadedTape,
        width_known: bool,
        unconfirmed: bool,
    ) -> Self {
        let enforce = &target.common.enforce;
        let resolution = target.common.resolution;
        let cassette = target.cassette();
        let l = &loaded.spec;
        let attrs_known = loaded.source != TapeSource::Assumed;
        let mismatches = enforce.mismatches(profile, &cassette, l);
        let switch = enforce.describe_target(&cassette);
        let row = |state, detail: String| TapeCheckRow { state, detail };
        let wrong = |pick: &dyn Fn(&TapeMismatch) -> bool, suffix: &str| {
            let lines: Vec<String> = mismatches
                .iter()
                .filter(|m| pick(m))
                .map(ToString::to_string)
                .collect();
            (!lines.is_empty())
                .then(|| format!("{}: switch to {switch} tape{suffix}", lines.join("; ")))
        };
        let width = if !width_known {
            row(
                CheckState::Unknown,
                "Unknown loaded tape width: checked by the printer only".to_owned(),
            )
        } else {
            match wrong(&|m| matches!(m, TapeMismatch::Size { .. }), "") {
                Some(d) => row(CheckState::Wrong, d),
                None => row(
                    CheckState::Ok,
                    format!(
                        "Template {} mm, loaded {} mm: same print width",
                        Mm(cassette.size),
                        Mm(l.size)
                    ),
                ),
            }
        };
        let attribute = |enforced: bool,
                         what: &str,
                         pick: &dyn Fn(&TapeMismatch) -> bool,
                         template_value: String,
                         loaded_value: String| {
            if !enforced {
                row(
                    CheckState::NotChecked,
                    format!("Template does not enforce {what}"),
                )
            } else if unconfirmed {
                row(
                    CheckState::Unconfirmed,
                    format!(
                        "Unconfirmed {what} of loaded tape: confirm the tape or allow mismatch"
                    ),
                )
            } else if !attrs_known {
                row(
                    CheckState::Unknown,
                    format!("Unknown {what} of loaded tape: not checked"),
                )
            } else {
                match wrong(pick, " or allow mismatch") {
                    Some(d) => row(CheckState::Wrong, d),
                    None => row(
                        CheckState::Ok,
                        format!("Template {template_value}, loaded {loaded_value}"),
                    ),
                }
            }
        };
        let colours = |t: &Cassette| format!("{} on {}", t.material.text_color, t.material.color);
        let resolution = if resolution == profile.dpi() {
            row(
                CheckState::Ok,
                format!("Template {resolution} dpi, printer {} dpi", profile.dpi()),
            )
        } else {
            row(
                CheckState::Wrong,
                format!(
                    "Template designed for {resolution} dpi, printer prints at {} dpi",
                    profile.dpi()
                ),
            )
        };
        Self {
            width,
            resolution,
            media: attribute(
                enforce.material.r#type,
                "type",
                &|m| matches!(m, TapeMismatch::MaterialType { .. }),
                cassette.material.r#type.to_string(),
                l.material.r#type.to_string(),
            ),
            colour: attribute(
                enforce.material.color || enforce.material.text_color,
                "colours",
                &|m| {
                    matches!(
                        m,
                        TapeMismatch::Color { .. } | TapeMismatch::TextColor { .. }
                    )
                },
                colours(&cassette),
                colours(l),
            ),
        }
    }
}

impl TapeCheck {
    /// Returns whether printing would refuse the job, with
    /// `allow_tape_mismatch` as in [`PrintOptions`]: an issue with error
    /// severity, or without override an unconfirmed tape or an attribute
    /// mismatch.
    pub fn refused(&self, allow_tape_mismatch: bool) -> bool {
        let tape_refused = match &self.loaded {
            Ok(_) => false,
            Err(e) => !(allow_tape_mismatch && e.is_overridable()),
        };
        tape_refused
            || crate::issue::has_errors(&self.issues)
            || (!allow_tape_mismatch && self.issues.iter().any(Issue::needs_tape_override))
    }

    /// Returns whether a refusal of the job goes away with
    /// `allow_tape_mismatch`, i.e. only overridable tape differences
    /// refuse it.
    pub fn needs_override(&self) -> bool {
        self.refused(false) && !self.refused(true)
    }
}

/// Checks `template` as [`print`] does before sending, for the printer's
/// device `profile`, from an earlier probe answer and state file (see
/// [`StatusReport`]). Rendering issues of data rows are not part of it.
/// Fails with the model's error for media other than horizontal
/// `brother_ptouch` tape.
pub fn tape_check(
    template: &Template,
    profile: &DeviceProfile,
    status: Option<&ProbeResult>,
    state: &PrinterStateFile,
) -> Result<TapeCheck> {
    let target = template.media.brother_tape()?;
    let mut warnings = Vec::new();
    let (loaded, unconfirmed) = resolve_tape(target, status, state, &mut warnings);
    let issues = validate(template, profile, Some(&loaded.spec))
        .into_iter()
        .map(Issue::from_validation)
        .collect();
    let width_known =
        loaded.source != TapeSource::Assumed || status.is_some_and(|s| s.loaded_width_mm.is_some());
    let checks = TapeChecks::new(target, profile, &loaded, width_known, unconfirmed.is_some());
    Ok(TapeCheck {
        loaded: unconfirmed.map_or(Ok(loaded), Err),
        issues,
        warnings,
        checks,
    })
}

// ---- print / auto ------------------------------------------------------

/// Template, resources and data rows of a print job.
pub struct PrintInput<'a> {
    pub template: Cow<'a, Template>,
    pub resources: Box<dyn Resources + 'a>,
    /// Asset paths the template references but the resources lack.
    pub missing_assets: Vec<String>,
    /// Rows as (1-based row number, row); one label each.
    pub rows: Vec<(usize, Row)>,
}

/// Options of [`print`].
#[derive(Debug, Clone, Default)]
pub struct PrintOptions {
    /// Device profile id; overrides the configured device of the printer.
    pub device: Option<String>,
    /// Disables half cuts between labels.
    pub no_half_cut: bool,
    /// Prints outside a session and ends the job with feed and cut.
    pub auto: bool,
    /// Prints in the open session, ends the job with feed and cut and ends
    /// the session; no finish page follows. Needs a session.
    pub finish: bool,
    /// Prints on the loaded tape although an enforced media or colour
    /// differs (`tape_attribute_mismatch`) or the colours are unconfirmed.
    /// Width and tube versus flat tape still refuse.
    pub allow_tape_mismatch: bool,
}

/// Whether the printer confirmed the end of the job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Completion {
    /// The printer went through processing back to idle.
    Confirmed,
    /// No status channel, or the job never showed as processing.
    Unconfirmed,
}

/// Job sent by [`print`], per printer kind.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PrintedJob {
    Tape(TapeJob),
    Page(PageJob),
}

impl PrintedJob {
    /// Returns the tape job; `None` for a page job.
    pub fn as_tape(&self) -> Option<&TapeJob> {
        match self {
            Self::Tape(j) => Some(j),
            Self::Page(_) => None,
        }
    }

    /// Returns the page job; `None` for a tape job.
    pub fn as_page(&self) -> Option<&PageJob> {
        match self {
            Self::Page(j) => Some(j),
            Self::Tape(_) => None,
        }
    }

    /// Returns the session the job ended (`finish` on a P-touch).
    pub fn ended_session(&self) -> Option<&Session> {
        match self {
            Self::Tape(j) => j.ended_session.as_ref(),
            Self::Page(_) => None,
        }
    }
}

/// Tape job sent to a P-touch by [`print`].
#[derive(Debug, Clone, Serialize)]
pub struct TapeJob {
    /// Whether the job ended with feed and cut (`auto` or `finish`): the
    /// last label is cut off.
    pub finished: bool,
    pub labels: usize,
    pub tape_width_mm: f64,
    pub completion: Completion,
    /// The session this job ended (`finish`), counters including the job.
    pub ended_session: Option<Session>,
}

/// Result of [`print`].
#[derive(Debug, Clone, Serialize)]
pub struct PrintOutcome {
    /// Warnings and template issues in the order they arose.
    pub notes: Vec<Note>,
    /// `None` when issues with error severity refused the job; nothing was
    /// sent then.
    pub job: Option<PrintedJob>,
}

impl PrintOutcome {
    pub fn warnings(&self) -> impl Iterator<Item = &Warning> {
        self.notes.iter().filter_map(|n| match n {
            Note::Warning(w) => Some(w),
            Note::Issue(_) => None,
        })
    }

    pub fn issues(&self) -> impl Iterator<Item = &Issue> {
        self.notes.iter().filter_map(|n| match n {
            Note::Issue(i) => Some(i),
            Note::Warning(_) => None,
        })
    }
}

struct Prepared {
    rendered: Vec<RenderedLabel>,
    template: Template,
    loaded: Cassette,
    /// Media of the detected or confirmed tape, sent to the printer for its
    /// own check; for a tube template also its geometry.
    media: Option<MaterialType>,
    status: Option<ProbeResult>,
}

fn push_warnings(notes: &mut Vec<Note>, warnings: Vec<Warning>) {
    notes.extend(warnings.into_iter().map(Note::Warning));
}

/// Checks all rows and renders them once none refuses the job. Returns
/// `None` when issues refuse it.
fn prepare(
    input: PrintInput<'_>,
    printer: &mut BrotherPt,
    state: &PrinterStateFile,
    allow_tape_mismatch: bool,
    renderer: &mut Renderer,
    notes: &mut Vec<Note>,
) -> Result<Option<Prepared>> {
    if input.rows.is_empty() {
        return Err(AppError::Data("Missing data rows".to_owned()));
    }
    let template = input.template.into_owned();

    let mut warnings = Vec::new();
    let status = probe_model(printer, &mut warnings)?;
    // After the probe: the detected model's geometry renders the labels.
    let profile = printer.profile().clone();
    let resolved = loaded_tape(
        &template,
        status.as_ref(),
        state,
        allow_tape_mismatch,
        &mut warnings,
    );
    push_warnings(notes, warnings);
    let LoadedTape {
        spec: loaded,
        media,
        ..
    } = resolved?;

    let mut ok = true;
    for path in &input.missing_assets {
        ok = false;
        notes.push(Note::Issue(Issue::missing_asset(path)));
    }
    let total = input.rows.len();
    let mut labels = Vec::with_capacity(total);
    for (n, row) in &input.rows {
        let label = renderer.scene(&template, row, &profile, input.resources.as_ref())?;
        for issue in &label.issues {
            ok &= issue.severity != Severity::Error;
            notes.push(Note::Issue(Issue::from_render(
                issue.clone(),
                row_tag(*n, total),
            )));
        }
        labels.push(label);
    }
    let issues: Vec<Issue> = validate(&template, &profile, Some(&loaded))
        .into_iter()
        .map(Issue::from_validation)
        .collect();
    // An overridden attribute mismatch stays in the notes as a warning.
    let refused = !ok
        || crate::issue::has_errors(&issues)
        || (!allow_tape_mismatch && issues.iter().any(Issue::needs_tape_override));
    notes.extend(issues.into_iter().map(Note::Issue));
    if refused {
        return Ok(None);
    }
    let rendered = labels
        .into_iter()
        .map(|label| renderer.rasterize(label))
        .collect::<std::result::Result<_, _>>()?;
    Ok(Some(Prepared {
        rendered,
        template,
        loaded,
        media,
        status,
    }))
}

/// Returns whether a job half-cuts between labels: the template's tape
/// asks for it, the `media` loaded takes it, `no_half_cut` is off and the
/// model has a half cutter. Warns when only the model stands in the way, so a template
/// made for another printer still prints, with full cuts.
pub fn half_cut_for(
    template: &Template,
    media: &MaterialType,
    profile: &DeviceProfile,
    no_half_cut: bool,
    warnings: &mut Vec<Warning>,
) -> bool {
    let asked = template.media.as_tape().is_some_and(TapeMedia::half_cut);
    let wanted = asked && media.supports_half_cut() && !no_half_cut;
    if wanted && !profile.supports_half_cut {
        warnings.push(Warning::new(
            "printer",
            format!(
                "Unsupported half cut on {}: full cuts between labels",
                profile.name
            ),
        ));
    }
    wanted && profile.supports_half_cut
}

/// Returns the printer warnings a job on the `loaded` tape carries before
/// any label is encoded: unconfirmed values of the model that apply to the
/// tape and cut (see [`stripsmith_printer::brother::job::job_warnings`]).
/// Options the model refuses give none here; printing reports them.
pub fn job_warnings(profile: &DeviceProfile, loaded: &LoadedTape, half_cut: bool) -> Vec<Warning> {
    let opts = JobOptions {
        cut: if half_cut {
            CutMode::HalfCut
        } else {
            CutMode::FullCut
        },
        media: loaded.media.clone(),
        ..JobOptions::new(loaded.spec.size)
    };
    stripsmith_printer::brother::job::job_warnings(profile, &opts)
        .unwrap_or_default()
        .into_iter()
        .map(|w| Warning::new("printer", w))
        .collect()
}

/// Prints all rows as one job, one label per row.
///
/// A page printer prints one page per row, or label sheets with one label
/// per row from the first cell on, as one IPP job, without session or tape
/// checks (see [`crate::page_print`]); `opts.finish` refuses it.
///
/// On a P-touch, in a session the job chains, so its last label waits in the printer; with `opts.auto` the job
/// needs no session and its last page feeds and cuts, with no finish page.
/// With `opts.finish` the job prints in the session, its last page feeds
/// and cuts, and the session ends.
///
/// `input` runs after the session check and before the printer probe, so a
/// missing session is reported before any template or data error.
///
/// A failure carries the notes gathered before it.
pub fn print<'a>(
    printer: Option<&str>,
    opts: &PrintOptions,
    renderer: &mut Renderer,
    input: impl FnOnce() -> Result<PrintInput<'a>>,
) -> std::result::Result<PrintOutcome, Failure> {
    let mut notes = Vec::new();
    match print_into(printer, opts, renderer, input, &mut notes) {
        Ok(job) => Ok(PrintOutcome { notes, job }),
        Err(e) => Err(Failure::new(e, notes)),
    }
}

/// Runs [`print`]; the notes go to `notes` as they arise, so they survive
/// an error.
fn print_into<'a>(
    printer: Option<&str>,
    opts: &PrintOptions,
    renderer: &mut Renderer,
    input: impl FnOnce() -> Result<PrintInput<'a>>,
    notes: &mut Vec<Note>,
) -> Result<Option<PrintedJob>> {
    match resolve(printer, opts.device.as_deref())? {
        Target::Ptouch(t) => {
            print_ptouch(&t, opts, renderer, input, notes).map(|j| j.map(PrintedJob::Tape))
        }
        Target::Page(t) => print_page(&t, opts, renderer, &SHEET_ALLOCATOR, input, notes)
            .map(|j| j.map(PrintedJob::Page)),
    }
}

/// Runs [`print`] on a P-touch.
fn print_ptouch<'a>(
    target: &PtouchTarget,
    opts: &PrintOptions,
    renderer: &mut Renderer,
    input: impl FnOnce() -> Result<PrintInput<'a>>,
    notes: &mut Vec<Note>,
) -> Result<Option<TapeJob>> {
    let store = PrinterStore::lock(&target.name)?;
    let mut state = store.load()?;
    match (&state.session, opts.auto, opts.finish) {
        (None, _, true) => {
            return Err(AppError::Session(format!(
                "Missing session for printer `{}`: nothing to finish, use `stripsmith auto`",
                target.name
            )));
        }
        (None, false, false) => return Err(session_missing(&target.name)),
        (Some(_), true, _) => {
            return Err(AppError::Session(format!(
                "Session active for printer `{}`: use `stripsmith print`",
                target.name
            )));
        }
        _ => {}
    }
    let input = input()?;
    if input.template.media.paper().is_some() {
        return Err(AppError::Print(format!(
            "Unsupported {} media on P-touch printer `{}`: choose a page printer",
            input.template.media.type_name(),
            target.name
        )));
    }
    let mut driver = open(target)?;
    let Some(p) = prepare(
        input,
        &mut driver,
        &state,
        opts.allow_tape_mismatch,
        renderer,
        notes,
    )?
    else {
        return Ok(None);
    };
    let mut warnings = Vec::new();
    check_chain_swap(&mut state, p.status.as_ref(), &mut warnings);

    let labels: Vec<Label> = p
        .rendered
        .iter()
        .map(|r| {
            // Rendered for the printer's profile: a tape target.
            let g = r
                .geometry
                .as_tape()
                .expect("tape profile renders tape geometry");
            Label::with_margins_mm(&r.bitmap, g.dpi_x, g.margins.leading, g.margins.trailing)
        })
        .collect();
    let half_cut = half_cut_for(
        &p.template,
        &p.loaded.material.r#type,
        driver.profile(),
        opts.no_half_cut,
        &mut warnings,
    );
    // `auto` and `finish` chain all pages but the last, which feeds and cuts
    // after itself: a separate finish page would come out as a loose blank
    // piece.
    let feed_and_cut = opts.auto || opts.finish;
    let job = JobOptions {
        chain: true,
        feed_and_cut,
        cut: if half_cut {
            CutMode::HalfCut
        } else {
            CutMode::FullCut
        },
        high_res: false,
        media: p.media.clone(),
        // The width check passed, so the loaded tape prints like the
        // template's; its own nominal width selects the pin table entry
        // (HS 23.6 mm for a 24 mm template).
        tape_width_mm: p.loaded.size,
    };
    push_warnings(notes, warnings);
    // A failed send returns before the save: the chain and the session stay
    // as they were, so a retry or `finish` still sees the waiting label.
    let report = driver.print(&labels, &job)?;
    push_warnings(
        notes,
        report
            .warnings
            .iter()
            .map(|w| Warning::new("printer", w))
            .collect(),
    );
    if feed_and_cut {
        // The job pushed out any label left by an earlier chain and cut
        // after its own last label.
        state.chain_open = false;
        state.chain_tape_width_mm = None;
        state.chain_media = None;
    } else {
        state.chain_open = true;
        state.chain_tape_width_mm = Some(p.loaded.size);
        state.chain_media = p.media.clone();
    }
    if let Some(s) = &mut state.session {
        s.labels_printed += report.pages as u64;
        s.jobs += 1;
    }
    let ended_session = if opts.finish {
        state.session.take()
    } else {
        None
    };
    store.save(&state)?;
    Ok(Some(TapeJob {
        finished: feed_and_cut,
        labels: report.pages,
        tape_width_mm: p.loaded.size,
        completion: match report.completion {
            stripsmith_printer::Completion::Confirmed => Completion::Confirmed,
            stripsmith_printer::Completion::Unconfirmed => Completion::Unconfirmed,
        },
        ended_session,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::{PT_P750W_ID, System, device_profile};

    fn report(probe: std::result::Result<Option<ProbeResult>, PrinterError>) -> PtouchStatus {
        PtouchStatus {
            target: PtouchTarget {
                name: "p".into(),
                uri: "file:///tmp/x.bin".parse().unwrap(),
                device: PT_P750W_ID.into(),
            },
            probe,
            state: PrinterStateFile::default(),
            products: Vec::new(),
            model: None,
            warnings: Vec::new(),
        }
    }

    #[test]
    fn printer_tape_sources() {
        use stripsmith_printer::ProbeSource;
        let idle = || ProbeResult::new(PrinterState::Idle, ProbeSource::Ipp);
        let yellow = Cassette::laminated(12.0, Color::Yellow, Color::Black);

        let mut p = idle();
        p.loaded_tape = Some(yellow.clone());
        p.loaded_width_mm = Some(12.0);
        let (profile, tape) = printer_tape(&report(Ok(Some(p)))).unwrap();
        assert_eq!(profile.id, PT_P750W_ID);
        assert_eq!(
            tape,
            PrinterTape::Known {
                spec: yellow.clone(),
                source: TapeSource::Detected
            }
        );

        let mut p = idle();
        p.loaded_width_mm = Some(9.0);
        let mut r = report(Ok(Some(p)));
        assert_eq!(printer_tape(&r).unwrap().1, PrinterTape::WidthOnly(9.0));
        // A confirmed tape of another width does not count.
        r.state.tape = Some(ConfirmedTape {
            width_mm: 12.0,
            media: MaterialType::Laminated,
            tape_color: Color::Yellow,
            text_color: Color::Black,
            confirmed_at: String::new(),
        });
        assert_eq!(printer_tape(&r).unwrap().1, PrinterTape::WidthOnly(9.0));
        // Without a status channel the confirmed tape counts.
        r.probe = Ok(None);
        assert_eq!(
            printer_tape(&r).unwrap().1,
            PrinterTape::Known {
                spec: yellow,
                source: TapeSource::Confirmed
            }
        );
        r.state.tape = None;
        assert_eq!(printer_tape(&r).unwrap().1, PrinterTape::Unknown);
    }

    #[test]
    fn printer_tape_failures() {
        let mut p = ProbeResult::new(PrinterState::Stopped, stripsmith_printer::ProbeSource::Ipp);
        p.reasons = vec!["cover-open".into()];
        p.loaded_width_mm = Some(24.0);
        assert_eq!(
            printer_tape(&report(Ok(Some(p)))).unwrap_err().to_string(),
            "[printer error]: Stopped printer `p`: cover open"
        );
        let unreachable = PrinterError::Probe("no answer".into());
        assert_eq!(
            printer_tape(&report(Err(unreachable)))
                .unwrap_err()
                .to_string(),
            "[printer error]: Cannot reach `p`: no answer"
        );
    }

    #[test]
    fn half_cut_follows_the_model() {
        let mut t = crate::load::new_template("t", 12.0, 180).unwrap();
        let lam = MaterialType::Laminated;
        let p750w = device_profile(PT_P750W_ID).unwrap();
        let p710 = device_profile("brother-pt-p710bt").unwrap();
        let mut w = Vec::new();
        assert!(half_cut_for(&t, &lam, &p750w, false, &mut w));
        assert!(w.is_empty());
        assert!(!half_cut_for(&t, &lam, &p710, false, &mut w));
        assert_eq!(
            w.iter().map(ToString::to_string).collect::<Vec<_>>(),
            [
                "[printer warning]: Unsupported half cut on Brother PT-P710BT: full cuts between labels"
            ]
        );
        // Not asked for: no warning.
        let mut w = Vec::new();
        assert!(!half_cut_for(&t, &lam, &p710, true, &mut w));
        assert!(!half_cut_for(
            &t,
            &MaterialType::HeatShrink,
            &p710,
            false,
            &mut w
        ));
        t.media.as_tape_mut().unwrap().common.system =
            Some(System::BrotherPtouch { half_cut: false });
        assert!(!half_cut_for(&t, &lam, &p710, false, &mut w));
        assert!(w.is_empty());
    }

    /// Another resolution is an amber legend row and a validation
    /// warning; it never refuses the print.
    #[test]
    fn resolution_check_warns_only() {
        let t = crate::load::new_template("t", 12.0, 360).unwrap();
        let p750w = device_profile(PT_P750W_ID).unwrap();
        let state = PrinterStateFile {
            tape: Some(ConfirmedTape {
                width_mm: 12.0,
                media: MaterialType::Laminated,
                tape_color: Color::White,
                text_color: Color::Black,
                confirmed_at: "2026-12-03T00:00:00Z".to_owned(),
            }),
            ..PrinterStateFile::default()
        };
        let c = tape_check(&t, &p750w, None, &state).unwrap();
        assert_eq!(c.checks.resolution.state, CheckState::Wrong);
        assert_eq!(
            c.checks.resolution.detail,
            "Template designed for 360 dpi, printer prints at 180 dpi"
        );
        assert!(
            c.issues
                .iter()
                .any(|i| i.code == "resolution_mismatch" && i.severity == Severity::Warning)
        );
        assert!(!c.refused(false));
        let t = crate::load::new_template("t", 12.0, 180).unwrap();
        let c = tape_check(&t, &p750w, None, &state).unwrap();
        assert_eq!(c.checks.resolution.state, CheckState::Ok);
        assert!(c.issues.is_empty(), "{:?}", c.issues);
    }

    #[test]
    fn tape_check_refuses_unsupported_media() {
        let mut t = crate::load::new_template("t", 12.0, 180).unwrap();
        t.media = serde_json::from_value(serde_json::json!({
            "type": "label", "width": 50, "height": 30
        }))
        .unwrap();
        let p750w = device_profile(PT_P750W_ID).unwrap();
        let err = tape_check(&t, &p750w, None, &PrinterStateFile::default()).unwrap_err();
        assert_eq!(
            err.to_string(),
            "[media error]: Unsupported media `label`, expected `tape`"
        );
        let mut w = Vec::new();
        let err = loaded_tape(&t, None, &PrinterStateFile::default(), false, &mut w).unwrap_err();
        assert!(matches!(err, AppError::Model(_)));
    }

    #[test]
    fn job_warnings_preview_profile_warnings() {
        let loaded = LoadedTape {
            spec: Cassette::laminated(12.0, Color::White, Color::Black),
            source: TapeSource::Detected,
            media: Some(MaterialType::Laminated),
        };
        let e310 = device_profile("brother-pt-e310bt").unwrap();
        assert_eq!(
            job_warnings(&e310, &loaded, true)
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            ["[printer warning]: Unconfirmed half cut on Brother PT-E310BT"]
        );
        assert!(job_warnings(&e310, &loaded, false).is_empty());
        let p750w = device_profile(PT_P750W_ID).unwrap();
        assert!(job_warnings(&p750w, &loaded, true).is_empty());
    }
}
