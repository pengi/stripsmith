use std::path::PathBuf;

use thiserror::Error;

/// Errors from reading, writing and editing template bundles.
///
/// Every message follows `[error code]: Headline`.
#[derive(Debug, Error)]
pub enum BundleError {
    #[error("[io error]: Cannot access `{}`: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("[bundle error]: Invalid zip container: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("[bundle error]: Missing entry `{0}`")]
    MissingEntry(String),
    #[error("[bundle error]: Duplicate entry `{0}`")]
    DuplicateEntry(String),
    #[error("[bundle error]: Invalid entry path `{0}`")]
    InvalidPath(String),
    #[error("[bundle error]: Invalid entry `{0}`, symbolic links are not allowed")]
    Symlink(String),
    #[error("[bundle error]: Invalid entry `{0}`, expected regular file")]
    NotRegularFile(String),
    #[error("[bundle error]: Invalid `mimetype` entry, expected `{expected}`")]
    InvalidMimetype { expected: &'static str },
    #[error("[bundle error]: Invalid font file name `{0}`, expected `.ttf`, `.otf` or `.ttc`")]
    InvalidFontName(String),
    #[error("[bundle error]: Invalid asset path `{0}`, expected prefix `assets/`")]
    InvalidAssetPath(String),
    #[error("[format error]: Unknown format `{0}`, expected `stripsmith-template`")]
    UnknownFormat(String),
    #[error("[format error]: Unsupported format version {found}, expected at most {supported}")]
    UnsupportedVersion { found: u64, supported: u32 },
    #[error("[format error]: Invalid format version {0}, expected at least 1")]
    InvalidVersion(u64),
    #[error("[limit error]: Exceeded {what} limit of {limit}")]
    LimitExceeded { what: &'static str, limit: u64 },
    #[error("[json error]: Invalid `{entry}`: {source}")]
    Json {
        entry: String,
        #[source]
        source: serde_json::Error,
    },
}

impl BundleError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }

    pub(crate) fn json(entry: impl Into<String>, source: serde_json::Error) -> Self {
        Self::Json {
            entry: entry.into(),
            source,
        }
    }
}

pub type Result<T> = std::result::Result<T, BundleError>;
