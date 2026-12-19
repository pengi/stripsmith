//! Page jobs: one page per data row, sent over IPP as one job: a vector
//! PDF of the page scenes, or bitmaps at a resolution the printer takes.
//!
//! Before rendering, [`plan_page_job`] matches the template's page to the
//! printer's paper (either orientation, within 0.5 mm), checks that the
//! paper is loaded, picks the output and resolution and compares the
//! margins. No tape check, tape warning or session applies to a page
//! printer.

use serde::{Serialize, Serializer};
use stripsmith_model::{
    Bitmap, Media, Padding, PageMedia, PageOutput, Severity, Template, format_mm,
    page_display_name, pt_p750w, pwg_name_for, validate,
};
use stripsmith_printer::page::{
    Dimension, DocumentFormat, JobOutcome, JobState, PageScaling, pwg_media_size,
};
use stripsmith_printer::{
    JobMedia, Margins, PageCapabilities, page_capabilities, print_pages, print_pdf,
};
use stripsmith_render::pdf::{self, Paper};
use stripsmith_render::{LabelScene, RenderTarget, Renderer};

use crate::error::{AppError, Result};
use crate::issue::{Issue, Note, Warning, row_tag};
use crate::printing::{PrintInput, PrintOptions, strip_code};
use crate::target::PageTarget;

/// Largest difference per side, in hundredths of a millimetre, between the
/// template's page and the printer's paper that still counts as the same
/// size; the same tolerance as `stripsmith_model::pwg_name_for`.
const SIZE_TOLERANCE: f64 = 50.0;

/// Page job sent by [`crate::print`] to a page printer.
#[derive(Debug, Clone, Serialize)]
pub struct PageJob {
    pub pages: usize,
    /// PWG media name of the paper, e.g. `iso_a4_210x297mm`.
    pub media: String,
    /// Output sent: `vector` PDF or `raster` bitmaps.
    pub output: PageOutput,
    /// Resolution of the bitmaps; for vector output the design grid that
    /// codes snap to.
    pub dpi: u32,
    /// MIME type the job was sent in.
    #[serde(serialize_with = "mime_type")]
    pub format: DocumentFormat,
    pub job_id: i32,
    /// Last job state the printer reported; anything but `completed`
    /// means the wait ran out first.
    #[serde(serialize_with = "state_keyword")]
    pub state: JobState,
    /// `job-state-reasons` without `none`.
    pub reasons: Vec<String>,
    /// `job-state-message`, when the printer sent one.
    pub message: Option<String>,
}

impl PageJob {
    /// Tells whether the printer reports the job as completed.
    pub fn is_completed(&self) -> bool {
        self.state == JobState::Completed
    }
}

fn mime_type<S: Serializer>(f: &DocumentFormat, s: S) -> std::result::Result<S::Ok, S::Error> {
    s.serialize_str(f.mime_type())
}

fn state_keyword<S: Serializer>(st: &JobState, s: S) -> std::result::Result<S::Ok, S::Error> {
    s.serialize_str(st.keyword())
}

/// Paper and output of a page job.
#[derive(Debug, Clone, PartialEq)]
pub struct PagePlan {
    /// The printer's paper of the template's size; its margins go to the
    /// printer in `media-col`.
    pub media: JobMedia,
    pub output: PlannedOutput,
    /// Scaling the job asks for. The printer may still answer that it does
    /// not take it ([`JobOutcome::scaling`]).
    pub scaling: PageScaling,
}

/// Document a page job sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlannedOutput {
    /// Vector PDF of the page scenes, built on the template's dot grid.
    Vector,
    /// Bitmaps at `dpi`, sent in `format`.
    Raster { dpi: u32, format: DocumentFormat },
}

impl PlannedOutput {
    /// Returns the document format sent.
    pub fn format(self) -> DocumentFormat {
        match self {
            PlannedOutput::Vector => DocumentFormat::Pdf,
            PlannedOutput::Raster { format, .. } => format,
        }
    }

    /// Returns the kind of output: vector or raster.
    pub fn kind(self) -> PageOutput {
        match self {
            PlannedOutput::Vector => PageOutput::Vector,
            PlannedOutput::Raster { .. } => PageOutput::Raster,
        }
    }

    /// Returns `as vector PDF`, or `at 600 dpi as image/pwg-raster`.
    pub fn describe(self) -> String {
        match self {
            PlannedOutput::Vector => "as vector PDF".to_owned(),
            PlannedOutput::Raster { dpi, format } => {
                format!("at {dpi} dpi as {}", format.mime_type())
            }
        }
    }
}

/// Returns the display name of a page size: `A4`, else `100 × 150 mm`.
pub fn describe_page_size(width_mm: f64, height_mm: f64) -> String {
    page_display_name(&pwg_name_for(width_mm, height_mm))
        .unwrap_or_else(|| format!("{} × {} mm", format_mm(width_mm), format_mm(height_mm)))
}

/// Returns the display name of a PWG media name, else the name itself.
fn media_display_name(name: &str) -> String {
    page_display_name(name).unwrap_or_else(|| name.to_owned())
}

/// Tells whether `w` × `h` (hundredths of a millimetre) is the page's size
/// in either orientation.
fn same_size(page: &PageMedia, w: u32, h: u32) -> bool {
    let near = |mm: f64, v: u32| (mm * 100.0 - f64::from(v)).abs() <= SIZE_TOLERANCE;
    (near(page.width, w) && near(page.height, h)) || (near(page.width, h) && near(page.height, w))
}

/// Returns the template margins on the portrait sheet in hundredths of a
/// millimetre. A landscape design lies turned 90° clockwise on the sheet:
/// its left edge feeds first (top), its bottom edge is on the left.
fn sheet_margins(page: &PageMedia) -> [(&'static str, f64); 4] {
    let Padding {
        left,
        right,
        top,
        bottom,
    } = page.margins;
    let landscape = page.width > page.height;
    let (t, b, l, r) = if landscape {
        (left, right, bottom, top)
    } else {
        (top, bottom, left, right)
    };
    [
        ("top", t * 100.0),
        ("bottom", b * 100.0),
        ("left", l * 100.0),
        ("right", r * 100.0),
    ]
}

/// Returns the sides where the printer's margins exceed the template's, as
/// `top 5 mm < 6.35 mm`.
fn narrower_margins(page: &PageMedia, printer: &Margins) -> Vec<String> {
    let theirs = [printer.top, printer.bottom, printer.left, printer.right];
    sheet_margins(page)
        .iter()
        .zip(theirs)
        .filter(|((_, ours), theirs)| f64::from(*theirs) > ours + 0.5)
        .map(|((side, ours), theirs)| {
            format!(
                "{side} {} mm < {} mm",
                format_mm(ours / 100.0),
                format_mm(f64::from(theirs) / 100.0)
            )
        })
        .collect()
}

/// Warns that `printer` offers no way to turn page scaling off.
fn scaling_warning(printer: &str) -> Warning {
    Warning::new(
        "printer",
        format!("Missing scaling control on printer `{printer}`: page may print scaled"),
    )
}

/// Plans a page job of `page` on a printer with `caps`.
///
/// - Paper: the printer's media of the page's size (either orientation,
///   0.5 mm) from [`PageCapabilities::media_options`], preferring margins
///   within the template's and bordered over borderless; a size listed
///   only in `media-supported` without margins gets zero margins. None
///   refuses with [`AppError::Print`].
/// - Loaded: when the printer reports `media-ready` and the size is not
///   among it, refuses with [`AppError::MediaNotReady`]; with
///   `allow_mismatch` it warns instead.
/// - Output: vector media go as vector PDF when the printer takes PDF,
///   else as raster with a warning. Raster: the template's resolution when
///   the printer takes it in a format this library writes, else
///   [`PageCapabilities::preferred_dpi`], with a warning for raster media
///   (vector media already warn).
/// - Margins: warns when the printer's margins exceed the template's.
/// - Scaling: jobs ask for none; warns when the printer does not list that
///   choice. Scaling never refuses a job.
pub fn plan_page_job(
    printer: &str,
    page: &PageMedia,
    caps: &PageCapabilities,
    allow_mismatch: bool,
    warnings: &mut Vec<Warning>,
) -> Result<PagePlan> {
    let size = describe_page_size(page.width, page.height);
    let mut candidates: Vec<JobMedia> = caps
        .media_options()
        .into_iter()
        .filter(|m| same_size(page, m.width, m.height))
        .collect();
    if candidates.is_empty() {
        // The printer reports no margins for these sizes: send the size
        // alone and keep the template's own margins blank.
        candidates = caps
            .media_supported
            .iter()
            .filter_map(|name| {
                let (width, height) = pwg_media_size(name)?;
                same_size(page, width, height).then(|| JobMedia {
                    name: name.clone(),
                    width,
                    height,
                    margins: Margins::default(),
                })
            })
            .take(1)
            .collect();
    }
    let fits = |m: &JobMedia| narrower_margins(page, &m.margins).is_empty();
    let bordered = |m: &JobMedia| m.margins != Margins::default();
    let media = candidates
        .iter()
        .find(|m| fits(m) && bordered(m))
        .or_else(|| candidates.iter().find(|m| fits(m)))
        .or_else(|| candidates.first())
        .cloned()
        .ok_or_else(|| {
            let mut offered: Vec<String> = Vec::new();
            for name in &caps.media_supported {
                if name.starts_with("custom_min_") || name.starts_with("custom_max_") {
                    continue;
                }
                let shown = media_display_name(name);
                if !offered.contains(&shown) {
                    offered.push(shown);
                }
            }
            let offered = if offered.is_empty() {
                "none reported".to_owned()
            } else {
                offered.join(", ")
            };
            AppError::Print(format!(
                "Unsupported page size {size} on printer `{printer}`, printer supports: {offered}"
            ))
        })?;

    let ready: Vec<(String, u32, u32)> = caps
        .media_ready
        .iter()
        .filter_map(|n| pwg_media_size(n).map(|(w, h)| (n.clone(), w, h)))
        .chain(caps.media_col_ready.iter().filter_map(|c| {
            let (Dimension::Exact(w), Dimension::Exact(h)) = (c.width, c.height) else {
                return None;
            };
            let name = c
                .size_name
                .clone()
                .unwrap_or_else(|| pwg_name_for(f64::from(w) / 100.0, f64::from(h) / 100.0));
            Some((name, w, h))
        }))
        .collect();
    let reports_ready = !caps.media_ready.is_empty() || !caps.media_col_ready.is_empty();
    if reports_ready && !ready.iter().any(|(_, w, h)| same_size(page, *w, *h)) {
        let mut loaded: Vec<String> = Vec::new();
        for (name, _, _) in &ready {
            let shown = media_display_name(name);
            if !loaded.contains(&shown) {
                loaded.push(shown);
            }
        }
        let loaded = if loaded.is_empty() {
            "unknown sizes".to_owned()
        } else {
            loaded.join(", ")
        };
        if !allow_mismatch {
            return Err(AppError::MediaNotReady(format!(
                "Unloaded {size} paper in printer `{printer}`, loaded: {loaded}: load it or allow mismatch"
            )));
        }
        warnings.push(Warning::new(
            "media",
            format!(
                "Unloaded {size} paper in printer `{printer}`, loaded: {loaded}: printing anyway"
            ),
        ));
    }

    let wanted = page.resolution;
    let raster = || -> Result<(u32, DocumentFormat, bool)> {
        match caps.choose_format(wanted) {
            Ok(format) => Ok((wanted, format, false)),
            Err(_) => {
                let dpi = caps.preferred_dpi()?;
                Ok((dpi, caps.choose_format(dpi)?, true))
            }
        }
    };
    let output = match page.output {
        PageOutput::Vector if caps.accepts_pdf() => PlannedOutput::Vector,
        PageOutput::Vector => {
            let (dpi, format, _) = raster()?;
            warnings.push(Warning::new(
                "printer",
                format!(
                    "Unsupported vector output on printer `{printer}`: printing raster at {dpi} dpi"
                ),
            ));
            PlannedOutput::Raster { dpi, format }
        }
        PageOutput::Raster => {
            let (dpi, format, changed) = raster()?;
            if changed {
                warnings.push(Warning::new(
                    "printer",
                    format!("Unsupported resolution {wanted} dpi on printer `{printer}`: printing at {dpi} dpi"),
                ));
            }
            PlannedOutput::Raster { dpi, format }
        }
    };

    let narrow = narrower_margins(page, &media.margins);
    if !narrow.is_empty() {
        warnings.push(Warning::new(
            "printer",
            format!(
                "Narrower template margins than printer on {size}: {}: ink there may not print",
                narrow.join(", ")
            ),
        ));
    }
    let scaling = caps.scaling();
    if scaling == PageScaling::PrinterDefault {
        warnings.push(scaling_warning(printer));
    }
    Ok(PagePlan {
        media,
        output,
        scaling,
    })
}

/// Returns `src` on a `width` × `length` bitmap, centred; the printer's
/// paper may differ from the template's page by up to 0.5 mm.
fn fit_bitmap(src: Bitmap, width: usize, length: usize) -> Bitmap {
    if (src.width(), src.length()) == (width, length) {
        return src;
    }
    let mut out = Bitmap::new(width, length);
    let offset = |to: usize, from: usize| (to as isize - from as isize) / 2;
    let (dl, dp) = (offset(length, src.length()), offset(width, src.width()));
    for line in 0..src.length() {
        let Some(l) = line.checked_add_signed(dl).filter(|&l| l < length) else {
            continue;
        };
        if src.is_line_blank(line) {
            continue;
        }
        for pin in 0..src.width() {
            if let Some(p) = pin.checked_add_signed(dp).filter(|&p| p < width)
                && src.get(line, pin)
            {
                out.set(l, p, true);
            }
        }
    }
    out
}

/// Builds the scene of every row for a page at `dpi` and adds the render
/// issues to `notes`. Returns `None` when an issue is an error or the
/// template checks before already refuse the job (`ok` false).
fn checked_scenes(
    input: &PrintInput<'_>,
    dpi: u32,
    mut ok: bool,
    renderer: &mut Renderer,
    notes: &mut Vec<Note>,
) -> Result<Option<Vec<LabelScene>>> {
    let total = input.rows.len();
    let mut labels = Vec::with_capacity(total);
    for (n, row) in &input.rows {
        let label = renderer.scene(
            input.template.as_ref(),
            row,
            RenderTarget::Page { dpi },
            input.resources.as_ref(),
        )?;
        for issue in &label.issues {
            ok &= issue.severity != Severity::Error;
            let issue = Issue::from_render(issue.clone(), row_tag(*n, total));
            notes.push(Note::Issue(issue));
        }
        labels.push(label);
    }
    Ok(ok.then_some(labels))
}

/// Validates a page template: the profile is irrelevant to page media
/// (`validate` skips the tape printer checks for it), so any serves.
pub(crate) fn validate_page(template: &Template) -> Vec<Issue> {
    validate(template, &pt_p750w(), None)
        .into_iter()
        .map(Issue::from_validation)
        .collect()
}

/// Prints all rows on a page printer, one page per row, as one job named
/// after the template. Returns `None` when issues refuse the job; nothing
/// was sent then.
pub(crate) fn print_page<'a>(
    target: &PageTarget,
    opts: &PrintOptions,
    renderer: &mut Renderer,
    input: impl FnOnce() -> Result<PrintInput<'a>>,
    notes: &mut Vec<Note>,
) -> Result<Option<PageJob>> {
    let name = &target.name;
    if opts.finish {
        return Err(AppError::Print(format!(
            "Unsupported session on page printer `{name}`: use `stripsmith print` or `stripsmith auto` without `--finish`"
        )));
    }
    let input = input()?;
    if input.rows.is_empty() {
        return Err(AppError::Data("Missing data rows".to_owned()));
    }
    let template = input.template.as_ref();
    let page = match &template.media {
        Media::Page(p) => p,
        other => {
            return Err(AppError::Print(format!(
                "Unsupported {} media on page printer `{name}`, expected page media",
                other.type_name()
            )));
        }
    };
    let caps = page_capabilities(&target.uri).map_err(|e| AppError::PrinterUnavailable {
        headline: format!("Cannot reach `{name}`"),
        detail: Some(strip_code(&e.to_string()).to_owned()),
    })?;
    let mut warnings = Vec::new();
    let plan = plan_page_job(name, page, &caps, opts.allow_tape_mismatch, &mut warnings);
    notes.extend(warnings.into_iter().map(Note::Warning));
    let plan = plan?;

    let mut ok = true;
    for path in &input.missing_assets {
        ok = false;
        notes.push(Note::Issue(Issue::missing_asset(path)));
    }
    let issues = validate_page(template);
    ok &= !crate::issue::has_errors(&issues);
    notes.extend(issues.into_iter().map(Note::Issue));
    let job_name = if template.name.trim().is_empty() {
        "stripsmith"
    } else {
        template.name.as_str()
    };
    let total = input.rows.len();
    let (dpi, outcome) = match plan.output {
        PlannedOutput::Raster { dpi, .. } => {
            let (width, length) = plan.media.size_dots(dpi);
            let Some(labels) = checked_scenes(&input, dpi, ok, renderer, notes)? else {
                return Ok(None);
            };
            let pages = labels
                .into_iter()
                .map(|label| Ok(fit_bitmap(renderer.rasterize(label)?.bitmap, width, length)))
                .collect::<Result<Vec<_>>>()?;
            (
                dpi,
                print_pages(&target.uri, &pages, dpi, &plan.media, job_name)?,
            )
        }
        PlannedOutput::Vector => {
            let dpi = page.resolution;
            let Some(labels) = checked_scenes(&input, dpi, ok, renderer, notes)? else {
                return Ok(None);
            };
            let scenes: Vec<_> = labels.into_iter().map(|label| label.scene).collect();
            let paper = Paper {
                width_mm: f64::from(plan.media.width) / 100.0,
                height_mm: f64::from(plan.media.height) / 100.0,
            };
            let document = pdf::write(&scenes, paper)?;
            drop(scenes);
            (
                dpi,
                print_pdf(&target.uri, document, &plan.media, job_name)?,
            )
        }
    };
    let JobOutcome {
        job_id,
        state,
        reasons,
        message,
        format,
        scaling,
    } = outcome;
    // The plan already warned about a printer that does not list the choice.
    if (plan.scaling, scaling) == (PageScaling::Off, PageScaling::PrinterDefault) {
        notes.push(Note::Warning(scaling_warning(name)));
    }
    let job = PageJob {
        pages: total,
        media: plan.media.name.clone(),
        output: plan.output.kind(),
        dpi,
        format,
        job_id,
        state,
        reasons,
        message,
    };
    let why = || {
        let mut parts: Vec<String> = Vec::new();
        if !job.reasons.is_empty() {
            parts.push(stripsmith_printer::error::describe_reasons(&job.reasons));
        }
        parts.extend(job.message.clone());
        if parts.is_empty() {
            "no reason given".to_owned()
        } else {
            parts.join("; ")
        }
    };
    match job.state {
        JobState::Completed => {}
        JobState::Canceled | JobState::Aborted => {
            let what = if job.state == JobState::Canceled {
                "Canceled"
            } else {
                "Aborted"
            };
            return Err(AppError::Print(format!(
                "{what} job {} on page printer `{name}`: {}",
                job.job_id,
                why()
            )));
        }
        state => notes.push(Note::Warning(Warning::new(
            "printer",
            format!(
                "Unfinished job {} on page printer `{name}` after wait: state {}, {}",
                job.job_id,
                state.keyword(),
                why()
            ),
        ))),
    }
    Ok(Some(job))
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_printer::PrinterState;
    use stripsmith_printer::page::{MarginsSupported, Resolution};

    fn caps() -> PageCapabilities {
        PageCapabilities {
            make_and_model: Some("Laser 1000".into()),
            state: PrinterState::Idle,
            state_reasons: Vec::new(),
            document_formats: vec!["image/pwg-raster".into(), "application/pdf".into()],
            media_supported: vec![
                "iso_a4_210x297mm".into(),
                "na_letter_8.5x11in".into(),
                "iso_a5_148x210mm".into(),
            ],
            media_ready: vec!["iso_a4_210x297mm".into()],
            media_default: Some("iso_a4_210x297mm".into()),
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
            pwg_raster_resolutions: vec![Resolution { x: 600, y: 600 }],
            pwg_raster_types: vec!["black_1".into()],
            color_modes: Vec::new(),
            scaling_modes: vec!["auto".into(), "none".into()],
            sides: Vec::new(),
        }
    }

    /// Returns a raster page.
    fn a4(width: f64, height: f64, margin: f64, dpi: u32) -> PageMedia {
        PageMedia {
            output: PageOutput::Raster,
            ..PageMedia::new(width, height, Padding::uniform(margin), dpi)
        }
    }

    fn vector(width: f64, height: f64, margin: f64, dpi: u32) -> PageMedia {
        PageMedia::new(width, height, Padding::uniform(margin), dpi)
    }

    #[test]
    fn plans_a4_in_either_orientation() {
        let mut w = Vec::new();
        let plan = plan_page_job(
            "laser",
            &a4(210.0, 297.0, 10.0, 600),
            &caps(),
            false,
            &mut w,
        )
        .unwrap();
        assert_eq!(plan.media.name, "iso_a4_210x297mm");
        assert!(matches!(
            plan.output,
            PlannedOutput::Raster {
                dpi: 600,
                format: DocumentFormat::PwgRaster(_)
            }
        ));
        assert!(w.is_empty(), "{w:?}");
        let plan = plan_page_job(
            "laser",
            &a4(297.2, 209.7, 10.0, 600),
            &caps(),
            false,
            &mut w,
        )
        .unwrap();
        assert_eq!(plan.media.name, "iso_a4_210x297mm");
    }

    #[test]
    fn refuses_unsupported_size() {
        let e = plan_page_job(
            "laser",
            &a4(100.0, 100.0, 5.0, 300),
            &caps(),
            false,
            &mut Vec::new(),
        )
        .unwrap_err();
        assert_eq!(
            e.to_string(),
            "[print error]: Unsupported page size 100 × 100 mm on printer `laser`, printer supports: A4, Letter, A5"
        );
    }

    #[test]
    fn unloaded_paper_refuses_unless_allowed() {
        let page = a4(148.0, 210.0, 10.0, 600);
        let e = plan_page_job("laser", &page, &caps(), false, &mut Vec::new()).unwrap_err();
        assert_eq!(
            e.to_string(),
            "[media mismatch]: Unloaded A5 paper in printer `laser`, loaded: A4: load it or allow mismatch"
        );
        assert!(e.is_overridable() && e.is_refusal());
        let mut w = Vec::new();
        plan_page_job("laser", &page, &caps(), true, &mut w).unwrap();
        assert_eq!(
            w[0].to_string(),
            "[media warning]: Unloaded A5 paper in printer `laser`, loaded: A4: printing anyway"
        );
        // No media-ready: nothing to compare.
        let mut c = caps();
        c.media_ready.clear();
        assert!(plan_page_job("laser", &page, &c, false, &mut Vec::new()).is_ok());
    }

    #[test]
    fn resolution_and_margins_warn() {
        let mut w = Vec::new();
        let mut c = caps();
        c.document_formats = vec!["image/pwg-raster".into()];
        let plan = plan_page_job("laser", &a4(210.0, 297.0, 5.0, 300), &c, false, &mut w).unwrap();
        assert_eq!(plan.output.kind(), PageOutput::Raster);
        assert!(matches!(
            plan.output,
            PlannedOutput::Raster { dpi: 600, .. }
        ));
        let shown: Vec<String> = w.iter().map(ToString::to_string).collect();
        assert_eq!(
            shown,
            [
                "[printer warning]: Unsupported resolution 300 dpi on printer `laser`: printing at 600 dpi",
                "[printer warning]: Narrower template margins than printer on A4: left 5 mm < 6.35 mm, right 5 mm < 6.35 mm: ink there may not print",
            ]
        );
        // PDF takes any resolution: the template's stays.
        let mut w = Vec::new();
        let plan = plan_page_job(
            "laser",
            &a4(210.0, 297.0, 10.0, 300),
            &caps(),
            false,
            &mut w,
        )
        .unwrap();
        assert_eq!(
            plan.output,
            PlannedOutput::Raster {
                dpi: 300,
                format: DocumentFormat::Pdf
            }
        );
        assert!(w.is_empty(), "{w:?}");
    }

    /// Vector media go as vector PDF to printers that take PDF, at any
    /// resolution, without warnings.
    #[test]
    fn vector_goes_as_pdf() {
        let mut w = Vec::new();
        for dpi in [300, 600, 1000] {
            let plan = plan_page_job(
                "laser",
                &vector(210.0, 297.0, 10.0, dpi),
                &caps(),
                false,
                &mut w,
            )
            .unwrap();
            assert_eq!(plan.output, PlannedOutput::Vector);
            assert_eq!(plan.output.format(), DocumentFormat::Pdf);
            assert_eq!(plan.output.describe(), "as vector PDF");
        }
        assert!(w.is_empty(), "{w:?}");
    }

    /// Vector media on a printer without PDF print raster, at the
    /// template's resolution when the printer takes it, else at its own,
    /// with one warning either way.
    #[test]
    fn vector_falls_back_to_raster() {
        let mut c = caps();
        c.document_formats = vec!["image/pwg-raster".into()];
        let mut w = Vec::new();
        let plan =
            plan_page_job("laser", &vector(210.0, 297.0, 10.0, 600), &c, false, &mut w).unwrap();
        assert!(matches!(
            plan.output,
            PlannedOutput::Raster {
                dpi: 600,
                format: DocumentFormat::PwgRaster(_)
            }
        ));
        assert_eq!(plan.output.describe(), "at 600 dpi as image/pwg-raster");
        let mut w2 = Vec::new();
        let plan = plan_page_job(
            "laser",
            &vector(210.0, 297.0, 10.0, 300),
            &c,
            false,
            &mut w2,
        )
        .unwrap();
        assert!(matches!(
            plan.output,
            PlannedOutput::Raster { dpi: 600, .. }
        ));
        w.extend(w2);
        let shown: Vec<String> = w.iter().map(ToString::to_string).collect();
        assert_eq!(
            shown,
            [
                "[printer warning]: Unsupported vector output on printer `laser`: printing raster at 600 dpi",
                "[printer warning]: Unsupported vector output on printer `laser`: printing raster at 600 dpi",
            ]
        );
        // Neither PDF nor PWG raster: refused as before.
        c.document_formats = vec!["image/urf".into()];
        assert!(
            plan_page_job(
                "laser",
                &vector(210.0, 297.0, 10.0, 600),
                &c,
                false,
                &mut Vec::new()
            )
            .is_err()
        );
    }

    /// A printer that does not list `none` prints with one warning.
    #[test]
    fn missing_scaling_control_warns() {
        let page = vector(210.0, 297.0, 10.0, 300);
        let mut c = caps();
        let mut w = Vec::new();
        let plan = plan_page_job("laser", &page, &c, false, &mut w).unwrap();
        assert_eq!(plan.scaling, PageScaling::Off);
        assert!(w.is_empty(), "{w:?}");
        for modes in [vec![], vec!["auto".to_owned(), "fit".to_owned()]] {
            c.scaling_modes = modes;
            let mut w = Vec::new();
            let plan = plan_page_job("laser", &page, &c, false, &mut w).unwrap();
            assert_eq!(plan.scaling, PageScaling::PrinterDefault);
            let shown: Vec<String> = w.iter().map(ToString::to_string).collect();
            assert_eq!(
                shown,
                [
                    "[printer warning]: Missing scaling control on printer `laser`: page may print scaled"
                ]
            );
        }
    }

    /// A landscape design lies turned on the sheet: its left and right
    /// margins are the sheet's top and bottom.
    #[test]
    fn landscape_margins_turn_with_the_page() {
        let mut page = a4(297.0, 210.0, 10.0, 600);
        page.margins.top = 5.0;
        let printer = Margins {
            top: 423,
            bottom: 423,
            left: 635,
            right: 635,
        };
        assert_eq!(narrower_margins(&page, &printer), ["right 5 mm < 6.35 mm"]);
    }

    #[test]
    fn fit_centres_the_page() {
        let mut b = Bitmap::new(4, 4);
        b.set(0, 0, true);
        b.set(3, 3, true);
        let out = fit_bitmap(b, 6, 2);
        assert_eq!((out.width(), out.length()), (6, 2));
        // One line cut at each end, one pin added at each side.
        assert!(!out.get(0, 1) && !out.get(1, 4));
        let mut b = Bitmap::new(2, 2);
        b.set(1, 1, true);
        let out = fit_bitmap(b, 4, 4);
        assert!(out.get(2, 2));
    }
}
