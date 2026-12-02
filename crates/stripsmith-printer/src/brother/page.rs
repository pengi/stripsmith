//! Byte sequence of one print job page (manual section 2.1, pp. 5–7, and the
//! driver sample on p. 11).

use super::commands::{
    self, AdvancedMode, CommandMode, Compression, PrintInfo, VariousMode, print_info_flags,
};
use super::media::RASTER_LINE_BYTES;

/// Returns the job start: invalidate and initialize, sent once per job (p. 5).
pub fn job_start() -> Vec<u8> {
    let mut out = commands::invalidate().to_vec();
    out.extend_from_slice(&commands::INITIALIZE);
    out
}

/// Settings of one page; each field maps to one control code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageSettings {
    /// `ESC i z` n2; `Some` also sets the KIND valid flag.
    pub media_type: Option<u8>,
    /// `ESC i z` n3; the WIDTH valid flag is set when non-zero.
    pub width_mm: u8,
    /// `ESC i z` n9: starting page (0) or other page (1).
    pub starting_page: bool,
    pub various: VariousMode,
    /// `ESC i A n`; sent only when `Some`.
    pub cut_every: Option<u8>,
    pub advanced: AdvancedMode,
    /// `ESC i d`, in dots along the tape.
    pub margin_dots: u16,
    pub compression: Compression,
    /// Ends the page with `Control-Z` (last page) instead of `FF`.
    pub last_page: bool,
}

impl PageSettings {
    /// Returns the `ESC i z` parameters for `raster_lines` lines.
    pub fn print_info(&self, raster_lines: u32) -> PrintInfo {
        let mut valid_flags = print_info_flags::RECOVER;
        if self.media_type.is_some() {
            valid_flags |= print_info_flags::KIND;
        }
        if self.width_mm != 0 {
            valid_flags |= print_info_flags::WIDTH;
        }
        PrintInfo {
            valid_flags,
            media_type: self.media_type.unwrap_or(0),
            width_mm: self.width_mm,
            length_mm: 0,
            raster_lines,
            starting_page: self.starting_page,
        }
    }
}

/// Encodes the control codes, raster data and print command of one page.
///
/// Order follows p. 5–6: `ESC i a`, `ESC i z`, `ESC i M`, `ESC i A`,
/// `ESC i K`, `ESC i d`, `M`. `ESC i !` is left out: the p. 5 table says the
/// PT-E550W/PT-P750W do not support it.
pub fn encode_page(settings: &PageSettings, lines: &[[u8; RASTER_LINE_BYTES]]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&commands::switch_command_mode(CommandMode::Raster));
    out.extend_from_slice(&settings.print_info(lines.len() as u32).encode());
    out.extend_from_slice(&settings.various.encode());
    if let Some(n) = settings.cut_every {
        out.extend_from_slice(&commands::cut_every(n));
    }
    out.extend_from_slice(&settings.advanced.encode());
    out.extend_from_slice(&commands::margin(settings.margin_dots));
    out.extend_from_slice(&commands::select_compression(settings.compression));
    for line in lines {
        out.extend(commands::raster_line(line, settings.compression));
    }
    out.push(if settings.last_page {
        commands::PRINT_WITH_FEED
    } else {
        commands::PRINT
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Settings of the driver's test page on p. 11 (24 mm, auto cut, cut
    /// every label, half cut, no chain printing, 14 dot margin, TIFF).
    fn sample_settings() -> PageSettings {
        PageSettings {
            media_type: None,
            width_mm: 24,
            starting_page: true,
            various: VariousMode {
                auto_cut: true,
                mirror: false,
            },
            cut_every: Some(1),
            advanced: AdvancedMode::from_byte(0x0C),
            margin_dots: 14,
            compression: Compression::Tiff,
            last_page: false,
        }
    }

    #[test]
    fn control_codes_match_driver_sample_p11() {
        let lines = vec![[0u8; 16]; 0x02AA];
        let page = encode_page(&sample_settings(), &lines);
        // The sample also carries an internal "Job ID setting" command
        // (ESC i U ...), which the manual says users need not send.
        let expected_head: Vec<u8> = [
            &[0x1B, 0x69, 0x61, 0x01][..],
            &[
                0x1B, 0x69, 0x7A, 0x84, 0x00, 0x18, 0x00, 0xAA, 0x02, 0x00, 0x00, 0x00, 0x00,
            ],
            &[0x1B, 0x69, 0x4D, 0x40],
            &[0x1B, 0x69, 0x41, 0x01],
            &[0x1B, 0x69, 0x4B, 0x0C],
            &[0x1B, 0x69, 0x64, 0x0E, 0x00],
            &[0x4D, 0x02],
        ]
        .concat();
        assert_eq!(&page[..expected_head.len()], &expected_head[..]);
        assert_eq!(page.len(), expected_head.len() + 0x02AA + 1);
        assert_eq!(*page.last().unwrap(), 0x0C);
    }

    #[test]
    fn second_page_flags() {
        let settings = PageSettings {
            starting_page: false,
            last_page: true,
            ..sample_settings()
        };
        let page = encode_page(&settings, &[[0u8; 16]]);
        assert_eq!(page[4 + 11], 0x01, "n9 marks other page");
        assert_eq!(*page.last().unwrap(), 0x1A);
    }

    #[test]
    fn job_start_is_invalidate_and_initialize() {
        let start = job_start();
        assert_eq!(start.len(), 102);
        assert!(start[..100].iter().all(|&b| b == 0));
        assert_eq!(&start[100..], &[0x1B, 0x40]);
    }
}
