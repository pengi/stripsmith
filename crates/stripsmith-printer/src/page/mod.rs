//! Page printers over IPP: CUPS queues (`ipp://localhost:631/printers/<queue>`,
//! where the system driver prints) and driverless IPP Everywhere printers.
//!
//! Pages go as bitmaps ([`print_pages`]) or as a ready PDF document
//! ([`print_pdf`]), such as vector output.
//!
//! Bitmap pages are full-page 1-bit bitmaps: line 0 is the top row in portrait
//! feed order, pin 0 the left column, a set bit is black. Each bitmap is
//! exactly [`JobMedia::size_dots`] at the job's dpi; the margins of the
//! media are blank in the bitmap and also go to the printer in `media-col`.
//!
//! Jobs ask the printer not to scale ([`PageScaling`]). A printer without
//! that control prints anyway; [`JobOutcome::scaling`] tells.
//!
//! ```no_run
//! use stripsmith_printer::{PrinterUri, page};
//! # fn run(render: impl Fn(usize, usize) -> stripsmith_model::Bitmap) -> stripsmith_printer::Result<()> {
//! let uri: PrinterUri = "ipp://localhost:631/printers/Office".parse()?;
//! let caps = page::page_capabilities(&uri)?;
//! let media = caps.media_options().into_iter().find(|m| m.name == "iso_a4_210x297mm").unwrap();
//! let dpi = caps.preferred_dpi()?;
//! let (w, h) = media.size_dots(dpi);
//! let outcome = page::print_pages(&uri, &[render(w, h)], dpi, &media, "labels")?;
//! # let _ = outcome; Ok(()) }
//! ```

pub mod caps;
pub mod cups;
pub mod job;
pub mod pdf;
pub mod pwg;

pub use caps::{
    CAPABILITY_ATTRIBUTES, Dimension, DocumentFormat, MarginsSupported, MediaCol, PageCapabilities,
    PageScaling, RasterType, Resolution, pwg_media_size,
};
pub use cups::{CupsQueue, cups_queues};
pub use job::{
    JobOutcome, JobState, PagePrinter, PageTimeouts, page_capabilities, print_pages, print_pdf,
};

/// Media margins in hundredths of a millimetre (PWG 5100.7 section 6.3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Margins {
    pub top: u32,
    pub bottom: u32,
    pub left: u32,
    pub right: u32,
}

/// The sheet a page job prints on.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct JobMedia {
    /// PWG 5101.1 media name, e.g. `iso_a4_210x297mm`; sent as the `media`
    /// keyword to printers without `media-col`, and as PageSizeName in PWG
    /// raster.
    pub name: String,
    /// Portrait width in hundredths of a millimetre.
    pub width: u32,
    /// Portrait height in hundredths of a millimetre.
    pub height: u32,
    /// Margins the printer cannot print in; the bitmap keeps them blank.
    pub margins: Margins,
}

/// Hundredths of a millimetre per inch.
const PER_INCH: u64 = 2540;

/// Converts hundredths of a millimetre to dots at `dpi`, rounded to the
/// nearest dot.
pub fn to_dots(hundredths_mm: u32, dpi: u32) -> usize {
    let v = (u64::from(hundredths_mm) * u64::from(dpi) + PER_INCH / 2) / PER_INCH;
    usize::try_from(v).unwrap_or(usize::MAX)
}

impl JobMedia {
    /// Returns the page size in dots at `dpi`, width by height; page
    /// bitmaps must have exactly this size.
    pub fn size_dots(&self, dpi: u32) -> (usize, usize) {
        (to_dots(self.width, dpi), to_dots(self.height, dpi))
    }

    /// Returns the page size in PostScript points (1/72 inch).
    pub fn size_points(&self) -> (f64, f64) {
        let pt = |v: u32| f64::from(v) * 72.0 / 2540.0;
        (pt(self.width), pt(self.height))
    }

    /// Returns the printable area in dots at `dpi`: left and top offsets,
    /// width and height. Empty when the margins cover the page.
    pub fn printable_dots(&self, dpi: u32) -> (usize, usize, usize, usize) {
        let (w, h) = self.size_dots(dpi);
        let (l, r) = (
            to_dots(self.margins.left, dpi),
            to_dots(self.margins.right, dpi),
        );
        let (t, b) = (
            to_dots(self.margins.top, dpi),
            to_dots(self.margins.bottom, dpi),
        );
        (l, t, w.saturating_sub(l + r), h.saturating_sub(t + b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a4_sizes() {
        let a4 = JobMedia {
            name: "iso_a4_210x297mm".into(),
            width: 21000,
            height: 29700,
            margins: Margins {
                top: 500,
                bottom: 500,
                left: 423,
                right: 423,
            },
        };
        assert_eq!(a4.size_dots(300), (2480, 3508));
        assert_eq!(a4.size_dots(600), (4961, 7016));
        let (w, h) = a4.size_points();
        assert!((w - 595.276).abs() < 0.001 && (h - 841.89).abs() < 0.001);
        assert_eq!(a4.printable_dots(300), (50, 59, 2380, 3390));
    }
}
