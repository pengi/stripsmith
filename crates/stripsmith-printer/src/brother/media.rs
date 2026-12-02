//! Tape geometry and length limits (manual section 2.3, pp. 13–21).

use stripsmith_model::{TapeFamily, widths_match};

/// Print head pins (p. 20, "Total number of pins: 128pin").
pub const HEAD_PINS: usize = 128;

/// Bytes per raster line, for every tape width (p. 20 table, last column).
pub const RASTER_LINE_BYTES: usize = HEAD_PINS / 8;

/// Resolution across the tape and, in normal mode, along it (p. 13).
pub const DPI: u32 = 180;

/// Resolution along the tape in high-resolution mode (p. 13, "180 dpi high,
/// 360 dpi wide").
pub const HIGH_RES_FEED_DPI: u32 = 360;

/// Feed margin limits set with `ESC i d` (p. 17), in dots along the tape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarginLimits {
    pub min_dots: u16,
    pub max_dots: u16,
    /// "Minimum margin setting with no precut (unrelated to driver)", 24.3 mm.
    pub min_no_precut_dots: u16,
}

pub const MARGIN_NORMAL: MarginLimits = MarginLimits {
    min_dots: 14,
    max_dots: 900,
    min_no_precut_dots: 172,
};
pub const MARGIN_HIGH_RES: MarginLimits = MarginLimits {
    min_dots: 28,
    max_dots: 1800,
    min_no_precut_dots: 344,
};

/// Label length limits (p. 18), in dots along the tape. The minimum covers
/// "2 mm margins × 2 + minimum print area".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LengthLimits {
    pub min_dots: u32,
    pub max_dots: u32,
}

pub const LENGTH_TZE_NORMAL: LengthLimits = LengthLimits {
    min_dots: 31,
    max_dots: 7086,
};
pub const LENGTH_TZE_HIGH_RES: LengthLimits = LengthLimits {
    min_dots: 60,
    max_dots: 14172,
};
pub const LENGTH_HEAT_SHRINK: LengthLimits = LengthLimits {
    min_dots: 31,
    max_dots: 3543,
};

/// Shortest piece of tape the printer feeds out, in 0.1 mm (p. 18: cutter
/// position makes any label of 24.5 mm or less come out as 24.5 mm).
pub const MIN_FED_TAPE_TENTH_MM: u32 = 245;

/// Geometry of one tape width (p. 14 table and p. 20/21 pin tables).
///
/// The model's device profile ([`stripsmith_model::pt_p750w`]) is the
/// geometry the driver uses; these tables keep the manual's media IDs and
/// dot columns and a test checks them equal to the profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TapeGeometry {
    /// Width code of status byte 10 (p. 27) and `ESC i z` n3 (p. 32); 0
    /// where unknown. The manual lists codes for TZe tape only.
    pub status_width_mm: u8,
    pub name: &'static str,
    /// Media family: flat tape or one of the tube ratios.
    pub family: TapeFamily,
    /// Nominal width in 0.1 mm (177 for HS 17.7 mm).
    pub width_tenth_mm: u16,
    /// Media ID from the p. 14/15 tables.
    pub media_id: u16,
    /// Tape width in dots (column 1).
    pub width_dots: u16,
    /// Print area width in dots (column 3).
    pub print_area_dots: u16,
    /// Width offset in dots (column 5).
    pub width_offset_dots: u16,
    /// Head pins before the print area, counted from pin 0 (p. 20).
    pub left_margin_pins: u16,
}

impl TapeGeometry {
    /// Returns the pins after the print area (equal to the left margin in
    /// every row of the manual's tables).
    pub fn right_margin_pins(&self) -> u16 {
        HEAD_PINS as u16 - self.left_margin_pins - self.print_area_dots
    }

    /// Returns the nominal width in mm.
    pub fn width_mm(&self) -> f64 {
        f64::from(self.width_tenth_mm) / 10.0
    }
}

#[allow(clippy::too_many_arguments)]
const fn tape(
    status_width_mm: u8,
    name: &'static str,
    family: TapeFamily,
    width_tenth_mm: u16,
    media_id: u16,
    width_dots: u16,
    print_area_dots: u16,
    width_offset_dots: u16,
    left_margin_pins: u16,
) -> TapeGeometry {
    TapeGeometry {
        status_width_mm,
        name,
        family,
        width_tenth_mm,
        media_id,
        width_dots,
        print_area_dots,
        width_offset_dots,
        left_margin_pins,
    }
}

const TZE: TapeFamily = TapeFamily::Tape;
const HS2: TapeFamily = TapeFamily::HeatShrink2To1;
const HS3: TapeFamily = TapeFamily::HeatShrink3To1;

/// TZe laminated and non-laminated tape (p. 14, p. 20).
pub const TZE_TAPES: [TapeGeometry; 6] = [
    tape(4, "3.5 mm", TZE, 35, 263, 24, 24, 0, 52),
    tape(6, "6 mm", TZE, 60, 257, 42, 32, 5, 48),
    tape(9, "9 mm", TZE, 90, 258, 64, 50, 7, 39),
    tape(12, "12 mm", TZE, 120, 259, 84, 70, 7, 29),
    tape(18, "18 mm", TZE, 180, 260, 128, 112, 8, 8),
    tape(24, "24 mm", TZE, 240, 261, 170, 128, 21, 0),
];

/// Heat-shrink tube (p. 15, p. 21). IDs 415–419 are HS 2:1 (media type 11h),
/// 420–423 are HS 3:1 (media type 17h).
///
/// The manual gives no status width code for tubes. An HSe-241 (HS 2:1
/// 17.7 mm) reports code 18 over SNMP (plan.md "Cassette detection over
/// SNMP"), the only verified code; the others are 0 (unknown), so the
/// driver leaves the `ESC i z` width unchecked for them.
pub const HEAT_SHRINK_TUBES: [TapeGeometry; 9] = [
    tape(0, "HS 5.8 mm", HS2, 58, 415, 40, 28, 6, 50),
    tape(0, "HS 8.8 mm", HS2, 88, 416, 62, 48, 8, 40),
    tape(0, "HS 11.7 mm", HS2, 117, 417, 82, 66, 8, 31),
    tape(18, "HS 17.7 mm", HS2, 177, 418, 126, 106, 10, 11),
    tape(0, "HS 23.6 mm", HS2, 236, 419, 168, 128, 20, 0),
    tape(0, "HS 5.2 mm", HS3, 52, 420, 36, 20, 8, 54),
    tape(0, "HS 9.0 mm", HS3, 90, 421, 64, 44, 10, 42),
    tape(0, "HS 11.2 mm", HS3, 112, 422, 80, 50, 15, 39),
    tape(0, "HS 21.0 mm", HS3, 210, 423, 148, 120, 14, 4),
];

/// Looks up TZe geometry by the width code of status byte 10.
pub fn tze_by_status_width(width_mm: u8) -> Option<&'static TapeGeometry> {
    TZE_TAPES.iter().find(|t| t.status_width_mm == width_mm)
}

/// Looks up the geometry of a family and nominal width.
pub fn geometry(family: TapeFamily, width_mm: f64) -> Option<&'static TapeGeometry> {
    TZE_TAPES
        .iter()
        .chain(HEAT_SHRINK_TUBES.iter())
        .find(|t| t.family == family && widths_match(t.width_mm(), width_mm))
}

/// Resolves a tube from its family and the status width code: the tube
/// whose nominal width equals `hint_mm` (IPP `media-ready`, exact) if any,
/// else the tube nearest to the code. Tube codes are verified for HS 2:1
/// 17.7 mm only (code 18); the nearest-width rule covers the others.
pub fn tube_by_status_width(
    family: TapeFamily,
    width_code: u8,
    hint_mm: Option<f64>,
) -> Option<&'static TapeGeometry> {
    let tubes = || HEAT_SHRINK_TUBES.iter().filter(move |t| t.family == family);
    if let Some(t) = hint_mm.and_then(|h| tubes().find(|t| widths_match(t.width_mm(), h))) {
        return Some(t);
    }
    if width_code == 0 {
        return None;
    }
    let code_tenths = i32::from(width_code) * 10;
    tubes().min_by_key(|t| (i32::from(t.width_tenth_mm) - code_tenths).abs())
}

/// Converts millimetres to dots at `dpi`, rounded to nearest.
pub fn mm_to_dots(mm: f64, dpi: u32) -> u32 {
    (mm * f64::from(dpi) / 25.4).round() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_tables_fill_the_head() {
        for t in TZE_TAPES.iter().chain(HEAT_SHRINK_TUBES.iter()) {
            assert_eq!(t.right_margin_pins(), t.left_margin_pins, "{}", t.name);
        }
    }

    #[test]
    fn margin_limits_match_mm() {
        assert_eq!(mm_to_dots(2.0, DPI), u32::from(MARGIN_NORMAL.min_dots));
        assert_eq!(
            mm_to_dots(2.0, HIGH_RES_FEED_DPI),
            u32::from(MARGIN_HIGH_RES.min_dots)
        );
        assert_eq!(mm_to_dots(127.0, DPI), u32::from(MARGIN_NORMAL.max_dots));
    }

    #[test]
    fn tables_equal_model_profile() {
        let p = stripsmith_model::pt_p750w();
        let mut seen = 0;
        for t in TZE_TAPES.iter().chain(HEAT_SHRINK_TUBES.iter()) {
            let m = p
                .tape_geometry(t.family, t.width_mm())
                .unwrap_or_else(|| panic!("{} missing in profile", t.name));
            assert_eq!(m.pin_offset, u32::from(t.left_margin_pins), "{}", t.name);
            assert_eq!(m.pin_count, u32::from(t.print_area_dots), "{}", t.name);
            // Physical width in the profile is the mm column; dots are
            // rounded from it.
            let dots = (m.physical_width_mm * f64::from(DPI) / 25.4).round();
            assert!((dots - f64::from(t.width_dots)).abs() <= 1.0, "{}", t.name);
            seen += 1;
        }
        let in_profile = p.tape_widths.len() + p.tube_widths.len();
        assert_eq!(seen, in_profile);
        for t in &p.tube_widths {
            let max_dots = mm_to_dots(t.max_length_mm, DPI);
            assert!(max_dots.abs_diff(LENGTH_HEAT_SHRINK.max_dots) <= 1);
        }
    }

    #[test]
    fn tubes_by_status_width() {
        let hs2 = TapeFamily::HeatShrink2To1;
        let hs3 = TapeFamily::HeatShrink3To1;
        assert_eq!(
            tube_by_status_width(hs2, 18, None).unwrap().name,
            "HS 17.7 mm"
        );
        assert_eq!(
            tube_by_status_width(hs2, 18, Some(17.7)).unwrap().media_id,
            418
        );
        // IPP width wins over the code.
        assert_eq!(
            tube_by_status_width(hs2, 18, Some(23.6)).unwrap().media_id,
            419
        );
        assert_eq!(tube_by_status_width(hs3, 9, None).unwrap().media_id, 421);
        assert_eq!(tube_by_status_width(hs2, 0, None), None);
        assert_eq!(tube_by_status_width(TapeFamily::Tape, 18, None), None);
        assert_eq!(geometry(hs3, 9.0).unwrap().print_area_dots, 44);
        assert_eq!(geometry(TapeFamily::Tape, 9.0).unwrap().print_area_dots, 50);
    }

    #[test]
    fn lookup_by_status_width() {
        assert_eq!(tze_by_status_width(4).unwrap().name, "3.5 mm");
        assert_eq!(tze_by_status_width(24).unwrap().print_area_dots, 128);
        assert!(tze_by_status_width(0).is_none());
        assert!(tze_by_status_width(36).is_none());
    }
}
