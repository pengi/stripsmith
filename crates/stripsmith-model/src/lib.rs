//! Label template model of stripsmith: tapes, device profiles, templates,
//! edit commands with undo, placeholder binding, validation and the 1-bit
//! raster shared by renderer and printer driver. No I/O, no rendering.
//!
//! Units: millimetres (`f64`) throughout. x runs along the tape from the end
//! of the leading margin, y across the tape from the top of the printable
//! area. Dots appear only in [`DeviceProfile`] helpers and [`Bitmap`].

mod arrange;
pub mod binding;
pub mod bitmap;
pub mod catalogue;
pub mod command;
pub mod content;
pub mod document;
pub mod element;
pub mod error;
pub mod media;
mod printer_table;
pub mod product;
pub mod profile;
pub mod tape;
pub mod template;
pub mod validate;

pub use arrange::{AutoLayoutProposal, propose_auto_layout};
pub use binding::{
    BoundTemplate, bind, element_placeholders, placeholders, resolve_values, template_placeholders,
};
pub use bitmap::Bitmap;
pub use catalogue::{
    ColourChoice, TapeChoices, TypeChoice, WidthChoice, unprintable_reason, with_colours,
};
pub use command::{Command, ZPosition, adapt_to_printer, convert_to_tape, tape_command};
pub use content::{ContentMode, ContentSizing, QrSizing, TextSizing};
pub use document::{Document, HistoryEntry};
pub use element::{
    AlignH, AlignV, AutoLayout, BarcodeProps, Bounds, CrossAlign, Dither, Element, ElementKind,
    FontRef, FontSize, FrameProps, ImageFit, ImageProps, Justify, LayoutDirection, LineDirection,
    LineProps, Padding, QR_MAX_MODULE_DOTS, QR_MAX_QUIET_ZONE, QR_STANDARD_QUIET_ZONE, QrEcc,
    QrProps, RECTANGLE_STROKE_MM, Rotation, SizeMode, SizeRule, Sizing, Symbology, TextProps,
};
pub use error::ModelError;
pub use media::{MediaEntry, MediaSeries, media_by_id, media_for, media_for_tape, media_table};
pub use product::{
    ProductCatalogue, ProductVariant, TapeProduct, builtin_products, parse_products_csv,
};
pub use profile::{
    DeviceProfile, DotLimits, DotRange, PT_P750W_ID, PrinterFamily, ProfileWarning, RasterCommand,
    RasterProtocol, StatusByteKind, TapeWidth, TubeWidth, ceil_mm, device_profile,
    device_profile_by_model, device_profile_by_status_code, device_profiles, dots_to_mm, floor_mm,
    mm_to_dots, pt_p750w, reference_height_mm, reference_profile, resolutions,
};
pub use tape::{Color, MediaKind, Requirements, TapeFamily, TapeMismatch, TapeSpec, widths_match};
pub use template::{
    DEFAULT_DPI, Field, LabelLength, Location, Margins, Node, Template, Walk, is_valid_field_name,
};
pub use validate::{Issue, IssueCode, Severity, has_errors, outside_printable_area, validate};

/// Returns the JSON Schema of [`Template`].
pub fn template_schema() -> schemars::Schema {
    schemars::schema_for!(Template)
}

/// Returns the JSON Schema of [`Command`].
pub fn command_schema() -> schemars::Schema {
    schemars::schema_for!(Command)
}
