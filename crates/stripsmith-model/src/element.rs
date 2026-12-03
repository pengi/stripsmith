use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Element placed on the label. Elements later in `Template::elements` draw
/// on top of earlier ones.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Element {
    /// Stable id, unique per template, prefixed by kind (e.g. `text-1`).
    pub id: String,
    /// Optional display name for the layer list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub frame: Frame,
    pub kind: ElementKind,
}

/// Axis-aligned box on the label in mm. x runs along the tape from the end of
/// the leading margin, y across the tape from the top of the printable area.
///
/// `rotation` turns the content clockwise inside the box; the box itself
/// stays axis-aligned, so for `r90` and `r270` the content's own width runs
/// along `h`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    #[serde(default)]
    pub rotation: Rotation,
}

impl Frame {
    /// Returns an unrotated frame.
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
    Rect(RectProps),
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
            ElementKind::Rect(_) => "rect",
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
            ElementKind::Rect(_) | ElementKind::Line(_) => Vec::new(),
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
            ElementKind::Rect(_) | ElementKind::Line(_) => Vec::new(),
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
            ElementKind::Rect(r) => {
                r.stroke_mm *= s;
                r.corner_radius_mm *= s;
            }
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
    /// Largest size up to `max_pt` at which the text fits the frame.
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
    /// Blank modules kept on each side inside the frame, 0 to 4. ISO/IEC
    /// 18004 asks for 4; with less, keep the frame's surroundings clear.
    #[serde(skip_serializing_if = "is_default_quiet_zone")]
    #[schemars(range(min = 0, max = 4))]
    pub quiet_zone: u8,
    /// Printer dots per module, 1 to 8: the code keeps its size whatever
    /// the frame and is centred in it. Absent or `null`: the largest whole
    /// number of dots at which the code fits the frame.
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
    /// Scales to fit inside the frame, keeping aspect ratio.
    #[default]
    Contain,
    /// Scales to cover the frame, keeping aspect ratio, cropping overflow.
    Cover,
    /// Scales to the frame, ignoring aspect ratio.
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

/// Rectangle filling the frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct RectProps {
    /// Outline width in mm, drawn inside the frame; 0 for no outline.
    pub stroke_mm: f64,
    pub fill: bool,
    pub corner_radius_mm: f64,
}

impl Default for RectProps {
    fn default() -> Self {
        Self {
            stroke_mm: 0.3,
            fill: false,
            corner_radius_mm: 0.0,
        }
    }
}

/// Straight line across the frame.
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

/// Path of a line inside its frame. A direction instead of endpoints keeps
/// the line tied to the frame when the frame moves or scales.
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
