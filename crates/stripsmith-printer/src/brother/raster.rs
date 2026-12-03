//! Placement of bitmap rows on the print head (manual p. 19–20, p. 36).

use stripsmith_model::TapeWidth;

use super::Error;

/// Places one bitmap row (dots across the tape) into a raster line of
/// `line_bytes` bytes.
///
/// Dot `i` of `row` goes to head pin `pin_offset + i`. Pin `p` is bit
/// `7 - p % 8` of byte `p / 8` (MSB first, p. 19). The manual's figures
/// disagree on whether pin 0 is the first or the last byte (p. 20 vs p. 36);
/// with the symmetric margins of the 128-pin heads the choice only mirrors
/// the image across the tape. The PT-P900 family's ranges sit 8 pins off
/// centre, so there the choice shifts the print by 16 pins.
// TODO(hardware): verify which tape edge pin 0 faces on a PT-P900-family
// printer (pending test print).
pub fn place_row(tape: &TapeWidth, line_bytes: usize, row: &[bool]) -> Result<Vec<u8>, Error> {
    let max = tape.pin_count as usize;
    if row.len() > max {
        return Err(Error::RowTooWide {
            got: row.len(),
            max,
        });
    }
    let mut line = vec![0u8; line_bytes];
    let offset = tape.pin_offset as usize;
    for (i, _) in row.iter().enumerate().filter(|(_, on)| **on) {
        let pin = offset + i;
        line[pin / 8] |= 0x80 >> (pin % 8);
    }
    Ok(line)
}

/// Returns whether head pin `pin` is set in `line`; pins past the line are
/// unset.
pub fn pin_is_set(line: &[u8], pin: usize) -> bool {
    line.get(pin / 8)
        .is_some_and(|b| b & (0x80 >> (pin % 8)) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::{TapeFamily, device_profile, pt_p750w};

    #[test]
    fn full_row_covers_exactly_the_print_area() {
        for id in ["brother-pt-p750w", "brother-pt-p950nw"] {
            let p = device_profile(id).unwrap();
            let bytes = p.protocol.line_bytes as usize;
            for tape in &p.tape_widths {
                let row = vec![true; tape.pin_count as usize];
                let line = place_row(tape, bytes, &row).unwrap();
                assert_eq!(line.len(), bytes);
                let first = tape.pin_offset as usize;
                let last = first + tape.pin_count as usize;
                for pin in 0..p.head_pins as usize {
                    assert_eq!(
                        pin_is_set(&line, pin),
                        (first..last).contains(&pin),
                        "{id} {} mm pin {pin}",
                        tape.width_mm
                    );
                }
            }
        }
    }

    #[test]
    fn twelve_mm_first_dot() {
        let p = pt_p750w();
        let tape = p.tape_geometry(TapeFamily::Tape, 12.0).unwrap();
        let line = place_row(tape, 16, &[true]).unwrap();
        // Pin 29 = byte 3, bit 5 from MSB.
        assert_eq!(line[3], 0x04);
        // PT-P950NW, 12 mm: pin 197 = byte 24, bit 5 from MSB.
        let p = device_profile("brother-pt-p950nw").unwrap();
        let tape = p.tape_geometry(TapeFamily::Tape, 12.0).unwrap();
        let line = place_row(tape, 70, &[true]).unwrap();
        assert_eq!(line[24], 0x04);
    }

    #[test]
    fn rejects_wide_row() {
        let p = pt_p750w();
        let tape = p.tape_geometry(TapeFamily::Tape, 6.0).unwrap();
        assert_eq!(
            place_row(tape, 16, &[false; 33]),
            Err(Error::RowTooWide { got: 33, max: 32 })
        );
    }
}
