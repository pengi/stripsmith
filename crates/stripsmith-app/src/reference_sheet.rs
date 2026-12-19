//! Reference sheet of label sheet media: one page on normal paper to hold
//! against an unprinted label sheet before labels are printed.
//!
//! The page shows the borders of the labels, drawn on through the sheet
//! margins as far as the printer prints, and in every label its number, its
//! position, and a box [`BOX_INSET_MM`] inside its edge.
//!
//! [`ReferenceSheet`] draws the page for given printer margins and contacts
//! no printer. [`print_reference_sheet`] prints it with the [`PagePlan`] of
//! the label sheet, through the steps of a label job
//! ([`crate::page_print`]): paper, output, format, resolution, job
//! attributes, centring and rotation are those of the labels, so both prints
//! match whatever the printer does to a page.
//!
//! Every line is centred on the edge it marks, the same number of dots on
//! both sides, so the page reads the same in both orientations. Label edges
//! lie on the dots of [`SheetLayout`]. Neighbours without gap share one line,
//! at the corner of the second label; a gap has a line at both edges. An edge
//! of the label area that is the paper edge has no line.

use serde::Serialize;
use stripsmith_model::{
    AlignH, AlignV, Axis, ElementKind, FontRef, FontSize, FrameProps, FreeChild, FreeRule,
    LabelSheetMedia, Media, Node, Padding, PageMedia, PaperSpec, Point, Size, Template, TextAlign,
    TextProps, dots_to_mm, mm_to_dots,
};
use stripsmith_render::{
    DotPoint, PageGeometry, RenderTarget, Renderer, Resources, Scene, ScenePage, SheetLayout,
};

use crate::data::Row;
use crate::error::{AppError, Failure, Result};
use crate::issue::{Note, Warning};
use crate::page_print::{
    PageContent, PageJob, PagePlan, PrintedPages, job_name, plan_on_printer, send_job,
};
use crate::target::resolve;

/// Distance between the edge of a label and its box, mm.
pub const BOX_INSET_MM: f64 = 5.0;

/// Text beside the box.
const BOX_NOTE: &str = "5 mm margin";

/// Reach of a label border to each side of the edge it marks, mm.
const BORDER_REACH_MM: f64 = 0.15;

/// Reach of a box line to each side of its position, mm; half of a border,
/// so box and border look different.
const BOX_REACH_MM: f64 = 0.075;

/// Blank space between lines and text, mm.
const TEXT_PADDING_MM: f64 = 0.3;

/// Smallest text printed, points. Text that needs a smaller size is left out.
const MIN_TEXT_PT: f64 = 4.0;

/// Label size along an axis, in mm, below which the borders between labels
/// are left out: they would merge to a black area. Also bounds the number of
/// lines and labels by the paper size.
const MIN_LABEL_MM: f64 = 1.0;

/// Size text is measured at, points. Extents scale with the size up to
/// rounding to dots.
const PROBE_PT: f64 = 20.0;

/// Share of the width text takes at most: room for the rounding of glyph
/// positions, which a size scaled from [`PROBE_PT`] does not know.
const WIDTH_SHARE: f64 = 0.95;

/// Reference sheet of a label sheet, ready to place on a page.
#[derive(Debug, Clone)]
pub struct ReferenceSheet {
    layout: SheetLayout,
    /// Scene of the whole sheet.
    scene: Scene,
}

impl ReferenceSheet {
    /// Draws the reference sheet of `media` for a job with `plan`, whose
    /// paper gives the margins and whose output the resolution
    /// ([`ReferenceSheet::new`]).
    pub fn planned(
        media: &LabelSheetMedia,
        plan: &PagePlan,
        renderer: &mut Renderer,
        resources: &dyn Resources,
        warnings: &mut Vec<Warning>,
    ) -> Result<Self> {
        let margins = plan.unprintable(&media.paper);
        let dpi = plan.output.dpi();
        Self::new(media, &margins, dpi, renderer, resources, warnings)
    }

    /// Draws the reference sheet of `media` at `dpi` dots per inch. Nothing
    /// is drawn inside `margins`, the margins of the printer in mm in the
    /// design view; zero margins draw to the paper edge. Warns and leaves
    /// out all text without fonts in `renderer` and `resources`. Fails for
    /// labels without usable area and for margins that cover the paper.
    pub fn new(
        media: &LabelSheetMedia,
        margins: &Padding,
        dpi: u32,
        renderer: &mut Renderer,
        resources: &dyn Resources,
        warnings: &mut Vec<Warning>,
    ) -> Result<Self> {
        let layout = SheetLayout::new(media, dpi)?;
        let texts = Texts::measure(media, dpi, renderer, resources)?;
        if texts.is_none() {
            warnings.push(Warning::new(
                "render",
                "Missing fonts: reference sheet without label numbers and notes",
            ));
        }
        let mut drawing = Drawing::new(&layout, margins);
        drawing.borders(media, &layout);
        drawing.labels(media, &layout, texts.as_ref());
        let template = drawing.into_template(media.paper);
        let target = RenderTarget::Page { dpi };
        let scene = renderer
            .scene(&template, &Row::new(), target, resources)?
            .scene;
        Ok(Self { layout, scene })
    }

    /// Returns the page, on the sheet geometry of the label pages
    /// ([`SheetLayout::sheet`]).
    pub fn page(&self) -> Result<ScenePage<'_>> {
        let mut page = ScenePage::new(self.layout.sheet());
        page.place(&self.scene, DotPoint::default())?;
        Ok(page)
    }
}

/// Rectangle in dots on the sheet in the design view: `x0..x1` by `y0..y1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DotRect {
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
}

impl DotRect {
    fn width(&self) -> i64 {
        self.x1 - self.x0
    }

    fn height(&self) -> i64 {
        self.y1 - self.y0
    }

    /// Returns the rectangle with every side moved inwards by `by` dots.
    fn inset(self, by: i64) -> Self {
        Self {
            x0: self.x0 + by,
            y0: self.y0 + by,
            x1: self.x1 - by,
            y1: self.y1 - by,
        }
    }

    /// Returns the common part, which may be empty.
    fn intersect(self, other: Self) -> Self {
        Self {
            x0: self.x0.max(other.x0),
            y0: self.y0.max(other.y0),
            x1: self.x1.min(other.x1),
            y1: self.y1.min(other.y1),
        }
    }
}

/// One line of text of a label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextLine {
    /// Number of the label in reading order.
    Number,
    /// Column and row of the label.
    Position,
    /// Note that belongs to the box.
    BoxNote,
}

impl TextLine {
    /// Returns the text for the label at `column` and `row`, both from 0, on
    /// a sheet of `columns` columns.
    fn text(self, column: u32, row: u32, columns: u32) -> String {
        let (column, row) = (u64::from(column), u64::from(row));
        match self {
            Self::Number => (row * u64::from(columns) + column + 1).to_string(),
            Self::Position => format!("column {}, row {}", column + 1, row + 1),
            Self::BoxNote => BOX_NOTE.to_owned(),
        }
    }

    /// Returns the largest size, points.
    fn max_pt(self) -> f64 {
        match self {
            Self::Number => 24.0,
            Self::Position => 10.0,
            Self::BoxNote => 8.0,
        }
    }
}

/// Extents of the text lines, in dots per point of font size. Every label
/// uses the extents of the widest text, so equal labels get equal sizes.
#[derive(Debug, Clone, Copy)]
struct Texts {
    height: f64,
    number: f64,
    position: f64,
    note: f64,
}

/// Text line with the size it is drawn at, points.
type SizedLine = (TextLine, f64);

impl Texts {
    /// Measures the widest texts of a sheet of `media`; `None` without
    /// fonts.
    fn measure(
        media: &LabelSheetMedia,
        dpi: u32,
        renderer: &mut Renderer,
        resources: &dyn Resources,
    ) -> Result<Option<Self>> {
        // Digits have one width in most fonts; 8 is among the widest in the
        // others.
        let widest = |n: u64| "8".repeat(n.to_string().len());
        let (columns, rows) = (media.columns.get().into(), media.rows.get().into());
        let texts = [
            widest(media.grid().labels()),
            format!("column {}, row {}", widest(columns), widest(rows)),
            BOX_NOTE.to_owned(),
        ];
        let mut template = Template::new(
            "probe",
            Media::Page(PageMedia::new(1000.0, 1000.0, Padding::default(), dpi)),
        );
        template.elements = texts
            .into_iter()
            .enumerate()
            .map(|(i, content)| FreeChild {
                position: Point::new(0.0, 0.0),
                size: Size::both(FreeRule::hug()),
                node: Node::new(format!("text-{i}"), text(content, PROBE_PT)),
            })
            .collect();
        let target = RenderTarget::Page { dpi };
        let mut measured = renderer.measure_labels(&template, &[Row::new()], target, resources);
        let Some(label) = measured.pop().transpose()? else {
            return Ok(None);
        };
        let per_pt = |mm: f64| mm_to_dots(mm, dpi) / PROBE_PT;
        let [number, position, note] = label.bounds.as_slice() else {
            return Ok(None);
        };
        Ok((number.bounds.height > 0.0).then(|| Self {
            height: per_pt(number.bounds.height),
            number: per_pt(number.bounds.width),
            position: per_pt(position.bounds.width),
            note: per_pt(note.bounds.width),
        }))
    }

    /// Returns the width of `line`, dots per point.
    fn width(&self, line: TextLine) -> f64 {
        match line {
            TextLine::Number => self.number,
            TextLine::Position => self.position,
            TextLine::BoxNote => self.note,
        }
    }

    /// Returns the height of a line of size `pt` in whole dots.
    fn line_height(&self, pt: f64) -> i64 {
        (pt * self.height).ceil() as i64
    }

    /// Returns the sizes that fill `area` with `lines` below each other:
    /// between [`MIN_TEXT_PT`] and the largest size, all lines at the same
    /// share of their range. `None` when a line does not fit at the smallest
    /// size.
    fn fit(&self, area: DotRect, lines: &[TextLine]) -> Option<Vec<SizedLine>> {
        let count = lines.len() as f64;
        let widest = |line: TextLine| WIDTH_SHARE * area.width() as f64 / self.width(line);
        if lines.len() as i64 * self.line_height(MIN_TEXT_PT) > area.height()
            || lines.iter().any(|&line| widest(line) < MIN_TEXT_PT)
        {
            return None;
        }
        // Every line rounds up to whole dots.
        let total = (area.height() as f64 - count) / self.height;
        let range: f64 = lines.iter().map(|l| l.max_pt() - MIN_TEXT_PT).sum();
        let share = ((total - count * MIN_TEXT_PT) / range).clamp(0.0, 1.0);
        let size = |line: TextLine| {
            let pt = MIN_TEXT_PT + share * (line.max_pt() - MIN_TEXT_PT);
            pt.min(widest(line))
        };
        Some(lines.iter().map(|&line| (line, size(line))).collect())
    }

    /// Distributes `lines`, the most important first, over `areas`: each
    /// area takes every line left that fits beside those it took before.
    /// Lines that fit nowhere are left out. The box note, alone in an area,
    /// gets no larger than the position of the label.
    fn place(
        &self,
        areas: impl IntoIterator<Item = DotRect>,
        mut lines: Vec<TextLine>,
    ) -> Vec<(DotRect, Vec<SizedLine>)> {
        let mut placed = Vec::new();
        for area in areas {
            let mut taken: Vec<TextLine> = Vec::new();
            let mut sized = Vec::new();
            lines.retain(|&line| {
                taken.push(line);
                match self.fit(area, &taken) {
                    Some(fit) => {
                        sized = fit;
                        false
                    }
                    None => {
                        taken.pop();
                        true
                    }
                }
            });
            if !sized.is_empty() {
                placed.push((area, sized));
            }
        }
        let sizes = || placed.iter().flat_map(|(_, sized)| sized);
        let position = sizes().find(|(line, _)| *line == TextLine::Position);
        if let Some(&(_, limit)) = position {
            for (line, pt) in placed.iter_mut().flat_map(|(_, sized)| sized) {
                if *line == TextLine::BoxNote {
                    *pt = pt.min(limit);
                }
            }
        }
        placed
    }
}

/// Returns `content` as centred text of size `pt`.
fn text(content: String, pt: f64) -> ElementKind {
    ElementKind::Text(TextProps {
        content,
        font: FontRef {
            family: "sans-serif".to_owned(),
            ..FontRef::default()
        },
        size: FontSize::Fixed(pt),
        align: TextAlign {
            horizontal: AlignH::Center,
            vertical: AlignV::Center,
        },
        ..TextProps::default()
    })
}

/// Elements of the page, placed on whole dots of the sheet.
struct Drawing {
    dpi: u32,
    /// Margins of the printer in the design view, mm.
    margins: Padding,
    /// Area inside the margins.
    printable: DotRect,
    elements: Vec<FreeChild>,
}

impl Drawing {
    fn new(layout: &SheetLayout, margins: &Padding) -> Self {
        let sheet = PageGeometry {
            margins: *margins,
            ..layout.sheet()
        };
        let (x0, y0, x1, y1) = sheet.content_dots();
        Self {
            dpi: sheet.dpi,
            margins: *margins,
            printable: DotRect {
                x0: x0 as i64,
                y0: y0 as i64,
                x1: x1 as i64,
                y1: y1 as i64,
            },
            elements: Vec::new(),
        }
    }

    /// Returns `mm` in whole dots.
    fn dots(&self, mm: f64) -> i64 {
        mm_to_dots(mm, self.dpi).round() as i64
    }

    /// Returns the reach of a line in whole dots, at least one.
    fn reach(&self, mm: f64) -> i64 {
        self.dots(mm).max(1)
    }

    /// Adds an element that covers the dots of `rect`.
    fn add(&mut self, rect: DotRect, kind: ElementKind) {
        let mm = |dots: i64| dots_to_mm(dots as f64, self.dpi);
        let id = format!("{}-{}", kind.type_name(), self.elements.len() + 1);
        self.elements.push(FreeChild {
            position: Point::new(
                mm(rect.x0) - self.margins.left,
                mm(rect.y0) - self.margins.top,
            ),
            size: Size::<FreeRule>::fixed(mm(rect.width()), mm(rect.height())),
            node: Node::new(id, kind),
        });
    }

    /// Adds the printable part of `rect` in full ink. A filled frame covers
    /// its box exactly, which a stroke does only up to rounding.
    fn ink(&mut self, rect: DotRect) {
        let rect = rect.intersect(self.printable);
        if rect.width() > 0 && rect.height() > 0 {
            self.add(
                rect,
                ElementKind::Frame(FrameProps {
                    fill: true,
                    ..FrameProps::default()
                }),
            );
        }
    }

    /// Adds a line `reach` dots to each side of `at` on `axis`, from `from`
    /// to `to` on the other axis.
    fn line(&mut self, axis: Axis, at: i64, reach: i64, (from, to): (i64, i64)) {
        self.ink(match axis {
            Axis::X => DotRect {
                x0: at - reach,
                x1: at + reach,
                y0: from,
                y1: to,
            },
            Axis::Y => DotRect {
                x0: from,
                x1: to,
                y0: at - reach,
                y1: at + reach,
            },
        });
    }

    /// Adds the label borders, each across the whole printable area.
    fn borders(&mut self, media: &LabelSheetMedia, layout: &SheetLayout) {
        let reach = self.reach(BORDER_REACH_MM);
        let p = self.printable;
        for (axis, span) in [(Axis::X, (p.y0, p.y1)), (Axis::Y, (p.x0, p.x1))] {
            for at in edges(media, layout, axis) {
                self.line(axis, at, reach, span);
            }
        }
    }

    /// Adds the box and the text of every label.
    fn labels(&mut self, media: &LabelSheetMedia, layout: &SheetLayout, texts: Option<&Texts>) {
        let size = [Axis::X, Axis::Y].map(|axis| media.label_size(axis));
        if size.iter().any(|&mm| mm < MIN_LABEL_MM) {
            return;
        }
        let boxed = size.iter().all(|&mm| mm > 2.0 * BOX_INSET_MM + 1e-6);
        let (w, h) = layout.label().size_dots();
        let legible = texts.is_some_and(|t| t.line_height(MIN_TEXT_PT) <= h as i64);
        if !boxed && !legible {
            return;
        }
        for row in 0..media.rows.get() {
            for column in 0..media.columns.get() {
                let Some(corner) = layout.corner(column, row) else {
                    continue;
                };
                let label = DotRect {
                    x0: corner.x as i64,
                    y0: corner.y as i64,
                    x1: (corner.x + w) as i64,
                    y1: (corner.y + h) as i64,
                };
                let (areas, lines) = if boxed {
                    let frame = label.inset(self.dots(BOX_INSET_MM));
                    self.frame(frame);
                    (
                        self.boxed_areas(label, frame),
                        vec![TextLine::Number, TextLine::Position, TextLine::BoxNote],
                    )
                } else {
                    (
                        vec![self.text_area(label)],
                        vec![TextLine::Number, TextLine::Position],
                    )
                };
                let Some(texts) = texts else { continue };
                let printable = self.printable;
                let areas = areas.into_iter().map(|a| a.intersect(printable));
                for (area, sized) in texts.place(areas, lines) {
                    self.text_block(texts, area, &sized, |line| {
                        line.text(column, row, media.columns.get())
                    });
                }
            }
        }
    }

    /// Adds the outline of `frame`.
    fn frame(&mut self, frame: DotRect) {
        let reach = self.reach(BOX_REACH_MM);
        let outer = frame.inset(-reach);
        for x in [frame.x0, frame.x1] {
            self.line(Axis::X, x, reach, (outer.y0, outer.y1));
        }
        for y in [frame.y0, frame.y1] {
            self.line(Axis::Y, y, reach, (outer.x0, outer.x1));
        }
    }

    /// Returns the part of `label` clear of its borders.
    fn text_area(&self, label: DotRect) -> DotRect {
        label.inset(self.reach(BORDER_REACH_MM) + self.dots(TEXT_PADDING_MM))
    }

    /// Returns the places for text in a label with a box, the preferred one
    /// first: inside the box, then the strips above, below and beside it.
    /// They do not overlap.
    fn boxed_areas(&self, label: DotRect, frame: DotRect) -> Vec<DotRect> {
        let clear = self.reach(BOX_REACH_MM) + self.dots(TEXT_PADDING_MM);
        let inner = self.text_area(label);
        let outside = frame.inset(-clear);
        vec![
            frame.inset(clear),
            DotRect {
                y1: outside.y0,
                ..inner
            },
            DotRect {
                y0: outside.y1,
                ..inner
            },
            DotRect {
                x0: inner.x0,
                x1: outside.x0,
                ..frame
            },
            DotRect {
                x0: outside.x1,
                x1: inner.x1,
                ..frame
            },
        ]
    }

    /// Adds `lines` below each other in the middle of `area`.
    fn text_block(
        &mut self,
        texts: &Texts,
        area: DotRect,
        lines: &[SizedLine],
        content: impl Fn(TextLine) -> String,
    ) {
        let height = |pt: f64| texts.line_height(pt);
        let total: i64 = lines.iter().map(|&(_, pt)| height(pt)).sum();
        let mut y0 = area.y0 + (area.height() - total) / 2;
        for &(line, pt) in lines {
            let y1 = y0 + height(pt);
            self.add(DotRect { y0, y1, ..area }, text(content(line), pt));
            y0 = y1;
        }
    }

    /// Returns the elements on a page of `paper`.
    fn into_template(self, paper: PaperSpec) -> Template {
        let media = Media::Page(PageMedia {
            paper,
            margins: self.margins,
        });
        let mut template = Template::new("reference sheet", media);
        template.elements = self.elements;
        template
    }
}

/// Returns the dots on `axis` of the label edges that get a line, ascending.
fn edges(media: &LabelSheetMedia, layout: &SheetLayout, axis: Axis) -> Vec<i64> {
    let (width, height) = layout.label().size_dots();
    let (size, margins) = match axis {
        Axis::X => (
            width as i64,
            (media.sheet_margins.left, media.sheet_margins.right),
        ),
        Axis::Y => (
            height as i64,
            (media.sheet_margins.top, media.sheet_margins.bottom),
        ),
    };
    let start = |index: u32| {
        let corner = match axis {
            Axis::X => layout.corner(index, 0).map(|c| c.x),
            Axis::Y => layout.corner(0, index).map(|c| c.y),
        };
        corner.map(|dots| dots as i64)
    };
    let last = media.grid().count(axis).get() - 1;
    let mut out = Vec::new();
    if margins.0 > 0.0 {
        out.extend(start(0));
    }
    if media.label_size(axis) >= MIN_LABEL_MM {
        for index in 1..=last {
            if media.gap.get(axis) > 0.0 {
                out.extend(start(index - 1).map(|dots| dots + size));
            }
            out.extend(start(index));
        }
    }
    if margins.1 > 0.0 {
        out.extend(start(last).map(|dots| dots + size));
    }
    out
}

/// Result of [`print_reference_sheet`].
#[derive(Debug, Clone, Serialize)]
pub struct ReferenceSheetOutcome {
    /// Warnings in the order they arose.
    pub notes: Vec<Note>,
    pub job: PageJob,
}

/// Returns the label sheet `template` is made for. Fails for other media.
fn label_sheet(template: &Template) -> Result<&LabelSheetMedia> {
    template.media.as_label_sheet().ok_or_else(|| {
        AppError::Print(format!(
            "Unsupported {} media for reference sheet, expected label_sheet media",
            template.media.type_name()
        ))
    })
}

/// Prints the reference sheet of `template` on page printer `printer` (name
/// or URI; the configured default when `None`), as one page with the plan a
/// label job of the template gets. Only the media and the name of the
/// template count: no data row, and no issue of its elements, takes part.
/// `resources` supplies fonts beside those of `renderer`.
/// `allow_media_mismatch` prints although the printer reports no paper of
/// the size loaded.
///
/// Fails for other media than label sheets before any printer is contacted,
/// and for a P-touch. A failure carries the notes gathered before it.
pub fn print_reference_sheet(
    printer: Option<&str>,
    template: &Template,
    allow_media_mismatch: bool,
    renderer: &mut Renderer,
    resources: &dyn Resources,
) -> std::result::Result<ReferenceSheetOutcome, Failure> {
    let media = label_sheet(template)?;
    let target = resolve(printer, None)?.into_page("reference sheet")?;
    let mut notes = Vec::new();
    let mut print = || -> Result<PageJob> {
        let content = PageContent::ReferenceSheet(media);
        let plan = plan_on_printer(&target, content, allow_media_mismatch, &mut notes)?;
        let mut warnings = Vec::new();
        let sheet = ReferenceSheet::planned(media, &plan, renderer, resources, &mut warnings);
        notes.extend(warnings.into_iter().map(Note::Warning));
        let sheet = sheet?;
        let name = format!("{} reference sheet", job_name(template));
        let pages = [sheet.page()?];
        let printed = PrintedPages::Pages { pages: pages.len() };
        send_job(&target, &plan, content, &pages, printed, &name, &mut notes)
    };
    match print() {
        Ok(job) => Ok(ReferenceSheetOutcome { notes, job }),
        Err(e) => Err(Failure::new(e, notes)),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::{Value, json};
    use stripsmith_render::{MemoryResources, Rasterizer, RendererOptions};

    use super::*;

    const DPI: u32 = 300;

    fn fonts() -> MemoryResources {
        let dir =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../stripsmith-render/tests/fixtures/fonts");
        let mut resources = MemoryResources::default();
        let data = std::fs::read(dir.join("DejaVuSans.ttf")).unwrap();
        resources.fonts.insert("DejaVuSans.ttf".to_owned(), data);
        resources
    }

    fn renderer() -> Renderer {
        Renderer::new(RendererOptions {
            system_fonts: false,
        })
    }

    /// Returns an A4 label sheet with `grid`.
    fn sheet(grid: Value) -> LabelSheetMedia {
        let mut media = json!({"type": "label_sheet", "width": 210, "height": 297});
        for (key, value) in grid.as_object().unwrap() {
            media[key] = value.clone();
        }
        let media: Media = serde_json::from_value(media).unwrap();
        media.as_label_sheet().unwrap().clone()
    }

    /// Text of the sheet: content, size in points, area in dots.
    struct Placed {
        text: String,
        pt: f64,
        area: DotRect,
    }

    /// Elements of the reference sheet of `media`.
    struct Drawn {
        ink: Vec<DotRect>,
        texts: Vec<Placed>,
        layout: SheetLayout,
    }

    impl Drawn {
        fn new(media: &LabelSheetMedia, margins: &Padding) -> Self {
            let layout = SheetLayout::new(media, DPI).unwrap();
            let texts = Texts::measure(media, DPI, &mut renderer(), &fonts()).unwrap();
            assert!(texts.is_some());
            let mut drawing = Drawing::new(&layout, margins);
            drawing.borders(media, &layout);
            drawing.labels(media, &layout, texts.as_ref());
            let dots = |mm: f64| mm_to_dots(mm, DPI).round() as i64;
            let mut drawn = Self {
                ink: Vec::new(),
                texts: Vec::new(),
                layout,
            };
            for e in &drawing.elements {
                let (x, y) = (e.position.x + margins.left, e.position.y + margins.top);
                let (FreeRule::Fixed(w), FreeRule::Fixed(h)) = (e.size.width, e.size.height) else {
                    panic!("fixed size expected");
                };
                let area = DotRect {
                    x0: dots(x),
                    y0: dots(y),
                    x1: dots(x + w),
                    y1: dots(y + h),
                };
                match &e.node.kind {
                    ElementKind::Text(t) => {
                        let FontSize::Fixed(pt) = t.size else {
                            panic!("fixed size expected");
                        };
                        drawn.texts.push(Placed {
                            text: t.content.clone(),
                            pt,
                            area,
                        });
                    }
                    _ => drawn.ink.push(area),
                }
            }
            drawn
        }

        fn label(&self, column: u32, row: u32) -> DotRect {
            let corner = self.layout.corner(column, row).unwrap();
            let (w, h) = self.layout.label().size_dots();
            DotRect {
                x0: corner.x as i64,
                y0: corner.y as i64,
                x1: (corner.x + w) as i64,
                y1: (corner.y + h) as i64,
            }
        }

        /// Returns the texts inside label `column`, `row`.
        fn texts_in(&self, column: u32, row: u32) -> Vec<&str> {
            let label = self.label(column, row);
            let inside = self
                .texts
                .iter()
                .filter(|t| t.area.intersect(label) == t.area);
            inside.map(|t| t.text.as_str()).collect()
        }

        /// Asserts that no text touches a line or another text, and that
        /// every text is in `printable`.
        fn assert_clear(&self, printable: DotRect) {
            let overlap = |a: DotRect, b: DotRect| {
                let c = a.intersect(b);
                c.width() > 0 && c.height() > 0
            };
            for (i, t) in self.texts.iter().enumerate() {
                assert_eq!(t.area.intersect(printable), t.area, "{}", t.text);
                assert!(t.pt >= MIN_TEXT_PT, "{}: {} pt", t.text, t.pt);
                for ink in &self.ink {
                    assert!(!overlap(t.area, *ink), "{} on {ink:?}", t.text);
                }
                for other in &self.texts[i + 1..] {
                    assert!(!overlap(t.area, other.area), "{} on {}", t.text, other.text);
                }
            }
        }
    }

    const MARGINS: Padding = Padding {
        left: 6.35,
        right: 3.0,
        top: 4.23,
        bottom: 12.7,
    };

    /// Returns the area inside [`MARGINS`] on a portrait A4 sheet.
    fn printable(media: &LabelSheetMedia) -> DotRect {
        Drawing::new(&SheetLayout::new(media, DPI).unwrap(), &MARGINS).printable
    }

    #[test]
    fn labels_hold_number_position_and_note() {
        let media = sheet(json!({"columns": 3, "rows": 8}));
        let drawn = Drawn::new(&media, &MARGINS);
        assert_eq!(drawn.texts.len(), 3 * 24);
        assert_eq!(
            drawn.texts_in(0, 0),
            ["1", "column 1, row 1", "5 mm margin"]
        );
        assert_eq!(
            drawn.texts_in(1, 2),
            ["8", "column 2, row 3", "5 mm margin"]
        );
        assert_eq!(
            drawn.texts_in(2, 7),
            ["24", "column 3, row 8", "5 mm margin"]
        );
        drawn.assert_clear(printable(&media));

        // A landscape sheet counts along its own rows.
        let turned = sheet(json!({"columns": 2, "rows": 7})).turned();
        let drawn = Drawn::new(&turned, &Padding::default());
        assert_eq!(drawn.texts_in(6, 0)[..2], ["7", "column 7, row 1"]);
        assert_eq!(drawn.texts_in(0, 1)[..2], ["8", "column 1, row 2"]);
    }

    /// Text shrinks with the labels and goes when it gets unreadable; the
    /// number goes last.
    #[test]
    fn small_labels() {
        // 11.5 mm high: a box without room for text inside.
        let media = sheet(json!({
            "columns": 5, "rows": 23, "gap": {"x": 2.5, "y": 0},
            "sheet_margins": {"left": 10, "right": 10, "top": 16, "bottom": 16}
        }));
        let drawn = Drawn::new(&media, &MARGINS);
        assert_eq!(
            drawn.texts_in(4, 22),
            ["115", "column 5, row 23", "5 mm margin"]
        );
        let size = |text: &str| drawn.texts.iter().find(|t| t.text == text).unwrap().pt;
        assert!(size("115") >= size("column 5, row 23"));
        assert!(size("column 5, row 23") >= size("5 mm margin"));
        drawn.assert_clear(printable(&media));

        // 10 mm or less in one direction: neither box nor note.
        let media = sheet(json!({"columns": 3, "rows": 30}));
        let drawn = Drawn::new(&media, &MARGINS);
        assert_eq!(drawn.texts_in(1, 4), ["14", "column 2, row 5"]);
        // The last of the 29 borders across lies in the printer's margin.
        assert_eq!(drawn.ink.len(), 2 + 28);
        drawn.assert_clear(printable(&media));

        // 7 × 7.4 mm: the number alone.
        let media = sheet(json!({"columns": 30, "rows": 40}));
        let drawn = Drawn::new(&media, &MARGINS);
        assert_eq!(drawn.texts_in(3, 4), ["124"]);
        drawn.assert_clear(printable(&media));

        // 2 mm: lines only.
        let media = sheet(json!({"columns": 105, "rows": 148}));
        let drawn = Drawn::new(&media, &MARGINS);
        assert!(drawn.texts.is_empty());
        assert!(drawn.ink.len() > 200);
    }

    /// Borders reach the margins of the printer, the paper edge without
    /// any. An edge on the paper edge has no line.
    #[test]
    fn borders_reach_the_printable_edge() {
        let no_gap = sheet(json!({"columns": 2, "rows": 2}));
        let drawn = Drawn::new(&no_gap, &Padding::default());
        let (w, h) = (2480, 3508);
        let full: Vec<_> = drawn
            .ink
            .iter()
            .filter(|r| r.width() == w || r.height() == h)
            .copied()
            .collect();
        let (x, y) = (drawn.label(1, 1).x0, drawn.label(1, 1).y0);
        assert_eq!(
            full,
            [
                DotRect {
                    x0: x - 2,
                    y0: 0,
                    x1: x + 2,
                    y1: h
                },
                DotRect {
                    x0: 0,
                    y0: y - 2,
                    x1: w,
                    y1: y + 2
                },
            ]
        );

        let with_margins = sheet(json!({
            "columns": 2, "rows": 1, "gap": {"x": 3, "y": 0},
            "sheet_margins": {"left": 10, "right": 0, "top": 2, "bottom": 20}
        }));
        let area = printable(&with_margins);
        let drawn = Drawn::new(&with_margins, &MARGINS);
        let vertical = drawn.ink.iter().filter(|r| r.height() == area.height());
        let xs: Vec<i64> = vertical.map(|r| r.x0 + 2).collect();
        let (a, b) = (drawn.label(0, 0), drawn.label(1, 0));
        assert_eq!(xs, [a.x0, a.x1, b.x0]);
        // The top edge lies inside the printer's margin, without ink.
        let horizontal = drawn.ink.iter().filter(|r| r.width() == area.width());
        let ys: Vec<i64> = horizontal.map(|r| r.y0 + 2).collect();
        assert_eq!(ys, [a.y1]);
    }

    /// The page renders in the geometry of the label pages, and without
    /// fonts as lines with one warning.
    #[test]
    fn renders_with_and_without_fonts() {
        let media = sheet(json!({"columns": 3, "rows": 8}));
        let mut ink = Vec::new();
        for (resources, warned) in [(fonts(), false), (MemoryResources::default(), true)] {
            let mut warnings = Vec::new();
            let sheet = ReferenceSheet::new(
                &media,
                &MARGINS,
                DPI,
                &mut renderer(),
                &resources,
                &mut warnings,
            )
            .unwrap();
            let warnings: Vec<String> = warnings.iter().map(ToString::to_string).collect();
            let expected = "[render warning]: Missing fonts: \
                            reference sheet without label numbers and notes";
            assert_eq!(warnings, [expected][..usize::from(warned)]);
            let page = sheet.page().unwrap();
            let geometry = SheetLayout::new(&media, DPI).unwrap().sheet();
            assert_eq!(page.geometry(), &geometry);
            let bitmap = page.bitmap(&mut Rasterizer::new()).unwrap();
            let count: u32 = bitmap.as_bytes().iter().map(|b| b.count_ones()).sum();
            ink.push(count);
        }
        assert!(ink[0] > ink[1] && ink[1] > 0, "{ink:?}");
    }
}
