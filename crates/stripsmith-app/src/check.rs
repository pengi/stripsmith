//! Template checks shared by `validate` front ends and printing.

use schemars::JsonSchema;
use serde::Serialize;
use stripsmith_model::{DeviceProfile, TapeSpec, Template, validate};
use stripsmith_render::{ElementFacts, Renderer, Resources};

use crate::data::Row;
use crate::issue::{Issue, row_tag};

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

/// Checks a template: model validation against `profile` and the loaded
/// tape, then missing assets, then a render of each data row. A row that
/// fails to render becomes an error issue naming the row.
pub fn check_template(
    renderer: &mut Renderer,
    template: &Template,
    profile: &DeviceProfile,
    resources: &dyn Resources,
    missing_assets: &[String],
    rows: &[(usize, Row)],
    loaded: Option<&TapeSpec>,
) -> Vec<Issue> {
    check_template_rows(
        renderer,
        template,
        profile,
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
    profile: &DeviceProfile,
    resources: &dyn Resources,
    missing_assets: &[String],
    rows: &[(usize, Row)],
    loaded: Option<&TapeSpec>,
) -> ValidateOutcome {
    let mut out = ValidateOutcome {
        issues: validate(template, profile, loaded)
            .into_iter()
            .map(Issue::from_validation)
            .collect(),
        rows: Vec::new(),
    };
    out.issues
        .extend(missing_assets.iter().map(|p| Issue::missing_asset(p)));
    for (n, row) in rows {
        match renderer.render(template, row, profile, resources) {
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
