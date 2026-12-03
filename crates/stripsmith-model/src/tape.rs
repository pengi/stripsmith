use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::profile::DeviceProfile;

/// Widths closer than this count as equal; catalogue widths such as 3.5 mm
/// arrive from JSON and from printer status as slightly different floats.
pub const WIDTH_TOLERANCE_MM: f64 = 0.05;

/// Returns whether two tape widths denote the same nominal width.
pub fn widths_match(a_mm: f64, b_mm: f64) -> bool {
    (a_mm - b_mm).abs() < WIDTH_TOLERANCE_MM
}

/// Tape cassette: nominal width, media and colours.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TapeSpec {
    /// Nominal tape width in mm (e.g. 12.0).
    pub width_mm: f64,
    /// Tape material.
    #[serde(default)]
    pub media: MediaKind,
    /// Background colour of the tape.
    #[serde(default = "Color::white")]
    pub tape_color: Color,
    /// Colour the printer produces (ink of the cassette).
    #[serde(default = "Color::black")]
    pub text_color: Color,
}

impl Default for TapeSpec {
    fn default() -> Self {
        Self::laminated(12.0, Color::White, Color::Black)
    }
}

impl TapeSpec {
    /// Returns a laminated tape spec.
    pub fn laminated(width_mm: f64, tape_color: Color, text_color: Color) -> Self {
        Self {
            width_mm,
            media: MediaKind::Laminated,
            tape_color,
            text_color,
        }
    }
}

impl fmt::Display for TapeSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} mm {}, {} on {}",
            self.width_mm, self.media, self.text_color, self.tape_color
        )
    }
}

/// Tape material. The mapping from printer status codes lives in the driver.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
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
    /// Media without a variant here, by its vendor name.
    Other(String),
}

impl MediaKind {
    /// Returns whether the printer can half cut this media.
    pub fn supports_half_cut(&self) -> bool {
        // TODO(hardware): verify whether FlexibleId and Satin (laminated TZe
        // variants) accept half cut.
        matches!(self, MediaKind::Laminated)
    }

    /// Returns the geometry family of the media: tubes have their own
    /// width tables, every other media uses the tape table.
    pub fn family(&self) -> TapeFamily {
        match self {
            MediaKind::HeatShrink => TapeFamily::HeatShrink2To1,
            MediaKind::HeatShrink3To1 => TapeFamily::HeatShrink3To1,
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

impl fmt::Display for MediaKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            MediaKind::Laminated => "laminated",
            MediaKind::NonLaminated => "non-laminated",
            MediaKind::Fabric => "fabric",
            MediaKind::HeatShrink => "heat-shrink 2:1",
            MediaKind::HeatShrink3To1 => "heat-shrink 3:1",
            MediaKind::FlexibleId => "flexible ID",
            MediaKind::Satin => "satin",
            MediaKind::Other(name) => name,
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

/// Tape attributes a template enforces against the loaded tape. Width is
/// always enforced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Requirements {
    #[serde(default = "yes")]
    pub enforce_media: bool,
    #[serde(default = "yes")]
    pub enforce_tape_color: bool,
    #[serde(default = "yes")]
    pub enforce_text_color: bool,
}

fn yes() -> bool {
    true
}

impl Default for Requirements {
    fn default() -> Self {
        Self {
            enforce_media: true,
            enforce_tape_color: true,
            enforce_text_color: true,
        }
    }
}

/// One attribute in which the loaded tape differs from the target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "attribute", rename_all = "snake_case")]
pub enum TapeMismatch {
    Width {
        expected_mm: f64,
        loaded_mm: f64,
    },
    Media {
        expected: MediaKind,
        loaded: MediaKind,
    },
    TapeColor {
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
            TapeMismatch::Width {
                expected_mm,
                loaded_mm,
            } => write!(
                f,
                "Expected tape width {expected_mm} mm, loaded {loaded_mm} mm"
            ),
            TapeMismatch::Media { expected, loaded } => {
                write!(f, "Expected {expected} media, loaded {loaded}")
            }
            TapeMismatch::TapeColor { expected, loaded } => {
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
    /// so it never may; media and colours only change the look.
    pub fn is_overridable(&self) -> bool {
        !matches!(self, TapeMismatch::Width { .. })
    }
}

impl Requirements {
    /// Returns the attributes in which `loaded` differs from `target` on
    /// `profile`: the print width always (see
    /// [`DeviceProfile::same_print_width`]), media and colours when
    /// enforced. A tube with the print width of a flat tape differs only
    /// in media.
    pub fn mismatches(
        &self,
        profile: &DeviceProfile,
        target: &TapeSpec,
        loaded: &TapeSpec,
    ) -> Vec<TapeMismatch> {
        let mut out = Vec::new();
        if !profile.same_print_width(target, loaded) {
            out.push(TapeMismatch::Width {
                expected_mm: target.width_mm,
                loaded_mm: loaded.width_mm,
            });
        }
        if self.enforce_media && target.media != loaded.media {
            out.push(TapeMismatch::Media {
                expected: target.media.clone(),
                loaded: loaded.media.clone(),
            });
        }
        if self.enforce_tape_color && target.tape_color != loaded.tape_color {
            out.push(TapeMismatch::TapeColor {
                expected: target.tape_color.clone(),
                loaded: loaded.tape_color.clone(),
            });
        }
        if self.enforce_text_color && target.text_color != loaded.text_color {
            out.push(TapeMismatch::TextColor {
                expected: target.text_color.clone(),
                loaded: loaded.text_color.clone(),
            });
        }
        out
    }

    /// Describes the tape to switch to, naming only enforced attributes.
    pub fn describe_target(&self, target: &TapeSpec) -> String {
        let mut s = format!("{} mm", target.width_mm);
        if self.enforce_media {
            s.push_str(&format!(" {}", target.media));
        }
        match (self.enforce_text_color, self.enforce_tape_color) {
            (true, true) => {
                s.push_str(&format!(", {} on {}", target.text_color, target.tape_color))
            }
            (true, false) => s.push_str(&format!(", {} text", target.text_color)),
            (false, true) => s.push_str(&format!(", {} tape", target.tape_color)),
            (false, false) => {}
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mismatches_respect_flags() {
        let target = TapeSpec::laminated(12.0, Color::White, Color::Black);
        let loaded = TapeSpec::laminated(12.0, Color::Yellow, Color::Black);
        let p = crate::pt_p750w();
        let strict = Requirements::default();
        assert_eq!(strict.mismatches(&p, &target, &loaded).len(), 1);
        let relaxed = Requirements {
            enforce_tape_color: false,
            ..Requirements::default()
        };
        assert!(relaxed.mismatches(&p, &target, &loaded).is_empty());
        let wide = TapeSpec::laminated(24.0, Color::White, Color::Black);
        assert!(matches!(
            relaxed.mismatches(&p, &target, &wide)[0],
            TapeMismatch::Width { .. }
        ));
    }

    #[test]
    fn mismatch_levels() {
        let p = crate::pt_p750w();
        let target = TapeSpec::laminated(12.0, Color::Yellow, Color::Black);
        let strict = Requirements::default();
        let relaxed = Requirements {
            enforce_media: false,
            enforce_tape_color: false,
            enforce_text_color: false,
        };
        let overridable = |r: &Requirements, target: &TapeSpec, loaded: &TapeSpec| {
            r.mismatches(&p, target, loaded)
                .iter()
                .map(TapeMismatch::is_overridable)
                .collect::<Vec<_>>()
        };

        // Media and colours: overridable, and only when enforced.
        let fabric = TapeSpec {
            media: MediaKind::Fabric,
            ..TapeSpec::laminated(12.0, Color::White, Color::Red)
        };
        assert_eq!(overridable(&strict, &target, &fabric), [true, true, true]);
        assert!(relaxed.mismatches(&p, &target, &fabric).is_empty());
        assert_eq!(
            strict.mismatches(&p, &target, &fabric)[1].to_string(),
            "Expected yellow tape, loaded white"
        );

        // Print width: refused, whatever the flags.
        let narrow = TapeSpec::laminated(9.0, Color::Yellow, Color::Black);
        assert_eq!(overridable(&relaxed, &target, &narrow), [false]);

        // HS 17.7 mm prints 106 pins, 18 mm tape 112: another print width.
        let tube = |media, width| TapeSpec {
            media,
            ..TapeSpec::laminated(width, Color::White, Color::Black)
        };
        let t18 = TapeSpec::laminated(18.0, Color::White, Color::Black);
        assert!(matches!(
            relaxed.mismatches(&p, &t18, &tube(MediaKind::HeatShrink, 17.7))[..],
            [TapeMismatch::Width { .. }]
        ));
        // HS 2:1 23.6 mm and 24 mm tape share pins 0..128: only the media
        // differs, and only when enforced.
        let t24 = TapeSpec::laminated(24.0, Color::White, Color::Black);
        let hs24 = tube(MediaKind::HeatShrink, 23.6);
        assert!(relaxed.mismatches(&p, &t24, &hs24).is_empty());
        assert_eq!(overridable(&strict, &t24, &hs24), [true]);
        // HS 3:1 11.2 mm prints like 9 mm tape.
        let t9 = TapeSpec::laminated(9.0, Color::White, Color::Black);
        assert!(
            relaxed
                .mismatches(&p, &t9, &tube(MediaKind::HeatShrink3To1, 11.2))
                .is_empty()
        );
    }

    #[test]
    fn colour_serialization() {
        assert_eq!(
            serde_json::to_string(&Color::LightBlue).unwrap(),
            "\"light_blue\""
        );
        assert_eq!(
            serde_json::to_string(&MediaKind::HeatShrink3To1).unwrap(),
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
        assert_eq!(MediaKind::Laminated.family(), TapeFamily::Tape);
        assert_eq!(MediaKind::Other("x".into()).family(), TapeFamily::Tape);
        assert_eq!(MediaKind::HeatShrink.family(), TapeFamily::HeatShrink2To1);
        assert_eq!(
            MediaKind::HeatShrink3To1.family(),
            TapeFamily::HeatShrink3To1
        );
        assert!(MediaKind::HeatShrink3To1.is_heat_shrink());
        assert!(!MediaKind::NonLaminated.is_heat_shrink());
    }
}
