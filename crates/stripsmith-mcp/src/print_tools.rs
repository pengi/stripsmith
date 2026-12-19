//! Printer tools; listed and callable only while printing is allowed.

use rmcp::handler::server::tool::schema_for_output;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::{schemars, tool, tool_router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use stripsmith_app::{
    AppError, ApplyOptions, Issue, JobMedia, LayoutFacts, PageStatus, PaperMedia, PrintOptions,
    PrinterTape, Row, StatusReport, TapeSetRequest, TapeSource, finish, printer_tape, resolve,
    start, state_name, status, tape_products, tape_set,
};
use stripsmith_model::{
    Cassette, Color, Command, MaterialType, Media, Padding, Severity, adapt_to_printer, format_mm,
    page_display_name,
};

use crate::StripsmithServer;
use crate::document_tools::ai_label;
use crate::util::{Res, ToolError, error_result, json_content, reply, reply_structured};

#[derive(Deserialize, schemars::JsonSchema)]
pub struct PrinterParams {
    /// Printer name from the configuration, or a URI such as
    /// `ipp://host/ipp/print`. Defaults to the server's `--printer`, else
    /// the configured default printer.
    printer: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct TapeParams {
    /// Printer name or URI; see `printer_status`.
    printer: Option<String>,
    /// Catalogue product code (see `list_tape_products`), e.g. `TZe-241`;
    /// supplies width, material type and colours not given here.
    product: Option<String>,
    /// Width of the loaded tape in mm. Defaults to the width the printer
    /// reports.
    width_mm: Option<f64>,
    /// Material type: `laminated` (default), `non_laminated`, `fabric`,
    /// `heat_shrink`, `heat_shrink_3to1`, `flexible_id`, `satin`.
    media: Option<MaterialType>,
    /// Background colour of the loaded tape; default white.
    tape_color: Option<Color>,
    /// Ink colour of the loaded tape; default black.
    text_color: Option<Color>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct UseTapeParams {
    /// Document id from list_documents, or `editor` for the document in
    /// the editor window.
    doc: String,
    /// Printer name or URI; see `printer_status`.
    printer: Option<String>,
    /// Scale positions, sizes and font sizes with the printable size when
    /// the tape changes (as `convert_media`); false sets the media only (as
    /// `set_media`). Default true, as the editor's "Scale layout".
    scale: Option<bool>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct UsePaperParams {
    /// Document id from list_documents, or `editor` for the document in
    /// the editor window. Its media is a `page` or `label_sheet`.
    doc: String,
    /// Page printer name or `ipp://` URI; see `printer_status`.
    printer: Option<String>,
    /// Refuses the change unless the document is at this revision (from
    /// list_documents, get_template or the last apply_commands).
    expected_revision: Option<u64>,
}

/// Paper a page printer supports.
#[derive(Serialize, schemars::JsonSchema)]
pub struct SupportedPaper {
    /// Common name, e.g. `A4`, else the dimensions.
    name: String,
    /// PWG media name, e.g. `iso_a4_210x297mm`.
    pwg_name: String,
    /// Portrait width in mm.
    width_mm: f64,
    /// Portrait height in mm.
    height_mm: f64,
    /// Margins of the portrait sheet the printer cannot print in, mm.
    margins_mm: Padding,
}

impl SupportedPaper {
    fn of(m: &JobMedia) -> Self {
        let mm = |hundredths: u32| f64::from(hundredths) / 100.0;
        Self {
            name: page_display_name(&m.name).unwrap_or_else(|| m.name.clone()),
            pwg_name: m.name.clone(),
            width_mm: mm(m.width),
            height_mm: mm(m.height),
            margins_mm: Padding {
                left: mm(m.margins.left),
                right: mm(m.margins.right),
                top: mm(m.margins.top),
                bottom: mm(m.margins.bottom),
            },
        }
    }
}

/// Output of `use_printer_paper`.
#[derive(Serialize, schemars::JsonSchema)]
pub struct UsedPaper {
    printer: String,
    /// False when the template already had the paper and margins; nothing
    /// applied.
    changed: bool,
    /// The printer's paper, now that of the document.
    paper: SupportedPaper,
    /// Media of the template now.
    media: Media,
    /// Media of the template before the change.
    previous_media: Media,
    /// Printable area of the page or of one label of the sheet.
    layout: LayoutFacts,
    /// Validation issues after the change.
    issues: Vec<Issue>,
    /// Revision of the document now.
    revision: u64,
}

/// Result of `use_loaded_tape`.
#[derive(Serialize)]
struct UsedTape {
    printer: String,
    /// The template already had the loaded tape and the printer's
    /// resolution; nothing applied.
    changed: bool,
    /// Loaded tape cassette, now the media's size and material.
    tape: Cassette,
    tape_source: TapeSource,
    /// Catalogue products that hold the loaded tape.
    products: Vec<String>,
    /// Printer resolution, now the media's.
    resolution: u32,
    /// Media of the template before the change.
    previous_media: Media,
    /// The layout scaled with the printable size (`convert_media`).
    scaled: bool,
    issues: Vec<Issue>,
    revision: u64,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct PrintParams {
    /// Document id from list_documents, or `editor` for the document in
    /// the editor window.
    doc: String,
    /// Data rows, one label each, `[{field: value}]`; for the document's
    /// own rows pass those of get_data_rows. Without rows, one label with
    /// field defaults.
    rows: Option<Vec<Row>>,
    /// Printer name or URI; see `printer_status`.
    printer: Option<String>,
    /// Full cuts between labels instead of half cuts. Models without a
    /// half cutter (printer_status `probe.model.supports_half_cut` false)
    /// always cut fully; the result then warns if the template asked for
    /// half cuts.
    full_cut: Option<bool>,
    /// Print on the loaded tape although an enforced tape type or colour
    /// differs or is unconfirmed (`tape_attribute_mismatch`). Default
    /// false. Ask the user before setting it. A different print width
    /// still refuses.
    allow_tape_mismatch: Option<bool>,
    /// Page printers: print although the printer does not report the
    /// template's paper size as loaded (`media mismatch`). Default false.
    /// Ask the user before setting it.
    allow_media_mismatch: Option<bool>,
    /// End the session after this job: its last label feeds and cuts, with
    /// no extra blank piece, so finish_session is not needed. Default false:
    /// the last label stays in the printer for the next job.
    finish: Option<bool>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct AutoParams {
    /// Document id from list_documents, or `editor` for the document in
    /// the editor window.
    doc: String,
    /// Data rows, one label each; for the document's own rows pass those
    /// of get_data_rows. Without rows, one label with defaults.
    rows: Option<Vec<Row>>,
    /// Printer name or URI; see `printer_status`.
    printer: Option<String>,
    /// Full cuts between labels instead of half cuts; see print_labels.
    full_cut: Option<bool>,
    /// Print on the loaded tape although an enforced tape type or colour
    /// differs or is unconfirmed (`tape_attribute_mismatch`). Default
    /// false. Ask the user before setting it. A different print width
    /// still refuses.
    allow_tape_mismatch: Option<bool>,
    /// Page printers: print although the printer does not report the
    /// template's paper size as loaded; see print_labels.
    allow_media_mismatch: Option<bool>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct ReferenceSheetParams {
    /// Document id from list_documents, or `editor` for the document in
    /// the editor window. Its media is a `label_sheet`.
    doc: String,
    /// Page printer name or `ipp://` URI; see `printer_status`.
    printer: Option<String>,
    /// Print although the printer does not report the sheet's paper size as
    /// loaded. Default false. Ask the user before setting it.
    allow_media_mismatch: Option<bool>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct FinishParams {
    /// Printer name or URI; see `printer_status`.
    printer: Option<String>,
    /// Keep the last label in the printer uncut so the next job pushes it
    /// out, saving tape. Default false: feed and cut it now.
    defer: Option<bool>,
}

/// Runs printer work on the runtime's blocking pool. A job or a probe
/// waits for the printer for seconds; on a runtime worker it would stall
/// the other sessions (the GUI host runs two workers).
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Res<T> + Send + 'static) -> Res<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| ToolError::Mcp(format!("Cannot complete printer call: {e}")))?
}

impl StripsmithServer {
    /// Prints a snapshot of the document; the workspace stays unlocked
    /// while the printer is contacted, so a host GUI keeps working.
    async fn print_doc(
        &self,
        doc: &str,
        rows: Option<Vec<Row>>,
        printer: Option<String>,
        opts: PrintOptions,
    ) -> Res<stripsmith_app::PrintOutcome> {
        let rows = rows
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(i, r)| (i + 1, r))
            .collect();
        let snapshot = self.lock().print_snapshot(&Self::doc_id(doc), rows)?;
        blocking(move || Ok(snapshot.print(printer.as_deref(), &opts)?)).await
    }

    /// Makes the tape and resolution of `report` the document's media.
    fn use_tape(&self, p: UseTapeParams, report: StatusReport) -> Res<UsedTape> {
        let report = report.into_ptouch("loaded tape")?;
        let (profile, loaded) = printer_tape(&report)?;
        let (spec, source) = match loaded {
            PrinterTape::Known { spec, source } => (spec, source),
            PrinterTape::WidthOnly(w) => {
                return Err(AppError::TapeRead(format!(
                    "Unconfirmed tape colours for {} mm tape: call set_loaded_tape first",
                    format_mm(w)
                ))
                .into());
            }
            PrinterTape::Unknown => {
                return Err(AppError::TapeRead(
                    "Unknown loaded tape, printer reports none: call set_loaded_tape first"
                        .to_owned(),
                )
                .into());
            }
        };
        let products = tape_products()
            .map(|c| c.matching(&spec).map(|x| x.code.clone()).collect())
            .unwrap_or_default();
        let mut ws = self.lock();
        let id = ws.resolve(&Self::doc_id(&p.doc))?;
        let t = ws.template(&id)?;
        let previous_media = t.media.clone();
        let cmd = adapt_to_printer(t, &spec, &profile, p.scale.unwrap_or(true))
            .map_err(AppError::from)?;
        let scaled = matches!(&cmd, Some(Command::Batch { commands })
            if commands.iter().any(|c| matches!(c, Command::ConvertMedia { .. })));
        let changed = cmd.is_some();
        let issues = match cmd {
            Some(cmd) => {
                let options = ApplyOptions {
                    label: Some(ai_label(Some("Use loaded tape"))),
                    ..ApplyOptions::default()
                };
                ws.apply_with(&id, vec![cmd], options)?.issues
            }
            None => Vec::new(),
        };
        let revision = ws.document(&id)?.document.revision();
        Ok(UsedTape {
            printer: report.target.name,
            changed,
            tape: spec,
            tape_source: source,
            products,
            resolution: profile.dpi(),
            previous_media,
            scaled,
            issues,
            revision,
        })
    }
}

impl StripsmithServer {
    /// Reads the paper of a page printer and makes it the document's.
    async fn take_printer_paper(&self, p: UsePaperParams) -> Res<UsedPaper> {
        let target = resolve(self.printer(&p.printer).as_deref(), None)?.into_page("paper")?;
        let id = self.lock().resolve(&Self::doc_id(&p.doc))?;
        // Media without paper refuses before the printer is contacted.
        PaperMedia::new(&self.lock().template(&id)?.media, &target.name)?;
        // The request runs without the workspace lock, so a host GUI keeps
        // working while a sleeping printer wakes.
        let (target, caps) = blocking(move || {
            let caps = target.capabilities()?;
            Ok((target, caps))
        })
        .await?;
        let options = ApplyOptions {
            label: Some(ai_label(Some("Paper from printer"))),
            expected_revision: p.expected_revision,
            ..ApplyOptions::default()
        };
        let mut ws = self.lock();
        let out = ws.use_printer_paper(&id, &target.name, &caps, options)?;
        Ok(UsedPaper {
            changed: out.changed(),
            paper: SupportedPaper::of(&out.taken.paper),
            media: out.taken.media,
            previous_media: out.previous_media,
            layout: ws.layout(&id)?,
            issues: out.issues,
            revision: ws.revision(&id)?,
            printer: target.name,
        })
    }
}

/// Returns the `printer_status` JSON of a page printer.
fn page_status(r: &PageStatus) -> Value {
    let probe = match &r.capabilities {
        Ok(c) => {
            let options = c.media_options();
            let supported: Vec<SupportedPaper> = options.iter().map(SupportedPaper::of).collect();
            json!({
                "state": state_name(c.state),
                "reasons": c.state_reasons,
                "make_and_model": c.make_and_model,
                "document_formats": c.document_formats,
                "raster_dpi": c.raster_dpis(),
                "color_modes": c.color_modes,
                "supported_media": supported,
            })
        }
        Err(e) => json!({ "error": e.to_string() }),
    };
    json!({
        "printer": r.target.name,
        "kind": "page",
        "uri": r.target.uri.to_string(),
        "probe": probe,
        "loaded_media": r.loaded_media(),
    })
}

/// Serialises a print outcome; a refused job (`job` null) is an error so
/// the client does not report it as printed.
fn print_result(outcome: Res<stripsmith_app::PrintOutcome>) -> CallToolResult {
    match outcome {
        Err(e) => error_result(&e),
        Ok(out) => {
            let refused = out.job.is_none();
            let overridable = !out.issues().any(|i| i.severity == Severity::Error)
                && out.issues().any(|i| i.needs_tape_override());
            let text = if overridable {
                "[print error]: Refused tape mismatch, nothing printed: switch tape, or ask the user and retry with allow_tape_mismatch"
            } else {
                "[print error]: Refused job, nothing printed: fix the issues below"
            };
            match json_content(&out) {
                Ok(c) if refused => CallToolResult::error(vec![ContentBlock::text(text), c]),
                Ok(c) => CallToolResult::success(vec![c]),
                Err(e) => error_result(&e),
            }
        }
    }
}

#[tool_router(router = print_router, vis = "pub(crate)")]
impl StripsmithServer {
    #[tool(
        title = "Read printer status",
        description = "Probes the printer and returns its state, reasons, the detected model (`probe.model`: profile id, name, `supports_half_cut`, unconfirmed values; printing uses it over the configured `device`, with a warning when they differ; an unsupported model gives `error` and `issue_url`, a link to show the user), battery level and extended error where the model reports them, the detected tape (width, media and colours from the printer's status block, with matching product codes), the tape confirmed with set_loaded_tape, and the session state. A page printer (an ipp:// URI) returns `kind` \"page\" with `probe`: state, reasons, `make_and_model`, `document_formats`, `raster_dpi`, `color_modes` and `supported_media` (name, pwg_name, width_mm, height_mm, margins_mm per side), plus `loaded_media` (paper sizes reported as loaded); `probe.error` when it cannot be read. Contacts the printer.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = true
        )
    )]
    async fn printer_status(&self, Parameters(p): Parameters<PrinterParams>) -> CallToolResult {
        let printer = self.printer(&p.printer);
        reply(blocking(move || -> Res<Value> {
            let report = match status(printer.as_deref())? {
                StatusReport::Ptouch(r) => r,
                StatusReport::Page(r) => return Ok(page_status(&r)),
            };
            let model = match &report.model {
                Some(Ok(d)) => json!(d),
                Some(Err(m)) => json!({
                    "error": AppError::UnsupportedModel(m.clone()).to_string(),
                    "issue_url": m.issue_url(),
                }),
                None => Value::Null,
            };
            let probe = match &report.probe {
                Ok(Some(s)) => json!({
                    "state": state_name(s.state),
                    "reasons": s.reasons,
                    "loaded_width_mm": s.loaded_width_mm,
                    "detected_tape": s.loaded_tape,
                    "detected_products": report.products.iter().map(|p| &p.code).collect::<Vec<_>>(),
                    "model": model,
                    "battery": s.cassette.as_ref().and_then(|c| c.battery).map(|b| b.to_string()),
                    "extended_error": s
                        .cassette
                        .as_ref()
                        .and_then(|c| c.extended_error)
                        .map(|e| e.to_string()),
                    "status_block": s.cassette.as_ref().map(|c| c.summary()),
                    "media_name": s.media_name,
                    "source": format!("{:?}", s.source).to_lowercase(),
                }),
                Ok(None) => Value::Null,
                Err(e) => json!({ "error": e.to_string() }),
            };
            Ok(json!({
                "printer": report.target.name,
                "kind": "ptouch",
                "uri": report.target.uri.to_string(),
                "device": report.target.device,
                "probe": probe,
                "state": report.state,
                "warnings": report.warnings,
            }))
        })
        .await)
    }

    #[tool(
        title = "Confirm loaded tape",
        description = "Confirms which tape is loaded (width, material type `media`, colours, or a catalogue `product`). Needed only when the printer serves no status block (printer_status `detected_tape` null); a detected tape takes precedence. Print jobs are refused when the loaded tape does not satisfy the template. Refuses a width that differs from the detected one. A failure lists the warnings that arose before it after the error line.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn set_loaded_tape(&self, Parameters(p): Parameters<TapeParams>) -> CallToolResult {
        let printer = self.printer(&p.printer);
        let req = TapeSetRequest {
            width_mm: p.width_mm,
            media: p.media,
            tape_color: p.tape_color,
            text_color: p.text_color,
            template_tape: None,
            product: p.product,
        };
        reply(blocking(move || Ok(tape_set(printer.as_deref(), req)?)).await)
    }

    #[tool(
        title = "Use loaded tape",
        description = "Probes the printer, then makes its loaded tape the size and material of the document's media and its resolution the media's, as one undo step (`AI: Use loaded tape`). With `scale` (default true) a tape of another printable size scales the layout. Returns the tape cassette, its source (`detected` from the status block or `confirmed` with set_loaded_tape), matching product codes, the `resolution`, the previous media (`previous_media`), whether the layout scaled and `changed` (false when the template already matched). Refuses label and page media, and page printers. Refuses when the printer reports a width but no colours: call set_loaded_tape first. Refuses an unreachable or stopped printer and an unsupported model (with `issue_url` to show the user). Contacts the printer.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn use_loaded_tape(&self, Parameters(p): Parameters<UseTapeParams>) -> CallToolResult {
        // The probe runs without the workspace lock, so a host GUI keeps
        // working while a sleeping printer wakes.
        let printer = self.printer(&p.printer);
        let report = blocking(move || Ok(status(printer.as_deref())?)).await;
        reply(report.and_then(|report| self.use_tape(p, report)))
    }

    #[tool(
        title = "Use paper of page printer",
        description = "Reads the paper a page printer supports, then sets its size and margins on the document's `page` or `label_sheet` media, as one undo step (`AI: Paper from printer`); the same as \"Paper from printer\" in the editor. Takes the printer's paper of the document's size (either orientation, within 0.5 mm; paper with margins before borderless paper), else the printer's default paper. Keeps the document's orientation, `resolution` and `output`. A page gets the printer's margins; a label sheet keeps its grid, gap and sheet margins and gets `label_margins` that keep every label inside the printable area (per side, the part of the printer's margin the sheet margin does not cover). The layout of the elements stays. `expected_revision` refuses the change when the document is at another revision. Returns the paper taken (`paper`: name, pwg_name, width_mm, height_mm, margins_mm of the portrait sheet), `changed` (false when the document had it already), `media`, `previous_media`, `layout`, validation `issues` and the `revision`. Refuses tape and label media, P-touch printers, an unreachable printer, and a label sheet whose labels would keep no usable area. Contacts the printer; prints nothing.",
        output_schema = schema_for_output::<UsedPaper>(),
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn use_printer_paper(&self, Parameters(p): Parameters<UsePaperParams>) -> CallToolResult {
        reply_structured(self.take_printer_paper(p).await)
    }

    #[tool(
        title = "Start print session",
        description = "Tape printers only (page printers refuse sessions). Opens a print session: labels print chained, each pushed out by the next, so tape is not wasted between jobs. Required before print_labels. End it with print_labels `finish` on the last job, or with finish_session. Returns the detected tape and warnings; a failure lists the warnings that arose before it after the error line.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = true
        )
    )]
    async fn start_session(&self, Parameters(p): Parameters<PrinterParams>) -> CallToolResult {
        let printer = self.printer(&p.printer);
        reply(blocking(move || Ok(start(printer.as_deref())?)).await)
    }

    #[tool(
        title = "Print labels",
        description = "PRINTS physical labels and uses tape (a page printer: PRINTS paper, for page media one page per row, for label_sheet media one label per row on as few sheets as hold them, as one job; no session needed, `finish` is refused; the result's `job` reports `pages` (printed pages or sheets), for a label sheet also `labels`, `media` (PWG paper name), `output` (`vector` or `raster`; a vector template on a printer without PDF prints raster, with a warning), `dpi` (for `vector` the design grid), `format`, `state` and `reasons`: `state` other than `completed` means the printer had not finished when the wait ended). A page printer refuses a template whose paper size it does not report as loaded unless `allow_media_mismatch` is true: ask the user before overriding. Tape: one label per row of `rows` (none: one label with field defaults) in the open session. The last label stays in the printer for the next job; with `finish` true the job ends with a feed and cut and ends the session (no extra blank piece; `job.ended_session` holds the final counters). Refuses on error-severity issues and when the loaded tape has another print width. A different enforced tape type or colour (`tape_attribute_mismatch`) also refuses unless `allow_tape_mismatch` is true: ask the user before overriding. An unsupported printer model refuses with a support link to show the user. Printing uses the model the printer reports; `notes` warn about a differing configured model and unconfirmed values of the model (half cut, print position): pass them on to the user. A failure lists the warnings that arose before it after the error line: pass them on too. Check render_preview and validate first.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = true
        )
    )]
    async fn print_labels(&self, Parameters(p): Parameters<PrintParams>) -> CallToolResult {
        let opts = PrintOptions {
            no_half_cut: p.full_cut.unwrap_or(false),
            allow_tape_mismatch: p.allow_tape_mismatch.unwrap_or(false)
                || p.allow_media_mismatch.unwrap_or(false),
            finish: p.finish.unwrap_or(false),
            ..PrintOptions::default()
        };
        let printer = self.printer(&p.printer);
        print_result(self.print_doc(&p.doc, p.rows, printer, opts).await)
    }

    #[tool(
        title = "Finish print session",
        description = "Tape printers only. Ends the print session. Cuts the last chained label at its end with a chained blank finish page unless `defer` is true, which leaves it in the printer for the next job. The blank stays in the printer as lead-in; nothing comes out loose. To end the session with a last print, pass `finish` to print_labels instead: no blank piece. A failure lists the warnings that arose before it after the error line.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = true
        )
    )]
    async fn finish_session(&self, Parameters(p): Parameters<FinishParams>) -> CallToolResult {
        let printer = self.printer(&p.printer);
        let defer = p.defer.unwrap_or(false);
        reply(blocking(move || Ok(finish(printer.as_deref(), defer)?)).await)
    }

    #[tool(
        title = "Print labels as single job",
        description = "PRINTS physical labels and uses tape (page printers: paper): a single job without a session, ending with feed and cut. Use for one-off labels; refused while a session is active. Page printers: one job, one page or sheet label per row, as print_labels. Same checks and `allow_tape_mismatch` / `allow_media_mismatch` overrides as print_labels: ask the user before overriding.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = true
        )
    )]
    async fn print_auto(&self, Parameters(p): Parameters<AutoParams>) -> CallToolResult {
        let opts = PrintOptions {
            auto: true,
            no_half_cut: p.full_cut.unwrap_or(false),
            allow_tape_mismatch: p.allow_tape_mismatch.unwrap_or(false)
                || p.allow_media_mismatch.unwrap_or(false),
            ..PrintOptions::default()
        };
        let printer = self.printer(&p.printer);
        print_result(self.print_doc(&p.doc, p.rows, printer, opts).await)
    }

    #[tool(
        title = "Print reference sheet",
        description = "PRINTS one page on normal paper for a `label_sheet` document, to check before the labels print that they will land on the label sheet; the same as \"Print reference sheet\" in the editor. Ask the user to load normal paper first, not the label sheet. The user then holds the page against an unprinted label sheet: the lines on it are the label borders, drawn on through the sheet margins as far as the printer prints; every label shows its number, its column and row, and a box 5 mm inside its edge. The page takes the paper, output, resolution and scaling of a print_labels job of the document, so an offset or scaling of the printer shows on it as it will on the labels. Data rows take no part. The result's `job` has the fields of a page job of print_labels (`pages` is 1), `notes` the warnings: pass them on to the user. Refuses a paper size the printer does not report as loaded unless `allow_media_mismatch` is true: ask the user before overriding. Refuses tape, label and page media, and P-touch printers. A failure lists the warnings that arose before it after the error line.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = true
        )
    )]
    async fn print_reference_sheet(
        &self,
        Parameters(p): Parameters<ReferenceSheetParams>,
    ) -> CallToolResult {
        let printer = self.printer(&p.printer);
        let allow = p.allow_media_mismatch.unwrap_or(false);
        let snapshot = self
            .lock()
            .print_snapshot(&Self::doc_id(&p.doc), Vec::new());
        reply(
            blocking(move || Ok(snapshot?.print_reference_sheet(printer.as_deref(), allow)?)).await,
        )
    }
}
