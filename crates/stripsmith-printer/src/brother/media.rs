//! Media codes of the raster protocol and lookups of the model's tape rows
//! by status width code (manual section 2.3, pp. 13–21, p. 27, p. 32).
//!
//! Geometry, limits and codes per model come from the device profile
//! ([`stripsmith_model::DeviceProfile`]); this module holds what the
//! families share and the per-family `ESC i z` media type coding.

use stripsmith_model::{
    DeviceProfile, MaterialType, PrinterFamily, TapeFamily, TapeWidth, device_profiles,
    widths_match,
};

/// `ESC i z` n2 and status byte 11 for laminated tape on the PT-P750W and
/// PT-H500 families (p. 32); the PT-P900 and PT-E310BT families code flat
/// tape as [`stripsmith_model::RasterProtocol::media_type_tape`] instead.
pub const MEDIA_LAMINATED: u8 = 0x01;
/// Non-laminated tape, PT-P750W and PT-H500 families (p. 32).
pub const MEDIA_NON_LAMINATED: u8 = 0x03;
/// HS 2:1 heat-shrink tube, every family (p. 32).
pub const MEDIA_HEAT_SHRINK_2TO1: u8 = 0x11;
/// HS 3:1 heat-shrink tube, every family (p. 32).
pub const MEDIA_HEAT_SHRINK_3TO1: u8 = 0x17;

/// Returns the `ESC i z` media type code (n2) of a media kind on a model,
/// or `None` where the model's reference defines none.
///
/// - PT-P750W and PT-H500 families: 01h laminated, 03h non-laminated.
/// - PT-P900 family: 00h for laminated and non-laminated tape; 09h in
///   high resolution, which the reference allows on laminated tape only.
/// - PT-E310BT family: 00h laminated (and self-laminating, not offered);
///   09h in high resolution. The reference names no code for non-laminated
///   tape, so it goes unchecked.
/// - Tubes: 11h (HS 2:1), 17h (HS 3:1) everywhere.
pub fn media_type_code(
    profile: &DeviceProfile,
    media: &MaterialType,
    high_res: bool,
) -> Option<u8> {
    let protocol = &profile.protocol;
    let flat = || match (high_res, protocol.media_type_high_res) {
        (true, Some(code)) => code,
        _ => protocol.media_type_tape,
    };
    match media {
        MaterialType::Laminated => Some(match profile.family {
            PrinterFamily::P750w | PrinterFamily::H500 => MEDIA_LAMINATED,
            PrinterFamily::P900 | PrinterFamily::E3e5 => flat(),
        }),
        MaterialType::NonLaminated => match profile.family {
            PrinterFamily::P750w | PrinterFamily::H500 => Some(MEDIA_NON_LAMINATED),
            PrinterFamily::P900 => Some(flat()),
            PrinterFamily::E3e5 => None,
        },
        MaterialType::HeatShrink => Some(MEDIA_HEAT_SHRINK_2TO1),
        MaterialType::HeatShrink3To1 => Some(MEDIA_HEAT_SHRINK_3TO1),
        _ => None,
    }
}

/// Returns the status media type code (byte 11) of a tube family, which a
/// model must list to take that tube.
pub fn tube_status_media_type(family: TapeFamily) -> Option<u8> {
    match family {
        TapeFamily::Tape => None,
        TapeFamily::HeatShrink2To1 => Some(MEDIA_HEAT_SHRINK_2TO1),
        TapeFamily::HeatShrink3To1 => Some(MEDIA_HEAT_SHRINK_3TO1),
    }
}

/// Looks up the flat tape row of a status width code (byte 10). Without a
/// profile, the first model of the printer tables that has the code
/// answers: flat tape codes agree across all families (3.5 mm reports 4).
pub fn tape_by_status_width(profile: Option<&DeviceProfile>, code: u8) -> Option<TapeWidth> {
    let find = |p: &DeviceProfile| {
        p.tape_widths
            .iter()
            .find(|t| t.status_width_code == Some(code))
            .cloned()
    };
    match profile {
        Some(p) => find(p),
        None => device_profiles().iter().find_map(find),
    }
}

/// Resolves a tube of a model from its family and the status width code:
/// the tube whose nominal width equals `hint_mm` (IPP `media-ready`, exact)
/// if any, else the only tube whose row has the code, else the tube nearest
/// to the code in mm. Codes are whole millimetres (HS 17.7 mm reports 18);
/// rows without a confirmed code rely on the nearest-width rule.
pub fn tube_by_status_width(
    profile: &DeviceProfile,
    family: TapeFamily,
    width_code: u8,
    hint_mm: Option<f64>,
) -> Option<&TapeWidth> {
    if family == TapeFamily::Tape {
        return None;
    }
    let tubes = || {
        profile
            .tube_widths
            .iter()
            .filter(move |t| t.family == family)
            .map(|t| &t.geometry)
    };
    if let Some(t) = hint_mm.and_then(|h| tubes().find(|t| widths_match(t.width_mm, h))) {
        return Some(t);
    }
    if width_code == 0 {
        return None;
    }
    let mut coded = tubes().filter(|t| t.status_width_code == Some(width_code));
    if let (Some(t), None) = (coded.next(), coded.next()) {
        return Some(t);
    }
    let code_mm = f64::from(width_code);
    tubes().min_by(|a, b| {
        (a.width_mm - code_mm)
            .abs()
            .total_cmp(&(b.width_mm - code_mm).abs())
    })
}

/// Converts millimetres to dots at `dpi`, rounded to nearest.
pub fn mm_to_dots(mm: f64, dpi: u32) -> u32 {
    (mm * f64::from(dpi) / 25.4).round() as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::{device_profile, pt_p750w};

    fn profile(id: &str) -> DeviceProfile {
        device_profile(id).unwrap()
    }

    #[test]
    fn margin_limits_match_mm() {
        let p = pt_p750w();
        let l = p.protocol.limits;
        assert_eq!(mm_to_dots(2.0, p.dpi_x), l.margin.min);
        assert_eq!(
            mm_to_dots(2.0, p.high_res_dpi_x.unwrap()),
            l.margin_high_res.unwrap().min
        );
        assert_eq!(mm_to_dots(127.0, p.dpi_x), l.margin.max);
        // PT-P900 family: 1 mm minimum at 360 dpi (PT-P900 reference p. 5).
        let p = profile("brother-pt-p950nw");
        assert_eq!(mm_to_dots(1.0, p.dpi_x), p.protocol.limits.margin.min);
        assert_eq!(mm_to_dots(127.0, p.dpi_x), p.protocol.limits.margin.max);
    }

    #[test]
    fn media_codes_per_family() {
        let lam = MaterialType::Laminated;
        let non = MaterialType::NonLaminated;
        let p750 = pt_p750w();
        let h500 = profile("brother-pt-h500");
        let p950 = profile("brother-pt-p950nw");
        let e560 = profile("brother-pt-e560bt");
        assert_eq!(media_type_code(&p750, &lam, false), Some(0x01));
        assert_eq!(media_type_code(&p750, &lam, true), Some(0x01));
        assert_eq!(media_type_code(&p750, &non, false), Some(0x03));
        assert_eq!(media_type_code(&h500, &non, false), Some(0x03));
        assert_eq!(media_type_code(&p950, &lam, false), Some(0x00));
        assert_eq!(media_type_code(&p950, &lam, true), Some(0x09));
        assert_eq!(media_type_code(&p950, &non, false), Some(0x00));
        assert_eq!(media_type_code(&e560, &lam, true), Some(0x09));
        assert_eq!(media_type_code(&e560, &non, false), None);
        for p in [&p750, &h500, &p950, &e560] {
            assert_eq!(
                media_type_code(p, &MaterialType::HeatShrink, false),
                Some(0x11)
            );
            assert_eq!(
                media_type_code(p, &MaterialType::HeatShrink3To1, false),
                Some(0x17)
            );
            assert_eq!(media_type_code(p, &MaterialType::Satin, false), None);
        }
    }

    #[test]
    fn tubes_by_status_width() {
        let hs2 = TapeFamily::HeatShrink2To1;
        let hs3 = TapeFamily::HeatShrink3To1;
        let p = pt_p750w();
        let id = |t: Option<&TapeWidth>| t.map(|t| t.media_id);
        assert_eq!(id(tube_by_status_width(&p, hs2, 18, None)), Some(418));
        assert_eq!(id(tube_by_status_width(&p, hs2, 18, Some(17.7))), Some(418));
        // IPP width wins over the code.
        assert_eq!(id(tube_by_status_width(&p, hs2, 18, Some(23.6))), Some(419));
        assert_eq!(id(tube_by_status_width(&p, hs2, 12, None)), Some(417));
        assert_eq!(id(tube_by_status_width(&p, hs3, 9, None)), Some(421));
        assert_eq!(tube_by_status_width(&p, hs2, 0, None), None);
        assert_eq!(tube_by_status_width(&p, TapeFamily::Tape, 18, None), None);
        // PT-P900 family: HS 2:1 codes from its reference; HS 3:1 31 mm by
        // nearest width.
        let p = profile("brother-pt-p950nw");
        assert_eq!(id(tube_by_status_width(&p, hs2, 9, None)), Some(416));
        assert_eq!(id(tube_by_status_width(&p, hs3, 31, None)), Some(424));
        // PT-E310BT family: HS 3:1 5.2 mm reports 5.
        let p = profile("brother-pt-e560bt");
        assert_eq!(id(tube_by_status_width(&p, hs3, 5, None)), Some(420));
    }

    #[test]
    fn lookup_by_status_width() {
        let p = pt_p750w();
        let w = |p: Option<&DeviceProfile>, c| tape_by_status_width(p, c).map(|t| t.width_mm);
        assert_eq!(w(Some(&p), 4), Some(3.5));
        assert_eq!(tape_by_status_width(Some(&p), 24).unwrap().pin_count, 128);
        assert_eq!(w(Some(&p), 0), None);
        assert_eq!(w(Some(&p), 36), None);
        let p950 = profile("brother-pt-p950nw");
        assert_eq!(
            tape_by_status_width(Some(&p950), 36).unwrap().pin_count,
            454
        );
        assert_eq!(w(None, 4), Some(3.5));
        assert_eq!(w(None, 36), Some(36.0));
        assert_eq!(w(None, 7), None);
    }
}
