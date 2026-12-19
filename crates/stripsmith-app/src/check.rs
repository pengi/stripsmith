//! Template checks shared by `validate` front ends and printing.

use schemars::JsonSchema;
use serde::Serialize;
use stripsmith_model::{Cassette, Template};
use stripsmith_render::{ElementFacts, Renderer, Resources};

use crate::data::Row;
use crate::issue::{Issue, row_tag};
use crate::load::DesignTarget;

/// Result of [`check_template_rows`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, JsonSchema)]
pub struct ValidateOutcome {
    pub issues: Vec<Issue>,
    /// Resolved element sizes per data row that rendered.
    pub rows: Vec<RowFacts>,
}

/// Resolved element sizes of one data row.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct RowFacts {
    /// 1-based data row.
    pub row: usize,
    pub elements: Vec<ElementFacts>,
}

/// Checks a template: model validation against `target` and, on tape, the
/// loaded tape, then missing assets, then each data row as rendered. A
/// missing required value gives an error issue; a row that fails to render
/// becomes one naming the row.
pub fn check_template(
    renderer: &mut Renderer,
    template: &Template,
    target: &DesignTarget,
    resources: &dyn Resources,
    missing_assets: &[String],
    rows: &[(usize, Row)],
    loaded: Option<&Cassette>,
) -> Vec<Issue> {
    check_template_rows(
        renderer,
        template,
        target,
        resources,
        missing_assets,
        rows,
        loaded,
    )
    .issues
}

/// Checks a template like [`check_template`] and also returns the
/// resolved element sizes of each row.
pub fn check_template_rows(
    renderer: &mut Renderer,
    template: &Template,
    target: &DesignTarget,
    resources: &dyn Resources,
    missing_assets: &[String],
    rows: &[(usize, Row)],
    loaded: Option<&Cassette>,
) -> ValidateOutcome {
    let mut out = ValidateOutcome {
        issues: target.validate(template, loaded),
        rows: Vec::new(),
    };
    out.issues
        .extend(missing_assets.iter().map(|p| Issue::missing_asset(p)));
    for (n, row) in rows {
        match renderer.scene(template, row, target.render_target(), resources) {
            Ok(label) => {
                out.issues.extend(
                    label
                        .issues
                        .into_iter()
                        .map(|i| Issue::from_render(i, row_tag(*n, rows.len()))),
                );
                out.rows.push(RowFacts {
                    row: *n,
                    elements: label.facts,
                });
            }
            Err(e) => out.issues.push(Issue::render_failed(&e, Some(*n))),
        }
    }
    out
}
