//! Page jobs: one page per data row, or label sheets with one label per
//! data row, sent over IPP as one job: a vector PDF of the pages, or
//! bitmaps at a resolution the printer takes.
//!
//! A job runs in three steps:
//!
//! 1. [`plan_page_job`] matches the template's paper to the printer's
//!    (either orientation, within 0.5 mm), checks that the paper is loaded,
//!    picks the output and resolution and compares the margins.
//! 2. `job_pages` places the label scenes on pages.
//! 3. `send_pages` sends the pages as the plan says. Jobs with one plan
//!    print on the same dots, whatever is drawn on their pages.
//!
//! No tape check, tape warning or session applies to a page printer.

use serde::{Serialize, Serializer};
use stripsmith_model::{
    Bitmap, LabelSheetMedia, Media, Padding, PageMedia, PageOutput, PaperSpec, Severity, Template,
    format_mm, page_display_name, pt_p750w, pwg_name_for, validate,
};
use stripsmith_printer::page::{
    Dimension, DocumentFormat, JobOutcome, JobState, PageScaling, pwg_media_size,
};
use stripsmith_printer::{JobMedia, Margins, PageCapabilities, print_pages, print_pdf};
use stripsmith_render::pdf::{self, Paper};
use stripsmith_render::{
    FillFromStart, Rasterizer, RenderTarget, Renderer, Scene, ScenePage, SheetAllocator,
    SheetLayout,
};

use crate::error::{AppError, Result};
use crate::issue::{Issue, Note, Warning, row_tag};
use crate::printing::{PrintInput, PrintOptions};
use crate::target::PageTarget;

/// Largest difference per side, in hundredths of a millimetre, between the
/// template's page and the printer's paper that still counts as the same
/// size; the same tolerance as `stripsmith_model::pwg_name_for`.
const SIZE_TOLERANCE: f64 = 50.0;

/// Media a page printer prints: what planning and composing a job need of
/// it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PaperMedia<'a> {
    /// One page per data row.
    Page(&'a PageMedia),
    /// One label per data row, several on a sheet.
    LabelSheet(&'a LabelSheetMedia),
}

impl<'a> PaperMedia<'a> {
    /// Returns the paper media of a template for page printer `printer`.
    /// Fails with [`AppError::Print`] for tape and single labels.
    pub fn new(media: &'a Media, printer: &str) -> Result<Self> {
        match media {
            Media::Page(p) => Ok(Self::Page(p)),
            Media::LabelSheet(s) => Ok(Self::LabelSheet(s)),
            Media::Tape(_) | Media::Label(_) => Err(AppError::Print(format!(
                "Unsupported {} media on page printer `{printer}`, expected page or label_sheet media",
                media.type_name()
            ))),
        }
    }

    /// Returns the paper.
    pub fn paper(self) -> &'a PaperSpec {
        match self {
            Self::Page(p) => &p.paper,
            Self::LabelSheet(s) => &s.paper,
        }
    }

    /// Returns the margins from the edges of the paper to the usable area,
    /// in mm in the design view; on a label sheet those of the outermost
    /// labels ([`LabelSheetMedia::total_margins`]).
    pub fn margins(self) -> Padding {
        match self {
            Self::Page(p) => p.margins,
            Self::LabelSheet(s) => s.total_margins(),
        }
    }
}

/// Allocator every print job places its labels on sheets with. Previews and
/// position lists use it too, so they show what prints.
pub const SHEET_ALLOCATOR: FillFromStart = FillFromStart;

/// What the pages of a job show. The plan of a job follows from the media
/// alone; the content decides the wording of warnings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PageContent<'a> {
    /// The data rows, as pages or labels.
    Rows(PaperMedia<'a>),
    /// The reference sheet of a label sheet ([`crate::reference_sheet`]).
    ReferenceSheet(&'a LabelSheetMedia),
}

impl<'a> PageContent<'a> {
    /// Returns the media the job is planned for: for a reference sheet the
    /// label sheet itself, so both get one plan.
    pub fn media(self) -> PaperMedia<'a> {
        match self {
            Self::Rows(media) => media,
            Self::ReferenceSheet(sheet) => PaperMedia::LabelSheet(sheet),
        }
    }
}

impl<'a> From<PaperMedia<'a>> for PageContent<'a> {
    fn from(media: PaperMedia<'a>) -> Self {
        Self::Rows(media)
    }
}

/// What a page job printed. Serialises as `pages`, with `labels` beside it
/// for label sheets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum PrintedPages {
    /// One page per data row.
    Pages { pages: usize },
    /// `labels` labels, one per data row, on `pages` sheets.
    LabelSheets { labels: usize, pages: usize },
}

impl PrintedPages {
    /// Returns the number of printed pages or sheets.
    pub fn pages(self) -> usize {
        match self {
            Self::Pages { pages } | Self::LabelSheets { pages, .. } => pages,
        }
    }
}

/// Returns `1 page`, `2 pages`.
fn counted(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

/// Page job sent to a page printer by [`crate::print`] or
/// [`crate::print_reference_sheet`].
#[derive(Debug, Clone, Serialize)]
pub struct PageJob {
    #[serde(flatten)]
    pub content: PrintedPages,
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

    /// Returns `3 pages on A4`, or `23 labels on 2 sheets of A4`.
    pub fn describe(&self) -> String {
        let paper = media_display_name(&self.media);
        match self.content {
            PrintedPages::Pages { pages } => format!("{} on {paper}", counted(pages, "page")),
            PrintedPages::LabelSheets { labels, pages } => format!(
                "{} on {} of {paper}",
                counted(labels, "label"),
                counted(pages, "sheet")
            ),
        }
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

impl PagePlan {
    /// Returns the edges of a page on `paper`, in mm in the design view,
    /// that the printer does not print: the margins of the planned paper,
    /// less the part of it outside the page. The page lies centred on the
    /// printer's paper, which may differ by up to 0.5 mm.
    pub fn unprintable(&self, paper: &PaperSpec) -> Padding {
        let mm = |hundredths: u32| f64::from(hundredths) / 100.0;
        let (short, long) = (paper.width.min(paper.height), paper.width.max(paper.height));
        let m = &self.media;
        let across = (mm(m.width) - short) / 2.0;
        let along = (mm(m.height) - long) / 2.0;
        paper.design_margins(&Padding {
            left: (mm(m.margins.left) - across).max(0.0),
            right: (mm(m.margins.right) - across).max(0.0),
            top: (mm(m.margins.top) - along).max(0.0),
            bottom: (mm(m.margins.bottom) - along).max(0.0),
        })
    }
}

/// Document a page job sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlannedOutput {
    /// Vector PDF of the page scenes, built on the template's grid of `dpi`
    /// dots per inch.
    Vector { dpi: u32 },
    /// Bitmaps at `dpi`, sent in `format`.
    Raster { dpi: u32, format: DocumentFormat },
}

impl PlannedOutput {
    /// Returns the document format sent.
    pub fn format(self) -> DocumentFormat {
        match self {
            PlannedOutput::Vector { .. } => DocumentFormat::Pdf,
            PlannedOutput::Raster { format, .. } => format,
        }
    }

    /// Returns the resolution the scenes are built at.
    pub fn dpi(self) -> u32 {
        match self {
            PlannedOutput::Vector { dpi } | PlannedOutput::Raster { dpi, .. } => dpi,
        }
    }

    /// Returns the kind of output: vector or raster.
    pub fn kind(self) -> PageOutput {
        match self {
            PlannedOutput::Vector { .. } => PageOutput::Vector,
            PlannedOutput::Raster { .. } => PageOutput::Raster,
        }
    }

    /// Returns `as vector PDF`, or `at 600 dpi as image/pwg-raster`.
    pub fn describe(self) -> String {
        match self {
            PlannedOutput::Vector { .. } => "as vector PDF".to_owned(),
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
pub(crate) fn media_display_name(name: &str) -> String {
    page_display_name(name).unwrap_or_else(|| name.to_owned())
}

/// Tells whether `w` × `h` (hundredths of a millimetre) is the paper's size
/// in either orientation.
pub(crate) fn same_size(paper: &PaperSpec, w: u32, h: u32) -> bool {
    let near = |mm: f64, v: u32| (mm * 100.0 - f64::from(v)).abs() <= SIZE_TOLERANCE;
    (near(paper.width, w) && near(paper.height, h))
        || (near(paper.width, h) && near(paper.height, w))
}

/// Returns the template margins on the portrait sheet in hundredths of a
/// millimetre.
fn sheet_margins(media: PaperMedia<'_>) -> [(&'static str, f64); 4] {
    let m = media.paper().portrait_margins(&media.margins());
    [
        ("top", m.top * 100.0),
        ("bottom", m.bottom * 100.0),
        ("left", m.left * 100.0),
        ("right", m.right * 100.0),
    ]
}

/// Returns the sides where the printer's margins exceed the template's, as
/// `top 5 mm < 6.35 mm`.
fn narrower_margins(media: PaperMedia<'_>, printer: &Margins) -> Vec<String> {
    let theirs = [printer.top, printer.bottom, printer.left, printer.right];
    sheet_margins(media)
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

/// Warns that `printer` offers no way to turn page scaling off. Scaling
/// moves the labels of a sheet off the paper's, so its warning names the
/// check that shows it: the reference sheet, which prints scaled alike.
fn scaling_warning(printer: &str, content: PageContent<'_>) -> Warning {
    let effect = match content {
        PageContent::Rows(PaperMedia::Page(_)) => "page may print scaled",
        PageContent::Rows(PaperMedia::LabelSheet(_)) => {
            "labels may print scaled, print reference sheet and compare it with label sheet first"
        }
        PageContent::ReferenceSheet(_) => {
            "labels may print scaled like reference sheet, compare it with label sheet first"
        }
    };
    Warning::new(
        "printer",
        format!("Missing scaling control on printer `{printer}`: {effect}"),
    )
}

/// Plans a page job of `content` on a printer with `caps`. Only its media
/// decides the plan: a reference sheet gets the plan of its label sheet.
/// Pages and label sheets differ only in their margins.
///
/// - Paper: the printer's media of the template's size (either orientation,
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
pub fn plan_page_job<'a>(
    printer: &str,
    content: impl Into<PageContent<'a>>,
    caps: &PageCapabilities,
    allow_mismatch: bool,
    warnings: &mut Vec<Warning>,
) -> Result<PagePlan> {
    let content = content.into();
    let plan = plan_media(printer, content.media(), caps, allow_mismatch, warnings)?;
    if plan.scaling == PageScaling::PrinterDefault {
        warnings.push(scaling_warning(printer, content));
    }
    Ok(plan)
}

/// Plans a job of `media` ([`plan_page_job`]), without the scaling warning.
fn plan_media(
    printer: &str,
    media: PaperMedia<'_>,
    caps: &PageCapabilities,
    allow_mismatch: bool,
    warnings: &mut Vec<Warning>,
) -> Result<PagePlan> {
    let paper = media.paper();
    let size = describe_page_size(paper.width, paper.height);
    let mut candidates: Vec<JobMedia> = caps
        .media_options()
        .into_iter()
        .filter(|m| same_size(paper, m.width, m.height))
        .collect();
    if candidates.is_empty() {
        // The printer reports no margins for these sizes: send the size
        // alone and keep the template's own margins blank.
        candidates = caps
            .media_supported
            .iter()
            .filter_map(|name| {
                let (width, height) = pwg_media_size(name)?;
                same_size(paper, width, height).then(|| JobMedia {
                    name: name.clone(),
                    width,
                    height,
                    margins: Margins::default(),
                })
            })
            .take(1)
            .collect();
    }
    let fits = |m: &JobMedia| narrower_margins(media, &m.margins).is_empty();
    let bordered = |m: &JobMedia| m.margins != Margins::default();
    let job_media = candidates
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
    if reports_ready && !ready.iter().any(|(_, w, h)| same_size(paper, *w, *h)) {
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

    let wanted = paper.resolution;
    let raster = || -> Result<(u32, DocumentFormat, bool)> {
        match caps.choose_format(wanted) {
            Ok(format) => Ok((wanted, format, false)),
            Err(_) => {
                let dpi = caps.preferred_dpi()?;
                Ok((dpi, caps.choose_format(dpi)?, true))
            }
        }
    };
    let output = match paper.output {
        PageOutput::Vector if caps.accepts_pdf() => PlannedOutput::Vector { dpi: wanted },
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

    let narrow = narrower_margins(media, &job_media.margins);
    if !narrow.is_empty() {
        warnings.push(Warning::new(
            "printer",
            format!(
                "Narrower template margins than printer on {size}: {}: ink there may not print",
                narrow.join(", ")
            ),
        ));
    }
    Ok(PagePlan {
        media: job_media,
        output,
        scaling: caps.scaling(),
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
) -> Result<Option<Vec<Scene>>> {
    let total = input.rows.len();
    let mut scenes = Vec::with_capacity(total);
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
        scenes.push(label.scene);
    }
    Ok(ok.then_some(scenes))
}

/// Validates a template on paper: the profile is irrelevant to page and
/// label sheet media (`validate` skips the tape printer checks for them),
/// so any serves.
pub(crate) fn validate_page(template: &Template) -> Vec<Issue> {
    validate(template, &pt_p750w(), None)
        .into_iter()
        .map(Issue::from_validation)
        .collect()
}

/// Reads the capabilities of `target` and plans a job of `content` there
/// ([`plan_page_job`]). The warnings go to `notes`, also when the plan
/// fails.
pub(crate) fn plan_on_printer(
    target: &PageTarget,
    content: PageContent<'_>,
    allow_mismatch: bool,
    notes: &mut Vec<Note>,
) -> Result<PagePlan> {
    let name = &target.name;
    let caps = target.capabilities()?;
    let mut warnings = Vec::new();
    let plan = plan_page_job(name, content, &caps, allow_mismatch, &mut warnings);
    notes.extend(warnings.into_iter().map(Note::Warning));
    plan
}

/// Returns the pages of a job at `dpi`, with `scenes` in label order: one
/// page per scene, or label sheets filled where `allocator` puts the labels.
fn job_pages<'a>(
    media: PaperMedia<'_>,
    dpi: u32,
    scenes: &'a [Scene],
    allocator: &dyn SheetAllocator,
) -> Result<Vec<ScenePage<'a>>> {
    let pages = match media {
        PaperMedia::Page(_) => scenes
            .iter()
            .map(ScenePage::plain)
            .collect::<std::result::Result<_, _>>()?,
        PaperMedia::LabelSheet(sheet) => {
            let layout = SheetLayout::new(sheet, dpi)?;
            layout
                .compose(scenes.len(), allocator)?
                .iter()
                .map(|s| layout.page(s, |label| &scenes[label]))
                .collect::<std::result::Result<_, _>>()?
        }
    };
    Ok(pages)
}

/// Sends `pages`, built at the resolution of `plan`, as one job and waits
/// for it. Paper, output, format and job attributes follow from `plan`
/// alone, and every page is centred on the paper as a whole, so two jobs
/// with one plan match dot for dot where they draw the same.
fn send_pages(
    target: &PageTarget,
    plan: &PagePlan,
    pages: &[ScenePage<'_>],
    job_name: &str,
) -> Result<JobOutcome> {
    let media = &plan.media;
    match plan.output {
        PlannedOutput::Raster { dpi, .. } => {
            let (width, length) = media.size_dots(dpi);
            let mut rasterizer = Rasterizer::new();
            let bitmaps = pages
                .iter()
                .map(|page| Ok(fit_bitmap(page.bitmap(&mut rasterizer)?, width, length)))
                .collect::<Result<Vec<_>>>()?;
            Ok(print_pages(&target.uri, &bitmaps, dpi, media, job_name)?)
        }
        PlannedOutput::Vector { .. } => {
            let paper = Paper {
                width_mm: f64::from(media.width) / 100.0,
                height_mm: f64::from(media.height) / 100.0,
            };
            let document = pdf::write_pages(pages, paper)?;
            Ok(print_pdf(&target.uri, document, media, job_name)?)
        }
    }
}

/// Adds what the printer answered beyond `plan` to `notes`: scaling it does
/// not control, and a job that had not ended when the wait ran out. Fails
/// for a canceled or aborted job.
fn check_outcome(
    printer: &str,
    content: PageContent<'_>,
    plan: &PagePlan,
    outcome: &JobOutcome,
    notes: &mut Vec<Note>,
) -> Result<()> {
    // The plan already warned about a printer that does not list the choice.
    if (plan.scaling, outcome.scaling) == (PageScaling::Off, PageScaling::PrinterDefault) {
        notes.push(Note::Warning(scaling_warning(printer, content)));
    }
    let why = || {
        let mut parts: Vec<String> = Vec::new();
        if !outcome.reasons.is_empty() {
            parts.push(stripsmith_printer::error::describe_reasons(
                &outcome.reasons,
            ));
        }
        parts.extend(outcome.message.clone());
        if parts.is_empty() {
            "no reason given".to_owned()
        } else {
            parts.join("; ")
        }
    };
    match outcome.state {
        JobState::Completed => {}
        JobState::Canceled | JobState::Aborted => {
            let what = if outcome.state == JobState::Canceled {
                "Canceled"
            } else {
                "Aborted"
            };
            return Err(AppError::Print(format!(
                "{what} job {} on page printer `{printer}`: {}",
                outcome.job_id,
                why()
            )));
        }
        state => notes.push(Note::Warning(Warning::new(
            "printer",
            format!(
                "Unfinished job {} on page printer `{printer}` after wait: state {}, {}",
                outcome.job_id,
                state.keyword(),
                why()
            ),
        ))),
    }
    Ok(())
}

/// Returns the name of a job of `template`.
pub(crate) fn job_name(template: &Template) -> &str {
    if template.name.trim().is_empty() {
        "stripsmith"
    } else {
        template.name.as_str()
    }
}

/// Sends `pages`, which show `content`, as `plan` says and checks what the
/// printer answered: the last steps of every page job. `printed` counts
/// what is on the pages.
pub(crate) fn send_job(
    target: &PageTarget,
    plan: &PagePlan,
    content: PageContent<'_>,
    pages: &[ScenePage<'_>],
    printed: PrintedPages,
    job_name: &str,
    notes: &mut Vec<Note>,
) -> Result<PageJob> {
    let outcome = send_pages(target, plan, pages, job_name)?;
    check_outcome(&target.name, content, plan, &outcome, notes)?;
    Ok(PageJob {
        content: printed,
        media: plan.media.name.clone(),
        output: plan.output.kind(),
        dpi: plan.output.dpi(),
        format: outcome.format,
        job_id: outcome.job_id,
        state: outcome.state,
        reasons: outcome.reasons,
        message: outcome.message,
    })
}

/// Prints all rows on a page printer as one job named after the template:
/// one page per row, or label sheets filled where `allocator` puts the
/// labels. Returns `None` when issues refuse the job; nothing was sent then.
pub(crate) fn print_page<'a>(
    target: &PageTarget,
    opts: &PrintOptions,
    renderer: &mut Renderer,
    allocator: &dyn SheetAllocator,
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
    let media = PaperMedia::new(&template.media, name)?;
    let content = PageContent::Rows(media);
    let plan = plan_on_printer(target, content, opts.allow_tape_mismatch, notes)?;

    let mut ok = true;
    for path in &input.missing_assets {
        ok = false;
        notes.push(Note::Issue(Issue::missing_asset(path)));
    }
    let issues = validate_page(template);
    ok &= !crate::issue::has_errors(&issues);
    notes.extend(issues.into_iter().map(Note::Issue));
    let dpi = plan.output.dpi();
    let Some(scenes) = checked_scenes(&input, dpi, ok, renderer, notes)? else {
        return Ok(None);
    };
    let pages = job_pages(media, dpi, &scenes, allocator)?;
    let printed = match media {
        PaperMedia::Page(_) => PrintedPages::Pages { pages: pages.len() },
        PaperMedia::LabelSheet(_) => PrintedPages::LabelSheets {
            labels: scenes.len(),
            pages: pages.len(),
        },
    };
    let name = job_name(template);
    send_job(target, &plan, content, &pages, printed, name, notes).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::SheetGrid;
    use stripsmith_printer::PrinterState;
    use stripsmith_printer::page::{MarginsSupported, Resolution};
    use stripsmith_render::{MemoryResources, RendererOptions, SheetCell};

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
        let mut page = vector(width, height, margin, dpi);
        page.paper.output = PageOutput::Raster;
        page
    }

    fn vector(width: f64, height: f64, margin: f64, dpi: u32) -> PageMedia {
        PageMedia::new(width, height, Padding::uniform(margin), dpi)
    }

    #[test]
    fn plans_a4_in_either_orientation() {
        let mut w = Vec::new();
        let plan = plan_page_job(
            "laser",
            PaperMedia::Page(&a4(210.0, 297.0, 10.0, 600)),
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
            PaperMedia::Page(&a4(297.2, 209.7, 10.0, 600)),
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
            PaperMedia::Page(&a4(100.0, 100.0, 5.0, 300)),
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
        let e = plan_page_job(
            "laser",
            PaperMedia::Page(&page),
            &caps(),
            false,
            &mut Vec::new(),
        )
        .unwrap_err();
        assert_eq!(
            e.to_string(),
            "[media mismatch]: Unloaded A5 paper in printer `laser`, loaded: A4: load it or allow mismatch"
        );
        assert!(e.is_overridable() && e.is_refusal());
        let mut w = Vec::new();
        plan_page_job("laser", PaperMedia::Page(&page), &caps(), true, &mut w).unwrap();
        assert_eq!(
            w[0].to_string(),
            "[media warning]: Unloaded A5 paper in printer `laser`, loaded: A4: printing anyway"
        );
        // No media-ready: nothing to compare.
        let mut c = caps();
        c.media_ready.clear();
        assert!(
            plan_page_job("laser", PaperMedia::Page(&page), &c, false, &mut Vec::new()).is_ok()
        );
    }

    #[test]
    fn resolution_and_margins_warn() {
        let mut w = Vec::new();
        let mut c = caps();
        c.document_formats = vec!["image/pwg-raster".into()];
        let plan = plan_page_job(
            "laser",
            PaperMedia::Page(&a4(210.0, 297.0, 5.0, 300)),
            &c,
            false,
            &mut w,
        )
        .unwrap();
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
            PaperMedia::Page(&a4(210.0, 297.0, 10.0, 300)),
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
                PaperMedia::Page(&vector(210.0, 297.0, 10.0, dpi)),
                &caps(),
                false,
                &mut w,
            )
            .unwrap();
            assert_eq!(plan.output, PlannedOutput::Vector { dpi });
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
        let plan = plan_page_job(
            "laser",
            PaperMedia::Page(&vector(210.0, 297.0, 10.0, 600)),
            &c,
            false,
            &mut w,
        )
        .unwrap();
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
            PaperMedia::Page(&vector(210.0, 297.0, 10.0, 300)),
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
                PaperMedia::Page(&vector(210.0, 297.0, 10.0, 600)),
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
        let plan = plan_page_job("laser", PaperMedia::Page(&page), &c, false, &mut w).unwrap();
        assert_eq!(plan.scaling, PageScaling::Off);
        assert!(w.is_empty(), "{w:?}");
        for modes in [vec![], vec!["auto".to_owned(), "fit".to_owned()]] {
            c.scaling_modes = modes;
            let mut w = Vec::new();
            let plan = plan_page_job("laser", PaperMedia::Page(&page), &c, false, &mut w).unwrap();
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
        assert_eq!(
            narrower_margins(PaperMedia::Page(&page), &printer),
            ["right 5 mm < 6.35 mm"]
        );
    }

    fn label_sheet(sheet: f64, label: f64, dpi: u32) -> LabelSheetMedia {
        let count = |n| std::num::NonZeroU32::new(n).unwrap();
        LabelSheetMedia {
            sheet_margins: Padding::uniform(sheet),
            label_margins: Padding::uniform(label),
            ..LabelSheetMedia::new(PaperSpec::new(210.0, 297.0, dpi), count(2), count(3))
        }
    }

    /// The unprintable edges follow the turn of the paper and shrink by the
    /// part of the printer's paper outside the page.
    #[test]
    fn unprintable_edges() {
        let mut c = caps();
        c.margins_supported = MarginsSupported {
            top: vec![100],
            bottom: vec![200],
            left: vec![300],
            right: vec![400],
        };
        let edges = |width: f64, height: f64| {
            let page = vector(width, height, 10.0, 300);
            let mut w = Vec::new();
            let plan = plan_page_job("laser", PaperMedia::Page(&page), &c, false, &mut w).unwrap();
            let m = plan.unprintable(&page.paper);
            [m.top, m.bottom, m.left, m.right].map(|mm| (mm * 1000.0).round() / 1000.0)
        };
        assert_eq!(edges(210.0, 297.0), [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(edges(209.6, 296.8), [0.9, 1.9, 2.8, 3.8]);
        // Turned counterclockwise: the right edge of the paper is the top.
        assert_eq!(edges(297.0, 210.0), [4.0, 3.0, 1.0, 2.0]);
    }

    /// A reference sheet gets the plan of its label sheet; only the advice
    /// about scaling differs.
    #[test]
    fn reference_sheet_takes_the_plan_of_the_labels() {
        let mut c = caps();
        let sheet = vector(210.0, 297.0, 4.0, 300).to_label_sheet();
        for modes in [vec!["none".to_owned()], Vec::new()] {
            c.scaling_modes = modes;
            let plan = |content: PageContent<'_>| {
                let mut w = Vec::new();
                let plan = plan_page_job("laser", content, &c, false, &mut w).unwrap();
                (plan, w.iter().map(ToString::to_string).collect::<Vec<_>>())
            };
            let (labels, label_notes) = plan(PaperMedia::LabelSheet(&sheet).into());
            let (reference, notes) = plan(PageContent::ReferenceSheet(&sheet));
            assert_eq!(labels, reference);
            assert_eq!(label_notes.len(), notes.len());
            assert_eq!(label_notes[0], notes[0]);
        }
        let mut w = Vec::new();
        plan_page_job(
            "laser",
            PageContent::ReferenceSheet(&sheet),
            &c,
            false,
            &mut w,
        )
        .unwrap();
        assert_eq!(
            w.last().unwrap().to_string(),
            "[printer warning]: Missing scaling control on printer `laser`: labels may print \
             scaled like reference sheet, compare it with label sheet first"
        );
    }

    /// A label sheet plans like a page with its total margins; the scaling
    /// warning names the reference sheet.
    #[test]
    fn label_sheets_plan_like_pages() {
        let mut c = caps();
        c.scaling_modes.clear();
        let plan = |media: PaperMedia<'_>, w: &mut Vec<Warning>| {
            plan_page_job("laser", media, &c, false, w)
        };
        for (sheet, label) in [(4.0, 3.0), (0.0, 7.0), (7.0, 0.0)] {
            let media = label_sheet(sheet, label, 300);
            let mut w = Vec::new();
            let planned = plan(PaperMedia::LabelSheet(&media), &mut w).unwrap();
            let page = vector(210.0, 297.0, 7.0, 300);
            assert_eq!(
                planned,
                plan(PaperMedia::Page(&page), &mut Vec::new()).unwrap()
            );
            let shown: Vec<String> = w.iter().map(ToString::to_string).collect();
            assert_eq!(
                shown,
                [
                    "[printer warning]: Missing scaling control on printer `laser`: labels may print scaled, print reference sheet and compare it with label sheet first"
                ]
            );
        }
        let media = label_sheet(4.0, 1.5, 300);
        let mut w = Vec::new();
        plan(PaperMedia::LabelSheet(&media), &mut w).unwrap();
        assert_eq!(
            w[0].to_string(),
            "[printer warning]: Narrower template margins than printer on A4: left 5.5 mm < 6.35 mm, right 5.5 mm < 6.35 mm: ink there may not print"
        );
    }

    /// Puts one label on each sheet, in the last cell, last label first.
    struct LastCells;

    impl SheetAllocator for LastCells {
        fn allocate(&self, labels: usize, grid: SheetGrid) -> Vec<SheetCell> {
            (0..labels)
                .map(|n| SheetCell {
                    sheet: labels - 1 - n,
                    column: grid.columns.get() - 1,
                    row: grid.rows.get() - 1,
                })
                .collect()
        }
    }

    /// Puts every label into one cell.
    struct OneCell;

    impl SheetAllocator for OneCell {
        fn allocate(&self, labels: usize, _: SheetGrid) -> Vec<SheetCell> {
            let cell = SheetCell {
                sheet: 0,
                column: 0,
                row: 0,
            };
            vec![cell; labels]
        }
    }

    /// The allocator alone decides where labels print.
    #[test]
    fn allocator_places_labels() {
        let media = label_sheet(5.0, 1.0, 100);
        let width = |n: usize| 4.0 + 4.0 * n as f64;
        let template = |n| -> Template {
            serde_json::from_value(serde_json::json!({
                "name": "t", "media": Media::LabelSheet(media.clone()), "fields": [],
                "elements": [{"id": "a", "position": {"x": 0, "y": 0},
                    "size": {"width": width(n), "height": 5},
                    "kind": {"type": "frame", "fill": true}}]
            }))
            .unwrap()
        };
        let mut renderer = Renderer::new(RendererOptions {
            system_fonts: false,
        });
        let scenes: Vec<Scene> = (0..2)
            .map(|n| {
                let target = RenderTarget::Page { dpi: 100 };
                let row = serde_json::Map::new();
                renderer
                    .scene(&template(n), &row, target, &MemoryResources::default())
                    .unwrap()
                    .scene
            })
            .collect();
        let pages = job_pages(PaperMedia::LabelSheet(&media), 100, &scenes, &LastCells).unwrap();
        assert_eq!(pages.len(), 2);
        // Cells are 100 × 287 / 3 mm; the last one ends at the sheet margin.
        let dots = |mm: f64| (mm / 25.4 * 100.0).round() as usize;
        let (left, top) = (
            dots(105.0) + dots(1.0),
            dots(292.0 - 287.0 / 3.0) + dots(1.0),
        );
        for (n, page) in [1, 0].into_iter().zip(&pages) {
            let b = page.bitmap(&mut Rasterizer::new()).unwrap();
            let ink: Vec<(usize, usize)> = (0..b.length())
                .flat_map(|l| (0..b.width()).map(move |p| (l, p)))
                .filter(|&(l, p)| b.get(l, p))
                .collect();
            let &(l, p) = ink.first().unwrap();
            assert_eq!((l, p), (top, left));
            let &(_, right) = ink.last().unwrap();
            assert!((right + 1).abs_diff(left + dots(width(n))) <= 1);
        }

        let e = job_pages(PaperMedia::LabelSheet(&media), 100, &scenes, &OneCell).unwrap_err();
        assert!(
            e.to_string().starts_with("[") && e.to_string().contains("sheet 1, column 1, row 1"),
            "{e}"
        );
    }

    /// Page jobs keep their JSON; label sheets add `labels`.
    #[test]
    fn job_json_and_text() {
        let mut job = PageJob {
            content: PrintedPages::Pages { pages: 3 },
            media: "iso_a4_210x297mm".into(),
            output: PageOutput::Vector,
            dpi: 300,
            format: DocumentFormat::Pdf,
            job_id: 12,
            state: JobState::Completed,
            reasons: Vec::new(),
            message: None,
        };
        let mut json = serde_json::json!({
            "pages": 3, "media": "iso_a4_210x297mm", "output": "vector", "dpi": 300,
            "format": "application/pdf", "job_id": 12, "state": "completed", "reasons": [],
            "message": null
        });
        assert_eq!(serde_json::to_value(&job).unwrap(), json);
        assert_eq!(job.describe(), "3 pages on A4");
        job.content = PrintedPages::LabelSheets {
            labels: 23,
            pages: 2,
        };
        json["labels"] = 23.into();
        json["pages"] = 2.into();
        assert_eq!(serde_json::to_value(&job).unwrap(), json);
        assert_eq!(job.describe(), "23 labels on 2 sheets of A4");
        job.content = PrintedPages::LabelSheets {
            labels: 1,
            pages: 1,
        };
        assert_eq!(job.describe(), "1 label on 1 sheet of A4");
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
