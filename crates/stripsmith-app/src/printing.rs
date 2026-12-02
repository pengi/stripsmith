//! Printer operations: status, loaded tape, sessions and printing.
//!
//! Each operation resolves the printer by name or URI, takes the printer
//! lock where it changes state, and returns a structured outcome. Warnings
//! collected before a failing step are dropped with the error.

use std::borrow::Cow;

use serde::Serialize;
use stripsmith_model::{
    Color, MediaKind, Severity, TapeSpec, Template, has_errors, validate, widths_match,
};
use stripsmith_printer::error::{Mm, describe_reasons};
use stripsmith_printer::{
    BrotherPt, CutMode, Error as PrinterError, JobOptions, Label, Printer, PrinterState,
    ProbeResult,
};
use stripsmith_render::{RenderedLabel, Renderer, Resources};

use crate::data::Row;
use crate::error::{AppError, Result};
use crate::issue::{Issue, Note, Warning, row_tag};
use crate::state::{ConfirmedTape, PrinterStateFile, PrinterStore, Session, now_utc};
use crate::target::{Target, open, resolve};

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
    detected: Option<f64>,
    warnings: &mut Vec<Warning>,
) {
    if let (true, Some(was), Some(now)) = (state.chain_open, state.chain_tape_width_mm, detected)
        && !widths_match(was, now)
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
    }
}

fn confirmed_for(state: &PrinterStateFile, width: f64) -> Option<&ConfirmedTape> {
    state
        .tape
        .as_ref()
        .filter(|t| widths_match(t.width_mm, width))
}

// ---- status and tape ---------------------------------------------------

/// Printer state as seen by [`status`].
#[derive(Debug)]
pub struct StatusReport {
    pub target: Target,
    /// Probe answer; `Ok(None)` when the connection has no status channel.
    /// A probe failure does not hide the local state.
    pub probe: std::result::Result<Option<ProbeResult>, PrinterError>,
    /// Confirmed tape, open chain and session from the state file.
    pub state: PrinterStateFile,
}

/// Probes the printer and reads its local state without taking the lock.
pub fn status(printer: Option<&str>) -> Result<StatusReport> {
    let target = resolve(printer, None)?;
    let state = PrinterStore::unlocked(&target.name).load()?;
    let mut driver = open(&target)?;
    let probe = driver.probe();
    Ok(StatusReport {
        target,
        probe,
        state,
    })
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
    let target = resolve(printer, None)?;
    Ok(PrinterStore::unlocked(&target.name).load()?.tape)
}

/// Loaded tape to confirm. Absent values come from `template_tape`, else
/// the probe (width) and the defaults: laminated, black on white.
#[derive(Debug, Clone, Default)]
pub struct TapeSetRequest {
    pub width_mm: Option<f64>,
    pub media: Option<MediaKind>,
    pub tape_color: Option<Color>,
    pub text_color: Option<Color>,
    /// Target tape of a template; supplies media and colours, and the width
    /// when the printer reports none.
    pub template_tape: Option<TapeSpec>,
}

/// Result of [`tape_set`].
#[derive(Debug, Clone, Serialize)]
pub struct TapeSetOutcome {
    pub tape: ConfirmedTape,
    pub warnings: Vec<Warning>,
}

/// Stores the loaded tape for the printer. Refuses a width that differs
/// from the detected one.
pub fn tape_set(printer: Option<&str>, req: TapeSetRequest) -> Result<TapeSetOutcome> {
    let target = resolve(printer, None)?;
    let store = PrinterStore::lock(&target.name)?;
    let mut state = store.load()?;
    let mut driver = open(&target)?;
    let mut warnings = Vec::new();
    let detected = match probe_ready(&mut driver, &mut warnings) {
        Ok(status) => status.and_then(|s| s.loaded_width_mm),
        // The width of a stopped printer is unknown; storing a fallback
        // would confirm a tape nobody read.
        Err(AppError::Printer(PrinterError::Stopped { reasons })) if req.width_mm.is_none() => {
            return Err(AppError::TapeRead(format!(
                "Cannot read tape width: printer stopped ({})",
                describe_reasons(&reasons)
            )));
        }
        Err(e) => return Err(e),
    };
    let base = req.template_tape.as_ref();
    let width_mm = match (req.width_mm, detected) {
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
            Some(t) => t.width_mm,
            None => {
                return Err(AppError::usage(
                    "Missing --width: printer reports no tape width",
                ));
            }
        },
    };
    if let (None, Some(t)) = (req.width_mm, base)
        && !widths_match(t.width_mm, width_mm)
    {
        return Err(AppError::Tape(format!(
            "Expected {} mm tape, loaded {} mm",
            Mm(t.width_mm),
            Mm(width_mm)
        )));
    }
    let tape = ConfirmedTape {
        width_mm,
        media: req
            .media
            .unwrap_or_else(|| base.map_or_else(MediaKind::default, |t| t.media.clone())),
        tape_color: req
            .tape_color
            .unwrap_or_else(|| base.map_or(Color::White, |t| t.tape_color.clone())),
        text_color: req
            .text_color
            .unwrap_or_else(|| base.map_or(Color::Black, |t| t.text_color.clone())),
        confirmed_at: now_utc(),
    };
    state.tape = Some(tape.clone());
    store.save(&state)?;
    Ok(TapeSetOutcome { tape, warnings })
}

// ---- start / finish ----------------------------------------------------

/// Tape found at session start.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DetectedTape {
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

/// Opens a print session. An active session stays as it is.
pub fn start(printer: Option<&str>) -> Result<StartOutcome> {
    let target = resolve(printer, None)?;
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
    let status = probe_ready(&mut driver, &mut out.warnings)?;
    let detected = detected_width(status.as_ref(), &mut out.warnings);
    check_chain_swap(&mut state, detected, &mut out.warnings);
    out.detected = detected.map(|w| match confirmed_for(&state, w) {
        Some(t) => DetectedTape::Confirmed(t.clone()),
        None => DetectedTape::Unconfirmed { width_mm: w },
    });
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
    /// Fed and cut the last label.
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

/// Ends the session. Without `defer`, feeds and cuts a label left by a
/// chained job.
pub fn finish(printer: Option<&str>, defer: bool) -> Result<FinishOutcome> {
    let target = resolve(printer, None)?;
    let store = PrinterStore::lock(&target.name)?;
    let mut state = store.load()?;
    let session = state
        .session
        .clone()
        .ok_or_else(|| session_missing(&target.name))?;
    let mut warnings = Vec::new();
    let mut action = FinishAction::Nothing;
    if state.chain_open && !defer {
        let mut driver = open(&target)?;
        let status = probe_ready(&mut driver, &mut warnings)?;
        let detected = detected_width(status.as_ref(), &mut warnings);
        check_chain_swap(&mut state, detected, &mut warnings);
        if let (true, Some(width)) = (state.chain_open, state.chain_tape_width_mm) {
            let mut opts = JobOptions::new(width);
            opts.media = confirmed_for(&state, width).map(|t| t.media.clone());
            let report = driver.finish(&opts)?;
            warnings.extend(report.warnings.iter().map(|w| Warning::new("printer", w)));
            state.chain_open = false;
            state.chain_tape_width_mm = None;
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
        warnings,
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

/// Job sent by [`print`].
#[derive(Debug, Clone, Serialize)]
pub struct PrintedJob {
    /// Whether a `finish` job followed (`auto`): the last label is fed and
    /// cut.
    pub finished: bool,
    pub labels: usize,
    pub tape_width_mm: f64,
    pub completion: Completion,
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
    loaded: TapeSpec,
    /// Media of the confirmed tape, sent to the printer for its own check.
    media: Option<MediaKind>,
    detected: Option<f64>,
}

fn push_warnings(notes: &mut Vec<Note>, warnings: Vec<Warning>) {
    notes.extend(warnings.into_iter().map(Note::Warning));
}

/// Renders and checks all rows. Returns `None` when issues refuse the job.
fn prepare(
    input: PrintInput<'_>,
    printer: &mut BrotherPt,
    state: &PrinterStateFile,
    renderer: &mut Renderer,
    notes: &mut Vec<Note>,
) -> Result<Option<Prepared>> {
    if input.rows.is_empty() {
        return Err(AppError::Data("Missing data rows".to_owned()));
    }
    let template = input.template.into_owned();
    let profile = printer.profile().clone();

    let mut warnings = Vec::new();
    let status = probe_ready(printer, &mut warnings)?;
    let detected = detected_width(status.as_ref(), &mut warnings);
    push_warnings(notes, warnings);
    let width = detected.unwrap_or(template.tape.width_mm);
    let confirmed = confirmed_for(state, width);
    let loaded = match confirmed {
        Some(t) => TapeSpec {
            width_mm: width,
            media: t.media.clone(),
            tape_color: t.tape_color.clone(),
            text_color: t.text_color.clone(),
        },
        None => TapeSpec {
            width_mm: width,
            ..template.tape.clone()
        },
    };
    let media = confirmed.map(|t| t.media.clone());
    let req = &template.requirements;
    let enforces = req.enforce_media || req.enforce_tape_color || req.enforce_text_color;
    let width_ok = widths_match(width, template.tape.width_mm);
    if detected.is_some() && confirmed.is_none() && enforces && width_ok {
        return Err(AppError::Tape(format!(
            "Unconfirmed tape colours for {} mm tape: run `stripsmith tape set`",
            Mm(width)
        )));
    }

    let mut ok = true;
    for path in &input.missing_assets {
        ok = false;
        notes.push(Note::Issue(Issue::missing_asset(path)));
    }
    let total = input.rows.len();
    let mut rendered = Vec::with_capacity(total);
    for (n, row) in &input.rows {
        let label = renderer.render(&template, row, &profile, input.resources.as_ref())?;
        for issue in &label.issues {
            ok &= issue.severity != Severity::Error;
            notes.push(Note::Issue(Issue::from_render(
                issue.clone(),
                row_tag(*n, total),
            )));
        }
        rendered.push(label);
    }
    let issues = validate(&template, &profile, Some(&loaded));
    let refused = !ok || has_errors(&issues);
    notes.extend(
        issues
            .into_iter()
            .map(|i| Note::Issue(Issue::from_validation(i))),
    );
    if refused {
        return Ok(None);
    }
    Ok(Some(Prepared {
        rendered,
        template,
        loaded,
        media,
        detected,
    }))
}

/// Prints all rows as one job, one label per row. In a session the job
/// chains, so its last label waits in the printer; with `opts.auto` the job
/// needs no session and ends with the printer's own feed and cut.
///
/// `input` runs after the session check and before the printer probe, so a
/// missing session is reported before any template or data error.
pub fn print<'a>(
    printer: Option<&str>,
    opts: &PrintOptions,
    renderer: &mut Renderer,
    input: impl FnOnce() -> Result<PrintInput<'a>>,
) -> Result<PrintOutcome> {
    let target = resolve(printer, opts.device.as_deref())?;
    let store = PrinterStore::lock(&target.name)?;
    let mut state = store.load()?;
    match (&state.session, opts.auto) {
        (None, false) => return Err(session_missing(&target.name)),
        (Some(_), true) => {
            return Err(AppError::Session(format!(
                "Session active for printer `{}`: use `stripsmith print`",
                target.name
            )));
        }
        _ => {}
    }
    let mut driver = open(&target)?;
    let mut notes = Vec::new();
    let Some(p) = prepare(input()?, &mut driver, &state, renderer, &mut notes)? else {
        return Ok(PrintOutcome { notes, job: None });
    };
    let mut warnings = Vec::new();
    check_chain_swap(&mut state, p.detected, &mut warnings);

    let labels: Vec<Label> = p
        .rendered
        .iter()
        .map(|r| {
            Label::with_margins_mm(
                &r.bitmap,
                r.geometry.dpi_x,
                r.geometry.leading_mm,
                r.geometry.trailing_mm,
            )
        })
        .collect();
    let half_cut = p.template.half_cut && p.loaded.media.supports_half_cut() && !opts.no_half_cut;
    // `auto` chains too: a non-chained job's final feed wastes as much tape
    // as the finish piece (plan.md "Verification run 2").
    let job = JobOptions {
        chain: true,
        cut: if half_cut {
            CutMode::HalfCut
        } else {
            CutMode::FullCut
        },
        high_res: false,
        media: p.media.clone(),
        tape_width_mm: p.template.tape.width_mm,
    };
    let report = driver.print(&labels, &job)?;
    warnings.extend(report.warnings.iter().map(|w| Warning::new("printer", w)));
    let mut completion = report.completion;
    if opts.auto {
        // Tracked before the finish job so a failure leaves the label
        // recorded as in the printer for a later `finish`.
        state.chain_open = true;
        state.chain_tape_width_mm = Some(p.template.tape.width_mm);
        store.save(&state)?;
        let fin = driver.finish(&job)?;
        warnings.extend(fin.warnings.iter().map(|w| Warning::new("printer", w)));
        if fin.completion != stripsmith_printer::Completion::Confirmed {
            completion = fin.completion;
        }
        state.chain_open = false;
        state.chain_tape_width_mm = None;
    } else {
        state.chain_open = true;
        state.chain_tape_width_mm = Some(p.template.tape.width_mm);
        if let Some(s) = &mut state.session {
            s.labels_printed += report.pages as u64;
            s.jobs += 1;
        }
    }
    push_warnings(&mut notes, warnings);
    store.save(&state)?;
    Ok(PrintOutcome {
        notes,
        job: Some(PrintedJob {
            finished: opts.auto,
            labels: report.pages,
            tape_width_mm: p.template.tape.width_mm,
            completion: match completion {
                stripsmith_printer::Completion::Confirmed => Completion::Confirmed,
                stripsmith_printer::Completion::Unconfirmed => Completion::Unconfirmed,
            },
        }),
    })
}
