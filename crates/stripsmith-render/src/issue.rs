//! Render errors and non-fatal render issues.

use std::fmt;

use stripsmith_model::{ModelError, Orientation, Severity, SheetGrid, format_mm};
use thiserror::Error;

use crate::sheet::SheetCell;

/// Failure that prevents rendering a label at all.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum RenderError {
    /// Placeholder binding failed.
    #[error(transparent)]
    Bind(#[from] ModelError),
    /// Media the render target does not support: on a tape printer labels,
    /// pages, vertical tape, tape without the `brother_ptouch` system; on a
    /// page printer anything but pages and label sheets.
    #[error(transparent)]
    Media(ModelError),
    #[error("[render error]: Unsupported tape width {width_mm} mm for device `{device}`")]
    UnsupportedTapeWidth { width_mm: f64, device: String },
    #[error("[render error]: Invalid label length {length_mm} mm, expected positive length")]
    InvalidLength { length_mm: f64 },
    #[error("[render error]: Invalid label length {length_mm} mm, expected at most {max_mm} mm")]
    LengthTooLong { length_mm: f64, max_mm: f64 },
    #[error("[render error]: Invalid resolution {dpi} dpi, expected positive")]
    InvalidResolution { dpi: u32 },
    #[error(
        "[render error]: Invalid page size {width_mm} × {height_mm} mm, expected positive size inside margins"
    )]
    InvalidPageSize { width_mm: f64, height_mm: f64 },
    /// One label of a label sheet.
    #[error(
        "[render error]: Invalid label size {} × {} mm, expected positive size inside margins",
        format_mm(*width_mm),
        format_mm(*height_mm)
    )]
    InvalidLabelSize { width_mm: f64, height_mm: f64 },
    #[error("[render error]: Invalid raster scale {scale}, expected positive")]
    InvalidRasterScale { scale: f64 },
    #[error("[render error]: Invalid raster size {width} x {height} px, expected at most {max} px")]
    RasterTooLarge {
        width: usize,
        height: usize,
        max: usize,
    },
    #[error("[render error]: Cannot encode PNG: {0}")]
    Png(String),
    /// Printed output of a scene that shows stand-ins (see
    /// [`crate::scene::GroupContent::Incomplete`]).
    #[error("[render error]: {}", missing_value_message(fields))]
    MissingValue { fields: Vec<String> },
    #[error("[render error]: Missing pages for PDF output")]
    MissingPages,
    #[error("[render error]: Unsupported tape scene on page, expected page scene")]
    TapeSceneOnPage,
    #[error(
        "[render error]: Invalid scene on page: {scene_dpi} dpi {}, expected {page_dpi} dpi {}",
        scene_orientation.as_str(),
        page_orientation.as_str()
    )]
    SceneGridMismatch {
        scene_dpi: u32,
        scene_orientation: Orientation,
        page_dpi: u32,
        page_orientation: Orientation,
    },
    /// A [`crate::SheetAllocator`] returned more or fewer cells than labels.
    #[error("[render error]: Invalid sheet cell count {cells}, expected {labels}")]
    SheetCellCount { labels: usize, cells: usize },
    /// `label` counts from 0, the message from 1.
    #[error(
        "[render error]: Invalid cell for label {}: {cell}, expected {} columns and {} rows",
        *label as u128 + 1,
        grid.columns,
        grid.rows
    )]
    SheetCellOutsideGrid {
        label: usize,
        cell: SheetCell,
        grid: SheetGrid,
    },
    /// Labels count from 0, the message from 1.
    #[error(
        "[render error]: Duplicate cell for labels {} and {}: {cell}",
        *first as u128 + 1,
        *second as u128 + 1
    )]
    DuplicateSheetCell {
        first: usize,
        second: usize,
        cell: SheetCell,
    },
}

/// Returns the headline for missing values of the required `fields`.
pub(crate) fn missing_value_message(fields: &[String]) -> String {
    let plural = if fields.len() == 1 { "" } else { "s" };
    let names: Vec<String> = fields.iter().map(|f| format!("`{f}`")).collect();
    format!(
        "Missing value{plural} for required field{plural} {}",
        names.join(", ")
    )
}

/// Stable identifier of a render issue; serialized in snake_case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RenderIssueCode {
    /// The data row has no value for a required field; the label renders
    /// with a stand-in and does not print.
    MissingValue,
    /// Text does not fit its bounds and is clipped.
    TextOverflow,
    /// Requested font family is not installed or embedded.
    UnknownFontFamily,
    /// Family exists, but not with the requested weight or style.
    FontFaceSubstituted,
    /// Some glyphs came from another family.
    FontFallback,
    /// Some characters have no glyph in any font.
    MissingGlyphs,
    /// No font is available at all.
    NoFonts,
    /// Barcode or QR data cannot be encoded.
    InvalidBarcodeData,
    /// Barcode or QR code needs more dots than its bounds have.
    BarcodeTooSmall,
    /// QR code modules or barcode bars are one dot wide; such codes scan
    /// poorly.
    BarcodeLowResolution,
    /// Inverted QR code on dark tape has no quiet zone; the tape around it
    /// reads as dark modules.
    MissingQuietZone,
    /// Image asset is not in the resources.
    MissingAsset,
    /// Image asset cannot be decoded.
    InvalidImage,
    /// Element bounds are too large to rasterise.
    ElementTooLarge,
    /// Label is shorter than the device produces.
    LabelTooShort,
    /// Resolved bounds of an element leave the printable area.
    OutsidePrintableArea,
}

impl RenderIssueCode {
    /// Returns the snake_case code.
    pub fn as_str(self) -> &'static str {
        match self {
            RenderIssueCode::MissingValue => "missing_value",
            RenderIssueCode::TextOverflow => "text_overflow",
            RenderIssueCode::UnknownFontFamily => "unknown_font_family",
            RenderIssueCode::FontFaceSubstituted => "font_face_substituted",
            RenderIssueCode::FontFallback => "font_fallback",
            RenderIssueCode::MissingGlyphs => "missing_glyphs",
            RenderIssueCode::NoFonts => "no_fonts",
            RenderIssueCode::InvalidBarcodeData => "invalid_barcode_data",
            RenderIssueCode::BarcodeTooSmall => "barcode_too_small",
            RenderIssueCode::BarcodeLowResolution => "barcode_low_resolution",
            RenderIssueCode::MissingQuietZone => "missing_quiet_zone",
            RenderIssueCode::MissingAsset => "missing_asset",
            RenderIssueCode::InvalidImage => "invalid_image",
            RenderIssueCode::ElementTooLarge => "element_too_large",
            RenderIssueCode::LabelTooShort => "label_too_short",
            RenderIssueCode::OutsidePrintableArea => "outside_printable_area",
        }
    }

    /// Returns the severity: errors mean the printed label lacks content.
    pub fn severity(self) -> Severity {
        match self {
            RenderIssueCode::MissingValue
            | RenderIssueCode::InvalidBarcodeData
            | RenderIssueCode::BarcodeTooSmall
            | RenderIssueCode::MissingAsset
            | RenderIssueCode::InvalidImage
            | RenderIssueCode::ElementTooLarge
            | RenderIssueCode::OutsidePrintableArea
            | RenderIssueCode::NoFonts => Severity::Error,
            RenderIssueCode::TextOverflow
            | RenderIssueCode::UnknownFontFamily
            | RenderIssueCode::FontFaceSubstituted
            | RenderIssueCode::FontFallback
            | RenderIssueCode::MissingGlyphs
            | RenderIssueCode::BarcodeLowResolution
            | RenderIssueCode::MissingQuietZone
            | RenderIssueCode::LabelTooShort => Severity::Warning,
        }
    }
}

impl fmt::Display for RenderIssueCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Problem found while rendering; the label still renders.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderIssue {
    pub severity: Severity,
    pub code: RenderIssueCode,
    /// Element the issue concerns, if any.
    pub element_id: Option<String>,
    /// Terse headline without the bracketed prefix.
    pub message: String,
}

impl RenderIssue {
    /// Reports required `fields` without a value, which `element_id` uses
    /// or, for `None`, no element.
    pub(crate) fn missing_value(element_id: Option<&str>, fields: &[String]) -> Self {
        Self::new(
            RenderIssueCode::MissingValue,
            element_id,
            missing_value_message(fields),
        )
    }

    /// Returns an issue with the code's default severity.
    pub fn new(code: RenderIssueCode, element_id: Option<&str>, message: String) -> Self {
        Self {
            severity: code.severity(),
            code,
            element_id: element_id.map(str::to_owned),
            message,
        }
    }
}

impl fmt::Display for RenderIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.severity {
            Severity::Error => "render error",
            Severity::Warning => "render warning",
        };
        write!(f, "[{kind}]: {}", self.message)
    }
}
