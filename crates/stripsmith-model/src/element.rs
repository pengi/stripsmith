use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Element placed on the label, a node of the element tree.
///
/// Draw order is depth-first: siblings later in their list draw on top of
/// earlier ones, and a frame draws its own stroke and fill before its
/// children.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Element {
    /// Stable id, unique in the whole template tree, prefixed by kind (e.g.
    /// `text-1`).
    pub id: String,
    /// Optional display name for the layer list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Box of the element. Top-level bounds are in label coordinates; a
    /// child's bounds are relative to its parent's bounds origin (x, y).
    pub bounds: Bounds,
    /// Size rules per axis. Absent: fixed on both axes.
    #[serde(default, skip_serializing_if = "Sizing::is_fixed")]
    pub sizing: Sizing,
    pub kind: ElementKind,
    /// Child elements in draw order. Only `frame` elements have children.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Element>,
}

impl Element {
    /// Returns an element with fixed sizing and no children.
    pub fn new(id: impl Into<String>, bounds: Bounds, kind: ElementKind) -> Self {
        Self {
            id: id.into(),
            name: None,
            bounds,
            sizing: Sizing::default(),
            kind,
            children: Vec::new(),
        }
    }

    /// Returns whether the element is a frame.
    pub fn is_frame(&self) -> bool {
        matches!(self.kind, ElementKind::Frame(_))
    }

    /// Returns the frame's auto layout, `None` for other kinds and frames
    /// without one.
    pub fn auto_layout(&self) -> Option<&AutoLayout> {
        match &self.kind {
            ElementKind::Frame(f) => f.layout.as_ref(),
            _ => None,
        }
    }

    /// Calls `f` on the element and every descendant, depth-first in draw
    /// order.
    pub fn for_each(&self, f: &mut impl FnMut(&Element)) {
        f(self);
        for c in &self.children {
            c.for_each(f);
        }
    }

    /// Calls `f` on the element and every descendant, depth-first in draw
    /// order, mutably.
    pub fn for_each_mut(&mut self, f: &mut impl FnMut(&mut Element)) {
        f(self);
        for c in &mut self.children {
            c.for_each_mut(f);
        }
    }
}

/// Size rules of an element per axis: width (x) and height (y).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Sizing {
    /// Rule for the width (x, along the tape).
    #[serde(skip_serializing_if = "SizeRule::is_fixed")]
    pub width: SizeRule,
    /// Rule for the height (y, across the tape).
    #[serde(skip_serializing_if = "SizeRule::is_fixed")]
    pub height: SizeRule,
}

impl Sizing {
    /// Returns hug on both axes without limits.
    pub fn hug() -> Self {
        Self {
            width: SizeRule::new(SizeMode::Hug),
            height: SizeRule::new(SizeMode::Hug),
        }
    }

    /// Returns whether both axes are fixed without limits, the default.
    pub fn is_fixed(&self) -> bool {
        *self == Self::default()
    }

    /// Scales the limits by `s`.
    pub fn scale(&mut self, s: f64) {
        for rule in [&mut self.width, &mut self.height] {
            for v in [&mut rule.min_mm, &mut rule.max_mm].into_iter().flatten() {
                *v *= s;
            }
        }
    }
}

/// Size rule of one axis, e.g. `{"mode": "hug", "max_mm": 40}`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SizeRule {
    pub mode: SizeMode,
    /// Lower limit of the resolved size in mm (hug and fill).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_mm: Option<f64>,
    /// Upper limit of the resolved size in mm (hug and fill).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_mm: Option<f64>,
}

impl SizeRule {
    /// Returns a rule of `mode` without limits.
    pub fn new(mode: SizeMode) -> Self {
        Self {
            mode,
            min_mm: None,
            max_mm: None,
        }
    }

    /// Returns whether the rule is fixed without limits, the default.
    pub fn is_fixed(&self) -> bool {
        *self == Self::default()
    }
}

/// How an element's size on one axis is found.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SizeMode {
    /// The bounds' `w` (width) or `h` (height).
    #[default]
    Fixed,
    /// The content's natural size: text with a size in points, QR with
    /// `module_dots`, and frames with children (their extent plus padding).
    /// Other elements, empty frames included, have no natural size and act
    /// as fixed.
    Hug,
    /// The space left on the main axis of an auto-layout parent, shared
    /// among the fill children, or the parent's inner size on its cross
    /// axis. A parent that hugs counts the element with its content size,
    /// then the element takes the parent's space. Outside an auto-layout
    /// parent acts as fixed.
    Fill,
}

/// Axis-aligned box on the label in mm. x runs along the tape from the end of
/// the leading margin, y across the tape from the top of the printable area.
///
/// `rotation` turns the content clockwise inside the box; the box itself
/// stays axis-aligned, so for `r90` and `r270` the content's own width runs
/// along `h`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Bounds {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    #[serde(default)]
    pub rotation: Rotation,
}

impl Bounds {
    /// Returns unrotated bounds.
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self {
            x,
            y,
            w,
            h,
            rotation: Rotation::R0,
        }
    }

    /// Returns the right edge (x + w).
    pub fn right(&self) -> f64 {
        self.x + self.w
    }

    /// Returns the bottom edge (y + h).
    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }
}

/// Clockwise rotation of element content in degrees.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Rotation {
    #[default]
    R0,
    R90,
    R180,
    R270,
}

/// Content of an element. Strings documented as templates accept
/// `{{ field }}` placeholders (minijinja syntax).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ElementKind {
    Text(TextProps),
    Barcode(BarcodeProps),
    Qr(QrProps),
    Image(ImageProps),
    /// Box with optional outline and fill; the only kind with children.
    Frame(FrameProps),
    Line(LineProps),
}

impl ElementKind {
    /// Returns the serialized type name, also the id prefix (`text`, `qr`, ...).
    pub fn type_name(&self) -> &'static str {
        match self {
            ElementKind::Text(_) => "text",
            ElementKind::Barcode(_) => "barcode",
            ElementKind::Qr(_) => "qr",
            ElementKind::Image(_) => "image",
            ElementKind::Frame(_) => "frame",
            ElementKind::Line(_) => "line",
        }
    }

    /// Returns the placeholder-capable strings with their property names.
    pub fn template_strings(&self) -> Vec<(&'static str, &str)> {
        match self {
            ElementKind::Text(t) => vec![("content", t.content.as_str())],
            ElementKind::Barcode(b) => vec![("data", b.data.as_str())],
            ElementKind::Qr(q) => vec![("data", q.data.as_str())],
            ElementKind::Image(i) => vec![("asset", i.asset.as_str())],
            ElementKind::Frame(_) | ElementKind::Line(_) => Vec::new(),
        }
    }

    /// Returns mutable references to the placeholder-capable strings, in the
    /// order of [`ElementKind::template_strings`].
    pub fn template_strings_mut(&mut self) -> Vec<&mut String> {
        match self {
            ElementKind::Text(t) => vec![&mut t.content],
            ElementKind::Barcode(b) => vec![&mut b.data],
            ElementKind::Qr(q) => vec![&mut q.data],
            ElementKind::Image(i) => vec![&mut i.asset],
            ElementKind::Frame(_) | ElementKind::Line(_) => Vec::new(),
        }
    }

    /// Scales every length (stroke widths, radii, font sizes) by `s`.
    pub fn scale(&mut self, s: f64) {
        match self {
            ElementKind::Text(t) => {
                t.size = match t.size {
                    FontSize::Points { pt } => FontSize::Points { pt: pt * s },
                    FontSize::FitFrame { max_pt } => FontSize::FitFrame { max_pt: max_pt * s },
                };
            }
            ElementKind::Frame(f) => f.scale(s),
            ElementKind::Line(l) => l.stroke_mm *= s,
            ElementKind::Barcode(_) | ElementKind::Qr(_) | ElementKind::Image(_) => {}
        }
    }
}

/// Text block. `content` is a template; `\n` starts a new line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct TextProps {
    pub content: String,
    pub font: FontRef,
    pub size: FontSize,
    pub align_h: AlignH,
    pub align_v: AlignV,
    /// Line height as a multiple of the font size.
    pub line_spacing: f64,
}

impl Default for TextProps {
    fn default() -> Self {
        Self {
            content: String::new(),
            font: FontRef::default(),
            size: FontSize::FitFrame { max_pt: 72.0 },
            align_h: AlignH::Left,
            align_v: AlignV::Center,
            line_spacing: 1.0,
        }
    }
}

/// Font face lookup: bundle fonts first, then system fonts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct FontRef {
    /// Family name or a generic family (`sans-serif`, `serif`, `monospace`).
    pub family: String,
    /// CSS weight, 100 to 900 (400 regular, 700 bold).
    pub weight: u16,
    pub italic: bool,
}

impl Default for FontRef {
    fn default() -> Self {
        Self {
            family: "sans-serif".to_owned(),
            weight: 400,
            italic: false,
        }
    }
}

/// Font size rule.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum FontSize {
    /// Fixed size in typographic points (1 pt = 1/72 inch).
    Points { pt: f64 },
    /// Largest size up to `max_pt` at which the text fits the bounds.
    FitFrame { max_pt: f64 },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AlignH {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AlignV {
    Top,
    #[default]
    Center,
    Bottom,
}

/// One-dimensional barcode. `data` is a template.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct BarcodeProps {
    pub symbology: Symbology,
    pub data: String,
    /// Prints the human-readable text below the bars.
    pub show_text: bool,
}

impl Default for BarcodeProps {
    fn default() -> Self {
        Self {
            symbology: Symbology::Code128,
            data: String::new(),
            show_text: true,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Symbology {
    #[default]
    Code128,
    Code39,
    Code93,
    Codabar,
    Ean13,
    Ean8,
    UpcA,
    UpcE,
    /// Interleaved 2 of 5.
    Itf,
}

impl Symbology {
    /// Returns the display name, e.g. `EAN-13`.
    pub fn name(self) -> &'static str {
        match self {
            Symbology::Code128 => "Code 128",
            Symbology::Code39 => "Code 39",
            Symbology::Code93 => "Code 93",
            Symbology::Codabar => "Codabar",
            Symbology::Ean13 => "EAN-13",
            Symbology::Ean8 => "EAN-8",
            Symbology::UpcA => "UPC-A",
            Symbology::UpcE => "UPC-E",
            Symbology::Itf => "ITF",
        }
    }

    /// Returns what data the symbology encodes, for editors. The renderer's
    /// encoder accepts exactly this.
    pub fn format_hint(self) -> &'static str {
        match self {
            Symbology::Code128 => "ASCII text",
            Symbology::Code39 | Symbology::Code93 => {
                "ASCII text, up to 80 characters; lower case and most symbols count twice"
            }
            Symbology::Codabar => {
                "digits and - $ : / . +, optionally between start and stop letters A to D"
            }
            Symbology::Ean13 => "12 digits (check digit added) or 13 with check digit",
            Symbology::Ean8 => "7 digits (check digit added) or 8 with check digit",
            Symbology::UpcA => "11 digits (check digit added) or 12 with check digit",
            Symbology::UpcE => {
                "7 digits starting with 0 or 1 (check digit added) or 8 with check digit"
            }
            Symbology::Itf => "even number of digits, up to 80",
        }
    }
}

/// QR code. `data` is a template.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct QrProps {
    pub data: String,
    pub ecc: QrEcc,
    /// Blank modules kept on each side inside the bounds, 0 to 4. ISO/IEC
    /// 18004 asks for 4; with less, keep the surroundings of the bounds clear.
    #[serde(skip_serializing_if = "is_default_quiet_zone")]
    #[schemars(range(min = 0, max = 4))]
    pub quiet_zone: u8,
    /// Printer dots per module, 1 to 8: the code keeps its size whatever
    /// the bounds and is centred in it. Absent or `null`: the largest whole
    /// number of dots at which the code fits the bounds.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 8))]
    pub module_dots: Option<u8>,
}

/// Quiet zone of ISO/IEC 18004 in modules, the default of
/// [`QrProps::quiet_zone`].
pub const QR_STANDARD_QUIET_ZONE: u8 = 4;

/// Largest [`QrProps::quiet_zone`].
pub const QR_MAX_QUIET_ZONE: u8 = 4;

/// Largest [`QrProps::module_dots`].
pub const QR_MAX_MODULE_DOTS: u8 = 8;

fn is_default_quiet_zone(v: &u8) -> bool {
    *v == QR_STANDARD_QUIET_ZONE
}

impl Default for QrProps {
    fn default() -> Self {
        Self {
            data: String::new(),
            ecc: QrEcc::Medium,
            quiet_zone: QR_STANDARD_QUIET_ZONE,
            module_dots: None,
        }
    }
}

/// QR error correction level (approximate recoverable share: 7/15/25/30 %).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum QrEcc {
    Low,
    #[default]
    Medium,
    Quartile,
    High,
}

/// Raster or vector image from the bundle. `asset` is a template.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ImageProps {
    /// Bundle-relative path, e.g. `assets/logo.svg`.
    pub asset: String,
    pub fit: ImageFit,
    pub dither: Dither,
    /// Swaps black and white after conversion to 1 bit.
    pub invert: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImageFit {
    /// Scales to fit inside the bounds, keeping aspect ratio.
    #[default]
    Contain,
    /// Scales to cover the bounds, keeping aspect ratio, cropping overflow.
    Cover,
    /// Scales to the bounds, ignoring aspect ratio.
    Stretch,
}

/// Conversion of grey levels to 1 bit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Dither {
    /// 50 % threshold.
    #[default]
    Threshold,
    FloydSteinberg,
    /// Any non-transparent pixel prints.
    None,
}

/// Straight line across the bounds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct LineProps {
    pub stroke_mm: f64,
    pub direction: LineDirection,
}

impl Default for LineProps {
    fn default() -> Self {
        Self {
            stroke_mm: 0.3,
            direction: LineDirection::Horizontal,
        }
    }
}

/// Path of a line inside its bounds. A direction instead of endpoints keeps
/// the line tied to the bounds when the bounds move or scale.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LineDirection {
    /// Left to right through the vertical centre.
    #[default]
    Horizontal,
    /// Top to bottom through the horizontal centre.
    Vertical,
    /// Top-left to bottom-right corner.
    DiagonalDown,
    /// Bottom-left to top-right corner.
    DiagonalUp,
}

/// Box filling the bounds, drawn with optional outline and fill below its
/// children. Without children it draws a rectangle; without outline and
/// fill it only holds its children. Its rotation is always `r0`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct FrameProps {
    /// Arranges the children in a row or column. Absent: children keep their
    /// bounds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<AutoLayout>,
    /// Outline width in mm, drawn inside the bounds; 0 for no outline.
    pub stroke_mm: f64,
    pub fill: bool,
    pub corner_radius_mm: f64,
}

/// Outline width in mm of a new frame drawn as a rectangle.
pub const RECTANGLE_STROKE_MM: f64 = 0.3;

impl FrameProps {
    /// Returns the props of a frame drawn as a rectangle: an outline of
    /// [`RECTANGLE_STROKE_MM`], no fill, square corners.
    pub fn rectangle() -> Self {
        Self {
            stroke_mm: RECTANGLE_STROKE_MM,
            ..Self::default()
        }
    }

    /// Scales stroke, corner radius, and the layout's gap and padding by `s`.
    pub fn scale(&mut self, s: f64) {
        self.stroke_mm *= s;
        self.corner_radius_mm *= s;
        if let Some(l) = &mut self.layout {
            l.gap_mm *= s;
            let p = &mut l.padding;
            for v in [
                &mut p.left_mm,
                &mut p.right_mm,
                &mut p.top_mm,
                &mut p.bottom_mm,
            ] {
                *v *= s;
            }
        }
    }
}

/// Arrangement of a frame's children in one line, horizontal (a row) or
/// vertical (a column).
///
/// Inside an auto-layout frame, the stored bounds x/y of each child, and w/h
/// on its hug or fill axes, are hints: the layout replaces them at render
/// time.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AutoLayout {
    /// Main axis.
    pub direction: LayoutDirection,
    /// Space between consecutive children on the main axis in mm.
    pub gap_mm: f64,
    /// Space between the frame's bounds and its children.
    pub padding: Padding,
    /// Distribution of the children on the main axis.
    pub justify: Justify,
    /// Position of each child on the cross axis.
    pub align: CrossAlign,
}

/// Main axis of an [`AutoLayout`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LayoutDirection {
    /// Left to right (x, along the tape): a row.
    #[default]
    Horizontal,
    /// Top to bottom (y, across the tape): a column.
    Vertical,
}

/// Inner space of an auto-layout frame in mm.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Padding {
    /// Left of the children.
    pub left_mm: f64,
    /// Right of the children.
    pub right_mm: f64,
    /// Above the children.
    pub top_mm: f64,
    /// Below the children.
    pub bottom_mm: f64,
}

/// Distribution of children on the main axis of an [`AutoLayout`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Justify {
    #[default]
    Start,
    Center,
    End,
    /// First child at the start, last at the end, equal space between;
    /// `gap_mm` is the least space.
    SpaceBetween,
}

/// Position of children on the cross axis of an [`AutoLayout`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CrossAlign {
    #[default]
    Start,
    Center,
    End,
    /// First text baselines on one line. Meaningful for `horizontal` only;
    /// `vertical` treats it as `start`.
    Baseline,
}
