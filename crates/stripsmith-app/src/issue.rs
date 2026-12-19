//! Problems and warnings reported to the user as data.
//!
//! [`Issue`] covers template problems (validation, rendering, binding,
//! missing assets); [`Warning`] covers printer and tape conditions that do
//! not stop an operation. Both display as `[code kind]: Headline`.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use stripsmith_model::{IssueCode, Severity};
use stripsmith_render::{RenderError, RenderIssue};

/// Template problem found by validation or rendering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Issue {
    pub severity: Severity,
    /// Origin: `validation`, `render`, `bind`, `bundle`, or the error code
    /// of a render failure.
    pub source: String,
    /// Stable snake_case code, e.g. `outside_printable_area`.
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_id: Option<String>,
    /// 1-based data row; set when several rows were checked, or for a row
    /// whose rendering failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<usize>,
    /// Terse headline without the bracketed prefix.
    pub message: String,
}

impl Issue {
    /// Converts a model validation issue.
    pub fn from_validation(issue: stripsmith_model::Issue) -> Self {
        Self {
            severity: issue.severity,
            source: "validation".to_owned(),
            code: issue.code.as_str().to_owned(),
            element_id: issue.element_id,
            row: None,
            message: issue.message,
        }
    }

    /// Converts a render issue of data row `row`.
    pub fn from_render(issue: RenderIssue, row: Option<usize>) -> Self {
        Self {
            severity: issue.severity,
            source: "render".to_owned(),
            code: issue.code.as_str().to_owned(),
            element_id: issue.element_id,
            row,
            message: issue.message,
        }
    }

    /// Reports a render failure of data row `row` as an error issue.
    pub fn render_failed(error: &RenderError, row: Option<usize>) -> Self {
        let text = error.to_string();
        // Render errors, including wrapped binding errors, display as
        // `[<source> error]: <headline>`; keep the source of the original.
        let (source, message) = text
            .strip_prefix('[')
            .and_then(|t| t.split_once("]: "))
            .map(|(code, msg)| {
                (
                    code.strip_suffix(" error").unwrap_or(code).to_owned(),
                    msg.to_owned(),
                )
            })
            .unwrap_or_else(|| ("render".to_owned(), text.clone()));
        let code = match error {
            RenderError::Bind(_) => "bind_failed",
            RenderError::Media(_) => "unsupported_media",
            _ => "render_failed",
        };
        Self {
            severity: Severity::Error,
            source,
            code: code.to_owned(),
            element_id: None,
            row,
            message,
        }
    }

    /// Reports an image asset the template references but the bundle lacks.
    pub fn missing_asset(path: &str) -> Self {
        Self {
            severity: Severity::Error,
            source: "bundle".to_owned(),
            code: "missing_asset".to_owned(),
            element_id: None,
            row: None,
            message: format!("Missing asset `{path}`"),
        }
    }
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        write!(f, "[{} {kind}]: {}", self.source, self.message)?;
        if let Some(row) = self.row {
            write!(f, " (row {row})")?;
        }
        Ok(())
    }
}

/// Returns whether any issue has error severity.
pub fn has_errors(issues: &[Issue]) -> bool {
    issues.iter().any(|i| i.severity == Severity::Error)
}

impl Issue {
    /// Returns whether the issue refuses printing unless the print allows
    /// tape mismatches: an enforced type or colour differs.
    pub fn needs_tape_override(&self) -> bool {
        self.code == IssueCode::TapeAttributeMismatch.as_str()
    }
}

/// Returns the row tag of an issue: rows are named only when several were
/// processed, since a single row needs no disambiguation.
pub fn row_tag(row: usize, total: usize) -> Option<usize> {
    (total > 1).then_some(row)
}

/// Condition that does not stop an operation, such as an undetectable tape
/// width or a printer warning reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Warning {
    /// Area: `printer` or `tape`.
    pub code: String,
    /// Terse headline without the bracketed prefix.
    pub message: String,
}

impl Warning {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
        }
    }
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{} warning]: {}", self.code, self.message)
    }
}

/// Warning or issue, kept in the order they arose.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Note {
    Warning(Warning),
    Issue(Issue),
}

impl fmt::Display for Note {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Note::Warning(w) => w.fmt(f),
            Note::Issue(i) => i.fmt(f),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::ModelError;
    use stripsmith_render::RenderIssueCode;

    #[test]
    fn display_matches_source_formats() {
        let r = RenderIssue::new(
            RenderIssueCode::TextOverflow,
            Some("text-1"),
            "Cannot fit".to_owned(),
        );
        let shown = r.to_string();
        let issue = Issue::from_render(r, None);
        assert_eq!(issue.to_string(), shown);
        let issue = Issue {
            row: Some(2),
            ..issue
        };
        assert_eq!(issue.to_string(), format!("{shown} (row 2)"));
        assert_eq!(
            Issue::missing_asset("assets/a.png").to_string(),
            "[bundle error]: Missing asset `assets/a.png`"
        );
        assert_eq!(
            Warning::new("tape", "Cannot detect").to_string(),
            "[tape warning]: Cannot detect"
        );
    }

    #[test]
    fn render_failure_keeps_error_text() {
        let e = RenderError::Bind(ModelError::PlaceholderSyntax {
            element: "text-1".into(),
            reason: "unexpected end".into(),
        });
        let issue = Issue::render_failed(&e, Some(3));
        assert_eq!(issue.source, "bind");
        assert_eq!(issue.to_string(), format!("{e} (row 3)"));
        let e = RenderError::InvalidLength { length_mm: 0.0 };
        assert_eq!(Issue::render_failed(&e, None).to_string(), e.to_string());
    }
}
