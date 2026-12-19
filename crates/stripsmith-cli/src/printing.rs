//! Printer commands: configuration, status, tape, sessions and printing.
//! Operations live in `stripsmith-app`; this module formats their outcomes.

use std::borrow::Cow;
use std::path::PathBuf;
use std::time::Duration;

use stripsmith_app::{
    AddedPrinter, AppError, Config, DetectedModel, DetectedTape, DeviceChoice, Failure,
    FinishAction, ModelSource, PageJob, PageStatus, PrintInput, PrintOptions, PrintedJob,
    PrinterEntry, PtouchStatus, StatusReport, TapeSetRequest, Warning, describe_spec,
    describe_tape, load_template, parse_sets, read_rows, renderer, select_rows, state_name,
};
use stripsmith_model::{Color, MaterialType, PageOutput, ProfileWarning, Severity, device_profile};
use stripsmith_printer::ProbeSource;
use stripsmith_printer::error::{Mm, describe_reasons};

use crate::cli::{PrintArgs, PrintersCmd, ReferenceSheetArgs, TapeCmd, TapesCmd};

/// Options every printer command shares.
pub struct Ctx<'a> {
    pub printer: Option<&'a str>,
    pub no_system_fonts: bool,
    pub font_dirs: &'a [PathBuf],
}

fn print_warnings(warnings: &[Warning]) {
    for w in warnings {
        eprintln!("{w}");
    }
}

/// Prints the notes collected before a failure, so they reach stderr ahead
/// of the error, and returns the error.
fn report_failure(f: Failure) -> AppError {
    for note in &f.notes {
        eprintln!("{note}");
    }
    f.error
}

// ---- printers ----------------------------------------------------------

pub fn printers(cmd: PrintersCmd) -> Result<(), AppError> {
    match cmd {
        PrintersCmd::List => {
            let config = Config::load()?;
            for (name, p) in &config.printers {
                let mark = if config.default_printer.as_deref() == Some(name) {
                    "*"
                } else {
                    " "
                };
                let device = match p {
                    PrinterEntry::Ptouch { device, .. } => {
                        device.as_deref().unwrap_or(stripsmith_model::PT_P750W_ID)
                    }
                    PrinterEntry::Page { .. } => "-",
                };
                println!("{mark} {name}\t{}\t{}\t{device}", p.kind(), p.uri());
            }
            Ok(())
        }
        PrintersCmd::Add {
            name,
            uri,
            device,
            default,
        } => {
            let choice = match device {
                Some(id) => DeviceChoice::Fixed(id),
                None => DeviceChoice::Detect { fallback: None },
            };
            let out = stripsmith_app::add_printer(&name, &uri, &choice, default)?;
            print_warnings(&out.warnings);
            match &out.added {
                AddedPrinter::Ptouch { device, detected } => {
                    let how = match detected {
                        Some(d) if &d.device == device => {
                            format!("detected, {}", source_text(d))
                        }
                        _ if matches!(choice, DeviceChoice::Fixed(_)) => "given".to_owned(),
                        _ => "not detected".to_owned(),
                    };
                    let name = device_profile(device).map_or(device.clone(), |p| p.name);
                    println!("added printer `{}`: {name} ({how})", out.name);
                }
                AddedPrinter::Page { make_and_model } => println!(
                    "added page printer `{}`: {}",
                    out.name,
                    make_and_model.as_deref().unwrap_or("model unknown")
                ),
            }
            Ok(())
        }
        PrintersCmd::Remove { name } => stripsmith_app::remove_printer(&name),
        PrintersCmd::Discover { timeout } => {
            if !timeout.is_finite() || timeout <= 0.0 {
                return Err(AppError::usage(format!(
                    "Invalid --timeout {timeout}, expected positive seconds"
                )));
            }
            let found = stripsmith_app::discover(Duration::from_secs_f64(timeout))?;
            for p in &found {
                println!("{}\t{}\t{}\t{}", p.name, p.kind.label(), p.host, p.uri);
            }
            if found.is_empty() {
                eprintln!("[discover warning]: Missing printers: none answered within the timeout");
            }
            Ok(())
        }
    }
}

// ---- status and tape ---------------------------------------------------

/// Returns `status code 68h` or `IPP make-and-model`.
fn source_text(d: &DetectedModel) -> String {
    match (d.source, d.status_code) {
        (ModelSource::StatusBlock, Some(code)) => format!("status code {code:02X}h"),
        _ => "IPP make-and-model".to_owned(),
    }
}

/// Returns `half cut unconfirmed, …` for the profile warnings of a model.
fn model_notes(d: &DetectedModel) -> String {
    d.warnings
        .iter()
        .map(|w| match w {
            ProfileWarning::HighResUnconfirmed => "high resolution unconfirmed",
            ProfileWarning::HalfCutUnconfirmed => "half cut unconfirmed",
            ProfileWarning::PinOrientationUnverified => "print position across tape unverified",
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn status(ctx: &Ctx) -> Result<(), AppError> {
    match stripsmith_app::status(ctx.printer)? {
        StatusReport::Ptouch(report) => ptouch_status(report),
        StatusReport::Page(report) => page_status(report),
    }
}

fn page_status(report: PageStatus) -> Result<(), AppError> {
    let target = &report.target;
    println!("printer: {} ({}, page)", target.name, target.uri);
    let caps = match &report.capabilities {
        Ok(c) => c,
        Err(e) => {
            println!("state: unavailable");
            return Err(AppError::PrinterUnavailable {
                headline: format!("Cannot reach `{}`", target.name),
                detail: Some(strip_code(&e.to_string()).to_owned()),
            });
        }
    };
    println!("state: {}", state_name(caps.state));
    println!(
        "reasons: {}",
        if caps.state_reasons.is_empty() {
            "none".to_owned()
        } else {
            describe_reasons(&caps.state_reasons)
        }
    );
    println!(
        "model: {}",
        caps.make_and_model
            .as_deref()
            .unwrap_or("unknown (not reported)")
    );
    let loaded = report.loaded_media();
    println!(
        "loaded media: {}",
        if loaded.is_empty() {
            "unknown (not reported)".to_owned()
        } else {
            loaded.join(", ")
        }
    );
    Ok(())
}

/// Removes a leading `[error code]: ` for nesting one message in another.
fn strip_code(msg: &str) -> &str {
    match msg.strip_prefix('[').and_then(|m| m.split_once("]: ")) {
        Some((_, rest)) => rest,
        None => msg,
    }
}

fn ptouch_status(report: PtouchStatus) -> Result<(), AppError> {
    let target = &report.target;
    println!(
        "printer: {} ({}, {})",
        target.name, target.uri, target.device
    );
    match &report.probe {
        Ok(Some(s)) => {
            let source = match s.source {
                ProbeSource::Ipp => "ipp",
                ProbeSource::Snmp => "snmp",
            };
            println!("state: {}", state_name(s.state));
            println!(
                "reasons: {}",
                if s.reasons.is_empty() {
                    "none".to_owned()
                } else {
                    describe_reasons(&s.reasons)
                }
            );
            match s.loaded_width_mm {
                Some(w) => println!("loaded width: {} mm ({source})", Mm(w)),
                None => println!("loaded width: unknown ({source})"),
            }
            match &s.loaded_tape {
                Some(t) => {
                    let codes: Vec<&str> =
                        report.products.iter().map(|p| p.code.as_str()).collect();
                    let products = if codes.is_empty() {
                        "no catalogue match".to_owned()
                    } else {
                        codes.join(", ")
                    };
                    println!("detected tape: {} ({products})", describe_spec(t));
                }
                None if s.cassette.is_some() => println!("detected tape: none"),
                None => println!("detected tape: unknown (no status block)"),
            }
            match &report.model {
                Some(Ok(d)) => {
                    let notes = model_notes(d);
                    let notes = if notes.is_empty() {
                        String::new()
                    } else {
                        format!("; {notes}")
                    };
                    println!("model: {} ({}){notes}", d.name, source_text(d));
                }
                // The returned error names the model and the support link.
                Some(Err(_)) => println!("model: unsupported"),
                None => println!("model: unknown (not reported)"),
            }
            if let Some(c) = &s.cassette {
                if let Some(b) = c.battery {
                    println!("battery: {b}");
                }
                if let Some(e) = c.extended_error {
                    println!("extended error: {e}");
                }
                println!("status block: {}", c.summary());
            }
        }
        Ok(None) => println!("state: unavailable (no status channel)"),
        Err(e) => eprintln!("{e}"),
    }
    print_warnings(&report.warnings);
    let state = &report.state;
    match &state.tape {
        Some(t) => println!("confirmed tape: {}", describe_tape(t)),
        None => println!("confirmed tape: none"),
    }
    match (state.chain_open, state.chain_tape_width_mm) {
        (true, Some(w)) => println!("chain: open, last label on {} mm tape uncut", Mm(w)),
        (true, None) => println!("chain: open"),
        _ => println!("chain: closed"),
    }
    match &state.session {
        Some(s) => println!(
            "session: active since {}, {} labels in {} jobs",
            s.started_at, s.labels_printed, s.jobs
        ),
        None => println!("session: none"),
    }
    report.probe.map_err(AppError::from)?;
    match report.model {
        Some(Err(m)) => Err(AppError::UnsupportedModel(m)),
        _ => Ok(()),
    }
}

fn parse_enum<T: serde::de::DeserializeOwned>(flag: &str, value: &str) -> Result<T, AppError> {
    serde_json::from_value(serde_json::Value::String(value.to_owned()))
        .map_err(|_| AppError::usage(format!("Invalid --{flag} `{value}`")))
}

pub fn tape(ctx: &Ctx, cmd: TapeCmd) -> Result<(), AppError> {
    match cmd {
        TapeCmd::Show => {
            match stripsmith_app::tape_show(ctx.printer)? {
                Some(t) => println!("{}", describe_tape(&t)),
                None => println!("none"),
            }
            Ok(())
        }
        TapeCmd::Set {
            product,
            width,
            media,
            tape_color,
            text_color,
            from_template,
        } => {
            let template_tape = from_template
                .as_deref()
                .map(|p| -> Result<_, AppError> {
                    let l = load_template(p, ctx.font_dirs)?;
                    Ok(l.template.media.brother_tape()?.cassette())
                })
                .transpose()?;
            let req = TapeSetRequest {
                width_mm: width,
                media: media
                    .as_deref()
                    .map(|m| parse_enum::<MaterialType>("media", m))
                    .transpose()?,
                tape_color: tape_color
                    .as_deref()
                    .map(|c| parse_enum::<Color>("tape-color", c))
                    .transpose()?,
                text_color: text_color
                    .as_deref()
                    .map(|c| parse_enum::<Color>("text-color", c))
                    .transpose()?,
                template_tape,
                product,
            };
            let out = stripsmith_app::tape_set(ctx.printer, req).map_err(report_failure)?;
            print_warnings(&out.warnings);
            println!("confirmed tape: {}", describe_tape(&out.tape));
            Ok(())
        }
    }
}

pub fn tapes(cmd: TapesCmd) -> Result<(), AppError> {
    match cmd {
        TapesCmd::List { search } => {
            for p in stripsmith_app::list_tapes(search.as_deref())? {
                let mut line = format!("{}\t{}", p.code, describe_spec(&p.spec()));
                if let Some(v) = p.variant {
                    line.push_str(&format!(", {v}"));
                }
                if let Some(m) = p.length_m {
                    line.push_str(&format!("\t{m} m"));
                }
                println!("{line}");
            }
            Ok(())
        }
    }
}

// ---- start / finish ----------------------------------------------------

pub fn start(ctx: &Ctx) -> Result<(), AppError> {
    let out = stripsmith_app::start(ctx.printer).map_err(report_failure)?;
    if let Some(s) = &out.already_active {
        println!(
            "session already active since {}, {} labels in {} jobs",
            s.started_at, s.labels_printed, s.jobs
        );
        return Ok(());
    }
    print_warnings(&out.warnings);
    match &out.detected {
        Some(DetectedTape::Detected(t)) => println!("tape: {} (detected)", describe_spec(t)),
        Some(DetectedTape::Confirmed(t)) => println!("tape: {}", describe_tape(t)),
        Some(DetectedTape::Unconfirmed { width_mm }) => println!(
            "tape: {} mm, unconfirmed: run `stripsmith tape set`",
            Mm(*width_mm)
        ),
        None => {}
    }
    if out.chain_open {
        println!("chain open: first label pushes the previous label out and cuts it");
    }
    println!("session started on printer `{}`", out.printer);
    Ok(())
}

pub fn finish(ctx: &Ctx, defer: bool) -> Result<(), AppError> {
    let out = stripsmith_app::finish(ctx.printer, defer).map_err(report_failure)?;
    print_warnings(&out.warnings);
    match out.action {
        FinishAction::FedAndCut => println!("cut last label; blank lead-in stays in printer"),
        FinishAction::Deferred => {
            println!("last label stays in printer: the next job pushes it out and cuts it");
        }
        FinishAction::Nothing => {}
    }
    println!(
        "session finished: {} labels in {} jobs",
        out.session.labels_printed, out.session.jobs
    );
    Ok(())
}

// ---- print / auto ------------------------------------------------------

/// Prints all rows as one job. `auto` ends the job with the printer's own
/// feed and cut and needs no session; `finish` does the same in the session
/// and ends it; otherwise the label stays chained. Returns `Ok(false)` when
/// template issues refused the job.
pub fn print(ctx: &Ctx, args: &PrintArgs, auto: bool, finish: bool) -> Result<bool, AppError> {
    let opts = PrintOptions {
        device: args.input.device.clone(),
        no_half_cut: args.no_half_cut,
        auto,
        finish,
        allow_tape_mismatch: args.allow_tape_mismatch,
    };
    let mut renderer = renderer(ctx.no_system_fonts);
    let out = stripsmith_app::print(ctx.printer, &opts, &mut renderer, || {
        let sets = parse_sets(&args.set)?;
        let rows = args.input.data.as_deref().map(read_rows).transpose()?;
        let rows = select_rows(rows, args.row, &sets)?;
        if rows.is_empty() {
            return Err(AppError::Data("Missing data rows".to_owned()));
        }
        let loaded = load_template(&args.input.template, ctx.font_dirs)?;
        Ok(PrintInput {
            template: Cow::Owned(loaded.template),
            resources: Box::new(loaded.resources),
            missing_assets: loaded.missing_assets,
            rows,
        })
    })
    .map_err(report_failure)?;
    for note in &out.notes {
        eprintln!("{note}");
    }
    let Some(job) = out.job else {
        let overridable = !out.issues().any(|i| i.severity == Severity::Error)
            && out.issues().any(|i| i.needs_tape_override());
        if overridable {
            eprintln!(
                "[print error]: Refused tape mismatch: pass --allow-tape-mismatch to print on loaded tape"
            );
        }
        return Ok(false);
    };
    match job {
        PrintedJob::Tape(job) => {
            println!(
                "printed {} label{} on {} mm tape{} (completion {})",
                job.labels,
                if job.labels == 1 { "" } else { "s" },
                Mm(job.tape_width_mm),
                if job.finished {
                    ", then fed and cut"
                } else {
                    ""
                },
                match job.completion {
                    stripsmith_app::Completion::Confirmed => "confirmed",
                    stripsmith_app::Completion::Unconfirmed => "unconfirmed",
                }
            );
            if let Some(s) = &job.ended_session {
                println!(
                    "session finished: {} labels in {} jobs",
                    s.labels_printed, s.jobs
                );
            }
        }
        PrintedJob::Page(job) => println!("printed {}", page_job_text(&job)),
    }
    Ok(true)
}

/// Returns `3 pages on A4 as vector application/pdf (job 12, completed)`.
fn page_job_text(job: &PageJob) -> String {
    let how = match job.output {
        PageOutput::Vector => "as vector".to_owned(),
        PageOutput::Raster => format!("at {} dpi as", job.dpi),
    };
    format!(
        "{} {how} {} (job {}, {})",
        job.describe(),
        job.format.mime_type(),
        job.job_id,
        job.state.keyword()
    )
}

/// Prints the reference sheet of a label sheet template.
pub fn reference_sheet(ctx: &Ctx, args: &ReferenceSheetArgs) -> Result<(), AppError> {
    let loaded = load_template(&args.template, ctx.font_dirs)?;
    let out = stripsmith_app::print_reference_sheet(
        ctx.printer,
        &loaded.template,
        args.allow_media_mismatch,
        &mut renderer(ctx.no_system_fonts),
        &loaded.resources,
    )
    .map_err(report_failure)?;
    for note in &out.notes {
        eprintln!("{note}");
    }
    println!("printed reference sheet, {}", page_job_text(&out.job));
    Ok(())
}
