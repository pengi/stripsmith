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
    #[error(transparent)]
    Bundle(#[from] BundleError),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error(transparent)]
    Render(#[from] RenderError),
}

impl CliError {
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
