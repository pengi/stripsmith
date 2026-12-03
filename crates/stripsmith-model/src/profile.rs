use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::product::{TapeProduct, builtin_products};
use crate::tape::{TapeFamily, TapeSpec, widths_match};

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

/// Slack that keeps a value already on a 0.01 mm step on that step despite
/// float error, e.g. `7.1 * 100.0`.
const STEP_EPS: f64 = 1e-9;

/// Rounds `mm` down to 0.01 mm. Upper limits are reported this way, so a
/// frame ending at the reported limit lies inside it.
pub fn floor_mm(mm: f64) -> f64 {
    (mm * 100.0 + STEP_EPS).floor() / 100.0
}

/// Rounds `mm` up to 0.01 mm.
pub fn ceil_mm(mm: f64) -> f64 {
    (mm * 100.0 - STEP_EPS).ceil() / 100.0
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

/// Geometry of one heat-shrink tube width.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TubeWidth {
    /// Tube family; never [`TapeFamily::Tape`].
    pub family: TapeFamily,
    #[serde(flatten)]
    pub geometry: TapeWidth,
    /// Longest label on this tube, mm (manual p. 18: 500 mm).
    pub max_length_mm: f64,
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
    /// Supported flat tape widths ([`TapeFamily::Tape`]) with their
    /// printable pin ranges.
    pub tape_widths: Vec<TapeWidth>,
    /// Supported heat-shrink tube widths. Equal nominal widths of two
    /// families (9 mm tape, HS 3:1 9.0 mm tube) have different geometry:
    /// look up by family and width with [`DeviceProfile::tape_for`] or
    /// [`DeviceProfile::tape_geometry`].
    #[serde(default)]
    pub tube_widths: Vec<TubeWidth>,
    /// Shortest label the printer produces, mm.
    pub min_length_mm: f64,
    /// Longest label the printer produces, mm.
    pub max_length_mm: f64,
    /// Shortest piece of tape fed per print, mm. The cutter sits behind the
    /// head, so any label shorter than this still consumes this much tape.
    pub min_feed_mm: f64,
    /// Whether the printer half-cuts between labels. Holds for TZe laminated
    /// tape only; tubes take full cuts only.
    // TODO(hardware): check half cut on FlexibleId and Satin media.
    pub supports_half_cut: bool,
    pub supports_chain_printing: bool,
    /// Cassettes offered for offline tape selection: the distinct tapes of
    /// the built-in products ([`crate::builtin_products`]) the profile has
    /// geometry for.
    pub catalogue: Vec<TapeSpec>,
}

impl DeviceProfile {
    /// Returns the pin table entry of a family and width.
    pub fn tape_geometry(&self, family: TapeFamily, width_mm: f64) -> Option<&TapeWidth> {
        match family {
            TapeFamily::Tape => self
                .tape_widths
                .iter()
                .find(|t| widths_match(t.width_mm, width_mm)),
            _ => self
                .tube_widths
                .iter()
                .find(|t| t.family == family && widths_match(t.geometry.width_mm, width_mm))
                .map(|t| &t.geometry),
        }
    }

    /// Returns the pin table entry of a tape spec, keyed by the family of
    /// its media and its width.
    pub fn tape_for(&self, tape: &TapeSpec) -> Option<&TapeWidth> {
        self.tape_geometry(tape.media.family(), tape.width_mm)
    }

    /// Returns whether two tapes print the same: the same printable pins
    /// (`pin_offset` and `pin_count`) in the pin table. A tube and a flat
    /// tape may match (HS 2:1 23.6 mm and 24 mm tape); widths missing from
    /// the table match only by nominal width and media family.
    pub fn same_print_width(&self, a: &TapeSpec, b: &TapeSpec) -> bool {
        match (self.tape_for(a), self.tape_for(b)) {
            (Some(x), Some(y)) => x.pin_offset == y.pin_offset && x.pin_count == y.pin_count,
            _ => widths_match(a.width_mm, b.width_mm) && a.media.family() == b.media.family(),
        }
    }

    /// Returns the widths of one family.
    pub fn widths(&self, family: TapeFamily) -> Vec<&TapeWidth> {
        match family {
            TapeFamily::Tape => self.tape_widths.iter().collect(),
            _ => self
                .tube_widths
                .iter()
                .filter(|t| t.family == family)
                .map(|t| &t.geometry)
                .collect(),
        }
    }

    /// Returns the pin table entry of a width without its family: the flat
    /// tape entry, else the only tube entry of that width. HS 3:1 9.0 mm
    /// resolves to 9 mm tape here; callers holding a [`TapeSpec`] use
    /// [`DeviceProfile::tape_for`].
    pub fn tape_width(&self, width_mm: f64) -> Option<&TapeWidth> {
        self.tape_geometry(TapeFamily::Tape, width_mm).or_else(|| {
            let mut tubes = self
                .tube_widths
                .iter()
                .filter(|t| widths_match(t.geometry.width_mm, width_mm));
            match (tubes.next(), tubes.next()) {
                (Some(t), None) => Some(&t.geometry),
                _ => None,
            }
        })
    }

    /// Returns whether [`DeviceProfile::tape_width`] finds the width.
    pub fn supports_width(&self, width_mm: f64) -> bool {
        self.tape_width(width_mm).is_some()
    }

    /// Returns whether the profile has a pin table entry for the tape spec.
    pub fn supports_tape(&self, tape: &TapeSpec) -> bool {
        self.tape_for(tape).is_some()
    }

    /// Returns the printable height across the tape in mm, looked up like
    /// [`DeviceProfile::tape_width`].
    pub fn printable_height_mm(&self, width_mm: f64) -> Option<f64> {
        self.tape_width(width_mm)
            .map(|t| dots_to_mm(f64::from(t.pin_count), self.dpi_y))
    }

    /// Returns the printable height across the tape of a tape spec in mm.
    pub fn printable_height_for(&self, tape: &TapeSpec) -> Option<f64> {
        self.tape_for(tape)
            .map(|t| dots_to_mm(f64::from(t.pin_count), self.dpi_y))
    }

    /// Returns the printable height of a tape spec as reported to users and
    /// clients: [`DeviceProfile::printable_height_for`] rounded down to
    /// 0.01 mm, so a frame ending at it passes validation. The nominal
    /// [`TapeWidth::printable_width_mm`] can lie above the pins (7.1 mm
    /// against 7.06 mm on 9 mm tape).
    pub fn reported_height_for(&self, tape: &TapeSpec) -> Option<f64> {
        self.printable_height_for(tape).map(floor_mm)
    }

    /// Returns the longest label on the tape of a tape spec, mm.
    pub fn max_length_for(&self, tape: &TapeSpec) -> f64 {
        let family = tape.media.family();
        self.tube_widths
            .iter()
            .find(|t| t.family == family && widths_match(t.geometry.width_mm, tape.width_mm))
            .map_or(self.max_length_mm, |t| {
                t.max_length_mm.min(self.max_length_mm)
            })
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
    let (tape_widths, tube_widths) = p750w_geometry();
    let mut profile = DeviceProfile {
        id: PT_P750W_ID.to_owned(),
        name: "Brother PT-P750W".to_owned(),
        // pp. 13, 18, 20 of the manual: 31..7086 dots length at 180 dpi.
        dpi_x: 180,
        dpi_y: 180,
        high_res_dpi_x: Some(360),
        head_pins: 128,
        tape_widths,
        tube_widths,
        min_length_mm: 4.4,
        max_length_mm: 1000.0,
        min_feed_mm: 24.5,
        supports_half_cut: true,
        supports_chain_printing: true,
        catalogue: Vec::new(),
    };
    profile.catalogue = supported_tapes(&profile);
    profile
}

/// Returns the flat tape and tube geometry of the PT-P750W.
fn p750w_geometry() -> (Vec<TapeWidth>, Vec<TubeWidth>) {
    // Raster Command Reference v1.02 (PT-E550W/P750W/P710BT): tape and
    // printable widths on pp. 14-15, pin tables on pp. 20-21, margin limit
    // (14 dots) on p. 17, length limits on p. 18. The printer driver's
    // `brother::media` tables are checked equal to these by a test.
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
    // p. 15: IDs 415-419 are HS 2:1, 420-423 HS 3:1; p. 18: tubes are
    // limited to 500 mm (3543 dots), with the tape margins of p. 17.
    let tube = |family, geometry| TubeWidth {
        family,
        geometry,
        max_length_mm: 500.0,
    };
    use TapeFamily::{HeatShrink2To1 as Hs2, HeatShrink3To1 as Hs3};
    let tube_widths = vec![
        tube(Hs2, tw(5.8, 5.6, 3.9, 50, 28)),
        tube(Hs2, tw(8.8, 8.7, 6.8, 40, 48)),
        tube(Hs2, tw(11.7, 11.6, 9.3, 31, 66)),
        tube(Hs2, tw(17.7, 17.8, 14.9, 11, 106)),
        tube(Hs2, tw(23.6, 23.7, 18.1, 0, 128)),
        tube(Hs3, tw(5.2, 5.1, 2.82, 54, 20)),
        tube(Hs3, tw(9.0, 9.0, 6.21, 42, 44)),
        tube(Hs3, tw(11.2, 11.3, 7.06, 39, 50)),
        tube(Hs3, tw(21.0, 20.9, 16.9, 4, 120)),
    ];
    (tape_widths, tube_widths)
}

/// Returns the distinct tapes of the built-in products that `profile` has
/// geometry for, in list order.
fn supported_tapes(profile: &DeviceProfile) -> Vec<TapeSpec> {
    let mut out: Vec<TapeSpec> = Vec::new();
    for spec in builtin_products().iter().map(TapeProduct::spec) {
        if profile.supports_tape(&spec) && !out.contains(&spec) {
            out.push(spec);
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
    use crate::tape::{Color, MediaKind};

    #[test]
    fn p750w_pins_fit_head() {
        let p = pt_p750w();
        for t in p
            .tape_widths
            .iter()
            .chain(p.tube_widths.iter().map(|t| &t.geometry))
        {
            assert!(t.pin_offset + t.pin_count <= p.head_pins, "{}", t.width_mm);
        }
        assert!(p.catalogue.iter().all(|t| p.supports_tape(t)));
    }

    #[test]
    fn pin_ranges_are_centred_and_match_printable_width() {
        let p = pt_p750w();
        for t in p
            .tape_widths
            .iter()
            .chain(p.tube_widths.iter().map(|t| &t.geometry))
        {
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

    #[test]
    fn reported_height_rounds_down() {
        let p = pt_p750w();
        let nine = TapeSpec::laminated(9.0, Color::White, Color::Black);
        assert_eq!(p.reported_height_for(&nine), Some(7.05));
        assert!(p.reported_height_for(&nine).unwrap() <= p.printable_height_for(&nine).unwrap());
        assert_eq!(floor_mm(7.1), 7.1);
        assert_eq!(ceil_mm(7.1), 7.1);
        assert_eq!(ceil_mm(7.0556), 7.06);
        assert_eq!(floor_mm(-0.001), -0.01);
    }

    #[test]
    fn widths_are_keyed_by_family() {
        let p = pt_p750w();
        let tze = TapeSpec::laminated(9.0, Color::White, Color::Black);
        let hs3 = TapeSpec {
            media: MediaKind::HeatShrink3To1,
            ..tze.clone()
        };
        assert_eq!(p.tape_for(&tze).unwrap().pin_count, 50);
        assert_eq!(p.tape_for(&hs3).unwrap().pin_count, 44);
        assert_eq!(p.tape_width(9.0).unwrap().pin_count, 50);
        let hs2 = TapeSpec {
            width_mm: 17.7,
            media: MediaKind::HeatShrink,
            ..tze.clone()
        };
        assert!(p.supports_tape(&hs2));
        // Width-only lookup: unique tube widths resolve, 9.0 is flat tape.
        assert_eq!(p.tape_width(17.7).unwrap().pin_count, 106);
        assert!(!p.supports_tape(&TapeSpec {
            width_mm: 18.0,
            ..hs2.clone()
        }));
        assert!(!p.supports_tape(&TapeSpec {
            media: MediaKind::Laminated,
            ..hs2.clone()
        }));
        assert_eq!(p.max_length_for(&hs2), 500.0);
        assert_eq!(p.max_length_for(&tze), 1000.0);
        assert_eq!(p.widths(TapeFamily::Tape).len(), 6);
        assert_eq!(p.widths(TapeFamily::HeatShrink2To1).len(), 5);
        assert_eq!(p.widths(TapeFamily::HeatShrink3To1).len(), 4);
        assert!(p.tube_widths.iter().all(|t| t.family != TapeFamily::Tape));
    }
}
