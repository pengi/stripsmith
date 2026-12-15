//! Resolved sizes of rendered elements, for editors and agents.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Sizes an element resolved to in one render.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ElementFacts {
    pub element_id: String,
    #[serde(flatten)]
    pub kind: FactsKind,
}

/// Facts per element type; serialized with a `type` tag like
/// [`stripsmith_model::ElementKind`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FactsKind {
    Text(TextFacts),
    Barcode(BarcodeFacts),
    Qr(QrFacts),
}

/// Font size a text element rendered at.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TextFacts {
    /// Size in points: the fixed size, or the size `fit_box` chose.
    pub size_pt: f64,
}

/// Layout of a QR code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct QrFacts {
    /// Modules per side of the symbol, without quiet zone.
    pub modules: usize,
    /// Blank modules per side inside the bounds.
    pub quiet_zone: usize,
    /// Printer dots per module; 0 when the code does not fit the bounds.
    pub module_dots: usize,
    /// Side of the code including its quiet zone, in mm.
    pub size_mm: f64,
    /// Prints ink around blank dark modules, quiet zone included, because
    /// the tape is darker than its ink.
    pub inverted: bool,
}

/// Layout of a 1D barcode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BarcodeFacts {
    /// Modules including both quiet zones.
    pub modules: usize,
    /// Printer dots per module (narrowest bar); 0 when the bars do not fit
    /// the bounds.
    pub bar_dots: usize,
    /// Width of the bars including quiet zones, in mm.
    pub width_mm: f64,
    /// Bounds width the symbol needs at 1-dot bars, in mm.
    pub min_width_mm: f64,
    /// Prints ink around blank bars, quiet zones included, because the tape
    /// is darker than its ink.
    pub inverted: bool,
}

/// Rounds to 0.01, the precision facts report lengths and sizes in.
pub(crate) fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}
