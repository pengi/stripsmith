//! "Paper from printer": the paper size and margins a page printer reports,
//! taken over by a template on paper.

use stripsmith_model::{LabelSheetMedia, Media, Padding, PageMedia, PaperSpec};
use stripsmith_printer::{JobMedia, Margins, PageCapabilities};

use crate::error::{AppError, Result};
use crate::page_print::{PaperMedia, describe_page_size, media_display_name, same_size};

/// Media of a template on the paper of a page printer; the result of
/// [`paper_from_printer`].
#[derive(Debug, Clone, PartialEq)]
pub struct PaperFromPrinter {
    /// The printer's paper, its size and margins on the portrait sheet.
    pub paper: JobMedia,
    /// The template's media on that paper. Equals the media it came from
    /// when the template has the paper and margins already.
    pub media: Media,
}

impl PaperFromPrinter {
    /// Returns the display name of the paper: `A4`, else its dimensions.
    pub fn paper_name(&self) -> String {
        media_display_name(&self.paper.name)
    }
}

/// Paper a page printer reports with margins.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PrinterPaper {
    /// Bordered paper first: its margins are those the printer cannot
    /// print in.
    options: Vec<JobMedia>,
    /// PWG name of the printer's default paper.
    default: Option<String>,
}

impl PrinterPaper {
    /// Returns the paper in `caps`.
    pub fn of(caps: &PageCapabilities) -> Self {
        let mut options = caps.media_options();
        options.sort_by_key(|m| m.margins == Margins::default());
        Self {
            options,
            default: caps.media_default.clone(),
        }
    }

    /// Returns the paper sizes, one per PWG name, in the printer's order.
    pub fn sizes(&self) -> Vec<&JobMedia> {
        let mut out: Vec<&JobMedia> = Vec::new();
        for m in &self.options {
            if !out.iter().any(|o| o.name == m.name) {
                out.push(m);
            }
        }
        out
    }

    /// Returns the printer's default paper.
    pub fn default_paper(&self) -> Option<&JobMedia> {
        let name = self.default.as_ref()?;
        self.options.iter().find(|m| &m.name == name)
    }

    /// Returns `media` on the paper of this printer, named `printer` in
    /// errors.
    ///
    /// - Paper: the printer's paper of the media's size (either orientation,
    ///   0.5 mm), else the printer's default paper. Paper with margins goes
    ///   before borderless paper of the same size.
    /// - Size: the size the printer reports, in the orientation of the media.
    /// - Margins: a page takes the printer's; a label sheet keeps its sheet
    ///   margins, gap and grid and gets label margins that keep every label
    ///   inside the printable area ([`LabelSheetMedia::with_printer_margins`]).
    /// - Resolution and output stay.
    ///
    /// Fails for a printer that reports neither paper of the size nor a
    /// default paper with margins, and for a label sheet whose labels keep no
    /// usable area.
    pub fn take(&self, printer: &str, media: PaperMedia<'_>) -> Result<PaperFromPrinter> {
        if self.options.is_empty() {
            return Err(AppError::Print(format!(
                "Missing paper sizes with margins on page printer `{printer}`"
            )));
        }
        let spec = media.paper();
        let paper = self
            .options
            .iter()
            .find(|m| same_size(spec, m.width, m.height))
            .or_else(|| self.default_paper())
            .cloned()
            .ok_or_else(|| {
                AppError::Print(format!(
                    "Unsupported page size {} on page printer `{printer}`: no default paper reported",
                    describe_page_size(spec.width, spec.height)
                ))
            })?;

        let (short, long) = (
            mm(paper.width.min(paper.height)),
            mm(paper.width.max(paper.height)),
        );
        let (width, height) = if spec.is_landscape() {
            (long, short)
        } else {
            (short, long)
        };
        let spec = PaperSpec {
            width,
            height,
            ..*spec
        };
        let margins = spec.design_margins(&Padding {
            left: mm(paper.margins.left),
            right: mm(paper.margins.right),
            top: mm(paper.margins.top),
            bottom: mm(paper.margins.bottom),
        });
        let media = match media {
            PaperMedia::Page(_) => Media::Page(PageMedia {
                paper: spec,
                margins,
            }),
            PaperMedia::LabelSheet(sheet) => Media::LabelSheet(
                LabelSheetMedia {
                    paper: spec,
                    ..sheet.clone()
                }
                .with_printer_margins(&margins)?,
            ),
        };
        Ok(PaperFromPrinter { paper, media })
    }
}

/// Returns `media`, a page or label sheet, on the paper of page printer
/// `printer` with the capabilities `caps` ([`PrinterPaper::take`]). Contacts
/// no printer. Fails also for tape and single labels.
pub fn paper_from_printer(
    printer: &str,
    media: &Media,
    caps: &PageCapabilities,
) -> Result<PaperFromPrinter> {
    let media = PaperMedia::new(media, printer)?;
    PrinterPaper::of(caps).take(printer, media)
}

/// Converts hundredths of a millimetre (IPP) to millimetres.
fn mm(hundredths: u32) -> f64 {
    f64::from(hundredths) / 100.0
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use super::*;
    use stripsmith_model::{Cassette, LabelGap, PageOutput, TapeMedia};
    use stripsmith_printer::PrinterState;
    use stripsmith_printer::page::{Dimension, MarginsSupported, MediaCol};

    const BORDER: Margins = Margins {
        top: 423,
        bottom: 1250,
        left: 635,
        right: 500,
    };

    /// Returns an entry of `media-col-database`.
    fn entry(name: &str, width: u32, height: u32, margins: Margins) -> MediaCol {
        MediaCol {
            size_name: Some(name.into()),
            width: Dimension::Exact(width),
            height: Dimension::Exact(height),
            margins: Some(margins),
        }
    }

    /// Returns a printer of borderless and bordered A4 and Letter, with
    /// Letter as the default.
    fn caps() -> PageCapabilities {
        let letter = "na_letter_8.5x11in";
        let a4 = "iso_a4_210x297mm";
        PageCapabilities {
            make_and_model: None,
            state: PrinterState::Idle,
            state_reasons: Vec::new(),
            document_formats: Vec::new(),
            media_supported: Vec::new(),
            media_ready: Vec::new(),
            media_default: Some(letter.into()),
            media_col_supported: Vec::new(),
            media_col_database: vec![
                entry(a4, 21000, 29700, Margins::default()),
                entry(a4, 21000, 29700, BORDER),
                entry(letter, 21590, 27940, Margins::default()),
                entry(letter, 21590, 27940, BORDER),
            ],
            media_col_ready: Vec::new(),
            margins_supported: MarginsSupported::default(),
            resolutions: Vec::new(),
            resolution_default: None,
            pwg_raster_resolutions: Vec::new(),
            pwg_raster_types: Vec::new(),
            color_modes: Vec::new(),
            scaling_modes: Vec::new(),
            sides: Vec::new(),
        }
    }

    fn padding(left: f64, right: f64, top: f64, bottom: f64) -> Padding {
        Padding {
            left,
            right,
            top,
            bottom,
        }
    }

    fn page(width: f64, height: f64) -> PageMedia {
        let mut page = PageMedia::new(width, height, Padding::uniform(5.0), 600);
        page.paper.output = PageOutput::Raster;
        page
    }

    /// Returns a 2 × 5 sheet with another value in every key.
    fn sheet(width: f64, height: f64) -> LabelSheetMedia {
        LabelSheetMedia {
            columns: NonZeroU32::new(2).unwrap(),
            rows: NonZeroU32::new(5).unwrap(),
            gap: LabelGap { x: 2.0, y: 1.0 },
            sheet_margins: padding(4.0, 6.0, 0.0, 10.0),
            ..page(width, height).to_label_sheet()
        }
    }

    fn take(media: Media, caps: &PageCapabilities) -> Result<PaperFromPrinter> {
        paper_from_printer("laser", &media, caps)
    }

    #[test]
    fn page_takes_bordered_paper_in_its_orientation() {
        // 0.4 mm off takes the size the printer reports.
        for (width, height, size, margins) in [
            (210.0, 297.0, (210.0, 297.0), padding(6.35, 5.0, 4.23, 12.5)),
            (209.6, 297.4, (210.0, 297.0), padding(6.35, 5.0, 4.23, 12.5)),
            // The top edge of the sheet is the left edge of the design, its
            // left edge the bottom edge.
            (297.0, 210.0, (297.0, 210.0), padding(4.23, 12.5, 5.0, 6.35)),
        ] {
            let current = page(width, height);
            let taken = take(Media::Page(current.clone()), &caps()).unwrap();
            assert_eq!(taken.paper_name(), "A4");
            assert_eq!(taken.paper.margins, BORDER);
            let expected = PageMedia {
                paper: PaperSpec {
                    width: size.0,
                    height: size.1,
                    ..current.paper
                },
                margins,
            };
            assert_eq!(taken.media, Media::Page(expected));
            // Taking the paper again changes nothing.
            let again = take(taken.media.clone(), &caps()).unwrap();
            assert_eq!(again, taken);
        }
    }

    #[test]
    fn borderless_paper_serves_without_a_bordered_one() {
        let mut c = caps();
        c.media_col_database.remove(1);
        let taken = take(Media::Page(page(210.0, 297.0)), &c).unwrap();
        assert_eq!(taken.paper.margins, Margins::default());
        let media = taken.media.as_page().unwrap();
        assert!(media.margins.is_zero());
    }

    #[test]
    fn other_sizes_take_the_default_paper() {
        for (width, height, size) in [
            (148.0, 210.0, (215.9, 279.4)),
            (210.0, 148.0, (279.4, 215.9)),
        ] {
            for media in [
                Media::Page(page(width, height)),
                Media::LabelSheet(sheet(width, height)),
            ] {
                let taken = take(media, &caps()).unwrap();
                assert_eq!(taken.paper_name(), "Letter");
                assert_eq!(taken.paper.margins, BORDER);
                let paper = taken.media.paper().unwrap();
                assert_eq!((paper.width, paper.height), size);
                assert_eq!((paper.resolution, paper.output), (600, PageOutput::Raster));
            }
        }
    }

    #[test]
    fn label_sheets_get_label_margins() {
        for (width, height, label_margins) in [
            (210.0, 297.0, padding(2.35, 0.0, 4.23, 2.5)),
            (297.0, 210.0, padding(0.23, 6.5, 5.0, 0.0)),
        ] {
            let current = sheet(width, height);
            let taken = take(Media::LabelSheet(current.clone()), &caps()).unwrap();
            let next = taken.media.as_label_sheet().unwrap();
            let m = next.label_margins;
            for (got, want) in m.values().into_iter().zip(label_margins.values()) {
                assert!((got - want).abs() < 1e-9, "{m:?}");
            }
            assert_eq!(
                LabelSheetMedia {
                    label_margins: current.label_margins,
                    ..next.clone()
                },
                current
            );
        }
    }

    #[test]
    fn refusals() {
        // Labels of 10.5 mm cannot keep 6.35 + 5 mm of margins.
        let narrow = LabelSheetMedia {
            sheet_margins: Padding::default(),
            gap: LabelGap::default(),
            columns: NonZeroU32::new(20).unwrap(),
            ..sheet(210.0, 297.0)
        };
        let tape = TapeMedia::brother(Cassette::default(), 180).unwrap();
        let a5 = Media::Page(page(148.0, 210.0));
        let mut no_default = caps();
        no_default.media_default = None;
        let mut no_margins = caps();
        no_margins.media_col_database.clear();
        no_margins.media_supported = vec!["iso_a4_210x297mm".into()];
        for (media, caps, message) in [
            (
                Media::LabelSheet(narrow),
                &caps(),
                "[media error]: Missing usable area in label: margins across width 11.35 mm, label width 10.5 mm",
            ),
            (
                Media::Tape(tape),
                &caps(),
                "[print error]: Unsupported tape media on page printer `laser`, expected page or label_sheet media",
            ),
            (
                a5.clone(),
                &no_default,
                "[print error]: Unsupported page size A5 on page printer `laser`: no default paper reported",
            ),
            (
                a5,
                &no_margins,
                "[print error]: Missing paper sizes with margins on page printer `laser`",
            ),
        ] {
            assert_eq!(take(media, caps).unwrap_err().to_string(), message);
        }
    }
}
