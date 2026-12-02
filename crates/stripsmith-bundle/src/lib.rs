//! Reads and writes `.strip` template bundles: a ZIP container, or a plain
//! directory with the same layout.
//!
//! ```text
//! mimetype         first ZIP entry, stored: application/vnd.stripsmith.template+zip
//! manifest.json    format, format_version, generator, main
//! template.json    the model `Template`
//! assets/...       images and symbols
//! fonts/...        embedded fonts (.ttf/.otf/.ttc)
//! scripts/...      reserved; preserved, not interpreted
//! thumbnail.png    optional preview
//! ```
//!
//! Bundles are untrusted input: entry paths are validated and size limits
//! apply to declared and actual sizes (see [`Limits`]).

mod bundle;
mod error;
mod io;

pub use bundle::{
    Bundle, FORMAT_NAME, FORMAT_VERSION, MIMETYPE, Manifest, load_template_json, migrate,
};
pub use error::{BundleError, Result};
pub use io::Limits;
