//! CLI error type; messages follow `[error code]: Headline`.

use stripsmith_bundle::BundleError;
use stripsmith_model::ModelError;
use stripsmith_render::RenderError;
use thiserror::Error;

/// Failure that ends a command with exit code 2.
#[derive(Debug, Error)]
pub enum CliError {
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
    #[error("[discover error]: {0}")]
    Discover(String),
    #[error(transparent)]
    Printer(#[from] stripsmith_printer::Error),
    #[error(transparent)]
    Bundle(#[from] BundleError),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error(transparent)]
    Render(#[from] RenderError),
}

impl CliError {
    /// Returns the process exit code: 1 for refusals, 2 for everything else.
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Tape(_) | Self::Printer(stripsmith_printer::Error::TapeMismatch { .. }) => 1,
            _ => 2,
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
}
