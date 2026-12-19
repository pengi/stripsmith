use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::number_or::{NumberOr, number_or_schema};
use crate::placement::{AutoChild, Axis, Element, Elements, FreeChild};

/// Element of the tree without its placement: id, display name and content.
///
/// Draw order is depth-first: later siblings draw over earlier ones, and a
/// frame draws its outline and fill before its children.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// Stable id, unique in the whole tree, prefixed by kind (`text-1`).
    pub id: String,
    /// Optional display name for the outline.
    pub name: Option<String>,
    pub kind: ElementKind,
}

impl Node {
    /// Returns a node without display name.
    pub fn new(id: impl Into<String>, kind: ElementKind) -> Self {
        Self {
            id: id.into(),
            name: None,
            kind,
        }
    }

    /// Returns whether the node is a frame.
    pub fn is_frame(&self) -> bool {
        matches!(self.kind, ElementKind::Frame(_))
    }

    /// Returns the frame's auto layout, `None` for other kinds and frames
    /// without one.
    pub fn auto_layout(&self) -> Option<&AutoLayout> {
        self.kind.auto_layout()
    }

    /// Returns the children; empty for elements other than frames.
    pub fn children(&self) -> Elements<'_> {
        self.kind.children()
    }

    /// Returns the content rotation; `R0` for frames and lines.
    pub fn rotation(&self) -> Rotation {
        self.kind.rotation()
    }

    /// Calls `f` on the node and every descendant, depth-first in draw
    /// order.
    pub fn for_each(&self, f: &mut impl FnMut(&Node)) {
        f(self);
        for c in self.children() {
            c.node().for_each(f);
        }
    }

    /// Calls `f` on the node and every descendant, depth-first in draw
    /// order, mutably.
    pub fn for_each_mut(&mut self, f: &mut impl FnMut(&mut Node)) {
        f(self);
        if let ElementKind::Frame(frame) = &mut self.kind {
            frame.arrangement.for_each_node_mut(|n| n.for_each_mut(f));
        }
    }
}

/// Clockwise rotation of element content in degrees: 0, 90, 180 or 270.
/// The box stays axis-aligned; at 90 and 270 the content's own width runs
/// along the box's height.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Rotation {
    #[default]
    R0,
    R90,
    R180,
    R270,
}

impl Rotation {
    /// Returns the angle in degrees.
    pub fn degrees(self) -> u16 {
        match self {
            Rotation::R0 => 0,
            Rotation::R90 => 90,
            Rotation::R180 => 180,
            Rotation::R270 => 270,
        }
    }

    /// Returns the rotation of `degrees`, `None` for other angles.
    pub fn from_degrees(degrees: u64) -> Option<Self> {
        match degrees {
            0 => Some(Rotation::R0),
            90 => Some(Rotation::R90),
            180 => Some(Rotation::R180),
            270 => Some(Rotation::R270),
            _ => None,
        }
    }

    /// Returns whether the content stays upright.
    pub fn is_zero(&self) -> bool {
        *self == Rotation::R0
    }
}

impl Serialize for Rotation {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u16(self.degrees())
    }
}

impl<'de> Deserialize<'de> for Rotation {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let degrees = u64::deserialize(d)?;
        Rotation::from_degrees(degrees).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "invalid rotation {degrees}, expected 0, 90, 180 or 270"
            ))
        })
    }
}

impl JsonSchema for Rotation {
    fn schema_name() -> Cow<'static, str> {
        "Rotation".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "Clockwise rotation of the content in degrees. The box stays axis-aligned; at 90 and 270 the content runs along the box's height.",
            "type": "integer",
            "enum": [0, 90, 180, 270]
        })
    }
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

    /// Returns the content rotation; `R0` for frames and lines, which have
    /// none.
    pub fn rotation(&self) -> Rotation {
        match self {
            ElementKind::Text(t) => t.rotation,
            ElementKind::Barcode(b) => b.rotation,
            ElementKind::Qr(q) => q.rotation,
            ElementKind::Image(i) => i.rotation,
            ElementKind::Frame(_) | ElementKind::Line(_) => Rotation::R0,
        }
    }

    /// Returns the children; empty for kinds other than frames.
    pub fn children(&self) -> Elements<'_> {
        match self {
            ElementKind::Frame(f) => f.arrangement.children(),
            _ => Elements::empty(),
        }
    }

    /// Returns the frame's auto layout, `None` for other kinds and frames
    /// without one.
    pub fn auto_layout(&self) -> Option<&AutoLayout> {
        match self {
            ElementKind::Frame(f) => f.arrangement.layout(),
            _ => None,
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

    /// Scales the lengths of the kind itself by `s`: font sizes, stroke
    /// widths, corner radii, layout gap and padding. Children are not
    /// visited.
    pub fn scale(&mut self, s: f64) {
        match self {
            ElementKind::Text(t) => {
                t.size = match t.size {
                    FontSize::Fixed(pt) => FontSize::Fixed(pt * s),
                    FontSize::FitBox { max } => FontSize::FitBox { max: max * s },
                };
            }
            ElementKind::Frame(f) => {
                if let Some(stroke) = &mut f.stroke {
                    stroke.width *= s;
                }
                f.corner_radius *= s;
                if let Arrangement::Auto { layout, .. } = &mut f.arrangement {
                    layout.scale(s);
                }
            }
            ElementKind::Line(l) => l.stroke.width *= s,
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
    /// Position of the text in the box.
    pub align: TextAlign,
    /// Line height as a multiple of the font size.
    pub line_spacing: f64,
    /// At 90 and 270 the text runs along the box's height.
    #[serde(skip_serializing_if = "Rotation::is_zero")]
    pub rotation: Rotation,
}

impl Default for TextProps {
    fn default() -> Self {
        Self {
            content: String::new(),
            font: FontRef::default(),
            size: FontSize::FitBox {
                max: DEFAULT_MAX_FONT_SIZE,
            },
            align: TextAlign::default(),
            line_spacing: 1.0,
            rotation: Rotation::R0,
        }
    }
}

/// Largest font size in points of text that fits its box, by default.
pub const DEFAULT_MAX_FONT_SIZE: f64 = 72.0;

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

/// Font size of text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FontSize {
    /// Fixed size in points (1/72 inch).
    Fixed(f64),
    /// Largest size up to `max` points at which the text fits the box.
    FitBox { max: f64 },
}

/// Object form of a font size.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
enum FontSizeMode {
    /// Largest size up to `max` points at which the text fits the box.
    FitBox {
        #[serde(default = "default_max_font_size")]
        max: f64,
    },
}

fn default_max_font_size() -> f64 {
    DEFAULT_MAX_FONT_SIZE
}

type FontSizeRepr = NumberOr<f64, FontSizeMode>;

impl Serialize for FontSize {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let repr: FontSizeRepr = match *self {
            FontSize::Fixed(pt) => NumberOr::Number(pt),
            FontSize::FitBox { max } => NumberOr::Object(FontSizeMode::FitBox { max }),
        };
        repr.serialize(s)
    }
}

impl<'de> Deserialize<'de> for FontSize {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(match FontSizeRepr::deserialize(d)? {
            NumberOr::Number(pt) => FontSize::Fixed(pt),
            NumberOr::Object(FontSizeMode::FitBox { max }) => FontSize::FitBox { max },
        })
    }
}

number_or_schema!(
    FontSize,
    FontSizeRepr,
    "Font size: a number is the size in points; `{\"mode\": \"fit_box\", \"max\"}` the largest size up to `max` points at which the text fits the box."
);

/// Position of text in its box.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct TextAlign {
    pub horizontal: AlignH,
    pub vertical: AlignV,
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
    pub data: String,
    pub symbology: Symbology,
    /// Prints the human-readable text below the bars.
    pub show_text: bool,
    #[serde(skip_serializing_if = "Rotation::is_zero")]
    pub rotation: Rotation,
}

impl Default for BarcodeProps {
    fn default() -> Self {
        Self {
            data: String::new(),
            symbology: Symbology::Code128,
            show_text: true,
            rotation: Rotation::R0,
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
    pub error_correction: QrEcc,
    #[serde(skip_serializing_if = "ModuleSize::is_fit_box")]
    pub module_size: ModuleSize,
    /// Blank modules on each side inside the box, 0 to 4. ISO/IEC 18004
    /// asks for 4; with less, keep the surroundings clear.
    #[serde(skip_serializing_if = "is_default_quiet_zone")]
    #[schemars(range(min = 0, max = 4))]
    pub quiet_zone: u8,
    #[serde(skip_serializing_if = "Rotation::is_zero")]
    pub rotation: Rotation,
}

/// Quiet zone of ISO/IEC 18004 in modules, the default of
/// [`QrProps::quiet_zone`].
pub const QR_STANDARD_QUIET_ZONE: u8 = 4;

/// Largest [`QrProps::quiet_zone`].
pub const QR_MAX_QUIET_ZONE: u8 = 4;

/// Largest fixed [`ModuleSize`] in printer dots.
pub const QR_MAX_MODULE_SIZE: u8 = 8;

fn is_default_quiet_zone(v: &u8) -> bool {
    *v == QR_STANDARD_QUIET_ZONE
}

impl Default for QrProps {
    fn default() -> Self {
        Self {
            data: String::new(),
            error_correction: QrEcc::Medium,
            module_size: ModuleSize::FitBox,
            quiet_zone: QR_STANDARD_QUIET_ZONE,
            rotation: Rotation::R0,
        }
    }
}

/// Size of one QR module.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ModuleSize {
    /// Printer dots per module, 1 to [`QR_MAX_MODULE_SIZE`]: the code keeps
    /// its size and is centred in the box.
    Fixed(u8),
    /// Largest whole number of dots per module at which the code fits the
    /// box.
    #[default]
    FitBox,
}

impl ModuleSize {
    /// Returns whether the code fits the box.
    pub fn is_fit_box(&self) -> bool {
        *self == ModuleSize::FitBox
    }
}

/// Object form of a module size.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
enum ModuleSizeMode {
    /// Largest whole number of dots per module at which the code fits the
    /// box.
    FitBox,
}

type ModuleSizeRepr = NumberOr<u8, ModuleSizeMode>;

impl Serialize for ModuleSize {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let repr: ModuleSizeRepr = match *self {
            ModuleSize::Fixed(dots) => NumberOr::Number(dots),
            ModuleSize::FitBox => NumberOr::Object(ModuleSizeMode::FitBox),
        };
        repr.serialize(s)
    }
}

impl<'de> Deserialize<'de> for ModuleSize {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match ModuleSizeRepr::deserialize(d)? {
            NumberOr::Number(dots) if (1..=QR_MAX_MODULE_SIZE).contains(&dots) => {
                Ok(ModuleSize::Fixed(dots))
            }
            NumberOr::Number(dots) => Err(serde::de::Error::custom(format!(
                "invalid module size {dots}, expected 1 to {QR_MAX_MODULE_SIZE} dots"
            ))),
            NumberOr::Object(ModuleSizeMode::FitBox) => Ok(ModuleSize::FitBox),
        }
    }
}

impl JsonSchema for ModuleSize {
    fn schema_name() -> Cow<'static, str> {
        "ModuleSize".into()
    }

    fn json_schema(g: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "QR module size: a number, 1 to 8, is printer dots per module, the code keeps its size and is centred in the box; `{\"mode\": \"fit_box\"}` the largest whole number of dots at which the code fits the box.",
            "anyOf": [
                {"type": "integer", "minimum": 1, "maximum": QR_MAX_MODULE_SIZE},
                g.subschema_for::<ModuleSizeMode>()
            ]
        })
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
    #[serde(skip_serializing_if = "Rotation::is_zero")]
    pub rotation: Rotation,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImageFit {
    /// Scales to fit inside the box, keeping aspect ratio.
    #[default]
    Contain,
    /// Scales to cover the box, keeping aspect ratio, cropping overflow.
    Cover,
    /// Scales to the box, ignoring aspect ratio.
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

/// Line or outline stroke.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Stroke {
    /// Stroke width in mm.
    pub width: f64,
}

impl Stroke {
    /// Returns a stroke of `width` mm.
    pub fn new(width: f64) -> Self {
        Self { width }
    }
}

/// Stroke width in mm of new lines and of frames drawn as rectangles.
pub const DEFAULT_STROKE_WIDTH: f64 = 0.3;

/// Straight line through the box.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct LineProps {
    pub direction: LineDirection,
    pub stroke: Stroke,
}

impl Default for LineProps {
    fn default() -> Self {
        Self {
            direction: LineDirection::Horizontal,
            stroke: Stroke::new(DEFAULT_STROKE_WIDTH),
        }
    }
}

/// Path of a line through its box. A direction instead of endpoints keeps
/// the line tied to the box when the box moves or scales.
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

/// Box with optional outline and fill, drawn below its children. Without
/// outline and fill it only holds its children.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrameProps {
    /// Outline drawn inside the box; `None` for no outline.
    pub stroke: Option<Stroke>,
    pub fill: bool,
    /// Radius of the outline and fill corners in mm.
    pub corner_radius: f64,
    pub arrangement: Arrangement,
}

impl FrameProps {
    /// Returns the props of a frame drawn as a rectangle: an outline of
    /// [`DEFAULT_STROKE_WIDTH`], no fill, square corners, no children.
    pub fn rectangle() -> Self {
        Self {
            stroke: Some(Stroke::new(DEFAULT_STROKE_WIDTH)),
            ..Self::default()
        }
    }

    /// Returns an invisible frame holding `arrangement`.
    pub fn container(arrangement: Arrangement) -> Self {
        Self {
            arrangement,
            ..Self::default()
        }
    }
}

/// Placement of a frame's children.
#[derive(Debug, Clone, PartialEq)]
pub enum Arrangement {
    /// Children at their stored positions.
    Free { children: Vec<FreeChild> },
    /// Children placed in one line by `layout`.
    Auto {
        layout: AutoLayout,
        children: Vec<AutoChild>,
    },
}

impl Default for Arrangement {
    fn default() -> Self {
        Arrangement::Free {
            children: Vec::new(),
        }
    }
}

impl Arrangement {
    /// Returns the auto layout, `None` for free children.
    pub fn layout(&self) -> Option<&AutoLayout> {
        match self {
            Arrangement::Free { .. } => None,
            Arrangement::Auto { layout, .. } => Some(layout),
        }
    }

    pub fn children(&self) -> Elements<'_> {
        match self {
            Arrangement::Free { children } => Elements::Free(children),
            Arrangement::Auto { children, .. } => Elements::Auto(children),
        }
    }

    pub(crate) fn children_mut(&mut self) -> crate::placement::ElementsMut<'_> {
        match self {
            Arrangement::Free { children } => crate::placement::ElementsMut::Free(children),
            Arrangement::Auto { children, .. } => crate::placement::ElementsMut::Auto(children),
        }
    }

    /// Calls `f` on each child node, without descending further.
    pub fn for_each_node_mut(&mut self, mut f: impl FnMut(&mut Node)) {
        match self {
            Arrangement::Free { children } => children.iter_mut().for_each(|c| f(&mut c.node)),
            Arrangement::Auto { children, .. } => children.iter_mut().for_each(|c| f(&mut c.node)),
        }
    }
}

/// Frame object as in the file. The `skip_serializing_if` conditions mirror
/// what the `FrameProps` serializer omits, because output schemas follow the
/// serialize contract.
#[derive(JsonSchema)]
#[serde(deny_unknown_fields, rename = "FrameProps")]
#[allow(dead_code)]
struct FrameSchema {
    /// Outline drawn inside the box. Absent: no outline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stroke: Option<Stroke>,
    /// Fills the box.
    #[serde(default)]
    fill: bool,
    /// Radius of the outline and fill corners in mm.
    #[serde(default)]
    corner_radius: f64,
    /// Auto layout of the children. Absent: the children carry a
    /// `position`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    layout: Option<AutoLayout>,
    /// Child elements in draw order: with `position` without `layout`,
    /// without `position` with `layout`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    children: Vec<Element>,
}

/// Frame object as read: the children wait for `layout`, which decides
/// their placement type.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FrameRaw {
    #[serde(default)]
    stroke: Option<Stroke>,
    #[serde(default)]
    fill: bool,
    #[serde(default)]
    corner_radius: f64,
    #[serde(default)]
    layout: Option<AutoLayout>,
    #[serde(default)]
    children: Vec<serde_json::Map<String, serde_json::Value>>,
}

/// Parses the children of a frame with or without `layout`. A position
/// where the layout places the child, or none where nothing does, names
/// the child in the error.
fn parse_children<T: serde::de::DeserializeOwned>(
    children: Vec<serde_json::Map<String, serde_json::Value>>,
    auto: bool,
) -> Result<Vec<T>, String> {
    children
        .into_iter()
        .map(|c| {
            let id = c.get("id").and_then(|v| v.as_str()).unwrap_or_default();
            match (auto, c.contains_key("position")) {
                (true, true) => Err(format!("invalid position of `{id}` in auto-layout frame")),
                (false, false) => Err(format!(
                    "missing position of `{id}` in frame without layout"
                )),
                _ => {
                    serde_json::from_value(serde_json::Value::Object(c)).map_err(|e| e.to_string())
                }
            }
        })
        .collect()
}

impl TryFrom<FrameRaw> for FrameProps {
    type Error = String;

    fn try_from(r: FrameRaw) -> Result<Self, String> {
        let arrangement = match r.layout {
            None => Arrangement::Free {
                children: parse_children(r.children, false)?,
            },
            Some(layout) => Arrangement::Auto {
                layout,
                children: parse_children(r.children, true)?,
            },
        };
        Ok(Self {
            stroke: r.stroke,
            fill: r.fill,
            corner_radius: r.corner_radius,
            arrangement,
        })
    }
}

impl Serialize for FrameProps {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut st = s.serialize_struct("FrameProps", 5)?;
        match &self.stroke {
            Some(stroke) => st.serialize_field("stroke", stroke)?,
            None => st.skip_field("stroke")?,
        }
        st.serialize_field("fill", &self.fill)?;
        st.serialize_field("corner_radius", &self.corner_radius)?;
        match &self.arrangement {
            Arrangement::Free { children } => {
                st.skip_field("layout")?;
                if children.is_empty() {
                    st.skip_field("children")?;
                } else {
                    st.serialize_field("children", children)?;
                }
            }
            Arrangement::Auto { layout, children } => {
                st.serialize_field("layout", layout)?;
                if children.is_empty() {
                    st.skip_field("children")?;
                } else {
                    st.serialize_field("children", children)?;
                }
            }
        }
        st.end()
    }
}

impl<'de> Deserialize<'de> for FrameProps {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        FrameRaw::deserialize(d)?
            .try_into()
            .map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for FrameProps {
    fn schema_name() -> Cow<'static, str> {
        FrameSchema::schema_name()
    }

    fn json_schema(g: &mut SchemaGenerator) -> Schema {
        FrameSchema::json_schema(g)
    }
}

/// Arrangement of a frame's children in one line: a row (`horizontal`) or
/// a column (`vertical`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "direction", rename_all = "snake_case")]
pub enum AutoLayout {
    /// A row, left to right along the tape.
    Horizontal(LineLayout<RowAlign>),
    /// A column, top to bottom across the tape.
    Vertical(LineLayout<ColumnAlign>),
}

impl Default for AutoLayout {
    fn default() -> Self {
        AutoLayout::Horizontal(LineLayout::default())
    }
}

/// Spacing and alignment of an [`AutoLayout`]; `A` is the alignment the
/// direction offers.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[schemars(bound = "A: JsonSchema + Default + Serialize")]
pub struct LineLayout<A> {
    /// Space between consecutive children along the direction in mm.
    #[serde(skip_serializing_if = "is_zero")]
    pub gap: f64,
    /// Space between the frame's box and its children.
    #[serde(skip_serializing_if = "Padding::is_zero")]
    pub padding: Padding,
    /// Distribution along the direction, when the frame has space left.
    pub justify: Justify,
    /// Position of each child across the direction.
    pub align: A,
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

/// Main axis of an [`AutoLayout`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutDirection {
    /// Left to right (x, along the tape): a row.
    Horizontal,
    /// Top to bottom (y, across the tape): a column.
    Vertical,
}

impl AutoLayout {
    /// Returns a row with `gap` between the children.
    pub fn row(gap: f64, justify: Justify, align: RowAlign) -> Self {
        AutoLayout::Horizontal(LineLayout {
            gap,
            padding: Padding::default(),
            justify,
            align,
        })
    }

    /// Returns a column with `gap` between the children.
    pub fn column(gap: f64, justify: Justify, align: ColumnAlign) -> Self {
        AutoLayout::Vertical(LineLayout {
            gap,
            padding: Padding::default(),
            justify,
            align,
        })
    }

    pub fn direction(&self) -> LayoutDirection {
        match self {
            AutoLayout::Horizontal(_) => LayoutDirection::Horizontal,
            AutoLayout::Vertical(_) => LayoutDirection::Vertical,
        }
    }

    pub fn gap(&self) -> f64 {
        match self {
            AutoLayout::Horizontal(l) => l.gap,
            AutoLayout::Vertical(l) => l.gap,
        }
    }

    pub fn padding(&self) -> Padding {
        match self {
            AutoLayout::Horizontal(l) => l.padding,
            AutoLayout::Vertical(l) => l.padding,
        }
    }

    pub fn justify(&self) -> Justify {
        match self {
            AutoLayout::Horizontal(l) => l.justify,
            AutoLayout::Vertical(l) => l.justify,
        }
    }

    /// Returns the alignment across the direction in the common form.
    pub fn align(&self) -> CrossAlign {
        match self {
            AutoLayout::Horizontal(l) => match l.align {
                RowAlign::Start => CrossAlign::Start,
                RowAlign::Center => CrossAlign::Center,
                RowAlign::End => CrossAlign::End,
                RowAlign::Baseline => CrossAlign::Baseline,
            },
            AutoLayout::Vertical(l) => match l.align {
                ColumnAlign::Start => CrossAlign::Start,
                ColumnAlign::Center => CrossAlign::Center,
                ColumnAlign::End => CrossAlign::End,
            },
        }
    }

    /// Scales gap and padding by `s`.
    pub fn scale(&mut self, s: f64) {
        let (gap, padding) = match self {
            AutoLayout::Horizontal(l) => (&mut l.gap, &mut l.padding),
            AutoLayout::Vertical(l) => (&mut l.gap, &mut l.padding),
        };
        *gap *= s;
        for v in [
            &mut padding.left,
            &mut padding.right,
            &mut padding.top,
            &mut padding.bottom,
        ] {
            *v *= s;
        }
    }
}

/// Space inside the four edges of an auto-layout frame or of media, in mm.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Padding {
    pub left: f64,
    pub right: f64,
    pub top: f64,
    pub bottom: f64,
}

impl Padding {
    /// Returns the same padding on all sides.
    pub fn uniform(v: f64) -> Self {
        Self {
            left: v,
            right: v,
            top: v,
            bottom: v,
        }
    }

    /// Returns whether all sides are 0.
    pub fn is_zero(&self) -> bool {
        *self == Self::default()
    }

    /// Returns the sides in the order left, right, top, bottom.
    pub fn values(&self) -> [f64; 4] {
        [self.left, self.right, self.top, self.bottom]
    }

    /// Returns the sum of both sides on `axis`.
    pub fn across(&self, axis: Axis) -> f64 {
        match axis {
            Axis::X => self.left + self.right,
            Axis::Y => self.top + self.bottom,
        }
    }
}

/// Distribution of children along the direction of an [`AutoLayout`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Justify {
    #[default]
    Start,
    Center,
    End,
    /// First child at the start, last at the end, equal space between;
    /// `gap` is the least space.
    SpaceBetween,
}

/// Position of children across a row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RowAlign {
    #[default]
    Start,
    Center,
    End,
    /// First text baselines on one line.
    Baseline,
}

/// Position of children across a column.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ColumnAlign {
    #[default]
    Start,
    Center,
    End,
}

/// Alignment across the direction of any [`AutoLayout`], for readers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrossAlign {
    Start,
    Center,
    End,
    /// Rows only.
    Baseline,
}
