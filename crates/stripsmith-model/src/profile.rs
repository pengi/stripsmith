use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::tape::{Color, MediaKind, TapeSpec, widths_match};

/// Millimetres per inch.
pub const MM_PER_INCH: f64 = 25.4;

/// Converts millimetres to dots at `dpi`, unrounded.
pub fn mm_to_dots(mm: f64, dpi: u32) -> f64 {
    mm * f64::from(dpi) / MM_PER_INCH
}

/// Converts dots at `dpi` to millimetres.
pub fn dots_to_mm(dots: f64, dpi: u32) -> f64 {
    dots * MM_PER_INCH / f64::from(dpi)
}

/// Printable pin range and margins of one tape width.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TapeWidth {
    /// Nominal tape width in mm.
    pub width_mm: f64,
    /// Physical width of the tape in mm (e.g. 11.9 for nominal 12 mm).
    pub physical_width_mm: f64,
    /// Printable width in mm as the manual states it; equals `pin_count`
    /// at `dpi_y`, rounded to 0.1 mm.
    pub printable_width_mm: f64,
    /// Unused head pins before the printable range, counted from pin 0
    /// (pin 0 is the MSB of the first byte of a raster line). The unused
    /// pins after the range are equal in number, so the range is centred.
    // TODO(hardware): verify which tape edge pin 0 faces (pending test print).
    pub pin_offset: u32,
    /// Printable pins across the tape.
    pub pin_count: u32,
    /// Smallest blank margin before and after the content along the tape, mm.
    pub min_margin_mm: f64,
}

/// Static description of a printer model. Holds no connection state.
///
/// Axes follow the model: x runs along the tape (raster lines), y across the
/// tape (head pins).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeviceProfile {
    /// Stable identifier stored in templates (e.g. `brother-pt-p750w`).
    pub id: String,
    /// Display name.
    pub name: String,
    /// Raster lines per inch along the tape.
    pub dpi_x: u32,
    /// Pins per inch across the tape.
    pub dpi_y: u32,
    /// Raster lines per inch along the tape in high-resolution mode, if any.
    pub high_res_dpi_x: Option<u32>,
    /// Pins on the print head; every raster line carries this many bits.
    pub head_pins: u32,
    /// Supported tape widths with their printable pin ranges.
    pub tape_widths: Vec<TapeWidth>,
    /// Shortest label the printer produces, mm.
    pub min_length_mm: f64,
    /// Longest label the printer produces, mm.
    pub max_length_mm: f64,
    /// Shortest piece of tape fed per print, mm. The cutter sits behind the
    /// head, so any label shorter than this still consumes this much tape.
    pub min_feed_mm: f64,
    /// Whether the printer half-cuts between labels. Holds for TZe laminated
    /// tape only.
    // TODO(hardware): check half cut on FlexibleId and Satin media.
    pub supports_half_cut: bool,
    pub supports_chain_printing: bool,
    /// Cassettes offered for offline tape selection.
    pub catalogue: Vec<TapeSpec>,
}

impl DeviceProfile {
    /// Returns the pin table entry for a tape width.
    pub fn tape_width(&self, width_mm: f64) -> Option<&TapeWidth> {
        self.tape_widths
            .iter()
            .find(|t| widths_match(t.width_mm, width_mm))
    }

    /// Returns whether the profile has a pin table entry for the tape width.
    pub fn supports_width(&self, width_mm: f64) -> bool {
        self.tape_width(width_mm).is_some()
    }

    /// Returns the printable height across the tape in mm.
    pub fn printable_height_mm(&self, width_mm: f64) -> Option<f64> {
        self.tape_width(width_mm)
            .map(|t| dots_to_mm(f64::from(t.pin_count), self.dpi_y))
    }

    /// Converts a length along the tape from mm to raster lines, unrounded.
    pub fn x_mm_to_dots(&self, mm: f64) -> f64 {
        mm_to_dots(mm, self.dpi_x)
    }

    /// Converts raster lines along the tape to mm.
    pub fn x_dots_to_mm(&self, dots: f64) -> f64 {
        dots_to_mm(dots, self.dpi_x)
    }

    /// Converts a distance across the tape from mm to pins, unrounded.
    pub fn y_mm_to_dots(&self, mm: f64) -> f64 {
        mm_to_dots(mm, self.dpi_y)
    }

    /// Converts pins across the tape to mm.
    pub fn y_dots_to_mm(&self, dots: f64) -> f64 {
        dots_to_mm(dots, self.dpi_y)
    }

    /// Returns the catalogue entries of one width.
    pub fn catalogue_for_width(&self, width_mm: f64) -> impl Iterator<Item = &TapeSpec> {
        self.catalogue
            .iter()
            .filter(move |t| widths_match(t.width_mm, width_mm))
    }
}

/// Identifier of the Brother PT-P750W profile.
pub const PT_P750W_ID: &str = "brother-pt-p750w";

/// Returns the Brother PT-P750W profile.
pub fn pt_p750w() -> DeviceProfile {
    // Raster Command Reference v1.02 (PT-E550W/P750W/P710BT): pin tables on
    // pp. 20-21, tape and printable widths on p. 14, margin limit (14 dots)
    // on p. 17.
    // TODO(hardware): heat-shrink tube widths (pp. 15, 21) are not in the table.
    let tw = |width_mm, physical_width_mm, printable_width_mm, pin_offset, pin_count| TapeWidth {
        width_mm,
        physical_width_mm,
        printable_width_mm,
        pin_offset,
        pin_count,
        min_margin_mm: 2.0,
    };
    let tape_widths = vec![
        tw(3.5, 3.4, 3.4, 52, 24),
        tw(6.0, 5.9, 4.5, 48, 32),
        tw(9.0, 9.0, 7.1, 39, 50),
        tw(12.0, 11.9, 9.9, 29, 70),
        tw(18.0, 18.1, 15.8, 8, 112),
        tw(24.0, 24.0, 18.1, 0, 128),
    ];
    let catalogue = p750w_catalogue(&tape_widths);
    DeviceProfile {
        id: PT_P750W_ID.to_owned(),
        name: "Brother PT-P750W".to_owned(),
        // pp. 13, 18, 20 of the manual: 31..7086 dots length at 180 dpi.
        dpi_x: 180,
        dpi_y: 180,
        high_res_dpi_x: Some(360),
        head_pins: 128,
        tape_widths,
        min_length_mm: 4.4,
        max_length_mm: 1000.0,
        min_feed_mm: 24.5,
        supports_half_cut: true,
        supports_chain_printing: true,
        catalogue,
    }
}

fn p750w_catalogue(widths: &[TapeWidth]) -> Vec<TapeSpec> {
    use Color::*;
    let laminated = [
        (White, Black),
        (Clear, Black),
        (Yellow, Black),
        (Black, White),
        (White, Red),
        (White, Blue),
        (Clear, White),
        (Red, White),
        (Blue, White),
        (Green, Black),
        (Black, Gold),
    ];
    let mut out = Vec::new();
    for w in widths {
        let pairs: &[(Color, Color)] = if w.width_mm < 6.0 {
            &laminated[..2]
        } else {
            &laminated
        };
        out.extend(
            pairs
                .iter()
                .map(|(tape, text)| TapeSpec::laminated(w.width_mm, tape.clone(), text.clone())),
        );
        if w.width_mm >= 9.0 {
            for media in [MediaKind::NonLaminated, MediaKind::FlexibleId] {
                out.push(TapeSpec {
                    width_mm: w.width_mm,
                    media,
                    tape_color: White,
                    text_color: Black,
                });
            }
        }
    }
    out
}

/// Returns all built-in device profiles.
pub fn device_profiles() -> Vec<DeviceProfile> {
    vec![pt_p750w()]
}

/// Returns the built-in profile with the given id.
pub fn device_profile(id: &str) -> Option<DeviceProfile> {
    device_profiles().into_iter().find(|p| p.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn p750w_pins_fit_head() {
        let p = pt_p750w();
        for t in &p.tape_widths {
            assert!(t.pin_offset + t.pin_count <= p.head_pins, "{}", t.width_mm);
        }
        assert!(p.catalogue.iter().all(|t| p.supports_width(t.width_mm)));
    }

    #[test]
    fn pin_ranges_are_centred_and_match_printable_width() {
        let p = pt_p750w();
        for t in &p.tape_widths {
            assert_eq!(
                t.pin_offset * 2 + t.pin_count,
                p.head_pins,
                "{}",
                t.width_mm
            );
            let mm = dots_to_mm(f64::from(t.pin_count), p.dpi_y);
            assert!((mm - t.printable_width_mm).abs() < 0.06, "{}", t.width_mm);
        }
    }

    #[test]
    fn conversions() {
        let p = pt_p750w();
        assert!((p.x_mm_to_dots(25.4) - 180.0).abs() < 1e-9);
        assert!((p.y_dots_to_mm(180.0) - 25.4).abs() < 1e-9);
        let h = p.printable_height_mm(12.0).unwrap();
        assert!((h - 70.0 * 25.4 / 180.0).abs() < 1e-9);
        assert!(p.printable_height_mm(13.0).is_none());
        assert!(device_profile(PT_P750W_ID).is_some());
    }
}
