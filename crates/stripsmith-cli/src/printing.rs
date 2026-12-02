//! Printer commands: configuration, status, tape, sessions and printing.

use std::path::PathBuf;
use std::time::Duration;

use stripsmith_model::{
    Color, MediaKind, Severity, TapeSpec, Template, device_profile, has_errors, validate,
    widths_match,
};
use stripsmith_printer::error::{Mm, describe_reasons};
use stripsmith_printer::{
    BrotherPt, Completion, Error as PrinterError, JobOptions, Label, Printer, PrinterState,
    ProbeResult, ProbeSource,
};
use stripsmith_render::RenderedLabel;

use crate::cli::{PrintArgs, PrintersCmd, TapeCmd};
use crate::config::{Config, PrinterEntry, valid_name};
use crate::data::{parse_sets, read_rows, select_rows};
use crate::error::CliError;
use crate::load::{load_template, renderer};
use crate::state::{ConfirmedTape, PrinterStateFile, PrinterStore, Session, now_utc};
use crate::target::{open, parse_uri, resolve};

/// Options every printer command shares.
pub struct Ctx<'a> {
    pub printer: Option<&'a str>,
    pub no_system_fonts: bool,
    pub font_dirs: &'a [PathBuf],
}

fn warn(code: &str, msg: &str) {
    eprintln!("[{code} warning]: {msg}");
}

fn print_warnings(code: &str, warnings: &[String]) {
    for w in warnings {
        warn(code, w);
    }
}

fn session_missing(name: &str) -> CliError {
    CliError::Session(format!(
        "Missing session for printer `{name}`: run `stripsmith start` or use `stripsmith auto`"
    ))
}

// ---- printers ----------------------------------------------------------

pub fn printers(cmd: PrintersCmd) -> Result<(), CliError> {
    match cmd {
        PrintersCmd::List => {
            let config = Config::load()?;
            for (name, p) in &config.printers {
                let mark = if config.default_printer.as_deref() == Some(name) {
                    "*"
                } else {
                    " "
                };
                let device = p.device.as_deref().unwrap_or(stripsmith_model::PT_P750W_ID);
                println!("{mark} {name}\t{}\t{device}", p.uri);
            }
            Ok(())
        }
        PrintersCmd::Add {
            name,
            uri,
            device,
            default,
        } => {
            if !valid_name(&name) {
                return Err(CliError::Config(format!(
                    "Invalid printer name `{name}`, expected letters, digits, `-`, `_` or `.`"
                )));
            }
            parse_uri(&uri)?;
            let device = device.unwrap_or_else(|| stripsmith_model::PT_P750W_ID.to_owned());
            if device_profile(&device).is_none() {
                return Err(CliError::Config(format!("Unknown device `{device}`")));
            }
            let mut config = Config::load()?;
            if config.printers.contains_key(&name) {
                return Err(CliError::Config(format!("Duplicate printer `{name}`")));
            }
            config.printers.insert(
                name.clone(),
                PrinterEntry {
                    uri,
                    device: Some(device),
                },
            );
            // The first printer becomes the default so later commands work
            // without `--printer`.
            if default || config.default_printer.is_none() {
                config.default_printer = Some(name);
            }
            config.save()
        }
        PrintersCmd::Remove { name } => {
            let mut config = Config::load()?;
            if config.printers.remove(&name).is_none() {
                return Err(CliError::Config(format!("Unknown printer `{name}`")));
            }
            if config.default_printer.as_deref() == Some(&name) {
                config.default_printer = None;
            }
            config.save()
        }
        PrintersCmd::Discover { timeout } => {
            if !timeout.is_finite() || timeout <= 0.0 {
                return Err(CliError::usage(format!(
                    "Invalid --timeout {timeout}, expected positive seconds"
                )));
            }
            crate::discover::discover(Duration::from_secs_f64(timeout))
        }
    }
}

// ---- probing -----------------------------------------------------------

/// Probes and refuses a stopped or blocked printer. `None`: no status
/// channel (`file://`).
fn probe_ready(printer: &mut BrotherPt) -> Result<Option<ProbeResult>, CliError> {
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
        warn(
            "printer",
            &format!("Printer reports {}", describe_reasons(&w)),
        );
    }
    Ok(Some(status))
}

/// Returns the detected width, warning when the probe cannot tell.
fn detected_width(status: Option<&ProbeResult>) -> Option<f64> {
    match status {
        None => {
            warn(
                "tape",
                "Cannot detect tape width: no status channel, width check skipped",
            );
            None
        }
        Some(s) => {
            if s.loaded_width_mm.is_none() {
                warn("tape", "Cannot detect tape width: width check skipped");
            }
            s.loaded_width_mm
        }
    }
}

/// Clears an open chain when the tape width changed, since the printer
/// cannot cut the last label once the tape is out.
fn check_chain_swap(state: &mut PrinterStateFile, detected: Option<f64>) {
    if let (true, Some(was), Some(now)) = (state.chain_open, state.chain_tape_width_mm, detected)
        && !widths_match(was, now)
    {
        warn(
            "tape",
            &format!(
                "Tape changed with label in printer: last label on {} mm tape uncut",
                Mm(was)
            ),
        );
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

fn describe_tape(t: &ConfirmedTape) -> String {
    format!(
        "{} mm {}, {} on {} (confirmed {})",
        Mm(t.width_mm),
        t.media,
        t.text_color,
        t.tape_color,
        t.confirmed_at
    )
}

// ---- status and tape ---------------------------------------------------

pub fn status(ctx: &Ctx) -> Result<(), CliError> {
    let target = resolve(ctx.printer, None)?;
    let store = PrinterStore::unlocked(&target.name);
    let state = store.load()?;
    let mut printer = open(&target)?;
    println!(
        "printer: {} ({}, {})",
        target.name, target.uri, target.device
    );
    let probe = printer.probe();
    match &probe {
        Ok(Some(s)) => {
            let state_name = match s.state {
                PrinterState::Idle => "idle",
                PrinterState::Processing => "processing",
                PrinterState::Stopped => "stopped",
                PrinterState::Unknown => "unknown",
            };
            let source = match s.source {
                ProbeSource::Ipp => "ipp",
                ProbeSource::Snmp => "snmp",
            };
            println!("state: {state_name}");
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
        }
        Ok(None) => println!("state: unavailable (no status channel)"),
        Err(e) => eprintln!("{e}"),
    }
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
    probe.map(|_| ()).map_err(CliError::from)
}

fn parse_enum<T: serde::de::DeserializeOwned>(flag: &str, value: &str) -> Result<T, CliError> {
    serde_json::from_value(serde_json::Value::String(value.to_owned()))
        .map_err(|_| CliError::usage(format!("Invalid --{flag} `{value}`")))
}

pub fn tape(ctx: &Ctx, cmd: TapeCmd) -> Result<(), CliError> {
    match cmd {
        TapeCmd::Show => {
            let target = resolve(ctx.printer, None)?;
            let state = PrinterStore::unlocked(&target.name).load()?;
            match &state.tape {
                Some(t) => println!("{}", describe_tape(t)),
                None => println!("none"),
            }
            Ok(())
        }
        TapeCmd::Set {
            width,
            media,
            tape_color,
            text_color,
            from_template,
        } => {
            let template = from_template
                .as_deref()
                .map(|p| load_template(p, ctx.font_dirs).map(|l| l.template))
                .transpose()?;
            let target = resolve(ctx.printer, None)?;
            let store = PrinterStore::lock(&target.name)?;
            let mut state = store.load()?;
            let mut printer = open(&target)?;
            let detected = probe_ready(&mut printer)?.and_then(|s| s.loaded_width_mm);
            let width_mm = match (width, detected) {
                (Some(w), Some(d)) if !widths_match(w, d) => {
                    return Err(CliError::Tape(format!(
                        "Expected {} mm tape, loaded {} mm",
                        Mm(w),
                        Mm(d)
                    )));
                }
                (Some(w), _) => w,
                (None, Some(d)) => d,
                (None, None) => match &template {
                    Some(t) => t.tape.width_mm,
                    None => {
                        return Err(CliError::usage(
                            "Missing --width: printer reports no tape width",
                        ));
                    }
                },
            };
            if let (None, Some(t)) = (width, &template)
                && !widths_match(t.tape.width_mm, width_mm)
            {
                return Err(CliError::Tape(format!(
                    "Expected {} mm tape, loaded {} mm",
                    Mm(t.tape.width_mm),
                    Mm(width_mm)
                )));
            }
            let base = template.as_ref().map(|t| &t.tape);
            let confirmed = ConfirmedTape {
                width_mm,
                media: match media {
                    Some(m) => parse_enum::<MediaKind>("media", &m)?,
                    None => base.map_or_else(MediaKind::default, |t| t.media.clone()),
                },
                tape_color: match tape_color {
                    Some(c) => parse_enum::<Color>("tape-color", &c)?,
                    None => base.map_or(Color::White, |t| t.tape_color.clone()),
                },
                text_color: match text_color {
                    Some(c) => parse_enum::<Color>("text-color", &c)?,
                    None => base.map_or(Color::Black, |t| t.text_color.clone()),
                },
                confirmed_at: now_utc(),
            };
            println!("confirmed tape: {}", describe_tape(&confirmed));
            state.tape = Some(confirmed);
            store.save(&state)
        }
    }
}

// ---- start / finish ----------------------------------------------------

pub fn start(ctx: &Ctx) -> Result<(), CliError> {
    let target = resolve(ctx.printer, None)?;
    let store = PrinterStore::lock(&target.name)?;
    let mut state = store.load()?;
    if let Some(s) = &state.session {
        println!(
            "session already active since {}, {} labels in {} jobs",
            s.started_at, s.labels_printed, s.jobs
        );
        return Ok(());
    }
    let mut printer = open(&target)?;
    let status = probe_ready(&mut printer)?;
    let detected = detected_width(status.as_ref());
    check_chain_swap(&mut state, detected);
    if let Some(w) = detected {
        match confirmed_for(&state, w) {
            Some(t) => println!("tape: {}", describe_tape(t)),
            None => println!("tape: {} mm, unconfirmed: run `stripsmith tape set`", Mm(w)),
        }
    }
    if state.chain_open {
        println!("chain open: first label pushes the previous label out and cuts it");
    }
    state.session = Some(Session {
        started_at: now_utc(),
        labels_printed: 0,
        jobs: 0,
    });
    store.save(&state)?;
    println!("session started on printer `{}`", target.name);
    Ok(())
}

pub fn finish(ctx: &Ctx, defer: bool) -> Result<(), CliError> {
    let target = resolve(ctx.printer, None)?;
    let store = PrinterStore::lock(&target.name)?;
    let mut state = store.load()?;
    let session = state
        .session
        .clone()
        .ok_or_else(|| session_missing(&target.name))?;
    if state.chain_open && !defer {
        let mut printer = open(&target)?;
        let status = probe_ready(&mut printer)?;
        let detected = detected_width(status.as_ref());
        check_chain_swap(&mut state, detected);
        if let (true, Some(width)) = (state.chain_open, state.chain_tape_width_mm) {
            let mut opts = JobOptions::new(width);
            opts.media = confirmed_for(&state, width).map(|t| t.media.clone());
            let report = printer.finish(&opts)?;
            print_warnings("printer", &report.warnings);
            state.chain_open = false;
            state.chain_tape_width_mm = None;
            println!("fed and cut last label");
        }
    } else if state.chain_open {
        println!("last label stays in printer: the next job pushes it out and cuts it");
    }
    state.session = None;
    store.save(&state)?;
    println!(
        "session finished: {} labels in {} jobs",
        session.labels_printed, session.jobs
    );
    Ok(())
}

// ---- print / auto ------------------------------------------------------

struct Prepared {
    rendered: Vec<RenderedLabel>,
    template: Template,
    loaded: TapeSpec,
    /// Media of the confirmed tape, sent to the printer for its own check.
    media: Option<MediaKind>,
    detected: Option<f64>,
}

fn with_row(issue: &impl std::fmt::Display, n: usize, total: usize) -> String {
    if total > 1 {
        format!("{issue} (row {n})")
    } else {
        issue.to_string()
    }
}

/// Renders and checks all rows. Returns `None` after printing the reasons
/// when validation refuses the job.
fn prepare(
    ctx: &Ctx,
    args: &PrintArgs,
    printer: &mut BrotherPt,
    state: &PrinterStateFile,
) -> Result<Option<Prepared>, CliError> {
    let sets = parse_sets(&args.set)?;
    let rows = args.input.data.as_deref().map(read_rows).transpose()?;
    let rows = select_rows(rows, args.row, &sets)?;
    if rows.is_empty() {
        return Err(CliError::Data("Missing data rows".to_owned()));
    }
    let loaded_tpl = load_template(&args.input.template, ctx.font_dirs)?;
    let template = loaded_tpl.template;
    let profile = printer.profile().clone();

    let status = probe_ready(printer)?;
    let detected = detected_width(status.as_ref());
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
        return Err(CliError::Tape(format!(
            "Unconfirmed tape colours for {} mm tape: run `stripsmith tape set`",
            Mm(width)
        )));
    }

    let mut ok = true;
    for path in &loaded_tpl.missing_assets {
        ok = false;
        eprintln!("[bundle error]: Missing asset `{path}`");
    }
    let mut renderer = renderer(ctx.no_system_fonts);
    let mut rendered = Vec::with_capacity(rows.len());
    for (n, row) in &rows {
        let label = renderer.render(&template, row, &profile, &loaded_tpl.resources)?;
        for issue in &label.issues {
            ok &= issue.severity != Severity::Error;
            eprintln!("{}", with_row(issue, *n, rows.len()));
        }
        rendered.push(label);
    }
    let issues = validate(&template, &profile, Some(&loaded));
    for issue in &issues {
        eprintln!("{issue}");
    }
    if !ok || has_errors(&issues) {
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

/// Prints all rows as one job. `auto` ends the job with the printer's own
/// feed and cut and needs no session; otherwise the label stays chained.
pub fn print(ctx: &Ctx, args: &PrintArgs, auto: bool) -> Result<bool, CliError> {
    let target = resolve(ctx.printer, args.input.device.as_deref())?;
    let store = PrinterStore::lock(&target.name)?;
    let mut state = store.load()?;
    match (&state.session, auto) {
        (None, false) => return Err(session_missing(&target.name)),
        (Some(_), true) => {
            return Err(CliError::Session(format!(
                "Session active for printer `{}`: use `stripsmith print`",
                target.name
            )));
        }
        _ => {}
    }
    let mut printer = open(&target)?;
    let Some(p) = prepare(ctx, args, &mut printer, &state)? else {
        return Ok(false);
    };
    check_chain_swap(&mut state, p.detected);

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
    let opts = JobOptions {
        chain: !auto,
        half_cut: p.template.half_cut && p.loaded.media.supports_half_cut() && !args.no_half_cut,
        auto_cut: true,
        high_res: false,
        media: p.media.clone(),
        tape_width_mm: p.template.tape.width_mm,
    };
    let report = printer.print(&labels, &opts)?;
    print_warnings("printer", &report.warnings);

    if auto {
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
    store.save(&state)?;
    println!(
        "printed {} label{} on {} mm tape (completion {})",
        report.pages,
        if report.pages == 1 { "" } else { "s" },
        Mm(p.template.tape.width_mm),
        match report.completion {
            Completion::Confirmed => "confirmed",
            Completion::Unconfirmed => "unconfirmed",
        }
    );
    Ok(true)
}
