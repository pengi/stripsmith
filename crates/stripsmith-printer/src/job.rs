//! Job input and results shared by all printer drivers.

use stripsmith_model::{Bitmap, MaterialType};

/// One label to print: a head-wide raster with its blank margins.
///
/// `leading_dots` and `trailing_dots` are the template margins in raster
/// lines of `bitmap`; the driver produces them with the printer's feed
/// margin where possible (see [`crate::brother::job`]). A renderer label
/// converts as
/// `Label::with_margins_mm(&r.bitmap, r.geometry.dpi_x, r.geometry.leading_mm, r.geometry.trailing_mm)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Label<'a> {
    pub bitmap: &'a Bitmap,
    /// Raster lines per inch along the tape.
    pub dpi_x: u32,
    pub leading_dots: usize,
    pub trailing_dots: usize,
}

impl<'a> Label<'a> {
    /// Returns a label whose margins are the blank lines at either end of
    /// `bitmap`.
    pub fn new(bitmap: &'a Bitmap, dpi_x: u32) -> Self {
        let (leading, trailing) = blank_ends(bitmap);
        Self {
            bitmap,
            dpi_x,
            leading_dots: leading,
            trailing_dots: trailing,
        }
    }

    /// Returns a label with template margins in millimetres, rounded to
    /// raster lines the same way the renderer places elements.
    pub fn with_margins_mm(
        bitmap: &'a Bitmap,
        dpi_x: u32,
        leading_mm: f64,
        trailing_mm: f64,
    ) -> Self {
        let dots = |mm: f64| {
            let d = stripsmith_model::mm_to_dots(mm, dpi_x).round();
            if d.is_finite() && d > 0.0 {
                d as usize
            } else {
                0
            }
        };
        Self {
            bitmap,
            dpi_x,
            leading_dots: dots(leading_mm),
            trailing_dots: dots(trailing_mm),
        }
    }
}

/// Returns the number of blank raster lines at the start and at the end of
/// `bitmap`. An all-blank bitmap counts all its lines at both ends.
pub fn blank_ends(bitmap: &Bitmap) -> (usize, usize) {
    let n = bitmap.length();
    let leading = (0..n).take_while(|&l| bitmap.is_line_blank(l)).count();
    let trailing = (0..n)
        .rev()
        .take_while(|&l| bitmap.is_line_blank(l))
        .count();
    (leading, trailing)
}

/// Cutting between the labels of a job, as verified on the PT-P750W (9 mm
/// laminated tape; plan.md "Verification run 1" and "Verification run 2").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CutMode {
    /// One continuous strip: half cuts between the labels, auto cut off and
    /// no `ESC i A`. Adds no padding. With `chain` on, the last label stays
    /// in the printer until a `finish` job full-cuts after it; with
    /// `feed_and_cut` the last page full-cuts after itself. Laminated tape
    /// only.
    HalfCut,
    /// Every label is its own piece: auto cut on, `ESC i A 1`, half cut off.
    /// The printer pads each piece to at least about 24.5 mm, so short
    /// labels waste tape.
    #[default]
    FullCut,
    /// No cuts between the labels: auto cut and half cut off.
    None,
}

/// Options of one print job.
#[derive(Debug, Clone, PartialEq)]
pub struct JobOptions {
    /// Keeps the last label in the printer: no feed and no cut after it, so
    /// the next job continues on the same piece of tape.
    pub chain: bool,
    /// Ends the job with feed and full cut after the last label, without a
    /// separate finish page: the last page goes out with no chain printing
    /// whatever `chain` says, and with the same `cut` as the others, since
    /// the cut before a page follows that page's settings. The tape between
    /// print head and cutter stays in the printer and leads the next job.
    pub feed_and_cut: bool,
    /// How the tape is cut between the labels of this job.
    pub cut: CutMode,
    /// Prints at the high resolution along the tape (twice the lines).
    pub high_res: bool,
    /// Media the user confirmed; sent to the printer so it can refuse a
    /// wrong cassette. `None` leaves the media type unchecked.
    pub media: Option<MaterialType>,
    /// Nominal width of the tape the labels were made for.
    pub tape_width_mm: f64,
}

impl JobOptions {
    /// Returns options for `tape_width_mm` with [`CutMode::FullCut`] and
    /// everything else off.
    pub fn new(tape_width_mm: f64) -> Self {
        Self {
            chain: false,
            feed_and_cut: false,
            cut: CutMode::FullCut,
            high_res: false,
            media: None,
            tape_width_mm,
        }
    }
}

/// Whether the printer confirmed that a job finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Completion {
    /// The status probe saw the printer go from processing back to idle.
    Confirmed,
    /// No probe, or the probe never showed the job; the job was sent.
    Unconfirmed,
}

/// Outcome of a sent job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobReport {
    pub pages: usize,
    pub bytes_sent: usize,
    pub completion: Completion,
    pub warnings: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn margins() {
        let mut b = Bitmap::new(128, 50);
        b.set(10, 40, true);
        b.set(44, 40, true);
        let l = Label::new(&b, 180);
        assert_eq!((l.leading_dots, l.trailing_dots), (10, 5));
        let l = Label::with_margins_mm(&b, 180, 2.0, 0.5);
        assert_eq!((l.leading_dots, l.trailing_dots), (14, 4));
        let l = Label::with_margins_mm(&b, 360, 2.0, f64::NAN);
        assert_eq!((l.leading_dots, l.trailing_dots), (28, 0));
        assert_eq!(blank_ends(&Bitmap::new(128, 7)), (7, 7));
    }
}
