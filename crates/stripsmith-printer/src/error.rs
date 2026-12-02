//! Errors of the printer library.

use std::fmt;
use std::time::Duration;

use stripsmith_model::TapeFamily;

use crate::brother;

/// Result type of the printer library.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Errors of connections, probes, job preparation and printing.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("[uri error]: Invalid printer URI `{uri}`: {reason}")]
    InvalidUri { uri: String, reason: String },

    #[error("[uri error]: Unsupported printer URI scheme `{0}`")]
    UnsupportedScheme(String),

    #[error(
        "[printer error]: Cannot reach printer at {host}: no answer within {} s (asleep or off)",
        Secs(*timeout)
    )]
    Unreachable { host: String, timeout: Duration },

    #[error("[printer error]: Cannot connect to printer at {host}: {source}")]
    Connect {
        host: String,
        #[source]
        source: std::io::Error,
    },

    #[error("[io error]: {context}: {source}")]
    Io {
        context: String,
        #[source]
        source: std::io::Error,
    },

    /// Malformed or missing status data from IPP or SNMP.
    #[error("[probe error]: {0}")]
    Probe(String),

    #[error("[tape mismatch]: Expected {} mm tape, loaded {} mm", Mm(*expected), Mm(*loaded))]
    TapeMismatch { expected: f64, loaded: f64 },

    /// The loaded cassette is of another media family than the job.
    #[error("[tape mismatch]: Expected {expected}, loaded {loaded}")]
    FamilyMismatch {
        expected: TapeFamily,
        loaded: TapeFamily,
    },

    /// The printer reports a state that prevents printing; `reasons` holds
    /// the IPP `printer-state-reasons` keywords.
    #[error("[printer error]: Printer stopped: {}", describe_reasons(reasons))]
    Stopped { reasons: Vec<String> },

    /// The printer reported an error after the job data was sent.
    #[error(
        "[printer error]: Printer stopped during job: {}",
        describe_reasons(reasons)
    )]
    JobFailed { reasons: Vec<String> },

    /// Labels or options the driver cannot turn into a job.
    #[error("[job error]: {0}")]
    InvalidJob(String),

    #[error(transparent)]
    Protocol(#[from] brother::Error),
}

impl Error {
    pub(crate) fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }
}

/// Formats IPP reason keywords for messages: `cover-open` as `cover open`.
pub fn describe_reasons(reasons: &[String]) -> String {
    if reasons.is_empty() {
        return "no reason given".to_owned();
    }
    reasons
        .iter()
        .map(|r| r.replace('-', " "))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Millimetres without a trailing `.0`, one decimal otherwise.
#[derive(Debug, Clone, Copy)]
pub struct Mm(pub f64);

impl fmt::Display for Mm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if (self.0 - self.0.round()).abs() < 0.05 {
            write!(f, "{}", self.0.round())
        } else {
            write!(f, "{:.1}", self.0)
        }
    }
}

/// Seconds without a trailing `.0`.
pub(crate) struct Secs(pub(crate) Duration);

impl fmt::Display for Secs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = self.0.as_secs_f64();
        if (s - s.round()).abs() < 0.05 {
            write!(f, "{}", s.round())
        } else {
            write!(f, "{s:.1}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages() {
        let e = Error::TapeMismatch {
            expected: 12.0,
            loaded: 9.0,
        };
        assert_eq!(
            e.to_string(),
            "[tape mismatch]: Expected 12 mm tape, loaded 9 mm"
        );
        let e = Error::TapeMismatch {
            expected: 3.5,
            loaded: 24.0,
        };
        assert_eq!(
            e.to_string(),
            "[tape mismatch]: Expected 3.5 mm tape, loaded 24 mm"
        );
        let e = Error::Unreachable {
            host: "printer.local".into(),
            timeout: Duration::from_secs(5),
        };
        assert_eq!(
            e.to_string(),
            "[printer error]: Cannot reach printer at printer.local: no answer within 5 s (asleep or off)"
        );
        let e = Error::Stopped {
            reasons: vec!["cover-open".into(), "media-empty-error".into()],
        };
        assert_eq!(
            e.to_string(),
            "[printer error]: Printer stopped: cover open, media empty error"
        );
    }
}
