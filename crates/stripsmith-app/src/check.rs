//! Template checks shared by `validate` front ends and printing.

use stripsmith_model::{DeviceProfile, TapeSpec, Template, validate};
use stripsmith_render::{Renderer, Resources};

use crate::data::Row;
use crate::issue::{Issue, row_tag};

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
    let mut issues: Vec<Issue> = validate(template, profile, loaded)
        .into_iter()
        .map(Issue::from_validation)
        .collect();
    issues.extend(missing_assets.iter().map(|p| Issue::missing_asset(p)));
    for (n, row) in rows {
        match renderer.render(template, row, profile, resources) {
            Ok(label) => issues.extend(
                label
                    .issues
                    .into_iter()
                    .map(|i| Issue::from_render(i, row_tag(*n, rows.len()))),
            ),
            Err(e) => issues.push(Issue::render_failed(&e, Some(*n))),
        }
    }
    issues
}
