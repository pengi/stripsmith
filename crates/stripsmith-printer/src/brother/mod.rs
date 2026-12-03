//! Brother P-touch raster protocol of the four model families of the
//! printer tables (PT-P750W, PT-H500, PT-P900, PT-E310BT).
//!
//! Source: Brother "Software Developer's Manual – Raster Command Reference",
//! PT-E550W/P750W/P710BT version 1.02, the reference the driver was built
//! and verified on. Page numbers in comments refer to the printed page
//! numbers of that manual unless another family's reference is named. The
//! values that differ per model come from the device profile
//! ([`stripsmith_model::DeviceProfile`]).

pub mod annotate;
pub mod cassette;
pub mod commands;
pub mod error;
pub mod job;
pub mod media;
pub mod packbits;
pub mod page;
pub mod raster;
pub mod status;

pub use error::Error;
