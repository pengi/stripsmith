use std::collections::BTreeSet;
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::binding::placeholders;
use crate::element::{
    Bounds, Element, ElementKind, FontSize, QR_MAX_MODULE_DOTS, QR_MAX_QUIET_ZONE, Rotation,
    SizeMode,
};
use crate::profile::{DeviceProfile, ceil_mm, floor_mm};
use crate::tape::{TapeFamily, TapeSpec};
use crate::template::{LabelLength, Template, is_valid_field_name};

/// Slack for float comparisons against the printable area, in mm. Bounds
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
    /// Children on an element that is not a frame.
    InvalidNesting,
    /// Hug on a kind without natural size, or fill outside an auto-layout
    /// parent: the axis acts as fixed.
    IneffectiveSizing,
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
            IssueCode::InvalidNesting => "invalid_nesting",
            IssueCode::IneffectiveSizing => "ineffective_sizing",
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
    // `in_layout[d]`: an element at depth `d` has an auto-layout frame among
    // its ancestors or is one itself.
    let mut in_layout: Vec<bool> = Vec::new();
    for n in t.walk() {
        let e = n.element;
        in_layout.truncate(n.depth);
        let placed = n.depth > 0 && in_layout[n.depth - 1];
        in_layout.push(placed || e.auto_layout().is_some());
        if !seen_ids.insert(e.id.as_str()) {
            c.error(
                IssueCode::DuplicateElementId,
                Some(&e.id),
                format!("Duplicate element id `{}`", e.id),
            );
        }
        let auto_parent = n
            .parent
            .and_then(|p| t.element(p))
            .is_some_and(|p| p.auto_layout().is_some());
        let geometry = Geometry {
            placed,
            hint_w: size_is_hint(e, e.sizing.width.mode, auto_parent),
            hint_h: size_is_hint(e, e.sizing.height.mode, auto_parent),
        };
        check_geometry(&mut c, e, &n.absolute, geometry, printable_h, content_len);
        check_properties(&mut c, e);
        check_tree(&mut c, e, auto_parent);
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

/// Checks the bounds `f` of `e` in label coordinates.
/// Which stored bounds of an element are layout hints, replaced at render
/// time; render checks the resolved bounds.
#[derive(Clone, Copy)]
struct Geometry {
    /// An auto-layout frame among the ancestors replaces x and y.
    placed: bool,
    /// Hug or fill replaces the stored width.
    hint_w: bool,
    /// Hug or fill replaces the stored height.
    hint_h: bool,
}

/// Returns whether `mode` replaces the stored size on an axis. Hug on an
/// element without natural size and fill outside an auto-layout parent act
/// as fixed.
fn size_is_hint(e: &Element, mode: SizeMode, auto_parent: bool) -> bool {
    match mode {
        SizeMode::Fixed => false,
        SizeMode::Hug => e.has_natural_size(),
        SizeMode::Fill => auto_parent,
    }
}

fn check_geometry(
    c: &mut Collector,
    e: &Element,
    f: &Bounds,
    g: Geometry,
    printable_h: Option<f64>,
    content_len: Option<f64>,
) {
    let id = Some(e.id.as_str());
    let finite = [f.x, f.y, f.w, f.h].iter().all(|v| v.is_finite());
    if !finite || (!g.hint_w && f.w <= 0.0) || (!g.hint_h && f.h <= 0.0) {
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
    if g.placed {
        return;
    }
    let printable_h = printable_h.filter(|_| !g.hint_h);
    let content_len = content_len.filter(|_| !g.hint_w);
    if let Some(message) = outside_printable_area(&e.id, f, printable_h, content_len) {
        c.error(IssueCode::OutsidePrintableArea, id, message);
    }
}

/// Returns the [`IssueCode::OutsidePrintableArea`] message for element `id`
/// with bounds `f` in label coordinates, `None` if the bounds lie inside.
/// The bottom edge is checked only against a `printable_h` and the right
/// edge only against a `content_len`. Shared with the renderer, which
/// checks resolved bounds.
pub fn outside_printable_area(
    id: &str,
    f: &Bounds,
    printable_h: Option<f64>,
    content_len: Option<f64>,
) -> Option<String> {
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
    (!outside.is_empty()).then(|| format!("Outside printable area: `{id}` {}", outside.join(", ")))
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
        ElementKind::Frame(f) => {
            if !non_negative(f.stroke_mm) {
                bad("stroke width", f.stroke_mm, "non-negative");
            }
            if !non_negative(f.corner_radius_mm) {
                bad("corner radius", f.corner_radius_mm, "non-negative");
            }
            if let Some(l) = &f.layout {
                if !non_negative(l.gap_mm) {
                    bad("layout gap", l.gap_mm, "non-negative");
                }
                let p = &l.padding;
                for v in [p.left_mm, p.right_mm, p.top_mm, p.bottom_mm] {
                    if !non_negative(v) {
                        bad("layout padding", v, "non-negative");
                    }
                }
            }
        }
        ElementKind::Barcode(_) | ElementKind::Image(_) => {}
    }
    for (axis, rule) in [("width", &e.sizing.width), ("height", &e.sizing.height)] {
        for v in [rule.min_mm, rule.max_mm].into_iter().flatten() {
            if !non_negative(v) {
                bad(&format!("{axis} limit"), v, "non-negative");
            }
        }
        if let (Some(min), Some(max)) = (rule.min_mm, rule.max_mm)
            && min > max
        {
            bad(
                &format!("minimum {axis}"),
                min,
                &format!("at most maximum {max}"),
            );
        }
    }
}

/// Checks the element's place in the tree: children only on frames, frames
/// unrotated, and sizing that takes effect. `auto_parent` tells whether the
/// parent has an auto layout.
fn check_tree(c: &mut Collector, e: &Element, auto_parent: bool) {
    let id = Some(e.id.as_str());
    let frame = e.is_frame();
    if !frame && !e.children.is_empty() {
        c.error(
            IssueCode::InvalidNesting,
            id,
            format!(
                "Invalid children of {} `{}`, expected frame",
                e.kind.type_name(),
                e.id
            ),
        );
    }
    if frame && e.bounds.rotation != Rotation::R0 {
        c.error(
            IssueCode::InvalidProperty,
            id,
            format!("Invalid rotation of frame `{}`, expected r0", e.id),
        );
    }
    for (axis, rule) in [("width", &e.sizing.width), ("height", &e.sizing.height)] {
        match rule.mode {
            SizeMode::Hug if !e.has_natural_size() => c.warning(
                IssueCode::IneffectiveSizing,
                id,
                if e.is_frame() {
                    format!(
                        "Ineffective {axis} hug in `{}`: empty frame without content size, acts as fixed",
                        e.id
                    )
                } else {
                    format!(
                        "Ineffective {axis} hug in `{}`: {} without natural size, acts as fixed",
                        e.id,
                        e.kind.type_name()
                    )
                },
            ),
            SizeMode::Fill if !auto_parent => c.warning(
                IssueCode::IneffectiveSizing,
                id,
                format!(
                    "Ineffective {axis} fill in `{}`: parent without auto layout, acts as fixed",
                    e.id
                ),
            ),
            _ => {}
        }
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
