//! Loaded cassette from a status block (pp. 27–30) in model terms.
//!
//! Over Wi-Fi the PT-P750W never answers `ESC i S`, but SNMP serves the
//! same 32-byte block (plan.md "Cassette detection over SNMP"). Codes the
//! model has no variant for map to `Other` with the manual's name, so no
//! code is lost. Widths resolve through the tape rows of the reporting
//! model's profile.

use stripsmith_model::{Cassette, Color, DeviceProfile, Material, MaterialType, TapeFamily};

use super::media;
use super::status::{MediaType, Status, TapeColour, TextColour};

/// Maps a status media type (byte 11, p. 27) to a material type. `None`
/// for no media and incompatible tape: neither holds a usable tape.
pub fn media_kind(m: MediaType) -> Option<MaterialType> {
    match m {
        MediaType::NoMedia | MediaType::Incompatible => None,
        MediaType::LaminatedTape => Some(MaterialType::Laminated),
        MediaType::NonLaminatedTape => Some(MaterialType::NonLaminated),
        MediaType::FabricTape => Some(MaterialType::Fabric),
        MediaType::FlexibleIdTape => Some(MaterialType::FlexibleId),
        MediaType::SatinTape => Some(MaterialType::Satin),
        MediaType::HeatShrink2to1 => Some(MaterialType::HeatShrink),
        MediaType::HeatShrink3to1 => Some(MaterialType::HeatShrink3To1),
        MediaType::FleTape | MediaType::SelfLaminatingTape => {
            Some(MaterialType::Other(m.name().to_lowercase()))
        }
        MediaType::Unknown(c) => Some(MaterialType::Other(format!("media type {c:02X}h"))),
    }
}

/// Returns the profile whose tape rows describe a status block: the
/// reporting model's (byte 4), else `fallback`, the configured model.
pub fn profile_for(status: &Status, fallback: Option<&DeviceProfile>) -> Option<DeviceProfile> {
    status.model.profile().or_else(|| fallback.cloned())
}

fn other(name: &str) -> Color {
    Color::Other(name.to_lowercase())
}

/// Maps a status tape colour (byte 24, pp. 29–30) to a model colour.
///
/// Colours use the names of the built-in tape list, so a detected tape
/// matches its catalogue product: the (S) pastels appear there as plain
/// "Berry Pink", "Light Gray" and "Lime Green". The (D) and (F) variants
/// have no catalogue counterpart and stay distinct as `Other` with the
/// manual's name. The tube and Flex. ID whites and yellow map to the plain
/// colour: the media kind carries the difference.
pub fn tape_color(c: TapeColour) -> Color {
    match c {
        TapeColour::White | TapeColour::WhiteHeatShrink | TapeColour::WhiteFlexId => Color::White,
        TapeColour::Clear | TapeColour::ClearWhiteText => Color::Clear,
        TapeColour::Red => Color::Red,
        TapeColour::Blue => Color::Blue,
        TapeColour::Yellow | TapeColour::YellowFlexId => Color::Yellow,
        TapeColour::Green => Color::Green,
        TapeColour::Black => Color::Black,
        TapeColour::MatteWhite => Color::MatteWhite,
        TapeColour::MatteClear => Color::MatteClear,
        TapeColour::MatteSilver => Color::MatteSilver,
        TapeColour::SatinGold => Color::SatinGold,
        TapeColour::SatinSilver => Color::SatinSilver,
        TapeColour::FluorescentOrange => Color::FluorescentOrange,
        TapeColour::FluorescentYellow => Color::FluorescentYellow,
        TapeColour::BerryPinkS => Color::from_name("berry pink"),
        TapeColour::LightGrayS => Color::from_name("light gray"),
        TapeColour::LimeGreenS => Color::LimeGreen,
        TapeColour::Unknown(code) => Color::Other(format!("tape colour {code:02X}h")),
        named => other(named.name()),
    }
}

/// Maps a status text colour (byte 25, p. 30) to a model colour.
pub fn text_color(c: TextColour) -> Color {
    match c {
        TextColour::White => Color::White,
        TextColour::Red => Color::Red,
        TextColour::Blue => Color::Blue,
        TextColour::Black => Color::Black,
        TextColour::Gold => Color::Gold,
        TextColour::Unknown(code) => Color::Other(format!("text colour {code:02X}h")),
        named => other(named.name()),
    }
}

/// Returns the nominal width of the loaded tape on a model, or `None` when
/// the code matches no width of the family.
///
/// Flat tape: the code is the width in mm, 3.5 mm tape reports 4 (p. 27);
/// a code without a row reads as mm. Tubes: see
/// [`media::tube_by_status_width`]; without a profile no tube resolves.
/// `hint_mm` is the exact width from IPP `media-ready`, if known.
pub fn width_mm(
    profile: Option<&DeviceProfile>,
    family: TapeFamily,
    width_code: u8,
    hint_mm: Option<f64>,
) -> Option<f64> {
    if width_code == 0 {
        return None;
    }
    match family {
        TapeFamily::Tape => Some(
            media::tape_by_status_width(profile, width_code)
                .map_or(f64::from(width_code), |t| t.width_mm),
        ),
        tube => profile
            .and_then(|p| media::tube_by_status_width(p, tube, width_code, hint_mm))
            .map(|t| t.width_mm),
    }
}

/// Returns the cassette a status block describes, with widths from `profile`
/// (see [`profile_for`]). `None` without media, with incompatible tape,
/// with the "No media" error bit, or with an unknown width.
pub fn loaded_tape(
    status: &Status,
    profile: Option<&DeviceProfile>,
    hint_mm: Option<f64>,
) -> Option<Cassette> {
    // Error information 1, bit 0: no media (p. 26).
    if status.error1 & 0x01 != 0 {
        return None;
    }
    let mut media = media_kind(status.media_type)?;
    // Flex. ID cassettes report a media type the manual does not name for
    // them; their own tape colour codes (90h, 91h) identify them.
    if matches!(
        status.tape_colour,
        TapeColour::WhiteFlexId | TapeColour::YellowFlexId
    ) && media.family() == TapeFamily::Tape
    {
        media = MaterialType::FlexibleId;
    }
    let width_mm = width_mm(profile, media.family(), status.media_width_mm, hint_mm)?;
    Some(Cassette {
        size: width_mm,
        material: Material {
            r#type: media,
            color: tape_color(status.tape_colour),
            text_color: text_color(status.text_colour),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brother::status::STATUS_LEN;
    use stripsmith_model::{device_profile, pt_p750w};

    /// Status blocks read over SNMP (plan.md "Cassette detection over SNMP").
    const TZE_241: [u8; STATUS_LEN] = [
        0x80, 0x20, 0x42, 0x30, 0x68, 0x30, 0x04, 0x00, 0x00, 0x00, 0x12, 0x01, 0x00, 0x00, 0x00,
        0x40, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x08, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00,
    ];

    #[test]
    fn every_colour_code_maps() {
        for code in 0..=255u8 {
            let t = tape_color(TapeColour::from_code(code));
            let x = text_color(TextColour::from_code(code));
            for c in [t, x] {
                if let Color::Other(name) = c {
                    assert!(!name.is_empty(), "{code:02X}h");
                }
            }
        }
        assert_eq!(tape_color(TapeColour::from_code(0x70)), Color::White);
        assert_eq!(
            tape_color(TapeColour::from_code(0x30)),
            Color::Other("blue (d)".into())
        );
        assert_eq!(
            tape_color(TapeColour::from_code(0x77)),
            Color::Other("tape colour 77h".into())
        );
        assert_eq!(text_color(TextColour::from_code(0x0A)), Color::Gold);
        assert_eq!(
            text_color(TextColour::from_code(0xF1)),
            Color::Other("stencil".into())
        );
    }

    #[test]
    fn media_codes() {
        assert_eq!(media_kind(MediaType::from_code(0x00)), None);
        assert_eq!(media_kind(MediaType::from_code(0xFF)), None);
        assert_eq!(
            media_kind(MediaType::from_code(0x11)),
            Some(MaterialType::HeatShrink)
        );
        assert_eq!(
            media_kind(MediaType::from_code(0x17)),
            Some(MaterialType::HeatShrink3To1)
        );
        assert_eq!(
            media_kind(MediaType::from_code(0x05)),
            Some(MaterialType::Other("media type 05h".into()))
        );
        assert_eq!(
            media_kind(MediaType::from_code(0x04)),
            Some(MaterialType::Fabric)
        );
        assert_eq!(
            media_kind(MediaType::from_code(0x14)),
            Some(MaterialType::FlexibleId)
        );
        assert_eq!(
            media_kind(MediaType::from_code(0x15)),
            Some(MaterialType::Satin)
        );
        assert_eq!(
            media_kind(MediaType::from_code(0x13)),
            Some(MaterialType::Other("fle tape".into()))
        );
        assert_eq!(
            media_kind(MediaType::from_code(0x16)),
            Some(MaterialType::Other("self-laminating tape".into()))
        );
    }

    #[test]
    fn widths() {
        let p = pt_p750w();
        let p = Some(&p);
        assert_eq!(width_mm(p, TapeFamily::Tape, 4, None), Some(3.5));
        assert_eq!(width_mm(p, TapeFamily::Tape, 36, None), Some(36.0));
        assert_eq!(width_mm(p, TapeFamily::Tape, 0, Some(9.0)), None);
        assert_eq!(
            width_mm(p, TapeFamily::HeatShrink2To1, 18, None),
            Some(17.7)
        );
        assert_eq!(
            width_mm(p, TapeFamily::HeatShrink2To1, 18, Some(17.7)),
            Some(17.7)
        );
        assert_eq!(width_mm(p, TapeFamily::HeatShrink3To1, 9, None), Some(9.0));
        // PT-P900 family: HS 3:1 31 mm exists there only.
        let p950 = device_profile("brother-pt-p950nw").unwrap();
        assert_eq!(
            width_mm(Some(&p950), TapeFamily::HeatShrink3To1, 31, None),
            Some(31.0)
        );
        assert_eq!(
            width_mm(p, TapeFamily::HeatShrink3To1, 31, None),
            Some(21.0)
        );
        // Without a profile: flat tape still resolves, tubes do not.
        assert_eq!(width_mm(None, TapeFamily::Tape, 4, None), Some(3.5));
        assert_eq!(width_mm(None, TapeFamily::HeatShrink2To1, 18, None), None);
    }

    #[test]
    fn profile_follows_reporting_model() {
        let fallback = device_profile("brother-pt-h500").unwrap();
        let s = Status::decode(&TZE_241).unwrap();
        assert_eq!(profile_for(&s, Some(&fallback)).unwrap().model, "PT-P750W");
        let mut b = TZE_241;
        b[4] = 0x7A;
        let s = Status::decode(&b).unwrap();
        assert_eq!(profile_for(&s, Some(&fallback)).unwrap().model, "PT-H500");
        assert!(profile_for(&s, None).is_none());
        // 36 mm on a PT-P950NW (70h).
        let mut b = TZE_241;
        b[4] = 0x70;
        b[10] = 36;
        let s = Status::decode(&b).unwrap();
        let p = profile_for(&s, None);
        let t = loaded_tape(&s, p.as_ref(), None).unwrap();
        assert_eq!((t.size, t.material.r#type), (36.0, MaterialType::Laminated));
    }

    #[test]
    fn flex_id_colour_sets_media() {
        let mut b = TZE_241;
        b[24] = 0x91;
        let p = pt_p750w();
        let t = loaded_tape(&Status::decode(&b).unwrap(), Some(&p), None).unwrap();
        assert_eq!(
            (t.material.r#type, t.material.color),
            (MaterialType::FlexibleId, Color::Yellow)
        );
        assert_eq!(
            tape_color(TapeColour::from_code(0x50)),
            Color::Other("berry pink".into())
        );
        assert_eq!(tape_color(TapeColour::from_code(0x52)), Color::LimeGreen);
    }

    /// TZe-RW34 on a PT-P750W: satin (15h), wine red (54h), gold (0Ah).
    #[test]
    fn satin_ribbon_matches_catalogue() {
        let mut b = TZE_241;
        (b[10], b[11], b[24], b[25]) = (12, 0x15, 0x54, 0x0A);
        let p = pt_p750w();
        let t = loaded_tape(&Status::decode(&b).unwrap(), Some(&p), None).unwrap();
        let catalogue = stripsmith_model::ProductCatalogue::builtin();
        let rw34 = catalogue.find("TZe-RW34").unwrap();
        assert!(rw34.matches(&t), "{t:?}");
    }

    #[test]
    fn no_media_bit_hides_tape() {
        let p = pt_p750w();
        let tape = |b: &[u8; STATUS_LEN]| loaded_tape(&Status::decode(b).unwrap(), Some(&p), None);
        let mut b = TZE_241;
        assert!(tape(&b).is_some());
        b[8] = 0x01;
        assert!(tape(&b).is_none());
        let mut b = TZE_241;
        b[11] = 0x00;
        assert!(tape(&b).is_none());
    }
}
