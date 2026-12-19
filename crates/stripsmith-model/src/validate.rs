use std::collections::BTreeSet;
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::binding::placeholders;
use crate::element::{ElementKind, FontSize, Padding, QR_MAX_QUIET_ZONE};
use crate::error::ModelError;
use crate::label_sheet::LabelSheetMedia;
use crate::media::{LabelLength, LabelMedia, Media, TapeMedia};
use crate::placement::{Axis, Bounds, ElementRef, Point, SizeRule};
use crate::profile::{DeviceProfile, ceil_mm, floor_mm, format_mm, resolutions};
use crate::tape::{Cassette, TapeFamily};
use crate::template::{Template, is_valid_field_name};

/// Slack for float comparisons against the printable area, in mm. Bounds
/// produced by `convert_media` land on the boundary up to rounding error.
const EPS_MM: f64 = 1e-6;

/// Largest difference between a stored printable size and the pin table
/// value that passes: the table value rounded down to 0.01 mm, or unrounded.
const PRINTABLE_TOLERANCE_MM: f64 = 0.01;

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
    UnsupportedTapeWidth,
    /// Media the render and print paths do not support yet: labels,
    /// vertical tape, tape without `brother_ptouch` system, a resolution
    /// no Brother pin table has.
    UnsupportedMedia,
    /// Invalid media dimensions: sizes not positive, margins not smaller
    /// than the size.
    InvalidMedia,
    /// `printable.size` of `brother_ptouch` tape differs from the pin table
    /// value of its size and resolution.
    PrintableSizeMismatch,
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
    /// Hug on an element without natural size: the axis acts as fixed at
    /// its `min`, or 0.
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
            IssueCode::UnsupportedTapeWidth => "unsupported_tape_width",
            IssueCode::UnsupportedMedia => "unsupported_media",
            IssueCode::InvalidMedia => "invalid_media",
            IssueCode::PrintableSizeMismatch => "printable_size_mismatch",
            IssueCode::ResolutionMismatch => "resolution_mismatch",
            IssueCode::TapeMismatch => "tape_mismatch",
            IssueCode::TapeAttributeMismatch => "tape_attribute_mismatch",
            IssueCode::HalfCutUnsupported => "half_cut_unsupported",
            IssueCode::LengthOutOfRange => "length_out_of_range",
            IssueCode::MarginBelowMinimum => "margin_below_minimum",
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
/// cassette. Returns errors (printing refused) and warnings.
///
/// The profile is the printer's when printing, else the template's
/// reference ([`Template::reference_profile`]). Geometry of Brother tape is
/// checked against the profile's pin table, so content that fits at the
/// template's resolution but not on the printer is an error. Media that
/// the print path does not support give one error and the checks of their
/// own dimensions. Media on paper skip the checks against the tape printer
/// profile.
pub fn validate(t: &Template, profile: &DeviceProfile, loaded: Option<&Cassette>) -> Vec<Issue> {
    let mut c = Collector(Vec::new());
    let media = &t.media;

    if media.paper().is_none() && media.resolution() != profile.dpi() {
        c.warning(
            IssueCode::ResolutionMismatch,
            None,
            format!(
                "Template designed for {} dpi, printer prints at {} dpi",
                media.resolution(),
                profile.dpi()
            ),
        );
    }

    check_media(&mut c, media);
    check_fields(&mut c, t);

    let mut canvas = [Axis::X, Axis::Y].map(|axis| media.canvas(axis));
    match media {
        Media::Page(_) | Media::LabelSheet(_) => {}
        Media::Tape(_) | Media::Label(_) => match media.brother_tape() {
            Ok(tape) => {
                if let Some(h) = check_brother_tape(&mut c, t, tape, profile, loaded) {
                    canvas[1] = Some(h);
                }
            }
            Err(e) => c.error(IssueCode::UnsupportedMedia, None, headline(&e)),
        },
    }

    let field_names: BTreeSet<&str> = t.fields.iter().map(|f| f.name.as_str()).collect();
    let mut seen_ids = BTreeSet::new();
    for n in t.walk() {
        let e = n.element;
        if !seen_ids.insert(e.id()) {
            c.error(
                IssueCode::DuplicateElementId,
                Some(e.id()),
                format!("Duplicate element id `{}`", e.id()),
            );
        }
        check_geometry(&mut c, e, n.absolute, canvas[1], canvas[0]);
        check_properties(&mut c, e);
        check_hug(&mut c, e);
        check_placeholders(&mut c, e, &field_names);
    }

    c.0
}

/// Returns the message of `e` without its bracketed prefix.
fn headline(e: &ModelError) -> String {
    let s = e.to_string();
    match s.split_once("]: ") {
        Some((_, h)) => h.to_owned(),
        None => s,
    }
}

/// Checks the media's own dimensions.
fn check_media(c: &mut Collector, media: &Media) {
    let mut bad = |what: &str, value: f64, expected: &str| {
        c.error(
            IssueCode::InvalidMedia,
            None,
            format!(
                "Invalid media {what} {} mm, expected {expected}",
                format_mm(value)
            ),
        );
    };
    let positive = |v: f64| v.is_finite() && v > 0.0;
    let non_negative = |v: f64| v.is_finite() && v >= 0.0;
    match media {
        Media::Tape(t) => {
            if !positive(t.size) {
                bad("size", t.size, "positive");
            }
            let p = t.printable.size;
            if !positive(p) {
                bad("printable size", p, "positive");
            } else if p > t.size + EPS_MM {
                bad(
                    "printable size",
                    p,
                    &format!("at most tape size {} mm", format_mm(t.size)),
                );
            }
            for (edge, v) in [
                ("leading margin", t.margins.leading),
                ("trailing margin", t.margins.trailing),
            ] {
                if !non_negative(v) {
                    bad(edge, v, "non-negative");
                }
            }
        }
        Media::Label(l) => {
            check_sheet(c, [l.width, l.height], &l.margins);
            check_label(c, l);
        }
        Media::Page(p) => check_sheet(c, [p.paper.width, p.paper.height], &p.margins),
        Media::LabelSheet(s) => check_label_sheet(c, s),
    }
}

/// Checks the size (width, height) and margins of a label or page.
fn check_sheet(c: &mut Collector, size: [f64; 2], margins: &Padding) {
    let mut bad = |message: String| c.error(IssueCode::InvalidMedia, None, message);
    let positive = |v: f64| v.is_finite() && v > 0.0;
    for (axis, size) in [Axis::X, Axis::Y].into_iter().zip(size) {
        let name = axis.size_name();
        let across = margins.across(axis);
        if !positive(size) {
            bad(format!(
                "Invalid media {name} {} mm, expected positive",
                format_mm(size)
            ));
        } else if !positive(size - across) {
            bad(format!(
                "Invalid media margins across {name}: {} mm, expected less than {} mm",
                format_mm(across),
                format_mm(size)
            ));
        }
    }
    for v in margins.values() {
        check_non_negative(c, "margin", v);
    }
}

/// Reports a length of the media, named `what`, that is negative or not
/// finite.
fn check_non_negative(c: &mut Collector, what: &str, v: f64) {
    if !(v.is_finite() && v >= 0.0) {
        c.error(
            IssueCode::InvalidMedia,
            None,
            format!(
                "Invalid media {what} {} mm, expected non-negative",
                format_mm(v)
            ),
        );
    }
}

/// Returns the messages of the errors `check_label_sheet` finds.
pub(crate) fn label_sheet_problems(s: &LabelSheetMedia) -> Vec<String> {
    let mut c = Collector(Vec::new());
    check_label_sheet(&mut c, s);
    c.0.into_iter().map(|i| i.message).collect()
}

/// Checks the paper, gap and margins of a label sheet, and that they leave
/// labels with a usable area.
fn check_label_sheet(c: &mut Collector, s: &LabelSheetMedia) {
    let mut bad = |message: String| c.error(IssueCode::InvalidMedia, None, message);
    let positive = |v: f64| v.is_finite() && v > 0.0;
    for axis in [Axis::X, Axis::Y] {
        let name = axis.size_name();
        let (paper, label) = (s.paper.outer(axis), s.label_size(axis));
        if !positive(paper) {
            bad(format!(
                "Invalid media {name} {} mm, expected positive",
                format_mm(paper)
            ));
        } else if !positive(label) {
            bad(format!(
                "Invalid media sheet margins and gaps across {name}: {} mm, expected less than {} mm",
                format_mm(s.blank(axis)),
                format_mm(paper)
            ));
        } else if !positive(s.usable_size(axis)) {
            bad(format!(
                "Invalid media label margins across {name}: {} mm, expected less than label {name} {} mm",
                format_mm(s.label_margins.across(axis)),
                format_mm(label)
            ));
        }
    }
    check_non_negative(c, "horizontal gap", s.gap.x);
    check_non_negative(c, "vertical gap", s.gap.y);
    for v in s.sheet_margins.values() {
        check_non_negative(c, "sheet margin", v);
    }
    for v in s.label_margins.values() {
        check_non_negative(c, "label margin", v);
    }
}

fn check_label(c: &mut Collector, l: &LabelMedia) {
    check_non_negative(c, "corner radius", l.corner_radius);
}

/// Checks horizontal `brother_ptouch` tape against the profile and the
/// loaded cassette. Returns the printable height of the profile's pin table,
/// which bounds the content in place of the stored printable size.
fn check_brother_tape(
    c: &mut Collector,
    t: &Template,
    tape: &TapeMedia,
    profile: &DeviceProfile,
    loaded: Option<&Cassette>,
) -> Option<f64> {
    let resolution = tape.common.resolution;
    let supported = resolutions();
    if !supported.contains(&resolution) {
        let list: Vec<String> = supported.iter().map(u32::to_string).collect();
        c.error(
            IssueCode::UnsupportedMedia,
            None,
            format!(
                "Unsupported resolution {resolution} dpi, expected {}",
                list.join(" or ")
            ),
        );
    }
    let cassette = tape.cassette();
    let width = profile.tape_for(&cassette);
    if width.is_none() {
        let what = match cassette.family() {
            TapeFamily::Tape => "tape".to_owned(),
            family => family.to_string(),
        };
        c.error(
            IssueCode::UnsupportedTapeWidth,
            None,
            format!(
                "Unsupported {what} width {} mm for {}",
                format_mm(cassette.size),
                profile.name
            ),
        );
    }

    if let Some(table) = tape.table_printable_size()
        && (tape.printable.size - table).abs() >= PRINTABLE_TOLERANCE_MM
    {
        c.warning(
            IssueCode::PrintableSizeMismatch,
            None,
            format!(
                "Unexpected printable size {} mm for {} mm tape at {} dpi, expected {table:.2} mm",
                format_mm(tape.printable.size),
                format_mm(tape.size),
                tape.common.resolution
            ),
        );
    }

    check_length(c, t, tape, profile);

    if let Some(min) = width.map(|w| w.min_margin_mm) {
        for (edge, mm) in [
            ("leading", tape.margins.leading),
            ("trailing", tape.margins.trailing),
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

    let enforce = &tape.common.enforce;
    if let Some(loaded) = loaded {
        let target = enforce.describe_target(&cassette);
        for m in enforce.mismatches(profile, &cassette, loaded) {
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

    if tape.half_cut() {
        let material = loaded.map_or(&cassette.material.r#type, |l| &l.material.r#type);
        if !profile.supports_half_cut {
            c.warning(
                IssueCode::HalfCutUnsupported,
                None,
                format!("Cannot half cut on {}: disable half cut", profile.name),
            );
        } else if material.is_heat_shrink() {
            // Tubes take full cuts only (the driver refuses anything else);
            // printing falls back to full cuts.
            c.warning(
                IssueCode::HalfCutUnsupported,
                None,
                format!("Cannot half cut {material} tube: full cut only, disable half cut"),
            );
        } else if !material.supports_half_cut() {
            c.warning(
                IssueCode::HalfCutUnsupported,
                None,
                format!("Cannot half cut {material} media: disable half cut"),
            );
        }
    }

    profile.printable_height_for(&cassette)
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
    }
}

fn check_length(c: &mut Collector, t: &Template, tape: &TapeMedia, profile: &DeviceProfile) {
    // An auto length whose content extent depends on layout is checked by
    // the renderer, which knows the laid-out extent.
    if let Some(len) = t.label_length() {
        let (min, max) = (
            profile.min_length_mm,
            profile.max_length_for(&tape.cassette()),
        );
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
    }
    let LabelLength::Auto { min } = tape.length else {
        return;
    };
    if !(min.is_finite() && min >= 0.0) {
        c.error(
            IssueCode::InvalidProperty,
            None,
            format!(
                "Invalid minimum length {} mm, expected non-negative",
                past(min, 0.0)
            ),
        );
    }
}

/// Checks the stored geometry of `e`: fixed sizes positive and, when the
/// element and its ancestors are placed freely (`absolute`), the edges that
/// do not depend on layout inside the printable area. The renderer checks
/// the resolved boxes of the rest.
fn check_geometry(
    c: &mut Collector,
    e: ElementRef<'_>,
    absolute: Option<Point>,
    printable_h: Option<f64>,
    content_len: Option<f64>,
) {
    let id = Some(e.id());
    let mut valid = true;
    for axis in [Axis::X, Axis::Y] {
        if let SizeRule::Fixed(v) = e.size_rule(axis)
            && !(v.is_finite() && v > 0.0)
        {
            valid = false;
            c.error(
                IssueCode::InvalidSize,
                id,
                format!(
                    "Invalid {} of `{}`: {} mm, expected positive",
                    axis.size_name(),
                    e.id(),
                    past(v, 0.0)
                ),
            );
        }
    }
    if let Some(p) = e.position()
        && !p.is_finite()
    {
        valid = false;
        c.error(
            IssueCode::InvalidSize,
            id,
            format!("Invalid position of `{}`, expected finite numbers", e.id()),
        );
    }
    let Some(p) = absolute.filter(|_| valid) else {
        return;
    };
    let width = e.known_size(Axis::X);
    let height = e.known_size(Axis::Y);
    let f = Bounds::new(p.x, p.y, width.unwrap_or(0.0), height.unwrap_or(0.0));
    let printable_h = printable_h.filter(|_| height.is_some());
    let content_len = content_len.filter(|_| width.is_some());
    if let Some(message) = outside_printable_area(e.id(), &f, printable_h, content_len) {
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

fn check_properties(c: &mut Collector, e: ElementRef<'_>) {
    let id = e.id();
    let mut bad = |what: &str, value: f64, expected: &str| {
        c.error(
            IssueCode::InvalidProperty,
            Some(id),
            format!(
                "Invalid {what} {} in `{id}`, expected {expected}",
                format_mm(value)
            ),
        );
    };
    let positive = |v: f64| v.is_finite() && v > 0.0;
    let non_negative = |v: f64| v.is_finite() && v >= 0.0;
    match e.kind() {
        ElementKind::Text(t) => {
            match t.size {
                FontSize::Fixed(pt) if !positive(pt) => bad("font size", pt, "positive"),
                FontSize::FitBox { max } if !positive(max) => {
                    bad("maximum font size", max, "positive");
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
            if !positive(l.stroke.width) {
                bad("stroke width", l.stroke.width, "positive");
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
        }
        ElementKind::Frame(f) => {
            if let Some(stroke) = f.stroke
                && !positive(stroke.width)
            {
                bad("stroke width", stroke.width, "positive");
            }
            if !non_negative(f.corner_radius) {
                bad("corner radius", f.corner_radius, "non-negative");
            }
            if let Some(l) = f.arrangement.layout() {
                if !non_negative(l.gap()) {
                    bad("layout gap", l.gap(), "non-negative");
                }
                for v in l.padding().values() {
                    if !non_negative(v) {
                        bad("layout padding", v, "non-negative");
                    }
                }
            }
        }
        ElementKind::Barcode(_) | ElementKind::Image(_) => {}
    }
    for axis in [Axis::X, Axis::Y] {
        let rule = e.size_rule(axis);
        let Some(limits) = rule.limits() else {
            continue;
        };
        let name = axis.size_name();
        for v in limits.values() {
            if !non_negative(v) {
                bad(&format!("{name} limit"), v, "non-negative");
            }
        }
        if let (Some(min), Some(max)) = (limits.min, limits.max)
            && min > max
        {
            bad(
                &format!("minimum {name}"),
                min,
                &format!("at most maximum {}", format_mm(max)),
            );
        }
    }
}

/// Reports hug on an element without natural size, which acts as fixed.
fn check_hug(c: &mut Collector, e: ElementRef<'_>) {
    if e.node().has_natural_size() {
        return;
    }
    let id = e.id();
    for axis in [Axis::X, Axis::Y] {
        if !matches!(e.size_rule(axis), SizeRule::Hug(_)) {
            continue;
        }
        let reason = if e.node().is_frame() {
            "empty frame without content size".to_owned()
        } else {
            format!("{} without natural size", e.kind().type_name())
        };
        c.warning(
            IssueCode::IneffectiveSizing,
            Some(id),
            format!(
                "Ineffective {} hug in `{id}`: {reason}, acts as fixed",
                axis.size_name()
            ),
        );
    }
}

fn check_placeholders(c: &mut Collector, e: ElementRef<'_>, fields: &BTreeSet<&str>) {
    let id = e.id();
    for (prop, source) in e.kind().template_strings() {
        match placeholders(source) {
            Ok(names) => {
                for name in names.iter().filter(|n| !fields.contains(n.as_str())) {
                    c.error(
                        IssueCode::UnknownPlaceholder,
                        Some(id),
                        format!("Unknown field `{name}` in `{id}` {prop}"),
                    );
                }
            }
            Err(reason) => c.error(
                IssueCode::InvalidPlaceholderSyntax,
                Some(id),
                format!("Invalid placeholder syntax in `{id}` {prop}: {reason}"),
            ),
        }
    }
}
