//! Error type of the application layer; messages follow `[error code]: Headline`.

use crate::issue::{Note, Warning};
use stripsmith_bundle::BundleError;
use stripsmith_model::ModelError;
use stripsmith_render::RenderError;
use thiserror::Error;

/// Failure of an application operation.
#[derive(Debug, Error)]
pub enum AppError {
    #[error("[usage error]: {0}")]
    Usage(String),
    #[error("[io error]: Cannot access `{path}`: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("[data error]: {0}")]
    Data(String),
    #[error("[config error]: {0}")]
    Config(String),
    #[error("[session error]: {0}")]
    Session(String),
    /// Loaded tape does not satisfy the template; nothing was sent.
    #[error("[tape mismatch]: {0}")]
    Tape(String),
    /// Type and colours of the loaded tape are unknown while the template
    /// enforces them; printing with `allow_tape_mismatch` proceeds.
    #[error("[tape mismatch]: {0}")]
    TapeUnconfirmed(String),
    /// Loaded tape cannot be read, e.g. while the printer is stopped.
    #[error("[tape error]: {0}")]
    TapeRead(String),
    /// Print request the printer kind cannot carry out: a session or tape
    /// on a page printer, media of the other kind, an unsupported page
    /// size, a failed page job.
    #[error("[print error]: {0}")]
    Print(String),
    /// Paper of the template's size is not loaded in the page printer;
    /// printing with `allow_tape_mismatch` proceeds.
    #[error("[media mismatch]: {0}")]
    MediaNotReady(String),
    #[error("[discover error]: {0}")]
    Discover(String),
    /// Unknown document ids and invalid workspace requests.
    #[error("[workspace error]: {0}")]
    Workspace(String),
    /// The document changed since the client read it; nothing applied.
    #[error("[conflict error]: Expected revision {expected}, document at revision {actual}")]
    Conflict { expected: u64, actual: u64 },
    /// The data rows changed since the client read them; nothing applied.
    #[error(
        "[conflict error]: Expected data rows revision {expected}, actual {actual}: read data rows first"
    )]
    RowsConflict { expected: u64, actual: u64 },
    /// The printer reports a model the printer tables lack; nothing was
    /// sent. [`AppError::issue_url`] links to a support request.
    #[error("[printer error]: {0}")]
    UnsupportedModel(crate::model::UnsupportedModel),
    /// The printer cannot report its loaded tape: unreachable, or stopped
    /// (a stopped printer reports no reliable tape).
    #[error(
        "[printer error]: {headline}{}",
        .detail.as_ref().map(|d| format!(": {d}")).unwrap_or_default()
    )]
    PrinterUnavailable {
        /// `Cannot reach `p750w``, `Stopped printer `p750w``.
        headline: String,
        /// Probe failure or stop reasons.
        detail: Option<String>,
    },
    #[error(transparent)]
    Printer(#[from] stripsmith_printer::Error),
    #[error(transparent)]
    Bundle(#[from] BundleError),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error(transparent)]
    Render(#[from] RenderError),
}

/// Result type of the application layer.
pub type Result<T, E = AppError> = std::result::Result<T, E>;

/// Failure of an operation that collects notes while it runs: the error
/// together with the warnings and issues gathered before it. Dereferences
/// to the error and converts into it.
#[derive(Debug)]
pub struct Failure {
    pub error: AppError,
    /// Notes in the order they arose.
    pub notes: Vec<Note>,
}

impl Failure {
    pub(crate) fn new(error: AppError, notes: Vec<Note>) -> Self {
        Self { error, notes }
    }

    pub(crate) fn from_warnings(error: AppError, warnings: Vec<Warning>) -> Self {
        Self::new(error, warnings.into_iter().map(Note::Warning).collect())
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for Failure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.error.source()
    }
}

impl std::ops::Deref for Failure {
    type Target = AppError;

    fn deref(&self) -> &AppError {
        &self.error
    }
}

impl From<Failure> for AppError {
    fn from(f: Failure) -> Self {
        f.error
    }
}

impl From<AppError> for Failure {
    fn from(error: AppError) -> Self {
        Self::new(error, Vec::new())
    }
}

impl AppError {
    /// Returns whether the error is a refusal because of the loaded tape
    /// or paper,
    /// as opposed to a usage, I/O, configuration or printer failure.
    pub fn is_refusal(&self) -> bool {
        matches!(
            self,
            Self::Tape(_)
                | Self::TapeUnconfirmed(_)
                | Self::MediaNotReady(_)
                | Self::Printer(stripsmith_printer::Error::TapeMismatch { .. })
        )
    }

    /// Returns whether printing with `allow_tape_mismatch` avoids the
    /// error.
    pub fn is_overridable(&self) -> bool {
        matches!(self, Self::TapeUnconfirmed(_) | Self::MediaNotReady(_))
    }

    /// Returns the link that opens a GitHub issue asking for support of an
    /// unsupported printer model.
    pub fn issue_url(&self) -> Option<String> {
        match self {
            Self::UnsupportedModel(m) => m.issue_url(),
            _ => None,
        }
    }

    pub fn usage(msg: impl Into<String>) -> Self {
        Self::Usage(msg.into())
    }

    pub fn io(path: &std::path::Path, source: std::io::Error) -> Self {
        Self::Io {
            path: path.display().to_string(),
            source,
        }
    }

    pub(crate) fn workspace(msg: impl Into<String>) -> Self {
        Self::Workspace(msg.into())
    }
}
