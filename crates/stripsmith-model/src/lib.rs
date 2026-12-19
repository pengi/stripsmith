//! Label template model of stripsmith: media, device profiles, templates,
//! edit commands with undo, placeholder binding, validation and the 1-bit
//! raster shared by renderer and printer driver. No I/O, no rendering.
//!
//! Units: millimetres (`f64`) for lengths, points for font sizes, printer
//! dots for QR module sizes. Coordinates start at the top-left corner of
//! the printable canvas: for horizontal tape, x runs along the tape from the
//! end of the leading margin and y across it from the top of the printable
//! band.
//! Other dots appear only in [`DeviceProfile`] helpers and [`Bitmap`].

mod arrange;
pub mod binding;
pub mod bitmap;
pub mod catalogue;
pub mod command;
pub mod content;
pub mod document;
pub mod element;
pub mod error;
pub mod label_sheet;
pub mod media;
pub mod media_table;
mod number_or;
pub mod page_size;
pub mod placement;
mod printer_table;
pub mod product;
pub mod profile;
pub mod tape;
pub mod template;
pub mod validate;

pub use arrange::{AutoLayoutProposal, propose_auto_layout};
pub use binding::{
    BoundTemplate, bind, element_placeholders, missing_fields, placeholders, resolve_values,
    template_placeholders,
};
pub use bitmap::Bitmap;
pub use catalogue::{
    ColourChoice, TapeChoices, TypeChoice, WidthChoice, unprintable_reason, with_colours,
};
pub use command::{
    ChildBounds, Command, Placement, ZPosition, adapt_to_printer, convert_media, tape_command,
};
pub use content::{ContentMode, ContentSizing};
pub use document::{Document, HistoryEntry};
pub use element::{
    AlignH, AlignV, Arrangement, AutoLayout, BarcodeProps, ColumnAlign, CrossAlign,
    DEFAULT_MAX_FONT_SIZE, DEFAULT_STROKE_WIDTH, Dither, ElementKind, FontRef, FontSize,
    FrameProps, ImageFit, ImageProps, Justify, LayoutDirection, LineDirection, LineLayout,
    LineProps, ModuleSize, Node, Padding, QR_MAX_MODULE_SIZE, QR_MAX_QUIET_ZONE,
    QR_STANDARD_QUIET_ZONE, QrEcc, QrProps, Rotation, RowAlign, Stroke, Symbology, TextAlign,
    TextProps,
};
pub use error::ModelError;
pub use label_sheet::{
    DEFAULT_SHEET_COLUMNS, DEFAULT_SHEET_ROWS, LabelGap, LabelSheetMedia, SheetGrid,
    SheetGridLayout,
};
pub use media::{
    DEFAULT_PAGE_MARGIN_MM, DEFAULT_PAGE_RESOLUTION, DEFAULT_RESOLUTION, Enforce, EnforceMaterial,
    LabelLength, LabelMedia, Media, MediaCommon, Orientation, PageMedia, PageOutput, PaperSpec,
    System, TapeMargins, TapeMedia, TapePrintable, brother_printable_size,
};
pub use media_table::{
    MediaEntry, MediaSeries, media_by_id, media_for, media_for_cassette, media_table,
};
pub use page_size::{PageSize, PwgUnit, common_page_sizes, page_display_name, pwg_name_for};
pub use placement::{
    AutoChild, Axis, Bounds, Element, ElementRef, Elements, ElementsIter, FreeChild, FreeRule,
    Limits, Point, Size, SizeRule,
};
pub use product::{
    ProductCatalogue, ProductVariant, TapeProduct, builtin_products, parse_products_csv,
};
pub use profile::{
    DeviceProfile, DotLimits, DotRange, PT_P750W_ID, PrinterFamily, ProfileWarning, RasterCommand,
    RasterProtocol, StatusByteKind, TapeWidth, TubeWidth, ceil_mm, device_profile,
    device_profile_by_model, device_profile_by_status_code, device_profiles, dots_to_mm, floor_mm,
    format_mm, mm_to_dots, pt_p750w, reference_height_mm, reference_profile, resolutions,
};
pub use tape::{Cassette, Color, Material, MaterialType, TapeFamily, TapeMismatch, widths_match};
pub use template::{Field, Location, Template, Walk, WalkEntry, WhenMissing, is_valid_field_name};
pub use validate::{Issue, IssueCode, Severity, has_errors, outside_printable_area, validate};

/// Returns the JSON Schema of [`Template`].
pub fn template_schema() -> schemars::Schema {
    schemars::schema_for!(Template)
}

/// Returns the JSON Schema of [`Command`].
pub fn command_schema() -> schemars::Schema {
    schemars::schema_for!(Command)
}
