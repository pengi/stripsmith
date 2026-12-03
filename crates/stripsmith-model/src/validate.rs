use std::collections::BTreeSet;
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::binding::placeholders;
use crate::element::{Element, ElementKind, FontSize, QR_MAX_MODULE_DOTS, QR_MAX_QUIET_ZONE};
use crate::profile::{DeviceProfile, ceil_mm, floor_mm};
use crate::tape::{TapeFamily, TapeSpec};
use crate::template::{LabelLength, Template, is_valid_field_name};

/// Slack for float comparisons against the printable area, in mm. Frames
/// produced by `convert_to_tape` land on the boundary up to rounding error.
const EPS_MM: f64 = 1e-6;

/// Formats an upper limit in mm, rounded down to 0.01 mm like the reported
/// printable height.
fn upper(limit: f64) -> String {
    format!("{:.2}", floor_mm(limit))
}

/// Formats a lower limit in mm, rounded up to 0.01 mm.
fn lower(limit: f64) -> String {
    format!("{:.2}", ceil_mm(limit))
}

/// Formats a value in mm that lies past `limit`, rounded away from it to
/// 0.01 mm, so the message never shows it equal to the limit.
fn past(value: f64, limit: f64) -> String {
    let rounded = if value > limit {
        ceil_mm(value)
    } else {
        floor_mm(value)
    };
    format!("{rounded:.2}")
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Blocks printing.
    Error,
    /// Prints, but likely not as intended. `tape_attribute_mismatch` prints
    /// only when the print allows tape mismatches.
    Warning,
}

/// Stable issue identifier; serialized in snake_case.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum IssueCode {
    OutsidePrintableArea,
    InvalidSize,
    InvalidProperty,
    DuplicateElementId,
    DuplicateFieldName,
    InvalidFieldName,
    InvalidPlaceholderSyntax,
    UnknownPlaceholder,
    RequiredFieldWithoutDefault,
    UnsupportedTapeWidth,
    /// The printer's resolution differs from the template's; the label
    /// prints at the printer's resolution. Never blocks printing.
    ResolutionMismatch,
    /// Print width differs (pin table); printing refused.
    TapeMismatch,
    /// Enforced type (media, tube or flat) or colour differs; printing
    /// needs an override.
    TapeAttributeMismatch,
    HalfCutUnsupported,
    LengthOutOfRange,
    MarginBelowMinimum,
}

impl IssueCode {
    /// Returns the snake_case code.
    pub fn as_str(self) -> &'static str {
        match self {
            IssueCode::OutsidePrintableArea => "outside_printable_area",
            IssueCode::InvalidSize => "invalid_size",
            IssueCode::InvalidProperty => "invalid_property",
            IssueCode::DuplicateElementId => "duplicate_element_id",
            IssueCode::DuplicateFieldName => "duplicate_field_name",
            IssueCode::InvalidFieldName => "invalid_field_name",
            IssueCode::InvalidPlaceholderSyntax => "invalid_placeholder_syntax",
            IssueCode::UnknownPlaceholder => "unknown_placeholder",
            IssueCode::RequiredFieldWithoutDefault => "required_field_without_default",
            IssueCode::UnsupportedTapeWidth => "unsupported_tape_width",
            IssueCode::ResolutionMismatch => "resolution_mismatch",
            IssueCode::TapeMismatch => "tape_mismatch",
            IssueCode::TapeAttributeMismatch => "tape_attribute_mismatch",
            IssueCode::HalfCutUnsupported => "half_cut_unsupported",
            IssueCode::LengthOutOfRange => "length_out_of_range",
            IssueCode::MarginBelowMinimum => "margin_below_minimum",
        }
    }
}

impl fmt::Display for IssueCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Problem found by [`validate`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Issue {
    pub severity: Severity,
    pub code: IssueCode,
    /// Element the issue concerns, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_id: Option<String>,
    /// Terse headline without the bracketed prefix.
    pub message: String,
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.severity {
            Severity::Error => "validation error",
            Severity::Warning => "validation warning",
        };
        write!(f, "[{kind}]: {}", self.message)
    }
}

/// Returns whether any issue has error severity.
pub fn has_errors(issues: &[Issue]) -> bool {
    issues.iter().any(|i| i.severity == Severity::Error)
}

struct Collector(Vec<Issue>);

impl Collector {
    fn push(
        &mut self,
        severity: Severity,
        code: IssueCode,
        element: Option<&str>,
        message: String,
    ) {
        self.0.push(Issue {
            severity,
            code,
            element_id: element.map(str::to_owned),
            message,
        });
    }

    fn error(&mut self, code: IssueCode, element: Option<&str>, message: String) {
        self.push(Severity::Error, code, element, message);
    }

    fn warning(&mut self, code: IssueCode, element: Option<&str>, message: String) {
        self.push(Severity::Warning, code, element, message);
    }
}

/// Checks a template against a device profile and, if given, the loaded
/// tape. Returns errors (printing refused) and warnings.
///
/// The profile is the printer's when printing, else the template's
/// reference ([`Template::reference_profile`]). Geometry is checked against
/// the profile's pin table, so content that fits at the template's
/// resolution but not on the printer is an error.
pub fn validate(t: &Template, profile: &DeviceProfile, loaded: Option<&TapeSpec>) -> Vec<Issue> {
    let mut c = Collector(Vec::new());

    if t.dpi != profile.dpi() {
        c.warning(
            IssueCode::ResolutionMismatch,
            None,
            format!(
                "Template designed for {} dpi, printer prints at {} dpi",
                t.dpi,
                profile.dpi()
            ),
        );
    }

    let width = profile.tape_for(&t.tape);
    if width.is_none() {
        let what = match t.tape.media.family() {
            TapeFamily::Tape => "tape".to_owned(),
            family => family.to_string(),
        };
        c.error(
            IssueCode::UnsupportedTapeWidth,
            None,
            format!(
                "Unsupported {what} width {} mm for {}",
                t.tape.width_mm, profile.name
            ),
        );
    }

    check_fields(&mut c, t);
    check_length(&mut c, t, profile);

    let printable_h = profile.printable_height_for(&t.tape);
    let content_len = t.fixed_content_length_mm();
    let field_names: BTreeSet<&str> = t.fields.iter().map(|f| f.name.as_str()).collect();
    let mut seen_ids = BTreeSet::new();
    for e in &t.elements {
        if !seen_ids.insert(e.id.as_str()) {
            c.error(
                IssueCode::DuplicateElementId,
                Some(&e.id),
                format!("Duplicate element id `{}`", e.id),
            );
        }
        check_geometry(&mut c, e, printable_h, content_len);
        check_properties(&mut c, e);
        check_placeholders(&mut c, e, &field_names);
    }

    if let Some(min) = width.map(|w| w.min_margin_mm) {
        for (edge, mm) in [
            ("leading", t.margins.leading_mm),
            ("trailing", t.margins.trailing_mm),
        ] {
            if mm + EPS_MM < min {
                c.warning(
                    IssueCode::MarginBelowMinimum,
                    None,
                    format!(
                        "Expected {edge} margin at least {} mm, got {} mm",
                        lower(min),
                        past(mm, min)
                    ),
                );
            }
        }
    }

    if let Some(loaded) = loaded {
        let target = t.requirements.describe_target(&t.tape);
        for m in t.requirements.mismatches(profile, &t.tape, loaded) {
            if m.is_overridable() {
                // Prints only when the print allows tape mismatches.
                c.warning(
                    IssueCode::TapeAttributeMismatch,
                    None,
                    format!("{m}: switch to {target} tape or allow mismatch"),
                );
            } else {
                c.error(
                    IssueCode::TapeMismatch,
                    None,
                    format!("{m}: switch to {target} tape"),
                );
            }
        }
    }

    if t.half_cut {
        let media = loaded.map_or(&t.tape.media, |l| &l.media);
        if !profile.supports_half_cut {
            c.warning(
                IssueCode::HalfCutUnsupported,
                None,
                format!("Cannot half cut on {}: disable half cut", profile.name),
            );
        } else if media.is_heat_shrink() {
            // Tubes take full cuts only (the driver refuses anything else);
            // printing falls back to full cuts.
            c.warning(
                IssueCode::HalfCutUnsupported,
                None,
                format!("Cannot half cut {media} tube: full cut only, disable half cut"),
            );
        } else if !media.supports_half_cut() {
            c.warning(
                IssueCode::HalfCutUnsupported,
                None,
                format!("Cannot half cut {media} media: disable half cut"),
            );
        }
    }

    c.0
}

fn check_fields(c: &mut Collector, t: &Template) {
    let mut seen = BTreeSet::new();
    for f in &t.fields {
        if !is_valid_field_name(&f.name) {
            c.error(
                IssueCode::InvalidFieldName,
                None,
                format!("Invalid field name `{}`", f.name),
            );
        }
        if !seen.insert(f.name.as_str()) {
            c.error(
                IssueCode::DuplicateFieldName,
                None,
                format!("Duplicate field name `{}`", f.name),
            );
        }
        if f.required && f.default.is_none() {
            c.warning(
                IssueCode::RequiredFieldWithoutDefault,
                None,
                format!(
                    "Missing default for required field `{}`: preview needs data",
                    f.name
                ),
            );
        }
    }
}

fn check_length(c: &mut Collector, t: &Template, profile: &DeviceProfile) {
    let len = t.label_length_mm();
    let (min, max) = (profile.min_length_mm, profile.max_length_for(&t.tape));
    if !(len + EPS_MM >= min && len <= max + EPS_MM) {
        c.error(
            IssueCode::LengthOutOfRange,
            None,
            format!(
                "Expected label length {} to {} mm, got {} mm",
                lower(min),
                upper(max),
                past(len, if len < min { min } else { max })
            ),
        );
    }
    let LabelLength::Auto { min_mm } = t.length else {
        return;
    };
    if !(min_mm.is_finite() && min_mm >= 0.0) {
        c.error(
            IssueCode::InvalidProperty,
            None,
            format!(
                "Invalid minimum length {} mm, expected non-negative",
                past(min_mm, 0.0)
            ),
        );
    }
}

fn check_geometry(
    c: &mut Collector,
    e: &Element,
    printable_h: Option<f64>,
    content_len: Option<f64>,
) {
    let f = &e.frame;
    let id = Some(e.id.as_str());
    let finite = [f.x, f.y, f.w, f.h].iter().all(|v| v.is_finite());
    if !finite || f.w <= 0.0 || f.h <= 0.0 {
        c.error(
            IssueCode::InvalidSize,
            id,
            format!(
                "Invalid size of `{}`: {} x {} mm, expected positive",
                e.id,
                past(f.w, 0.0),
                past(f.h, 0.0)
            ),
        );
        return;
    }
    let mut outside = Vec::new();
    if f.x < -EPS_MM {
        outside.push(format!("left edge at {} mm", past(f.x, 0.0)));
    }
    if f.y < -EPS_MM {
        outside.push(format!("top edge at {} mm", past(f.y, 0.0)));
    }
    if let Some(h) = printable_h
        && f.bottom() > h + EPS_MM
    {
        outside.push(format!(
            "bottom edge at {} mm, printable height {} mm",
            past(f.bottom(), h),
            upper(h)
        ));
    }
    if let Some(len) = content_len
        && f.right() > len + EPS_MM
    {
        outside.push(format!(
            "right edge at {} mm, content length {} mm",
            past(f.right(), len),
            upper(len)
        ));
    }
    if !outside.is_empty() {
        c.error(
            IssueCode::OutsidePrintableArea,
            id,
            format!("Outside printable area: `{}` {}", e.id, outside.join(", ")),
        );
    }
}

fn check_properties(c: &mut Collector, e: &Element) {
    let mut bad = |what: &str, value: f64, expected: &str| {
        c.error(
            IssueCode::InvalidProperty,
            Some(&e.id),
            format!("Invalid {what} {value} in `{}`, expected {expected}", e.id),
        );
    };
    let positive = |v: f64| v.is_finite() && v > 0.0;
    let non_negative = |v: f64| v.is_finite() && v >= 0.0;
    match &e.kind {
        ElementKind::Text(t) => {
            match t.size {
                FontSize::Points { pt } if !positive(pt) => bad("font size", pt, "positive"),
                FontSize::FitFrame { max_pt } if !positive(max_pt) => {
                    bad("maximum font size", max_pt, "positive");
                }
                _ => {}
            }
            if !positive(t.line_spacing) {
                bad("line spacing", t.line_spacing, "positive");
            }
            if !(1..=1000).contains(&t.font.weight) {
                bad("font weight", f64::from(t.font.weight), "1 to 1000");
            }
        }
        ElementKind::Rect(r) => {
            if !non_negative(r.stroke_mm) {
                bad("stroke width", r.stroke_mm, "non-negative");
            }
            if !non_negative(r.corner_radius_mm) {
                bad("corner radius", r.corner_radius_mm, "non-negative");
            }
        }
        ElementKind::Line(l) => {
            if !positive(l.stroke_mm) {
                bad("stroke width", l.stroke_mm, "positive");
            }
        }
        ElementKind::Qr(q) => {
            if q.quiet_zone > QR_MAX_QUIET_ZONE {
                bad(
                    "quiet zone",
                    f64::from(q.quiet_zone),
                    &format!("0 to {QR_MAX_QUIET_ZONE} modules"),
                );
            }
            if let Some(dots) = q.module_dots
                && !(1..=QR_MAX_MODULE_DOTS).contains(&dots)
            {
                bad(
                    "module size",
                    f64::from(dots),
                    &format!("1 to {QR_MAX_MODULE_DOTS} dots"),
                );
            }
        }
        ElementKind::Barcode(_) | ElementKind::Image(_) => {}
    }
}

fn check_placeholders(c: &mut Collector, e: &Element, fields: &BTreeSet<&str>) {
    for (prop, source) in e.kind.template_strings() {
        match placeholders(source) {
            Ok(names) => {
                for name in names.iter().filter(|n| !fields.contains(n.as_str())) {
                    c.error(
                        IssueCode::UnknownPlaceholder,
                        Some(&e.id),
                        format!("Unknown field `{name}` in `{}` {prop}", e.id),
                    );
                }
            }
            Err(reason) => c.error(
                IssueCode::InvalidPlaceholderSyntax,
                Some(&e.id),
                format!("Invalid placeholder syntax in `{}` {prop}: {reason}", e.id),
            ),
        }
    }
}
