use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::profile::format_mm;

/// Widths closer than this count as equal; catalogue widths such as 3.5 mm
/// arrive from JSON and from printer status as slightly different floats.
pub const WIDTH_TOLERANCE_MM: f64 = 0.05;

/// Returns whether two tape widths denote the same nominal width.
pub fn widths_match(a_mm: f64, b_mm: f64) -> bool {
    (a_mm - b_mm).abs() < WIDTH_TOLERANCE_MM
}

/// Tape cassette: nominal size and material. A printer reports the loaded
/// cassette this way; catalogue products and the target of a tape template
/// are described the same way.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Cassette {
    /// Nominal tape size across the feed in mm (e.g. 12).
    pub size: f64,
    #[serde(default)]
    pub material: Material,
}

impl Default for Cassette {
    fn default() -> Self {
        Self::laminated(12.0, Color::White, Color::Black)
    }
}

impl Cassette {
    /// Returns a laminated cassette of tape colour `color` and text colour
    /// `text_color`.
    pub fn laminated(size: f64, color: Color, text_color: Color) -> Self {
        Self {
            size,
            material: Material {
                r#type: MaterialType::Laminated,
                color,
                text_color,
            },
        }
    }

    /// Returns the geometry family of the material.
    pub fn family(&self) -> TapeFamily {
        self.material.r#type.family()
    }

    /// Returns whether both hold the same tape: sizes within rounding,
    /// material equal.
    pub fn same(&self, other: &Cassette) -> bool {
        widths_match(self.size, other.size) && self.material == other.material
    }
}

impl fmt::Display for Cassette {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let m = &self.material;
        write!(
            f,
            "{} mm {}, {} on {}",
            format_mm(self.size),
            m.r#type,
            m.text_color,
            m.color
        )
    }
}

/// Material of the media and the colours it prints in.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Material {
    /// Material type.
    #[serde(default)]
    pub r#type: MaterialType,
    /// Background colour of the media.
    #[serde(default = "Color::white")]
    pub color: Color,
    /// Colour the printer produces (ink of the cassette).
    #[serde(default = "Color::black")]
    pub text_color: Color,
}

impl Default for Material {
    fn default() -> Self {
        Self {
            r#type: MaterialType::default(),
            color: Color::White,
            text_color: Color::Black,
        }
    }
}

/// Material type of the media. The mapping from printer status codes lives
/// in the driver.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MaterialType {
    #[default]
    Laminated,
    NonLaminated,
    Fabric,
    /// Heat-shrink tube, 2:1 ratio.
    HeatShrink,
    /// Heat-shrink tube, 3:1 ratio.
    #[serde(rename = "heat_shrink_3to1")]
    HeatShrink3To1,
    FlexibleId,
    Satin,
    /// Paper labels and pages.
    Paper,
    /// Material without a variant here, by its vendor name.
    Other(String),
}

impl MaterialType {
    /// Returns whether the printer can half cut this media.
    pub fn supports_half_cut(&self) -> bool {
        // TODO(hardware): verify whether FlexibleId and Satin (laminated TZe
        // variants) accept half cut.
        matches!(self, MaterialType::Laminated)
    }

    /// Returns the geometry family of the media: tubes have their own
    /// width tables, every other media uses the tape table.
    pub fn family(&self) -> TapeFamily {
        match self {
            MaterialType::HeatShrink => TapeFamily::HeatShrink2To1,
            MaterialType::HeatShrink3To1 => TapeFamily::HeatShrink3To1,
            _ => TapeFamily::Tape,
        }
    }

    /// Returns whether the media is heat-shrink tube.
    pub fn is_heat_shrink(&self) -> bool {
        self.family() != TapeFamily::Tape
    }
}

/// Media family with its own table of widths and print geometry. HS 3:1
/// 9.0 mm and 9 mm tape share a nominal width but not their pin ranges
/// (manual pp. 14-15, 20-21), so widths are keyed by family and width.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TapeFamily {
    /// Laminated, non-laminated and other flat tapes (TZe).
    #[default]
    Tape,
    /// Heat-shrink tube, 2:1 ratio.
    #[serde(rename = "heat_shrink_2to1")]
    HeatShrink2To1,
    /// Heat-shrink tube, 3:1 ratio.
    #[serde(rename = "heat_shrink_3to1")]
    HeatShrink3To1,
}

impl fmt::Display for TapeFamily {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            TapeFamily::Tape => "flat tape",
            TapeFamily::HeatShrink2To1 => "heat-shrink tube 2:1",
            TapeFamily::HeatShrink3To1 => "heat-shrink tube 3:1",
        })
    }
}

impl fmt::Display for MaterialType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            MaterialType::Laminated => "laminated",
            MaterialType::NonLaminated => "non-laminated",
            MaterialType::Fabric => "fabric",
            MaterialType::HeatShrink => "heat-shrink 2:1",
            MaterialType::HeatShrink3To1 => "heat-shrink 3:1",
            MaterialType::FlexibleId => "flexible ID",
            MaterialType::Satin => "satin",
            MaterialType::Paper => "paper",
            MaterialType::Other(name) => name,
        };
        f.write_str(s)
    }
}

/// Named tape or ink colour. One enum serves both, since cassette tape and
/// ink colours share most names.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Color {
    White,
    Clear,
    Black,
    Red,
    Blue,
    Yellow,
    Green,
    Gold,
    Silver,
    Orange,
    Pink,
    Purple,
    Brown,
    Grey,
    Navy,
    LightBlue,
    LimeGreen,
    FluorescentOrange,
    FluorescentYellow,
    FluorescentGreen,
    FluorescentPink,
    MatteWhite,
    MatteClear,
    MatteSilver,
    SatinGold,
    SatinSilver,
    /// Colour without a variant here, by its vendor name.
    Other(String),
}

impl Color {
    /// Every named variant, for lookups by name.
    pub const NAMED: [Color; 26] = [
        Color::White,
        Color::Clear,
        Color::Black,
        Color::Red,
        Color::Blue,
        Color::Yellow,
        Color::Green,
        Color::Gold,
        Color::Silver,
        Color::Orange,
        Color::Pink,
        Color::Purple,
        Color::Brown,
        Color::Grey,
        Color::Navy,
        Color::LightBlue,
        Color::LimeGreen,
        Color::FluorescentOrange,
        Color::FluorescentYellow,
        Color::FluorescentGreen,
        Color::FluorescentPink,
        Color::MatteWhite,
        Color::MatteClear,
        Color::MatteSilver,
        Color::SatinGold,
        Color::SatinSilver,
    ];

    /// Returns the colour whose display name (`light blue`) or snake_case
    /// name (`light_blue`) equals `name`, ignoring case; any other name
    /// becomes [`Color::Other`] in lowercase (`navy blue`, `pink hearts`).
    pub fn from_name(name: &str) -> Color {
        let key = name.trim().to_lowercase().replace('_', " ");
        Self::NAMED
            .iter()
            .find(|c| c.to_string() == key)
            .cloned()
            .unwrap_or(Color::Other(key))
    }

    fn white() -> Self {
        Color::White
    }

    fn black() -> Self {
        Color::Black
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Color::White => "white",
            Color::Clear => "clear",
            Color::Black => "black",
            Color::Red => "red",
            Color::Blue => "blue",
            Color::Yellow => "yellow",
            Color::Green => "green",
            Color::Gold => "gold",
            Color::Silver => "silver",
            Color::Orange => "orange",
            Color::Pink => "pink",
            Color::Purple => "purple",
            Color::Brown => "brown",
            Color::Grey => "grey",
            Color::Navy => "navy",
            Color::LightBlue => "light blue",
            Color::LimeGreen => "lime green",
            Color::FluorescentOrange => "fluorescent orange",
            Color::FluorescentYellow => "fluorescent yellow",
            Color::FluorescentGreen => "fluorescent green",
            Color::FluorescentPink => "fluorescent pink",
            Color::MatteWhite => "matte white",
            Color::MatteClear => "matte clear",
            Color::MatteSilver => "matte silver",
            Color::SatinGold => "satin gold",
            Color::SatinSilver => "satin silver",
            Color::Other(name) => name,
        };
        f.write_str(s)
    }
}

/// One attribute in which the loaded cassette differs from the target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "attribute", rename_all = "snake_case")]
pub enum TapeMismatch {
    /// Another print width: the size or the material family differs in the
    /// pin table.
    Size {
        expected: f64,
        loaded: f64,
    },
    MaterialType {
        expected: MaterialType,
        loaded: MaterialType,
    },
    Color {
        expected: Color,
        loaded: Color,
    },
    TextColor {
        expected: Color,
        loaded: Color,
    },
}

impl fmt::Display for TapeMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TapeMismatch::Size { expected, loaded } => {
                write!(
                    f,
                    "Expected tape size {} mm, loaded {} mm",
                    format_mm(*expected),
                    format_mm(*loaded)
                )
            }
            TapeMismatch::MaterialType { expected, loaded } => {
                write!(f, "Expected {expected} material, loaded {loaded}")
            }
            TapeMismatch::Color { expected, loaded } => {
                write!(f, "Expected {expected} tape, loaded {loaded}")
            }
            TapeMismatch::TextColor { expected, loaded } => {
                write!(f, "Expected {expected} text colour, loaded {loaded}")
            }
        }
    }
}

impl TapeMismatch {
    /// Returns whether a print may proceed on the loaded tape when the user
    /// accepts the difference. Another print width misplaces the content,
    /// so it never may; material and colours only change the look.
    pub fn is_overridable(&self) -> bool {
        !matches!(self, TapeMismatch::Size { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_serialization() {
        assert_eq!(
            serde_json::to_string(&Color::LightBlue).unwrap(),
            "\"light_blue\""
        );
        assert_eq!(
            serde_json::to_string(&MaterialType::HeatShrink3To1).unwrap(),
            "\"heat_shrink_3to1\""
        );
        let other: Color = serde_json::from_str(r#"{"other":"mint"}"#).unwrap();
        assert_eq!(other, Color::Other("mint".into()));
        assert_eq!(
            serde_json::to_string(&TapeFamily::HeatShrink2To1).unwrap(),
            "\"heat_shrink_2to1\""
        );
    }

    #[test]
    fn colour_names() {
        assert_eq!(Color::from_name("Light Blue"), Color::LightBlue);
        assert_eq!(
            Color::from_name("fluorescent_orange"),
            Color::FluorescentOrange
        );
        assert_eq!(Color::from_name(" Pink "), Color::Pink);
        assert_eq!(
            Color::from_name("Navy Blue"),
            Color::Other("navy blue".into())
        );
        for c in Color::NAMED {
            assert_eq!(Color::from_name(&c.to_string()), c);
        }
    }

    #[test]
    fn media_families() {
        assert_eq!(MaterialType::Laminated.family(), TapeFamily::Tape);
        assert_eq!(MaterialType::Other("x".into()).family(), TapeFamily::Tape);
        assert_eq!(
            MaterialType::HeatShrink.family(),
            TapeFamily::HeatShrink2To1
        );
        assert_eq!(
            MaterialType::HeatShrink3To1.family(),
            TapeFamily::HeatShrink3To1
        );
        assert!(MaterialType::HeatShrink3To1.is_heat_shrink());
        assert!(!MaterialType::NonLaminated.is_heat_shrink());
    }
}
