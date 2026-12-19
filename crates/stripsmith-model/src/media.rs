//! Media of a template: the tape, label, page or label sheet the design is
//! laid out on,
//! its direction in the design view, resolution, material, printer system
//! and the attributes checked against the loaded media at print time.
//!
//! `width` and `height` always mean horizontal and vertical in the design
//! view. Tape is orientation-neutral: `size` runs across the feed and
//! `length` along it.

use std::borrow::Cow;
use std::num::NonZeroU32;

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::element::Padding;
use crate::error::ModelError;
use crate::label_sheet::{LabelGap, LabelSheetMedia};
use crate::number_or::{NumberOr, number_or_schema};
use crate::page_size::PageSize;
use crate::placement::Axis;
use crate::profile::{DeviceProfile, floor_mm, format_mm, reference_height_mm};
use crate::tape::{Cassette, Color, Material, MaterialType, TapeMismatch};

/// Resolution of media that state none: the 180 dpi P-touch families
/// (PT-P750W and others).
pub const DEFAULT_RESOLUTION: u32 = 180;

/// Resolution of page and label sheet media that state none.
pub const DEFAULT_PAGE_RESOLUTION: u32 = 300;

/// Margin on every side of page media that state none, in mm: outside the
/// unprintable edge of common office printers.
pub const DEFAULT_PAGE_MARGIN_MM: f64 = 5.0;

/// Material of every page and label sheet: white paper printed in black.
static PAPER: Material = Material {
    r#type: MaterialType::Paper,
    color: Color::White,
    text_color: Color::Black,
};

/// Checks of media that compare nothing at print time.
static NO_CHECKS: Enforce = Enforce::none();

fn default_resolution() -> u32 {
    DEFAULT_RESOLUTION
}

fn default_page_resolution() -> u32 {
    DEFAULT_PAGE_RESOLUTION
}

fn default_page_margins() -> Padding {
    Padding::uniform(DEFAULT_PAGE_MARGIN_MM)
}

fn yes() -> bool {
    true
}

/// Direction the media runs in the design view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    /// The media feeds left to right: `x` runs along the feed.
    #[default]
    Horizontal,
    /// The media feeds top to bottom: `y` runs along the feed.
    Vertical,
}

impl Orientation {
    /// Returns the view axis along the feed.
    pub fn feed_axis(self) -> Axis {
        match self {
            Orientation::Horizontal => Axis::X,
            Orientation::Vertical => Axis::Y,
        }
    }

    /// Returns the snake_case name.
    pub fn as_str(self) -> &'static str {
        match self {
            Orientation::Horizontal => "horizontal",
            Orientation::Vertical => "vertical",
        }
    }
}

/// How a page goes to the printer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PageOutput {
    /// Vector PDF: text as glyph outlines, shapes as paths, at any
    /// printer resolution. Printers without PDF get a raster with a
    /// warning.
    #[default]
    Vector,
    /// Bitmap at `resolution`: PWG raster, else an image PDF.
    Raster,
}

impl PageOutput {
    /// Returns the snake_case name.
    pub fn as_str(self) -> &'static str {
        match self {
            PageOutput::Vector => "vector",
            PageOutput::Raster => "raster",
        }
    }
}

/// Printer system the media is made for, with its settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum System {
    /// Brother P-touch tape cassettes (TZe, HSe).
    BrotherPtouch {
        /// Half cut between labels of one job (laminated tape only).
        #[serde(default = "yes")]
        half_cut: bool,
    },
}

/// Attributes of the media checked against the loaded media at print time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Enforce {
    /// Media size. Brother tape of another print width is refused even
    /// when this is `false`: the driver checks it.
    #[serde(default = "yes")]
    pub size: bool,
    /// Printer system. Only `brother_ptouch` exists, so no mismatch
    /// arises yet.
    #[serde(default = "yes")]
    pub system: bool,
    #[serde(default)]
    pub material: EnforceMaterial,
}

/// Material attributes checked at print time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EnforceMaterial {
    /// Material type (laminated, fabric, tube, ...).
    #[serde(default = "yes")]
    pub r#type: bool,
    /// Media colour.
    #[serde(default = "yes")]
    pub color: bool,
    /// Colour the printer produces.
    #[serde(default = "yes")]
    pub text_color: bool,
}

impl Default for Enforce {
    fn default() -> Self {
        Self {
            size: true,
            system: true,
            material: EnforceMaterial::default(),
        }
    }
}

impl Default for EnforceMaterial {
    fn default() -> Self {
        Self {
            r#type: true,
            color: true,
            text_color: true,
        }
    }
}

impl Enforce {
    /// Returns no checks: every attribute `false`.
    pub const fn none() -> Self {
        Self {
            size: false,
            system: false,
            material: EnforceMaterial {
                r#type: false,
                color: false,
                text_color: false,
            },
        }
    }

    /// Returns the attributes in which `loaded` differs from `target` on
    /// `profile`, each when enforced. The size compares print widths (see
    /// [`DeviceProfile::same_print_width`]), so a tube with the print width
    /// of a flat tape differs only in material type.
    pub fn mismatches(
        &self,
        profile: &DeviceProfile,
        target: &Cassette,
        loaded: &Cassette,
    ) -> Vec<TapeMismatch> {
        let (want, got) = (&target.material, &loaded.material);
        let mut out = Vec::new();
        if self.size && !profile.same_print_width(target, loaded) {
            out.push(TapeMismatch::Size {
                expected: target.size,
                loaded: loaded.size,
            });
        }
        if self.material.r#type && want.r#type != got.r#type {
            out.push(TapeMismatch::MaterialType {
                expected: want.r#type.clone(),
                loaded: got.r#type.clone(),
            });
        }
        if self.material.color && want.color != got.color {
            out.push(TapeMismatch::Color {
                expected: want.color.clone(),
                loaded: got.color.clone(),
            });
        }
        if self.material.text_color && want.text_color != got.text_color {
            out.push(TapeMismatch::TextColor {
                expected: want.text_color.clone(),
                loaded: got.text_color.clone(),
            });
        }
        out
    }

    /// Describes the tape to switch to, naming only enforced attributes.
    pub fn describe_target(&self, target: &Cassette) -> String {
        let m = &target.material;
        let mut s = format!("{} mm", format_mm(target.size));
        if self.material.r#type {
            s.push_str(&format!(" {}", m.r#type));
        }
        match (self.material.text_color, self.material.color) {
            (true, true) => s.push_str(&format!(", {} on {}", m.text_color, m.color)),
            (true, false) => s.push_str(&format!(", {} text", m.text_color)),
            (false, true) => s.push_str(&format!(", {} tape", m.color)),
            (false, false) => {}
        }
        s
    }
}

/// Printable band of a tape, centred across it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TapePrintable {
    /// Printable size across the feed in mm: the design's canvas across
    /// the tape. For `brother_ptouch` the pin table value of the tape size
    /// and resolution, rounded down to 0.01 mm.
    pub size: f64,
}

/// Blank tape before and after the content along the feed, in mm.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TapeMargins {
    pub leading: f64,
    pub trailing: f64,
}

impl Default for TapeMargins {
    fn default() -> Self {
        Self {
            leading: 2.0,
            trailing: 2.0,
        }
    }
}

/// Label length along the feed, margins included.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LabelLength {
    /// Fixed length in mm.
    Fixed(f64),
    /// The margins plus the extent of the laid-out content, at least `min`
    /// mm.
    Auto { min: f64 },
}

impl Default for LabelLength {
    fn default() -> Self {
        LabelLength::Auto { min: 0.0 }
    }
}

/// Object form of a label length.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
enum LengthMode {
    /// The margins plus the extent of the laid-out content, at least `min`
    /// mm.
    Auto {
        #[serde(default)]
        min: f64,
    },
}

type LengthRepr = NumberOr<f64, LengthMode>;

impl Serialize for LabelLength {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let repr: LengthRepr = match *self {
            LabelLength::Fixed(v) => NumberOr::Number(v),
            LabelLength::Auto { min } => NumberOr::Object(LengthMode::Auto { min }),
        };
        repr.serialize(s)
    }
}

impl<'de> Deserialize<'de> for LabelLength {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(match LengthRepr::deserialize(d)? {
            NumberOr::Number(v) => LabelLength::Fixed(v),
            NumberOr::Object(LengthMode::Auto { min }) => LabelLength::Auto { min },
        })
    }
}

number_or_schema!(
    LabelLength,
    LengthRepr,
    "Label length along the feed in mm, margins included: a number is a fixed length; `{\"mode\": \"auto\", \"min\"}` the margins plus the extent of the laid-out content, at least `min`."
);

/// Keys shared by tape and label media.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaCommon {
    pub orientation: Orientation,
    /// Dots per inch the design is tuned for.
    pub resolution: u32,
    pub material: Material,
    /// `None`: generic media of no printer system.
    pub system: Option<System>,
    pub enforce: Enforce,
}

impl Default for MediaCommon {
    fn default() -> Self {
        Self {
            orientation: Orientation::default(),
            resolution: DEFAULT_RESOLUTION,
            material: Material::default(),
            system: None,
            enforce: Enforce::default(),
        }
    }
}

/// Continuous roll, cut to length per label.
#[derive(Debug, Clone, PartialEq)]
pub struct TapeMedia {
    /// Nominal tape size across the feed in mm.
    pub size: f64,
    pub printable: TapePrintable,
    pub length: LabelLength,
    pub margins: TapeMargins,
    pub common: MediaCommon,
}

/// Fixed-size die-cut label.
#[derive(Debug, Clone, PartialEq)]
pub struct LabelMedia {
    /// Horizontal size in the design view, mm.
    pub width: f64,
    /// Vertical size in the design view, mm.
    pub height: f64,
    /// Unprintable edges, mm.
    pub margins: Padding,
    /// Corner radius of the die-cut shape, mm.
    pub corner_radius: f64,
    pub common: MediaCommon,
}

/// Sheet of white paper on a page printer (A4, Letter, ...), printed in
/// black. Page printers take the short edge first, so the orientation
/// follows from the shape ([`PaperSpec::orientation`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaperSpec {
    /// Horizontal size in the design view, mm; larger than `height` for a
    /// landscape sheet.
    pub width: f64,
    /// Vertical size in the design view, mm.
    pub height: f64,
    /// Dots per inch of the design grid: QR modules and barcode bars snap
    /// to it, dot-based checks count in it, and raster output prints at
    /// it.
    pub resolution: u32,
    pub output: PageOutput,
}

/// Sheet of paper designed as a whole.
#[derive(Debug, Clone, PartialEq)]
pub struct PageMedia {
    pub paper: PaperSpec,
    /// Unprintable edges in the design view, mm.
    pub margins: Padding,
}

/// Media the template is designed for.
#[derive(Debug, Clone, PartialEq)]
pub enum Media {
    Tape(TapeMedia),
    Label(LabelMedia),
    Page(PageMedia),
    LabelSheet(LabelSheetMedia),
}

/// Wire form of [`Media`]: the shared keys sit beside the type's keys, and
/// struct variants keep `deny_unknown_fields` effective, which `flatten`
/// would disable.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum MediaRepr {
    /// Continuous roll, cut to length per label.
    Tape {
        /// Nominal tape size across the feed in mm, e.g. 12 or 24.
        size: f64,
        /// Printable band, centred across the tape.
        printable: TapePrintable,
        /// Length along the feed, margins included.
        #[serde(default)]
        length: LabelLength,
        /// Blank tape before and after the content along the feed.
        #[serde(default)]
        margins: TapeMargins,
        /// Direction the tape runs in the design view.
        #[serde(default)]
        orientation: Orientation,
        /// Dots per inch the design is tuned for.
        #[serde(default = "default_resolution")]
        resolution: u32,
        /// Material type and colours.
        #[serde(default)]
        material: Material,
        /// Printer system. Absent: generic media.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        system: Option<System>,
        /// Attributes checked against the loaded media at print time.
        #[serde(default)]
        enforce: Enforce,
    },
    /// Fixed-size die-cut label.
    Label {
        /// Horizontal size in the design view, mm.
        width: f64,
        /// Vertical size in the design view, mm.
        height: f64,
        /// Unprintable edges, mm.
        #[serde(default)]
        margins: Padding,
        /// Corner radius of the die-cut shape, mm.
        #[serde(default)]
        corner_radius: f64,
        /// Direction the label feeds in the design view.
        #[serde(default)]
        orientation: Orientation,
        /// Dots per inch the design is tuned for.
        #[serde(default = "default_resolution")]
        resolution: u32,
        /// Material type and colours.
        #[serde(default)]
        material: Material,
        /// Printer system. Absent: generic media.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        system: Option<System>,
        /// Attributes checked against the loaded media at print time.
        #[serde(default)]
        enforce: Enforce,
    },
    /// Sheet of white paper on a page printer, printed in black.
    Page {
        /// Horizontal size in the design view, mm; larger than `height`
        /// for a landscape page.
        width: f64,
        /// Vertical size in the design view, mm.
        height: f64,
        /// Unprintable edges.
        #[serde(default = "default_page_margins")]
        margins: Padding,
        /// Dots per inch of the design grid: QR modules and barcode bars
        /// snap to it, and raster output prints at it.
        #[serde(default = "default_page_resolution")]
        resolution: u32,
        /// How pages go to the printer: `vector` PDF, or `raster` at
        /// `resolution`.
        #[serde(default)]
        output: PageOutput,
    },
    /// Sheet of white paper on a page printer with a grid of equal labels,
    /// printed in black. The design is one label.
    LabelSheet {
        /// Horizontal size of the sheet in the design view, mm; larger
        /// than `height` for a landscape sheet.
        width: f64,
        /// Vertical size of the sheet in the design view, mm.
        height: f64,
        /// Labels across the width, at least 1.
        columns: NonZeroU32,
        /// Labels down the height, at least 1.
        rows: NonZeroU32,
        /// Blank space between neighbouring labels.
        #[serde(default)]
        gap: LabelGap,
        /// Space at the edges of the sheet outside the label area.
        #[serde(default)]
        sheet_margins: Padding,
        /// Unused space inside every label.
        #[serde(default)]
        label_margins: Padding,
        /// Dots per inch of the design grid: QR modules and barcode bars
        /// snap to it, and raster output prints at it.
        #[serde(default = "default_page_resolution")]
        resolution: u32,
        /// How sheets go to the printer: `vector` PDF, or `raster` at
        /// `resolution`.
        #[serde(default)]
        output: PageOutput,
    },
}

impl From<MediaRepr> for Media {
    fn from(r: MediaRepr) -> Self {
        match r {
            MediaRepr::Tape {
                size,
                printable,
                length,
                margins,
                orientation,
                resolution,
                material,
                system,
                enforce,
            } => Media::Tape(TapeMedia {
                size,
                printable,
                length,
                margins,
                common: MediaCommon {
                    orientation,
                    resolution,
                    material,
                    system,
                    enforce,
                },
            }),
            MediaRepr::Label {
                width,
                height,
                margins,
                corner_radius,
                orientation,
                resolution,
                material,
                system,
                enforce,
            } => Media::Label(LabelMedia {
                width,
                height,
                margins,
                corner_radius,
                common: MediaCommon {
                    orientation,
                    resolution,
                    material,
                    system,
                    enforce,
                },
            }),
            MediaRepr::Page {
                width,
                height,
                margins,
                resolution,
                output,
            } => Media::Page(PageMedia {
                paper: PaperSpec {
                    width,
                    height,
                    resolution,
                    output,
                },
                margins,
            }),
            MediaRepr::LabelSheet {
                width,
                height,
                columns,
                rows,
                gap,
                sheet_margins,
                label_margins,
                resolution,
                output,
            } => Media::LabelSheet(LabelSheetMedia {
                paper: PaperSpec {
                    width,
                    height,
                    resolution,
                    output,
                },
                columns,
                rows,
                gap,
                sheet_margins,
                label_margins,
            }),
        }
    }
}

impl From<&Media> for MediaRepr {
    fn from(m: &Media) -> Self {
        match m.clone() {
            Media::Tape(t) => {
                let c = t.common;
                MediaRepr::Tape {
                    size: t.size,
                    printable: t.printable,
                    length: t.length,
                    margins: t.margins,
                    orientation: c.orientation,
                    resolution: c.resolution,
                    material: c.material,
                    system: c.system,
                    enforce: c.enforce,
                }
            }
            Media::Label(l) => {
                let c = l.common;
                MediaRepr::Label {
                    width: l.width,
                    height: l.height,
                    margins: l.margins,
                    corner_radius: l.corner_radius,
                    orientation: c.orientation,
                    resolution: c.resolution,
                    material: c.material,
                    system: c.system,
                    enforce: c.enforce,
                }
            }
            Media::Page(PageMedia { paper, margins }) => MediaRepr::Page {
                width: paper.width,
                height: paper.height,
                margins,
                resolution: paper.resolution,
                output: paper.output,
            },
            Media::LabelSheet(s) => MediaRepr::LabelSheet {
                width: s.paper.width,
                height: s.paper.height,
                columns: s.columns,
                rows: s.rows,
                gap: s.gap,
                sheet_margins: s.sheet_margins,
                label_margins: s.label_margins,
                resolution: s.paper.resolution,
                output: s.paper.output,
            },
        }
    }
}

impl Serialize for Media {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        MediaRepr::from(self).serialize(s)
    }
}

impl<'de> Deserialize<'de> for Media {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        MediaRepr::deserialize(d).map(Media::from)
    }
}

impl JsonSchema for Media {
    fn schema_name() -> Cow<'static, str> {
        "Media".into()
    }

    fn json_schema(g: &mut SchemaGenerator) -> Schema {
        let mut s = MediaRepr::json_schema(g);
        s.insert(
            "description".to_owned(),
            "Media the template is designed for: `tape` (continuous roll), `label` (fixed-size die-cut label), `page` (sheet on a page printer) or `label_sheet` (sheet on a page printer with a grid of equal labels). Renders: horizontal `brother_ptouch` tape for tape printers, `page` for page printers, `label_sheet` as one label of the sheet. A label sheet prints one label per data row on a page printer."
                .into(),
        );
        s
    }
}

impl Default for Media {
    /// Returns 12 mm laminated Brother P-touch tape at 180 dpi.
    fn default() -> Self {
        Media::Tape(
            // `default_media_is_brother_tape` covers the lookup.
            TapeMedia::brother(Cassette::default(), DEFAULT_RESOLUTION)
                .expect("pin table holds 12 mm tape at 180 dpi"),
        )
    }
}

/// Returns the printable size of a Brother P-touch cassette at `resolution`
/// as `printable.size` stores it: the pin table value of
/// [`reference_height_mm`] rounded down to 0.01 mm. `None` when no profile
/// of that resolution takes the cassette.
pub fn brother_printable_size(cassette: &Cassette, resolution: u32) -> Option<f64> {
    reference_height_mm(cassette, resolution).map(floor_mm)
}

impl TapeMedia {
    /// Returns horizontal Brother P-touch tape of `cassette` at
    /// `resolution` with half cut, the printable size from the pin table,
    /// and default length, margins and enforcement.
    pub fn brother(cassette: Cassette, resolution: u32) -> Result<Self, ModelError> {
        let printable = brother_printable_size(&cassette, resolution).ok_or(
            ModelError::UnsupportedTapeSize {
                size: cassette.size,
                resolution,
            },
        )?;
        Ok(Self {
            size: cassette.size,
            printable: TapePrintable { size: printable },
            length: LabelLength::default(),
            margins: TapeMargins::default(),
            common: MediaCommon {
                resolution,
                material: cassette.material,
                system: Some(System::BrotherPtouch { half_cut: true }),
                ..MediaCommon::default()
            },
        })
    }

    /// Returns the cassette the tape stands for: its size and material.
    pub fn cassette(&self) -> Cassette {
        Cassette {
            size: self.size,
            material: self.common.material.clone(),
        }
    }

    /// Returns whether the printer half cuts between labels of one job;
    /// `false` for generic tape.
    pub fn half_cut(&self) -> bool {
        match self.common.system {
            Some(System::BrotherPtouch { half_cut }) => half_cut,
            None => false,
        }
    }

    /// Returns the printable size the pin table gives for a
    /// `brother_ptouch` tape ([`brother_printable_size`]); `None` for
    /// generic tape or a size no profile of the resolution takes.
    pub fn table_printable_size(&self) -> Option<f64> {
        match self.common.system {
            Some(System::BrotherPtouch { .. }) => {
                brother_printable_size(&self.cassette(), self.common.resolution)
            }
            None => None,
        }
    }

    /// Returns the label length for content of `extent` mm along the feed,
    /// margins included.
    pub fn length_for(&self, extent: f64) -> f64 {
        match self.length {
            LabelLength::Fixed(v) => v,
            LabelLength::Auto { min } => {
                (self.margins.leading + extent + self.margins.trailing).max(min)
            }
        }
    }

    /// Returns the length between the margins of a fixed length; `None`
    /// for an auto length.
    pub fn fixed_content_length(&self) -> Option<f64> {
        match self.length {
            LabelLength::Fixed(v) => Some(v - self.margins.leading - self.margins.trailing),
            LabelLength::Auto { .. } => None,
        }
    }
}

impl LabelMedia {
    /// Returns the printable size inside the margins on `axis`.
    pub fn inner(&self, axis: Axis) -> f64 {
        let m = &self.margins;
        match axis {
            Axis::X => self.width - m.left - m.right,
            Axis::Y => self.height - m.top - m.bottom,
        }
    }

    /// Returns the outer size on `axis`.
    pub fn outer(&self, axis: Axis) -> f64 {
        match axis {
            Axis::X => self.width,
            Axis::Y => self.height,
        }
    }
}

impl PaperSpec {
    /// Returns paper of `width` × `height` mm in the design view with
    /// vector output.
    pub fn new(width: f64, height: f64, resolution: u32) -> Self {
        Self {
            width,
            height,
            resolution,
            output: PageOutput::Vector,
        }
    }

    /// Returns whether the design is wider than high.
    pub fn is_landscape(&self) -> bool {
        self.width > self.height
    }

    pub(crate) fn is_square(&self) -> bool {
        self.width == self.height
    }

    /// Returns the direction the paper feeds in the design view: page
    /// printers take the short edge first, so landscape paper feeds its
    /// left edge first (horizontal), portrait or square paper its top edge
    /// (vertical).
    pub fn orientation(&self) -> Orientation {
        if self.is_landscape() {
            Orientation::Horizontal
        } else {
            Orientation::Vertical
        }
    }

    /// Returns the material of all paper: white, printed in black.
    pub fn material() -> &'static Material {
        &PAPER
    }

    /// Returns the size of the sheet on `axis`.
    pub fn outer(&self, axis: Axis) -> f64 {
        match axis {
            Axis::X => self.width,
            Axis::Y => self.height,
        }
    }

    /// Returns the paper with width and height swapped.
    pub fn turned(&self) -> Self {
        Self {
            width: self.height,
            height: self.width,
            ..*self
        }
    }

    /// Returns margins given on the portrait sheet, as printers report
    /// them, in the design view.
    pub fn design_margins(&self, portrait: &Padding) -> Padding {
        if self.is_landscape() {
            to_landscape(portrait)
        } else {
            *portrait
        }
    }

    /// Returns margins of the design view on the portrait sheet, the
    /// inverse of [`PaperSpec::design_margins`].
    pub fn portrait_margins(&self, design: &Padding) -> Padding {
        if self.is_landscape() {
            to_portrait(design)
        } else {
            *design
        }
    }

    /// Returns margins of the design view of this paper in the design view
    /// of the [`PaperSpec::turned`] one, each on the same edge of the sheet.
    pub(crate) fn turned_margins(&self, design: &Padding) -> Padding {
        if self.is_landscape() {
            to_portrait(design)
        } else {
            to_landscape(design)
        }
    }
}

/// Turns margins of a portrait sheet into the landscape design view. A
/// landscape design lies turned 90° clockwise on the portrait sheet, so the
/// sheet's top edge is its left edge and the sheet's left edge its bottom
/// edge.
fn to_landscape(m: &Padding) -> Padding {
    Padding {
        left: m.top,
        right: m.bottom,
        bottom: m.left,
        top: m.right,
    }
}

/// Reverses [`to_landscape`].
fn to_portrait(m: &Padding) -> Padding {
    Padding {
        top: m.left,
        bottom: m.right,
        left: m.bottom,
        right: m.top,
    }
}

impl PageMedia {
    /// Returns a page of `width` × `height` mm in the design view with
    /// vector output.
    pub fn new(width: f64, height: f64, margins: Padding, resolution: u32) -> Self {
        Self {
            paper: PaperSpec::new(width, height, resolution),
            margins,
        }
    }

    /// Returns the printable size inside the margins on `axis`.
    pub fn inner(&self, axis: Axis) -> f64 {
        self.paper.outer(axis) - self.margins.across(axis)
    }

    /// Returns the page turned to the other orientation: width and height
    /// swap, and the margins turn with the design, so each stays on the
    /// same edge of the sheet. Square paper has one orientation and stays
    /// as it is.
    pub fn turned(&self) -> Self {
        if self.paper.is_square() {
            return self.clone();
        }
        Self {
            paper: self.paper.turned(),
            margins: self.paper.turned_margins(&self.margins),
        }
    }
}

impl Media {
    /// Returns a page of `size` as named (portrait for the common sizes)
    /// with [`DEFAULT_PAGE_MARGIN_MM`] margins at
    /// [`DEFAULT_PAGE_RESOLUTION`], vector output.
    pub fn page(size: PageSize) -> Self {
        Media::Page(PageMedia::new(
            size.width_mm(),
            size.height_mm(),
            default_page_margins(),
            DEFAULT_PAGE_RESOLUTION,
        ))
    }

    /// Returns the `type` name: `tape`, `label`, `page` or `label_sheet`.
    pub fn type_name(&self) -> &'static str {
        match self {
            Media::Tape(_) => "tape",
            Media::Label(_) => "label",
            Media::Page(_) => "page",
            Media::LabelSheet(_) => "label_sheet",
        }
    }

    /// Returns the keys shared by tape and label media; `None` for media on
    /// paper, which derive them ([`Media::orientation`], ...).
    pub fn common(&self) -> Option<&MediaCommon> {
        match self {
            Media::Tape(t) => Some(&t.common),
            Media::Label(l) => Some(&l.common),
            Media::Page(_) | Media::LabelSheet(_) => None,
        }
    }

    /// Returns the keys shared by tape and label media mutably; `None` for
    /// media on paper.
    pub fn common_mut(&mut self) -> Option<&mut MediaCommon> {
        match self {
            Media::Tape(t) => Some(&mut t.common),
            Media::Label(l) => Some(&mut l.common),
            Media::Page(_) | Media::LabelSheet(_) => None,
        }
    }

    /// Returns the paper of a page or label sheet, `None` for other media.
    pub fn paper(&self) -> Option<&PaperSpec> {
        match self {
            Media::Page(p) => Some(&p.paper),
            Media::LabelSheet(s) => Some(&s.paper),
            Media::Tape(_) | Media::Label(_) => None,
        }
    }

    /// Returns the direction the media runs in the design view; for a page
    /// or label sheet, from the shape of the paper.
    pub fn orientation(&self) -> Orientation {
        match self {
            Media::Page(PageMedia { paper, .. })
            | Media::LabelSheet(LabelSheetMedia { paper, .. }) => paper.orientation(),
            Media::Tape(TapeMedia { common, .. }) | Media::Label(LabelMedia { common, .. }) => {
                common.orientation
            }
        }
    }

    pub fn resolution(&self) -> u32 {
        match self {
            Media::Page(PageMedia { paper, .. })
            | Media::LabelSheet(LabelSheetMedia { paper, .. }) => paper.resolution,
            Media::Tape(TapeMedia { common, .. }) | Media::Label(LabelMedia { common, .. }) => {
                common.resolution
            }
        }
    }

    /// Returns the material; white paper printed in black for a page or
    /// label sheet.
    pub fn material(&self) -> &Material {
        match self {
            Media::Page(_) | Media::LabelSheet(_) => PaperSpec::material(),
            Media::Tape(TapeMedia { common, .. }) | Media::Label(LabelMedia { common, .. }) => {
                &common.material
            }
        }
    }

    /// Returns the printer system; `None` for generic media and media on
    /// paper.
    pub fn system(&self) -> Option<&System> {
        self.common().and_then(|c| c.system.as_ref())
    }

    /// Returns the attributes checked at print time; none for media on
    /// paper.
    pub fn enforce(&self) -> &Enforce {
        self.common().map_or(&NO_CHECKS, |c| &c.enforce)
    }

    /// Returns the tape variant, `None` for other media.
    pub fn as_tape(&self) -> Option<&TapeMedia> {
        match self {
            Media::Tape(t) => Some(t),
            Media::Label(_) | Media::Page(_) | Media::LabelSheet(_) => None,
        }
    }

    /// Returns the tape variant mutably, `None` for other media.
    pub fn as_tape_mut(&mut self) -> Option<&mut TapeMedia> {
        match self {
            Media::Tape(t) => Some(t),
            Media::Label(_) | Media::Page(_) | Media::LabelSheet(_) => None,
        }
    }

    /// Returns the page variant, `None` for other media.
    pub fn as_page(&self) -> Option<&PageMedia> {
        match self {
            Media::Page(p) => Some(p),
            Media::Tape(_) | Media::Label(_) | Media::LabelSheet(_) => None,
        }
    }

    /// Returns the label sheet variant, `None` for other media.
    pub fn as_label_sheet(&self) -> Option<&LabelSheetMedia> {
        match self {
            Media::LabelSheet(s) => Some(s),
            Media::Tape(_) | Media::Label(_) | Media::Page(_) => None,
        }
    }

    /// Returns the tape of media that tape printers support: horizontal
    /// `brother_ptouch` tape.
    pub fn brother_tape(&self) -> Result<&TapeMedia, ModelError> {
        let Media::Tape(t) = self else {
            return Err(ModelError::UnsupportedMedia(self.type_name()));
        };
        if t.common.orientation != Orientation::Horizontal {
            return Err(ModelError::UnsupportedOrientation(
                t.common.orientation.as_str(),
            ));
        }
        match t.common.system {
            Some(System::BrotherPtouch { .. }) => Ok(t),
            None => Err(ModelError::MissingSystem),
        }
    }

    /// Returns the view axis along the feed.
    pub fn feed_axis(&self) -> Axis {
        self.orientation().feed_axis()
    }

    /// Returns the printable size of the design canvas on a view axis, in
    /// mm. Tape: the printable band across the feed; the length between
    /// the margins along it, `None` for an auto length. Label and page:
    /// the size inside the margins. Label sheet: the size of one label
    /// inside its margins.
    pub fn canvas(&self, axis: Axis) -> Option<f64> {
        match self {
            Media::Tape(t) if axis == self.feed_axis() => t.fixed_content_length(),
            Media::Tape(t) => Some(t.printable.size),
            Media::Label(l) => Some(l.inner(axis)),
            Media::Page(p) => Some(p.inner(axis)),
            Media::LabelSheet(s) => Some(s.usable_size(axis)),
        }
    }

    /// Returns the printable size across the feed in mm; conversions
    /// between media scale the layout by its ratio.
    pub fn printable_across(&self) -> f64 {
        let across = match self.feed_axis() {
            Axis::X => Axis::Y,
            Axis::Y => Axis::X,
        };
        match self {
            Media::Tape(t) => t.printable.size,
            Media::Label(l) => l.inner(across),
            Media::Page(p) => p.inner(across),
            Media::LabelSheet(s) => s.usable_size(across),
        }
    }

    /// Returns the label length along the feed for content of `extent` mm,
    /// margins included. A label's or page's length is its size along the
    /// feed, a label sheet's that of one label.
    pub fn length_for(&self, extent: f64) -> f64 {
        match self {
            Media::Tape(t) => t.length_for(extent),
            Media::Label(_) | Media::Page(_) | Media::LabelSheet(_) => self
                .fixed_length()
                .expect("labels, pages and label sheets have a fixed length"),
        }
    }

    /// Returns the length along the feed when it does not depend on the
    /// content.
    pub fn fixed_length(&self) -> Option<f64> {
        match self {
            Media::Tape(t) => match t.length {
                LabelLength::Fixed(v) => Some(v),
                LabelLength::Auto { .. } => None,
            },
            Media::Label(l) => Some(l.outer(self.feed_axis())),
            Media::Page(p) => Some(p.paper.outer(self.feed_axis())),
            Media::LabelSheet(s) => Some(s.label_size(self.feed_axis())),
        }
    }

    /// Returns the blank space before the canvas along the feed: the
    /// leading margin of a tape, the margin on the feed's start side of a
    /// label, page or one label of a sheet.
    pub fn leading(&self) -> f64 {
        let margins = match self {
            Media::Tape(t) => return t.margins.leading,
            Media::Label(l) => &l.margins,
            Media::Page(p) => &p.margins,
            Media::LabelSheet(s) => &s.label_margins,
        };
        match self.feed_axis() {
            Axis::X => margins.left,
            Axis::Y => margins.top,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tape::{Color, MaterialType};

    #[test]
    fn default_media_is_brother_tape() {
        let m = Media::default();
        let t = m.brother_tape().unwrap();
        assert_eq!((t.size, t.printable.size), (12.0, 9.87));
        assert!(t.half_cut());
    }

    #[test]
    fn page_media() {
        let a4 = PageSize::from_pwg("iso_a4_210x297mm").unwrap();
        let m = Media::page(a4);
        let p = m.as_page().unwrap();
        assert_eq!((p.paper.width, p.paper.height), (210.0, 297.0));
        assert_eq!(p.margins, Padding::uniform(5.0));
        assert_eq!(m.type_name(), "page");
        assert_eq!(m.resolution(), 300);
        assert_eq!(m.orientation(), Orientation::Vertical);
        assert_eq!(m.system(), None);
        assert_eq!(m.enforce(), &Enforce::none());
        assert_eq!(m.material().r#type, MaterialType::Paper);
        assert_eq!(m.fixed_length(), Some(297.0));
        assert_eq!(m.length_for(0.0), 297.0);
        assert_eq!(m.canvas(Axis::X), Some(200.0));
        assert_eq!(m.printable_across(), 200.0);
        assert_eq!(m.leading(), 5.0);
        assert!(m.common().is_none());

        let json = serde_json::to_value(&m).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"type": "page", "width": 210.0, "height": 297.0,
                "margins": {"left": 5.0, "right": 5.0, "top": 5.0, "bottom": 5.0},
                "resolution": 300, "output": "vector"})
        );
        assert_eq!(serde_json::from_value::<Media>(json).unwrap(), m);
        let short: Media = serde_json::from_value(
            serde_json::json!({"type": "page", "width": 210, "height": 297}),
        )
        .unwrap();
        assert_eq!(short, m);
        let raster: Media = serde_json::from_value(
            serde_json::json!({"type": "page", "width": 210, "height": 297, "output": "raster"}),
        )
        .unwrap();
        assert_eq!(raster.as_page().unwrap().paper.output, PageOutput::Raster);
        assert!(
            serde_json::from_value::<Media>(serde_json::json!(
                {"type": "page", "width": 210, "height": 297, "output": "pdf"}
            ))
            .is_err()
        );
        assert!(
            serde_json::from_value::<Media>(serde_json::json!(
                {"type": "page", "width": 210, "height": 297, "orientation": "vertical"}
            ))
            .is_err()
        );

        let landscape = Media::Page(PageMedia::new(297.0, 210.0, Padding::default(), 600));
        assert_eq!(landscape.orientation(), Orientation::Horizontal);
        assert_eq!(landscape.fixed_length(), Some(297.0));
        let square = PaperSpec::new(100.0, 100.0, 300);
        assert_eq!(square.orientation(), Orientation::Vertical);
    }

    #[test]
    fn turning_a_page_keeps_the_sheet_edges() {
        let margins = Padding {
            left: 1.0,
            right: 2.0,
            top: 3.0,
            bottom: 4.0,
        };
        let portrait = PageMedia::new(210.0, 297.0, margins, 300);
        let landscape = portrait.turned();
        let turned = Padding {
            left: 3.0,
            right: 4.0,
            top: 2.0,
            bottom: 1.0,
        };
        assert_eq!(landscape, PageMedia::new(297.0, 210.0, turned, 300));
        assert_eq!(landscape.turned(), portrait);
        let square = PageMedia::new(100.0, 100.0, margins, 300);
        assert_eq!(square.turned(), square);

        assert_eq!(portrait.paper.design_margins(&margins), margins);
        assert_eq!(portrait.paper.portrait_margins(&margins), margins);
        assert_eq!(landscape.paper.design_margins(&margins), turned);
        assert_eq!(landscape.paper.portrait_margins(&turned), margins);
    }

    #[test]
    fn mismatches_respect_flags() {
        let target = Cassette::laminated(12.0, Color::White, Color::Black);
        let loaded = Cassette::laminated(12.0, Color::Yellow, Color::Black);
        let p = crate::pt_p750w();
        let strict = Enforce::default();
        assert_eq!(strict.mismatches(&p, &target, &loaded).len(), 1);
        let mut relaxed = Enforce::default();
        relaxed.material.color = false;
        assert!(relaxed.mismatches(&p, &target, &loaded).is_empty());
        let wide = Cassette::laminated(24.0, Color::White, Color::Black);
        assert!(matches!(
            relaxed.mismatches(&p, &target, &wide)[0],
            TapeMismatch::Size { .. }
        ));
        relaxed.size = false;
        assert!(relaxed.mismatches(&p, &target, &wide).is_empty());
    }

    #[test]
    fn mismatch_levels() {
        let p = crate::pt_p750w();
        let target = Cassette::laminated(12.0, Color::Yellow, Color::Black);
        let strict = Enforce::default();
        let relaxed = Enforce {
            size: true,
            ..Enforce::none()
        };
        let overridable = |r: &Enforce, target: &Cassette, loaded: &Cassette| {
            r.mismatches(&p, target, loaded)
                .iter()
                .map(TapeMismatch::is_overridable)
                .collect::<Vec<_>>()
        };
        let with_type = |r#type, size, color, text_color| Cassette {
            size,
            material: Material {
                r#type,
                color,
                text_color,
            },
        };

        // Material and colours: overridable, and only when enforced.
        let fabric = with_type(MaterialType::Fabric, 12.0, Color::White, Color::Red);
        assert_eq!(overridable(&strict, &target, &fabric), [true, true, true]);
        assert!(relaxed.mismatches(&p, &target, &fabric).is_empty());
        assert_eq!(
            strict.mismatches(&p, &target, &fabric)[1].to_string(),
            "Expected yellow tape, loaded white"
        );

        // Print width: refused.
        let narrow = Cassette::laminated(9.0, Color::Yellow, Color::Black);
        assert_eq!(overridable(&relaxed, &target, &narrow), [false]);

        // HS 17.7 mm prints 106 pins, 18 mm tape 112: another print width.
        let tube = |r#type, size| with_type(r#type, size, Color::White, Color::Black);
        let t18 = Cassette::laminated(18.0, Color::White, Color::Black);
        assert!(matches!(
            relaxed.mismatches(&p, &t18, &tube(MaterialType::HeatShrink, 17.7))[..],
            [TapeMismatch::Size { .. }]
        ));
        // HS 2:1 23.6 mm and 24 mm tape share pins 0..128: only the
        // material differs, and only when enforced.
        let t24 = Cassette::laminated(24.0, Color::White, Color::Black);
        let hs24 = tube(MaterialType::HeatShrink, 23.6);
        assert!(relaxed.mismatches(&p, &t24, &hs24).is_empty());
        assert_eq!(overridable(&strict, &t24, &hs24), [true]);
        // HS 3:1 11.2 mm prints like 9 mm tape.
        let t9 = Cassette::laminated(9.0, Color::White, Color::Black);
        assert!(
            relaxed
                .mismatches(&p, &t9, &tube(MaterialType::HeatShrink3To1, 11.2))
                .is_empty()
        );
    }
}
