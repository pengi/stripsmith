//! Media of a template: the tape or label the design is laid out on, its
//! direction in the design view, resolution, material, printer system and
//! the attributes checked against the loaded media at print time.
//!
//! `width` and `height` always mean horizontal and vertical in the design
//! view. Tape is orientation-neutral: `size` runs across the feed and
//! `length` along it.

use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::element::Padding;
use crate::error::ModelError;
use crate::number_or::{NumberOr, number_or_schema};
use crate::placement::Axis;
use crate::profile::{DeviceProfile, floor_mm, format_mm, reference_height_mm};
use crate::tape::{Cassette, Material, TapeMismatch};

/// Resolution of media that state none: the 180 dpi P-touch families
/// (PT-P750W and others).
pub const DEFAULT_RESOLUTION: u32 = 180;

fn default_resolution() -> u32 {
    DEFAULT_RESOLUTION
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
    pub fn none() -> Self {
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

/// Keys shared by every media type.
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

/// Fixed-size die-cut label or page.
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

/// Media the template is designed for.
#[derive(Debug, Clone, PartialEq)]
pub enum Media {
    Tape(TapeMedia),
    Label(LabelMedia),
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
    /// Fixed-size die-cut label or page.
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
            "Media the template is designed for: `tape` (continuous roll) or `label` (fixed-size label or page). Only `tape`, `horizontal`, `brother_ptouch` prints."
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

impl Media {
    /// Returns the `type` name: `tape` or `label`.
    pub fn type_name(&self) -> &'static str {
        match self {
            Media::Tape(_) => "tape",
            Media::Label(_) => "label",
        }
    }

    /// Returns the keys shared by every media type.
    pub fn common(&self) -> &MediaCommon {
        match self {
            Media::Tape(t) => &t.common,
            Media::Label(l) => &l.common,
        }
    }

    /// Returns the keys shared by every media type, mutably.
    pub fn common_mut(&mut self) -> &mut MediaCommon {
        match self {
            Media::Tape(t) => &mut t.common,
            Media::Label(l) => &mut l.common,
        }
    }

    pub fn orientation(&self) -> Orientation {
        self.common().orientation
    }

    pub fn resolution(&self) -> u32 {
        self.common().resolution
    }

    pub fn material(&self) -> &Material {
        &self.common().material
    }

    pub fn system(&self) -> Option<&System> {
        self.common().system.as_ref()
    }

    pub fn enforce(&self) -> &Enforce {
        &self.common().enforce
    }

    /// Returns the tape variant, `None` for a label.
    pub fn as_tape(&self) -> Option<&TapeMedia> {
        match self {
            Media::Tape(t) => Some(t),
            Media::Label(_) => None,
        }
    }

    /// Returns the tape variant mutably, `None` for a label.
    pub fn as_tape_mut(&mut self) -> Option<&mut TapeMedia> {
        match self {
            Media::Tape(t) => Some(t),
            Media::Label(_) => None,
        }
    }

    /// Returns the tape of media that the render and print paths support:
    /// horizontal `brother_ptouch` tape.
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
    /// the margins along it, `None` for an auto length. Label: the size
    /// inside the margins.
    pub fn canvas(&self, axis: Axis) -> Option<f64> {
        match self {
            Media::Tape(t) if axis == self.feed_axis() => t.fixed_content_length(),
            Media::Tape(t) => Some(t.printable.size),
            Media::Label(l) => Some(l.inner(axis)),
        }
    }

    /// Returns the printable size across the feed in mm; conversions
    /// between media scale the layout by its ratio.
    pub fn printable_across(&self) -> f64 {
        match self {
            Media::Tape(t) => t.printable.size,
            Media::Label(l) => l.inner(match self.feed_axis() {
                Axis::X => Axis::Y,
                Axis::Y => Axis::X,
            }),
        }
    }

    /// Returns the label length along the feed for content of `extent` mm,
    /// margins included. A label's length is its size along the feed.
    pub fn length_for(&self, extent: f64) -> f64 {
        match self {
            Media::Tape(t) => t.length_for(extent),
            Media::Label(l) => l.outer(self.feed_axis()),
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
        }
    }

    /// Returns the blank space before the canvas along the feed: the
    /// leading margin of a tape, the margin on the feed's start side of a
    /// label.
    pub fn leading(&self) -> f64 {
        match self {
            Media::Tape(t) => t.margins.leading,
            Media::Label(l) => match self.feed_axis() {
                Axis::X => l.margins.left,
                Axis::Y => l.margins.top,
            },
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
