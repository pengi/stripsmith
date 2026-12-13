use thiserror::Error;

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
    #[error("[model error]: Invalid children of `{0}`, expected frame")]
    ChildrenOutsideFrame(String),
    #[error("[model error]: Cannot change kind of frame `{0}` with children: ungroup first")]
    FrameHasChildren(String),
    #[error("[model error]: Invalid rotation of frame `{0}`, expected r0")]
    FrameRotation(String),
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
    #[error("[model error]: Unsupported resolution {dpi} dpi, expected {expected}")]
    UnsupportedResolution { dpi: u32, expected: String },
    #[error("[model error]: Unsupported tape width {width_mm} mm at {dpi} dpi")]
    UnsupportedTapeWidth { width_mm: f64, dpi: u32 },
    #[error("[model error]: Cannot apply batch step {step}: {source}")]
    BatchStep {
        step: usize,
        #[source]
        source: Box<ModelError>,
    },
    #[error("[bind error]: Missing value for required field `{0}`")]
    MissingValue(String),
    #[error("[bind error]: Invalid placeholder syntax in `{element}`: {reason}")]
    PlaceholderSyntax { element: String, reason: String },
    #[error("[bind error]: Cannot render placeholders in `{element}`: {reason}")]
    PlaceholderRender { element: String, reason: String },
    #[error("[bitmap error]: Expected {expected} pixels, got {actual}")]
    BitmapSize { expected: usize, actual: usize },
}
