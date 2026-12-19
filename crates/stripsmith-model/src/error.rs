use thiserror::Error;

use crate::placement::Axis;
use crate::profile::format_mm;

/// Errors from editing, binding and converting templates.
///
/// Every message follows `[error code]: Headline`, so callers (CLI, MCP, GUI)
/// can show it verbatim.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum ModelError {
    #[error("[model error]: Unknown element `{0}`")]
    UnknownElement(String),
    #[error("[model error]: Duplicate element id `{0}`")]
    DuplicateElement(String),
    #[error("[model error]: Invalid element id, expected non-empty string")]
    EmptyElementId,
    #[error("[model error]: Expected frame, got `{0}`")]
    NotAFrame(String),
    #[error("[model error]: Cannot change kind of frame `{0}` with children: ungroup first")]
    FrameHasChildren(String),
    #[error("[model error]: Cannot change children of `{0}` through its kind")]
    ChildrenInKind(String),
    #[error("[model error]: Cannot switch layout of `{0}` through its kind: use set_layout")]
    LayoutInKind(String),
    #[error("[model error]: Missing position of `{0}`, expected in free parent")]
    MissingPosition(String),
    #[error("[model error]: Invalid position of `{0}`, parent has auto layout")]
    AutoPlaced(String),
    #[error("[model error]: Invalid fill size of `{0}`, parent without auto layout")]
    FillOutsideLayout(String),
    #[error("[model error]: Missing bounds of `{0}`, size depends on layout")]
    MissingBounds(String),
    #[error("[model error]: Missing element ids, expected at least one")]
    EmptySelection,
    #[error("[model error]: Expected sibling elements for group")]
    ExpectedSiblings,
    #[error("[model error]: Cannot move `{id}` into itself or descendant `{parent}`")]
    ParentCycle { id: String, parent: String },
    #[error("[model error]: Cannot infer layout of `{a}` and `{b}`: overlapping in one row")]
    LayoutOverlap { a: String, b: String },
    #[error("[model error]: Unknown field `{0}`")]
    UnknownField(String),
    #[error("[model error]: Duplicate field `{0}`")]
    DuplicateField(String),
    #[error(
        "[model error]: Invalid field name `{0}`, expected letters, digits, `_`, not starting with digit"
    )]
    InvalidFieldName(String),
    #[error("[model error]: Invalid index {index}, expected at most {max}")]
    IndexOutOfRange { index: usize, max: usize },
    #[error("[model error]: Invalid properties for `{target}`: {reason}")]
    InvalidProperties { target: String, reason: String },
    #[error("[model error]: Invalid {what}: {reason}")]
    InvalidValue { what: String, reason: String },
    #[error("[model error]: Unsupported resolution {resolution} dpi, expected {expected}")]
    UnsupportedResolution { resolution: u32, expected: String },
    #[error(
        "[model error]: Unsupported tape size {} mm at {resolution} dpi",
        format_mm(*size)
    )]
    UnsupportedTapeSize { size: f64, resolution: u32 },
    #[error("[media error]: Unsupported media `{0}`, expected `tape`")]
    UnsupportedMedia(&'static str),
    #[error("[media error]: Unsupported orientation `{0}`, expected `horizontal`")]
    UnsupportedOrientation(&'static str),
    #[error("[media error]: Missing media system, expected `brother_ptouch`")]
    MissingSystem,
    #[error(
        "[media error]: Unsupported media `{0}` for page printer, expected `page` or `label_sheet`"
    )]
    UnsupportedPageMedia(&'static str),
    /// The label margins leave nothing of a sheet's labels on `axis`.
    #[error(
        "[media error]: Missing usable area in label: margins across {0} {1} mm, label {0} {2} mm",
        axis.size_name(),
        format_mm(*margins),
        format_mm(*label)
    )]
    NoUsableLabelArea {
        axis: Axis,
        margins: f64,
        label: f64,
    },
    #[error("[model error]: Cannot apply batch step {step}: {source}")]
    BatchStep {
        step: usize,
        #[source]
        source: Box<ModelError>,
    },
    #[error("[bind error]: Invalid placeholder syntax in `{element}`: {reason}")]
    PlaceholderSyntax { element: String, reason: String },
    #[error("[bind error]: Cannot render placeholders in `{element}`: {reason}")]
    PlaceholderRender { element: String, reason: String },
    #[error("[bitmap error]: Expected {expected} pixels, got {actual}")]
    BitmapSize { expected: usize, actual: usize },
}
