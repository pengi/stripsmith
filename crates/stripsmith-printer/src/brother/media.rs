//! Tape geometry and length limits (manual section 2.3, pp. 13–21).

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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TapeGeometry {
    /// Width code reported in status byte 10 (p. 27); 0 where the manual
    /// gives none (heat-shrink tube).
    pub status_width_mm: u8,
    pub name: &'static str,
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
}

const fn tape(
    status_width_mm: u8,
    name: &'static str,
    media_id: u16,
    width_dots: u16,
    print_area_dots: u16,
    width_offset_dots: u16,
    left_margin_pins: u16,
) -> TapeGeometry {
    TapeGeometry {
        status_width_mm,
        name,
        media_id,
        width_dots,
        print_area_dots,
        width_offset_dots,
        left_margin_pins,
    }
}

/// TZe laminated and non-laminated tape (p. 14, p. 20).
pub const TZE_TAPES: [TapeGeometry; 6] = [
    tape(4, "3.5 mm", 263, 24, 24, 0, 52),
    tape(6, "6 mm", 257, 42, 32, 5, 48),
    tape(9, "9 mm", 258, 64, 50, 7, 39),
    tape(12, "12 mm", 259, 84, 70, 7, 29),
    tape(18, "18 mm", 260, 128, 112, 8, 8),
    tape(24, "24 mm", 261, 170, 128, 21, 0),
];

/// Heat-shrink tube (p. 15, p. 21). IDs 415–419 are HS 2:1 (media type 11h),
/// 420–423 are HS 3:1 (media type 17h). The manual gives no status width code
/// for tubes.
pub const HEAT_SHRINK_TUBES: [TapeGeometry; 9] = [
    tape(0, "HS 5.8 mm", 415, 40, 28, 6, 50),
    tape(0, "HS 8.8 mm", 416, 62, 48, 8, 40),
    tape(0, "HS 11.7 mm", 417, 82, 66, 8, 31),
    tape(0, "HS 17.7 mm", 418, 126, 106, 10, 11),
    tape(0, "HS 23.6 mm", 419, 168, 128, 20, 0),
    tape(0, "HS 5.2 mm", 420, 36, 20, 8, 54),
    tape(0, "HS 9.0 mm", 421, 64, 44, 10, 42),
    tape(0, "HS 11.2 mm", 422, 80, 50, 15, 39),
    tape(0, "HS 21.0 mm", 423, 148, 120, 14, 4),
];

/// Looks up TZe geometry by the width code of status byte 10.
pub fn tze_by_status_width(width_mm: u8) -> Option<&'static TapeGeometry> {
    TZE_TAPES.iter().find(|t| t.status_width_mm == width_mm)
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
    fn lookup_by_status_width() {
        assert_eq!(tze_by_status_width(4).unwrap().name, "3.5 mm");
        assert_eq!(tze_by_status_width(24).unwrap().print_area_dots, 128);
        assert!(tze_by_status_width(0).is_none());
        assert!(tze_by_status_width(36).is_none());
    }
}
