//! Placement of bitmap rows on the 128-pin head (manual p. 19–20, p. 36).

use super::Error;
use super::media::{RASTER_LINE_BYTES, TapeGeometry};

/// Places one bitmap row (dots across the tape) into a 16-byte raster line.
///
/// Dot `i` of `row` goes to head pin `left_margin_pins + i`. Pin `p` is bit
/// `7 - p % 8` of byte `p / 8` (MSB first, p. 19). The manual's figures
/// disagree on whether pin 0 is the first or the last byte (p. 20 vs p. 36);
/// since the margins are symmetric, the choice only mirrors the image across
/// the tape, which the first test print settles.
pub fn place_row(tape: &TapeGeometry, row: &[bool]) -> Result<[u8; RASTER_LINE_BYTES], Error> {
    let max = usize::from(tape.print_area_dots);
    if row.len() > max {
        return Err(Error::RowTooWide {
            got: row.len(),
            max,
        });
    }
    let mut line = [0u8; RASTER_LINE_BYTES];
    let offset = usize::from(tape.left_margin_pins);
    for (i, _) in row.iter().enumerate().filter(|(_, on)| **on) {
        let pin = offset + i;
        line[pin / 8] |= 0x80 >> (pin % 8);
    }
    Ok(line)
}

/// Returns whether head pin `pin` is set in `line`.
pub fn pin_is_set(line: &[u8; RASTER_LINE_BYTES], pin: usize) -> bool {
    line[pin / 8] & (0x80 >> (pin % 8)) != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brother::media::{TZE_TAPES, tze_by_status_width};

    #[test]
    fn full_row_covers_exactly_the_print_area() {
        for tape in &TZE_TAPES {
            let row = vec![true; usize::from(tape.print_area_dots)];
            let line = place_row(tape, &row).unwrap();
            let first = usize::from(tape.left_margin_pins);
            let last = first + usize::from(tape.print_area_dots);
            for pin in 0..128 {
                assert_eq!(
                    pin_is_set(&line, pin),
                    (first..last).contains(&pin),
                    "{} pin {pin}",
                    tape.name
                );
            }
        }
    }

    #[test]
    fn twelve_mm_first_dot() {
        let tape = tze_by_status_width(12).unwrap();
        let line = place_row(tape, &[true]).unwrap();
        // Pin 29 = byte 3, bit 5 from MSB.
        assert_eq!(line[3], 0x04);
    }

    #[test]
    fn rejects_wide_row() {
        let tape = tze_by_status_width(6).unwrap();
        assert_eq!(
            place_row(tape, &[false; 33]),
            Err(Error::RowTooWide { got: 33, max: 32 })
        );
    }
}
