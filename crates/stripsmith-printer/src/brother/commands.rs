//! Command encoders (manual section 3, p. 22, and section 4, pp. 23–38).
//!
//! Page numbers are the printed pages of the PT-E550W/P750W/P710BT
//! reference; the other families' references document the same commands
//! with the differences noted per item. Model-specific values come from
//! the device profile ([`stripsmith_model::RasterProtocol`]).

use stripsmith_model::RasterCommand;

use super::packbits;

pub const ESC: u8 = 0x1B;

/// `ESC @`, initialize; also cancels printing (p. 23).
pub const INITIALIZE: [u8; 2] = [ESC, b'@'];

/// `ESC i S`, status information request; the reply is 32 bytes (p. 23).
pub const STATUS_REQUEST: [u8; 3] = [ESC, b'i', b'S'];

/// `Z`, zero raster graphics; valid only in TIFF compression mode (p. 7, p. 37).
pub const ZERO_RASTER: u8 = 0x5A;

/// `G`, raster graphics transfer (p. 37); the PT-H500 family uses `g`
/// ([`RasterCommand`]).
pub const RASTER_GRAPHICS: u8 = 0x47;

/// `M`, select compression mode (p. 35).
pub const SELECT_COMPRESSION: u8 = 0x4D;

/// `FF`, print command for every page except the last (p. 37).
pub const PRINT: u8 = 0x0C;

/// `Control-Z`, print command with feeding, for the last page (p. 38).
pub const PRINT_WITH_FEED: u8 = 0x1A;

/// Second byte after `ESC i` for each `ESC i x` command (p. 22).
pub mod esc_i {
    pub const STATUS_REQUEST: u8 = b'S';
    pub const COMMAND_MODE: u8 = b'a';
    pub const AUTO_STATUS: u8 = b'!';
    pub const PRINT_INFO: u8 = b'z';
    pub const VARIOUS_MODE: u8 = b'M';
    pub const CUT_EVERY: u8 = b'A';
    pub const ADVANCED_MODE: u8 = b'K';
    pub const MARGIN: u8 = b'd';
}

/// Returns the invalidate run of `len` NUL bytes (p. 5, p. 23): 100 bytes
/// on the 128-pin PT-P750W and PT-H500 families, 200 on the others.
pub fn invalidate(len: usize) -> Vec<u8> {
    vec![0; len]
}

/// Command mode for `ESC i a` (p. 31).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandMode {
    EscP = 0,
    Raster = 1,
    PtouchTemplate = 3,
}

/// Encodes `ESC i a {n1}`, switch dynamic command mode (p. 31).
pub fn switch_command_mode(mode: CommandMode) -> [u8; 4] {
    [ESC, b'i', esc_i::COMMAND_MODE, mode as u8]
}

/// Encodes `ESC i ! {n1}`, switch automatic status notification mode (p. 31).
/// `n1` is 0 to notify (default), 1 to stay silent. The p. 5 table says the
/// PT-E550W/PT-P750W do not support this command.
pub fn automatic_status_notification(notify: bool) -> [u8; 4] {
    [ESC, b'i', esc_i::AUTO_STATUS, u8::from(!notify)]
}

/// Valid flags of `ESC i z` byte n1 (p. 32).
pub mod print_info_flags {
    pub const KIND: u8 = 0x02;
    pub const WIDTH: u8 = 0x04;
    pub const LENGTH: u8 = 0x08;
    /// "Priority given to print quality (Not used)".
    pub const QUALITY: u8 = 0x40;
    pub const RECOVER: u8 = 0x80;
}

/// Page position, `ESC i z` n9 (p. 32).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageKind {
    /// 0: first page of the job.
    Starting,
    /// 1: any page after the first, and the last page where the model has
    /// no last-page value.
    Other,
    /// 2: last page, and the only page of a one-page job; PT-P900 and
    /// PT-E310BT families only ([`stripsmith_model::RasterProtocol::last_page_flag`]).
    Last,
    /// A value no reference defines (decoding only).
    Unknown(u8),
}

impl PageKind {
    pub fn to_byte(self) -> u8 {
        match self {
            PageKind::Starting => 0,
            PageKind::Other => 1,
            PageKind::Last => 2,
            PageKind::Unknown(b) => b,
        }
    }

    pub fn from_byte(b: u8) -> Self {
        match b {
            0 => PageKind::Starting,
            1 => PageKind::Other,
            2 => PageKind::Last,
            other => PageKind::Unknown(other),
        }
    }
}

/// Parameters of `ESC i z`, print information command (p. 32).
///
/// With KIND, WIDTH and LENGTH valid, a mismatch with the loaded media sets
/// status error bit "Replace media" (error information 2, bit 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrintInfo {
    pub valid_flags: u8,
    pub media_type: u8,
    pub width_mm: u8,
    /// "n4 is normally 00h, regardless of the paper length."
    pub length_mm: u8,
    pub raster_lines: u32,
    /// n9.
    pub page: PageKind,
}

impl PrintInfo {
    /// Encodes the 13-byte command.
    pub fn encode(&self) -> [u8; 13] {
        let n = self.raster_lines.to_le_bytes();
        [
            ESC,
            b'i',
            esc_i::PRINT_INFO,
            self.valid_flags,
            self.media_type,
            self.width_mm,
            self.length_mm,
            n[0],
            n[1],
            n[2],
            n[3],
            self.page.to_byte(),
            0,
        ]
    }

    /// Decodes the 10 parameter bytes n1..n10.
    pub fn decode(p: &[u8; 10]) -> Self {
        Self {
            valid_flags: p[0],
            media_type: p[1],
            width_mm: p[2],
            length_mm: p[3],
            raster_lines: u32::from_le_bytes([p[4], p[5], p[6], p[7]]),
            page: PageKind::from_byte(p[8]),
        }
    }
}

/// Parameters of `ESC i M`, various mode settings (p. 33). Bits 0–5 unused.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VariousMode {
    /// Bit 6.
    pub auto_cut: bool,
    /// Bit 7.
    pub mirror: bool,
}

impl VariousMode {
    pub fn to_byte(self) -> u8 {
        (u8::from(self.auto_cut) << 6) | (u8::from(self.mirror) << 7)
    }

    pub fn from_byte(b: u8) -> Self {
        Self {
            auto_cut: b & 0x40 != 0,
            mirror: b & 0x80 != 0,
        }
    }

    pub fn encode(self) -> [u8; 4] {
        [ESC, b'i', esc_i::VARIOUS_MODE, self.to_byte()]
    }
}

/// Parameters of `ESC i K`, advanced mode settings (p. 33). Bits 0, 1, 5
/// unused.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AdvancedMode {
    /// Bit 2. Not used on the PT-P710BT.
    pub half_cut: bool,
    /// Bit 3. 1: feed and cut after the last label; 0: chain printing (no
    /// feed and cut after the last label).
    pub no_chain_printing: bool,
    /// Bit 4. Labels are not cut when special tape is installed.
    pub special_tape: bool,
    /// Bit 6.
    pub high_resolution: bool,
    /// Bit 7. The expansion buffer is not cleared, so later labels can be
    /// reprinted with only a print command.
    pub no_buffer_clearing: bool,
}

impl AdvancedMode {
    pub fn to_byte(self) -> u8 {
        (u8::from(self.half_cut) << 2)
            | (u8::from(self.no_chain_printing) << 3)
            | (u8::from(self.special_tape) << 4)
            | (u8::from(self.high_resolution) << 6)
            | (u8::from(self.no_buffer_clearing) << 7)
    }

    pub fn from_byte(b: u8) -> Self {
        Self {
            half_cut: b & 0x04 != 0,
            no_chain_printing: b & 0x08 != 0,
            special_tape: b & 0x10 != 0,
            high_resolution: b & 0x40 != 0,
            no_buffer_clearing: b & 0x80 != 0,
        }
    }

    pub fn encode(self) -> [u8; 4] {
        [ESC, b'i', esc_i::ADVANCED_MODE, self.to_byte()]
    }
}

/// Encodes `ESC i d {n1} {n2}`, margin (feed) amount in dots (p. 34).
pub fn margin(dots: u16) -> [u8; 5] {
    let [lo, hi] = dots.to_le_bytes();
    [ESC, b'i', esc_i::MARGIN, lo, hi]
}

/// Encodes `ESC i A {n}`, cut every `n` labels (default 1) when auto cut is
/// on (p. 34): 1–99 on the PT-P750W family, 1–255 on the PT-P900 and
/// PT-E310BT families. The PT-P710BT and the PT-H500 family lack it
/// ([`stripsmith_model::DeviceProfile::supports_cut_every`]).
pub fn cut_every(n: u8) -> [u8; 4] {
    [ESC, b'i', esc_i::CUT_EVERY, n]
}

/// Compression mode for `M {n}` (p. 35).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    None = 0,
    /// TIFF PackBits.
    Tiff = 2,
}

/// Encodes `M {n}`, select compression mode (p. 35).
pub fn select_compression(c: Compression) -> [u8; 2] {
    [SELECT_COMPRESSION, c as u8]
}

/// Encodes one raster line of the model's line length: `Z` for an all-zero
/// line in TIFF mode, otherwise `G {n1} {n2} {data}` (p. 37), or `g` where
/// the model uses it.
///
/// Uncompressed lines always carry the full line (p. 37, "n=16"; 70 bytes
/// on the PT-P900 family); compressed lines always expand to the full line,
/// trailing zeros included (p. 35).
pub fn raster_line(line: &[u8], compression: Compression, command: RasterCommand) -> Vec<u8> {
    let data = match compression {
        Compression::Tiff if line.iter().all(|&b| b == 0) => return vec![ZERO_RASTER],
        Compression::Tiff => packbits::encode_raster_line(line),
        Compression::None => line.to_vec(),
    };
    let [lo, hi] = (data.len() as u16).to_le_bytes();
    let mut out = Vec::with_capacity(data.len() + 3);
    out.extend_from_slice(&[command.byte(), lo, hi]);
    out.extend_from_slice(&data);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn print_info_matches_manual_example_p5() {
        // "When printing 100 mm on 24-mm-wide tape with the 180 dpi model".
        let pi = PrintInfo {
            valid_flags: print_info_flags::RECOVER | print_info_flags::WIDTH,
            media_type: 0,
            width_mm: 24,
            length_mm: 0,
            raster_lines: 0x02AA,
            page: PageKind::Starting,
        };
        let enc = pi.encode();
        assert_eq!(
            enc,
            [
                0x1B, 0x69, 0x7A, 0x84, 0x00, 0x18, 0x00, 0xAA, 0x02, 0x00, 0x00, 0x00, 0x00
            ]
        );
        assert_eq!(PrintInfo::decode(enc[3..].try_into().unwrap()), pi);
    }

    #[test]
    fn mode_bytes_match_manual_examples() {
        // p. 5: auto cut 1B 69 4D 40; no chain printing 1B 69 4B 08.
        assert_eq!(
            VariousMode {
                auto_cut: true,
                mirror: false
            }
            .encode(),
            [0x1B, 0x69, 0x4D, 0x40]
        );
        let adv = AdvancedMode {
            no_chain_printing: true,
            ..Default::default()
        };
        assert_eq!(adv.encode(), [0x1B, 0x69, 0x4B, 0x08]);
        // p. 11 sample uses 0C: half cut plus no chain printing.
        let adv = AdvancedMode::from_byte(0x0C);
        assert!(adv.half_cut && adv.no_chain_printing && !adv.high_resolution);
        assert_eq!(adv.to_byte(), 0x0C);
    }

    #[test]
    fn margin_matches_manual_example_p5() {
        // "For 2 mm margins on the 180 dpi model: 1Bh, 69h, 64h, 0Eh, 00h".
        assert_eq!(margin(14), [0x1B, 0x69, 0x64, 0x0E, 0x00]);
    }

    #[test]
    fn print_info_last_page_p900_sample() {
        // PT-P900 reference p. 33-34 and PT-E310BT reference p. 37: a
        // one-page job carries n9 = 2.
        let pi = PrintInfo {
            valid_flags: print_info_flags::RECOVER | print_info_flags::WIDTH,
            media_type: 0,
            width_mm: 24,
            length_mm: 0,
            raster_lines: 0x02AA,
            page: PageKind::Last,
        };
        let enc = pi.encode();
        assert_eq!(
            enc,
            [
                0x1B, 0x69, 0x7A, 0x84, 0x00, 0x18, 0x00, 0xAA, 0x02, 0x00, 0x00, 0x02, 0x00
            ]
        );
        assert_eq!(PrintInfo::decode(enc[3..].try_into().unwrap()), pi);
        assert_eq!(PageKind::from_byte(7), PageKind::Unknown(7));
    }

    #[test]
    fn raster_lines() {
        let g = RasterCommand::UpperG;
        assert_eq!(raster_line(&[0; 16], Compression::Tiff, g), [0x5A]);
        let mut line = [0u8; 16];
        line[0] = 0xFF;
        assert_eq!(
            raster_line(&line, Compression::Tiff, g),
            [0x47, 0x04, 0x00, 0x00, 0xFF, 0xF2, 0x00]
        );
        let raw = raster_line(&[0; 16], Compression::None, g);
        assert_eq!(raw.len(), 19);
        assert_eq!(&raw[..3], &[0x47, 0x10, 0x00]);
        // PT-H500 family: `g` with the same byte count.
        assert_eq!(
            raster_line(&line, Compression::Tiff, RasterCommand::LowerG),
            [0x67, 0x04, 0x00, 0x00, 0xFF, 0xF2, 0x00]
        );
        // PT-P900 family: 70-byte lines.
        let mut wide = [0u8; 70];
        wide[69] = 0x01;
        let enc = raster_line(&wide, Compression::Tiff, g);
        assert_eq!(enc, [0x47, 0x04, 0x00, 0xBC, 0x00, 0x00, 0x01]);
        let raw = raster_line(&wide, Compression::None, g);
        assert_eq!((raw.len(), &raw[..3]), (73, &[0x47, 0x46, 0x00][..]));
    }
}
