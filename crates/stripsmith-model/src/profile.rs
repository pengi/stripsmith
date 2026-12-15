use std::fmt;
use std::sync::LazyLock;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::printer_table;
use crate::product::{TapeProduct, builtin_products};
use crate::tape::{Cassette, TapeFamily, widths_match};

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
/// bounds ending at the reported limit lie inside it.
pub fn floor_mm(mm: f64) -> f64 {
    (mm * 100.0 + STEP_EPS).floor() / 100.0
}

/// Rounds `mm` up to 0.01 mm.
pub fn ceil_mm(mm: f64) -> f64 {
    (mm * 100.0 - STEP_EPS).ceil() / 100.0
}

/// Formats `mm` for messages with at most two decimals and no trailing
/// zeros, e.g. `11.999999` as `12` and `1.40` as `1.4`. Non-finite values
/// print as Rust formats them.
pub fn format_mm(mm: f64) -> String {
    let s = format!("{mm:.2}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        s
    }
}

/// Printable pin range and margins of one tape width.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TapeWidth {
    /// Nominal tape width in mm.
    pub width_mm: f64,
    /// Physical width of the tape in mm (e.g. 3.38 for nominal 3.5 mm);
    /// [`crate::MediaEntry::physical_mm`] of the media.
    pub physical_width_mm: f64,
    /// Printable width in mm as the manual states it; equals `pin_count`
    /// at `dpi_y`, rounded to 0.01 mm or 0.1 mm.
    pub printable_width_mm: f64,
    /// Unused head pins before the printable range, counted from pin 0
    /// (pin 0 is the MSB of the first byte of a raster line). The unused
    /// pins after the range make up the rest of the head. The range is
    /// centred on 128-pin heads; on the P900 family it sits 8 pins off
    /// centre, so the right margin is 16 pins wider than the left.
    // TODO(hardware): verify which tape edge pin 0 faces (pending test print).
    pub pin_offset: u32,
    /// Printable pins across the tape.
    pub pin_count: u32,
    /// Smallest blank margin before and after the content along the tape,
    /// mm; [`DotLimits::margin`] at `dpi_x`.
    pub min_margin_mm: f64,
    /// Media ID of the raster reference's tape tables.
    pub media_id: u16,
    /// Width code the status block (byte 10) reports for this width, and
    /// `ESC i z` n3 takes; `None` where unconfirmed. Profiles of the
    /// built-in tables fill it for every width from the media table.
    pub status_width_code: Option<u8>,
}

/// Geometry of one heat-shrink tube width.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TubeWidth {
    /// Tube family; never [`TapeFamily::Tape`].
    pub family: TapeFamily,
    #[serde(flatten)]
    pub geometry: TapeWidth,
    /// Longest label on this tube, mm; [`DotLimits::length_tube`] at
    /// `dpi_x`.
    pub max_length_mm: f64,
}

/// Protocol family of a P-touch model: models of one family share the
/// raster reference, the pin tables and the command set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PrinterFamily {
    /// PT-E550W, PT-P750W, PT-P710BT.
    P750w,
    /// PT-H500, PT-E500, PT-P700.
    H500,
    /// PT-P900, PT-P900W, PT-P950NW, PT-P910BT.
    P900,
    /// PT-E310BT, PT-E510, PT-E560BT.
    E3e5,
}

impl PrinterFamily {
    /// Returns the family's name in the printer tables (`p750w`, …).
    pub fn as_str(self) -> &'static str {
        match self {
            PrinterFamily::P750w => "p750w",
            PrinterFamily::H500 => "h500",
            PrinterFamily::P900 => "p900",
            PrinterFamily::E3e5 => "e3e5",
        }
    }
}

impl fmt::Display for PrinterFamily {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Command that transfers one raster line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub enum RasterCommand {
    /// `G`.
    #[serde(rename = "G")]
    UpperG,
    /// `g` (PT-H500 family).
    #[serde(rename = "g")]
    LowerG,
}

impl RasterCommand {
    /// Returns the command byte.
    pub fn byte(self) -> u8 {
        match self {
            RasterCommand::UpperG => b'G',
            RasterCommand::LowerG => b'g',
        }
    }
}

/// Meaning of a status block byte that differs between families.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StatusByteKind {
    /// Unused; reads 0.
    Reserved,
    /// Battery level.
    Battery,
    /// Extended error information.
    ExtendedError,
}

/// Table value that the sources leave unconfirmed for a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProfileWarning {
    /// High-resolution mode is listed but not confirmed.
    HighResUnconfirmed,
    /// Half cut is listed but not confirmed.
    HalfCutUnconfirmed,
    /// Which tape edge pin 0 faces is not verified; matters where the pin
    /// range is off centre.
    PinOrientationUnverified,
}

/// Inclusive range of a value in dots along the tape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DotRange {
    pub min: u32,
    pub max: u32,
}

/// Length and margin limits along the tape, in dots at the resolution of
/// the mode: `dpi_x`, or `high_res_dpi_x` for the high-resolution limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DotLimits {
    /// Label length on flat tape.
    pub length: DotRange,
    /// Label length on flat tape in high-resolution mode.
    pub length_high_res: Option<DotRange>,
    /// Label length on tubes; `None` where tubes take the flat tape limit.
    pub length_tube: Option<DotRange>,
    /// Feed margin (`ESC i d`).
    pub margin: DotRange,
    /// Feed margin in high-resolution mode.
    pub margin_high_res: Option<DotRange>,
}

/// Raster protocol values that differ between models.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RasterProtocol {
    /// Bytes per raster line; `head_pins / 8`.
    pub line_bytes: u32,
    /// Whether raster lines may be TIFF (PackBits) compressed.
    pub compression: bool,
    /// Zero bytes sent before initialisation to clear the input buffer.
    pub invalidate_bytes: u32,
    pub raster_command: RasterCommand,
    /// `ESC i z` media type byte for flat tape.
    pub media_type_tape: u8,
    /// `ESC i z` media type byte in high-resolution mode, where it differs.
    pub media_type_high_res: Option<u8>,
    /// Whether `ESC i z` n9 marks the last page.
    pub last_page_flag: bool,
    pub status_byte6: StatusByteKind,
    pub status_byte7: StatusByteKind,
    /// Media type codes the status block (byte 11) reports on this model.
    pub status_media_types: Vec<u8>,
    pub limits: DotLimits,
}

/// Static description of a printer model, built from the printer tables
/// (`data/printer-models.csv`, `data/printer-tape-widths.csv`,
/// `data/media.csv`). Holds no connection state.
///
/// Axes follow the model: x runs along the tape (raster lines), y across the
/// tape (head pins).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeviceProfile {
    /// Stable identifier stored in templates (e.g. `brother-pt-p750w`).
    pub id: String,
    /// Display name (e.g. `Brother PT-P750W`).
    pub name: String,
    /// Model name as the printer tables and the printer state it (e.g.
    /// `PT-P750W`).
    pub model: String,
    pub family: PrinterFamily,
    /// Model code of status byte 4.
    pub status_model_code: u8,
    /// Raster lines per inch along the tape.
    pub dpi_x: u32,
    /// Pins per inch across the tape.
    pub dpi_y: u32,
    /// Raster lines per inch along the tape in high-resolution mode, if any.
    pub high_res_dpi_x: Option<u32>,
    /// Pins on the print head; every raster line carries this many bits.
    pub head_pins: u32,
    /// Widest tape the model takes, mm.
    pub max_tape_width_mm: f64,
    /// Supported flat tape widths ([`TapeFamily::Tape`]) with their
    /// printable pin ranges.
    pub tape_widths: Vec<TapeWidth>,
    /// Supported heat-shrink tube widths. Equal nominal widths of two
    /// families (9 mm tape, HS 3:1 9.0 mm tube) have different geometry:
    /// look up by family and width with [`DeviceProfile::tape_for`] or
    /// [`DeviceProfile::tape_geometry`].
    #[serde(default)]
    pub tube_widths: Vec<TubeWidth>,
    /// Shortest label the printer produces, mm; [`DotLimits::length`] at
    /// `dpi_x`.
    pub min_length_mm: f64,
    /// Longest label the printer produces, mm; [`DotLimits::length`] at
    /// `dpi_x`.
    pub max_length_mm: f64,
    /// Shortest piece of tape fed per print, mm. The cutter sits behind the
    /// head, so any label shorter than this still consumes this much tape.
    pub min_feed_mm: f64,
    /// Whether the printer half-cuts between labels. Holds for TZe laminated
    /// tape only; tubes take full cuts only.
    // TODO(hardware): check half cut on FlexibleId and Satin media.
    pub supports_half_cut: bool,
    pub supports_chain_printing: bool,
    /// Whether the printer cuts after every n-th label (`ESC i A`).
    pub supports_cut_every: bool,
    pub protocol: RasterProtocol,
    /// Values of this model that the sources leave unconfirmed.
    pub warnings: Vec<ProfileWarning>,
    /// Cassettes offered for offline tape selection: the distinct tapes of
    /// the built-in products ([`crate::builtin_products`]) the profile has
    /// geometry for.
    pub catalogue: Vec<Cassette>,
}

impl DeviceProfile {
    /// Returns the normal-mode resolution in dots per inch. Every model of
    /// the printer tables prints square dots in normal mode (`dpi_x` equals
    /// `dpi_y`); `normal_mode_is_square` pins it.
    pub fn dpi(&self) -> u32 {
        self.dpi_y
    }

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

    /// Returns the pin table entry of a cassette, keyed by the family of
    /// its media and its width.
    pub fn tape_for(&self, tape: &Cassette) -> Option<&TapeWidth> {
        self.tape_geometry(tape.family(), tape.size)
    }

    /// Returns whether two tapes print the same: the same printable pins
    /// (`pin_offset` and `pin_count`) in the pin table. A tube and a flat
    /// tape may match (HS 2:1 23.6 mm and 24 mm tape); widths missing from
    /// the table match only by nominal width and media family.
    pub fn same_print_width(&self, a: &Cassette, b: &Cassette) -> bool {
        match (self.tape_for(a), self.tape_for(b)) {
            (Some(x), Some(y)) => x.pin_offset == y.pin_offset && x.pin_count == y.pin_count,
            _ => widths_match(a.size, b.size) && a.family() == b.family(),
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
    /// resolves to 9 mm tape here; callers holding a [`Cassette`] use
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

    /// Returns whether the profile has a pin table entry for the cassette.
    pub fn supports_tape(&self, tape: &Cassette) -> bool {
        self.tape_for(tape).is_some()
    }

    /// Returns the printable height across the tape in mm, looked up like
    /// [`DeviceProfile::tape_width`].
    pub fn printable_height_mm(&self, width_mm: f64) -> Option<f64> {
        self.tape_width(width_mm)
            .map(|t| dots_to_mm(f64::from(t.pin_count), self.dpi_y))
    }

    /// Returns the printable height across the tape of a cassette in mm.
    pub fn printable_height_for(&self, tape: &Cassette) -> Option<f64> {
        self.tape_for(tape)
            .map(|t| dots_to_mm(f64::from(t.pin_count), self.dpi_y))
    }

    /// Returns the printable height of a cassette as reported to users and
    /// clients: [`DeviceProfile::printable_height_for`] rounded down to
    /// 0.01 mm, so bounds ending at it pass validation. The nominal
    /// [`TapeWidth::printable_width_mm`] can lie above the pins (7.1 mm
    /// against 7.06 mm on 9 mm tape).
    pub fn reported_height_for(&self, tape: &Cassette) -> Option<f64> {
        self.printable_height_for(tape).map(floor_mm)
    }

    /// Returns the longest label on the tape of a cassette, mm.
    pub fn max_length_for(&self, tape: &Cassette) -> f64 {
        let family = tape.family();
        self.tube_widths
            .iter()
            .find(|t| t.family == family && widths_match(t.geometry.width_mm, tape.size))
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
    pub fn catalogue_for_width(&self, width_mm: f64) -> impl Iterator<Item = &Cassette> {
        self.catalogue
            .iter()
            .filter(move |t| widths_match(t.size, width_mm))
    }
}

/// Identifier of the Brother PT-P750W profile.
pub const PT_P750W_ID: &str = "brother-pt-p750w";

/// Profiles of every model of the printer tables, in table order.
static PROFILES: LazyLock<Vec<DeviceProfile>> = LazyLock::new(|| {
    // A test builds the same data, so this never fails at run time.
    printer_table::builtin_profiles().expect("built-in printer tables parse")
});

/// Returns the Brother PT-P750W profile.
pub fn pt_p750w() -> DeviceProfile {
    // `profiles_contain_p750w` covers the id.
    device_profile(PT_P750W_ID).expect("printer table holds the PT-P750W")
}

/// Returns the distinct tapes of the built-in products that `profile` has
/// geometry for, in list order.
pub(crate) fn supported_tapes(profile: &DeviceProfile) -> Vec<Cassette> {
    let mut out: Vec<Cassette> = Vec::new();
    for spec in builtin_products().iter().map(TapeProduct::spec) {
        if profile.supports_tape(&spec) && !out.contains(&spec) {
            out.push(spec);
        }
    }
    out
}

/// Returns all built-in device profiles, in the order of
/// `data/printer-models.csv`.
pub fn device_profiles() -> Vec<DeviceProfile> {
    PROFILES.clone()
}

/// Returns the built-in profile with the given id.
pub fn device_profile(id: &str) -> Option<DeviceProfile> {
    PROFILES.iter().find(|p| p.id == id).cloned()
}

/// Returns the normal-mode resolutions of the built-in profiles in dots per
/// inch, ascending: the resolutions `brother_ptouch` media take.
pub fn resolutions() -> Vec<u32> {
    let mut out: Vec<u32> = PROFILES.iter().map(DeviceProfile::dpi).collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Returns the profile whose pin table defines the printable area of `tape`
/// at `dpi`: the first built-in profile in table order with that resolution
/// that has geometry for the tape. Profiles of equal resolution share the
/// pin table rows of every media they have in common
/// (`equal_resolutions_share_pin_tables`), so the choice among them leaves
/// the geometry unchanged. `None` when no profile of that resolution takes
/// the tape.
pub fn reference_profile(tape: &Cassette, dpi: u32) -> Option<DeviceProfile> {
    PROFILES
        .iter()
        .find(|p| p.dpi() == dpi && p.supports_tape(tape))
        .cloned()
}

/// Returns the printable height of `tape` at `dpi` in mm, from
/// [`reference_profile`].
pub fn reference_height_mm(tape: &Cassette, dpi: u32) -> Option<f64> {
    reference_profile(tape, dpi).and_then(|p| p.printable_height_for(tape))
}

/// Returns the built-in profile whose status block (byte 4) reports `code`.
pub fn device_profile_by_status_code(code: u8) -> Option<DeviceProfile> {
    PROFILES
        .iter()
        .find(|p| p.status_model_code == code)
        .cloned()
}

/// Returns the built-in profile of a model name, ignoring case and a
/// leading `Brother ` as IPP `printer-make-and-model` reports it: both
/// `PT-P750W` and `Brother PT-P750W` find the PT-P750W.
pub fn device_profile_by_model(name: &str) -> Option<DeviceProfile> {
    let name = name.trim();
    let model = match name.get(..8) {
        Some(prefix) if prefix.eq_ignore_ascii_case("brother ") => name[8..].trim_start(),
        _ => name,
    };
    PROFILES
        .iter()
        .find(|p| p.model.eq_ignore_ascii_case(model))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tape::{Color, MaterialType};

    #[test]
    fn format_mm_trims_to_two_decimals() {
        for (mm, shown) in [
            (11.999999, "12"),
            (12.0, "12"),
            (3.5, "3.5"),
            (1.404, "1.4"),
            (0.126, "0.13"),
            (-2.5, "-2.5"),
            (f64::NAN, "NaN"),
            (f64::INFINITY, "inf"),
        ] {
            assert_eq!(format_mm(mm), shown, "{mm}");
        }
    }

    /// Pins the PT-P750W rows of the printer tables: the profile the
    /// driver and the golden-byte tests were built against.
    #[test]
    fn p750w_rows_are_pinned() {
        use TapeFamily::{HeatShrink2To1 as Hs2, HeatShrink3To1 as Hs3, Tape};
        let p = pt_p750w();
        let rows: Vec<_> = p
            .tape_widths
            .iter()
            .map(|t| (Tape, t))
            .chain(p.tube_widths.iter().map(|t| (t.family, &t.geometry)))
            .map(|(f, t)| {
                (
                    f,
                    t.width_mm,
                    t.physical_width_mm,
                    t.pin_offset,
                    t.pin_count,
                    t.media_id,
                    t.status_width_code,
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                (Tape, 3.5, 3.38, 52, 24, 263, Some(4)),
                (Tape, 6.0, 6.0, 48, 32, 257, Some(6)),
                (Tape, 9.0, 9.0, 39, 50, 258, Some(9)),
                (Tape, 12.0, 12.0, 29, 70, 259, Some(12)),
                (Tape, 18.0, 18.01, 8, 112, 260, Some(18)),
                (Tape, 24.0, 24.0, 0, 128, 261, Some(24)),
                (Hs2, 5.8, 5.6, 50, 28, 415, Some(6)),
                (Hs2, 8.8, 8.7, 40, 48, 416, Some(9)),
                (Hs2, 11.7, 11.6, 31, 66, 417, Some(12)),
                (Hs2, 17.7, 17.8, 11, 106, 418, Some(18)),
                (Hs2, 23.6, 23.7, 0, 128, 419, Some(24)),
                (Hs3, 5.2, 5.2, 54, 20, 420, Some(5)),
                (Hs3, 9.0, 9.0, 42, 44, 421, Some(9)),
                (Hs3, 11.2, 11.3, 39, 50, 422, Some(11)),
                (Hs3, 21.0, 21.0, 4, 120, 423, Some(21)),
            ]
        );
        assert_eq!(p.id, PT_P750W_ID);
        assert_eq!(p.name, "Brother PT-P750W");
        assert_eq!(p.model, "PT-P750W");
        assert_eq!(p.family, PrinterFamily::P750w);
        assert_eq!(p.status_model_code, 0x68);
        assert_eq!((p.dpi_x, p.dpi_y, p.high_res_dpi_x), (180, 180, Some(360)));
        assert_eq!((p.head_pins, p.max_tape_width_mm), (128, 24.0));
        assert_eq!(p.min_feed_mm, 24.5);
        assert!(p.supports_half_cut && p.supports_chain_printing && p.supports_cut_every);
        assert!(p.warnings.is_empty());
        let l = p.protocol.limits;
        assert_eq!(l.length, DotRange { min: 31, max: 7086 });
        assert_eq!(
            l.length_high_res,
            Some(DotRange {
                min: 60,
                max: 14172
            })
        );
        assert_eq!(l.length_tube, Some(DotRange { min: 31, max: 3543 }));
        assert_eq!(l.margin, DotRange { min: 14, max: 900 });
        assert_eq!(l.margin_high_res, Some(DotRange { min: 28, max: 1800 }));
        let r = &p.protocol;
        assert_eq!((r.line_bytes, r.invalidate_bytes), (16, 100));
        assert_eq!(r.raster_command, RasterCommand::UpperG);
        assert_eq!((r.media_type_tape, r.media_type_high_res), (0x01, None));
        assert!(r.compression && !r.last_page_flag);
        assert_eq!(r.status_media_types, [0x00, 0x01, 0x03, 0x11, 0x17, 0xFF]);
        // The mm limits follow from the dots: 4.37, 999.91, 499.96, 1.98 mm.
        assert_eq!(p.min_length_mm, dots_to_mm(31.0, 180));
        assert_eq!(p.max_length_mm, dots_to_mm(7086.0, 180));
        assert!(
            p.tube_widths
                .iter()
                .all(|t| t.max_length_mm == dots_to_mm(3543.0, 180))
        );
        assert!(
            p.tape_widths
                .iter()
                .all(|t| t.min_margin_mm == dots_to_mm(14.0, 180))
        );
    }

    #[test]
    fn normal_mode_is_square() {
        for p in device_profiles() {
            assert_eq!(p.dpi_x, p.dpi_y, "{}", p.id);
        }
        assert_eq!(resolutions(), [180, 360]);
    }

    /// Geometry of one pin table row; the status width code is protocol,
    /// not geometry, and stays out.
    fn geometry(t: &TapeWidth) -> (u16, f64, f64, f64, u32, u32, f64) {
        (
            t.media_id,
            t.width_mm,
            t.physical_width_mm,
            t.printable_width_mm,
            t.pin_offset,
            t.pin_count,
            t.min_margin_mm,
        )
    }

    /// Every family × media row of a profile, keyed by family and media ID.
    fn rows(p: &DeviceProfile) -> Vec<((TapeFamily, u16), &TapeWidth)> {
        p.tape_widths
            .iter()
            .map(|t| ((TapeFamily::Tape, t.media_id), t))
            .chain(
                p.tube_widths
                    .iter()
                    .map(|t| ((t.family, t.geometry.media_id), &t.geometry)),
            )
            .collect()
    }

    /// The reference pin table of a resolution must not depend on which
    /// profile of that resolution supplies it.
    #[test]
    fn equal_resolutions_share_pin_tables() {
        let profiles = device_profiles();
        let mut compared = 0;
        for a in &profiles {
            for b in profiles.iter().filter(|b| b.dpi() == a.dpi()) {
                for (key, ra) in rows(a) {
                    let Some((_, rb)) = rows(b).into_iter().find(|(k, _)| *k == key) else {
                        continue;
                    };
                    assert_eq!(geometry(ra), geometry(rb), "{} {} {key:?}", a.id, b.id);
                    compared += 1;
                }
            }
        }
        // 180 dpi: 9 models × 15 shared rows each way (plus SL on e3e5).
        assert!(compared > 9 * 9 * 15, "{compared}");
        let families_180: std::collections::HashSet<_> = profiles
            .iter()
            .filter(|p| p.dpi() == 180)
            .map(|p| p.family)
            .collect();
        assert_eq!(families_180.len(), 3);
    }

    #[test]
    fn reference_profiles() {
        let tze12 = Cassette::laminated(12.0, Color::White, Color::Black);
        let tze36 = Cassette::laminated(36.0, Color::White, Color::Black);
        assert_eq!(reference_profile(&tze12, 180).unwrap().id, PT_P750W_ID);
        let p360 = reference_profile(&tze12, 360).unwrap();
        assert_eq!(p360.family, PrinterFamily::P900);
        assert_eq!(p360.tape_for(&tze12).unwrap().pin_count, 150);
        assert!(reference_profile(&tze36, 180).is_none());
        assert_eq!(
            reference_profile(&tze36, 360).unwrap().family,
            PrinterFamily::P900
        );
        assert!(reference_profile(&tze12, 300).is_none());
        assert_eq!(
            reference_height_mm(&tze12, 180),
            pt_p750w().printable_height_for(&tze12)
        );
        assert!((reference_height_mm(&tze12, 360).unwrap() - 150.0 * 25.4 / 360.0).abs() < 1e-9);
    }

    #[test]
    fn profiles_contain_p750w() {
        assert!(device_profiles().iter().any(|p| p.id == PT_P750W_ID));
        assert_eq!(device_profiles().len(), 13);
    }

    #[test]
    fn lookups_by_code_and_model() {
        for p in device_profiles() {
            assert_eq!(device_profile(&p.id).unwrap().model, p.model);
            assert_eq!(
                device_profile_by_status_code(p.status_model_code)
                    .unwrap()
                    .id,
                p.id
            );
            assert_eq!(device_profile_by_model(&p.model).unwrap().id, p.id);
            assert_eq!(device_profile_by_model(&p.name).unwrap().id, p.id);
        }
        assert_eq!(device_profile_by_status_code(0x68).unwrap().id, PT_P750W_ID);
        for name in [
            "PT-P750W",
            "Brother PT-P750W",
            " brother pt-p750w ",
            "BROTHER  PT-P750W",
        ] {
            assert_eq!(
                device_profile_by_model(name).map(|p| p.id),
                Some(PT_P750W_ID.to_owned()),
                "{name}"
            );
        }
        assert_eq!(
            device_profile_by_model("PT-P950NW")
                .unwrap()
                .status_model_code,
            0x70
        );
        assert!(device_profile_by_model("Brother").is_none());
        assert!(device_profile_by_model("PT-P750").is_none());
        assert!(device_profile_by_status_code(0x00).is_none());
        assert!(device_profile("brother-pt-p751w").is_none());
    }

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
        let nine = Cassette::laminated(9.0, Color::White, Color::Black);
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
        let tze = Cassette::laminated(9.0, Color::White, Color::Black);
        let mut hs3 = tze.clone();
        hs3.material.r#type = MaterialType::HeatShrink3To1;
        assert_eq!(p.tape_for(&tze).unwrap().pin_count, 50);
        assert_eq!(p.tape_for(&hs3).unwrap().pin_count, 44);
        assert_eq!(p.tape_width(9.0).unwrap().pin_count, 50);
        let mut hs2 = tze.clone();
        hs2.size = 17.7;
        hs2.material.r#type = MaterialType::HeatShrink;
        assert!(p.supports_tape(&hs2));
        // Width-only lookup: unique tube widths resolve, 9.0 is flat tape.
        assert_eq!(p.tape_width(17.7).unwrap().pin_count, 106);
        assert!(!p.supports_tape(&Cassette {
            size: 18.0,
            ..hs2.clone()
        }));
        let mut flat = hs2.clone();
        flat.material.r#type = MaterialType::Laminated;
        assert!(!p.supports_tape(&flat));
        assert_eq!(p.max_length_for(&hs2), dots_to_mm(3543.0, 180));
        assert_eq!(p.max_length_for(&tze), dots_to_mm(7086.0, 180));
        assert_eq!(p.widths(TapeFamily::Tape).len(), 6);
        assert_eq!(p.widths(TapeFamily::HeatShrink2To1).len(), 5);
        assert_eq!(p.widths(TapeFamily::HeatShrink3To1).len(), 4);
        assert!(p.tube_widths.iter().all(|t| t.family != TapeFamily::Tape));
    }
}
