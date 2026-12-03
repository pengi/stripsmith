//! Byte sequence of one print job page (manual section 2.1, pp. 5–7, and the
//! driver sample on p. 11).

use stripsmith_model::RasterCommand;

use super::commands::{
    self, AdvancedMode, CommandMode, Compression, PageKind, PrintInfo, VariousMode,
    print_info_flags,
};

/// Returns the job start: `invalidate_bytes` NUL bytes and initialize, sent
/// once per job (p. 5).
pub fn job_start(invalidate_bytes: usize) -> Vec<u8> {
    let mut out = commands::invalidate(invalidate_bytes);
    out.extend_from_slice(&commands::INITIALIZE);
    out
}

/// Settings of one page; each field maps to one control code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageSettings {
    /// `ESC i z` n2.
    pub media_type: u8,
    /// Sets the KIND valid flag of `ESC i z`, so the printer checks n2
    /// against the loaded media.
    pub check_media_type: bool,
    /// `ESC i z` n3; the WIDTH valid flag is set when non-zero.
    pub width_mm: u8,
    /// `ESC i z` n9.
    pub page: PageKind,
    pub various: VariousMode,
    /// `ESC i A n`; sent only when `Some`.
    pub cut_every: Option<u8>,
    pub advanced: AdvancedMode,
    /// `ESC i d`, in dots along the tape.
    pub margin_dots: u16,
    /// `M {n}` and the encoding of the raster lines; `None` sends no `M`
    /// and uncompressed lines.
    pub compression: Option<Compression>,
    pub raster_command: RasterCommand,
    /// Ends the page with `Control-Z` (last page) instead of `FF`.
    pub last_page: bool,
}

impl PageSettings {
    /// Returns the `ESC i z` parameters for `raster_lines` lines.
    pub fn print_info(&self, raster_lines: u32) -> PrintInfo {
        let mut valid_flags = print_info_flags::RECOVER;
        if self.check_media_type {
            valid_flags |= print_info_flags::KIND;
        }
        if self.width_mm != 0 {
            valid_flags |= print_info_flags::WIDTH;
        }
        PrintInfo {
            valid_flags,
            media_type: self.media_type,
            width_mm: self.width_mm,
            length_mm: 0,
            raster_lines,
            page: self.page,
        }
    }
}

/// Encodes the control codes, raster data and print command of one page.
/// Every line must have the model's line length.
///
/// Order follows p. 5–6: `ESC i a`, `ESC i z`, `ESC i M`, `ESC i A`,
/// `ESC i K`, `ESC i d`, `M`; the PT-H500 and PT-P900 references give the
/// same order. `ESC i !` is left out: the p. 5 table says the
/// PT-E550W/PT-P750W do not support it, and where it exists its default
/// suits a send-only connection.
pub fn encode_page<L: AsRef<[u8]>>(settings: &PageSettings, lines: &[L]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&commands::switch_command_mode(CommandMode::Raster));
    out.extend_from_slice(&settings.print_info(lines.len() as u32).encode());
    out.extend_from_slice(&settings.various.encode());
    if let Some(n) = settings.cut_every {
        out.extend_from_slice(&commands::cut_every(n));
    }
    out.extend_from_slice(&settings.advanced.encode());
    out.extend_from_slice(&commands::margin(settings.margin_dots));
    if let Some(c) = settings.compression {
        out.extend_from_slice(&commands::select_compression(c));
    }
    let compression = settings.compression.unwrap_or(Compression::None);
    for line in lines {
        out.extend(commands::raster_line(
            line.as_ref(),
            compression,
            settings.raster_command,
        ));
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
            media_type: 0,
            check_media_type: false,
            width_mm: 24,
            page: PageKind::Starting,
            various: VariousMode {
                auto_cut: true,
                mirror: false,
            },
            cut_every: Some(1),
            advanced: AdvancedMode::from_byte(0x0C),
            margin_dots: 14,
            compression: Some(Compression::Tiff),
            raster_command: RasterCommand::UpperG,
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
            page: PageKind::Other,
            last_page: true,
            ..sample_settings()
        };
        let page = encode_page(&settings, &[[0u8; 16]]);
        assert_eq!(page[4 + 11], 0x01, "n9 marks other page");
        assert_eq!(*page.last().unwrap(), 0x1A);
    }

    #[test]
    fn uncompressed_page_has_no_compression_command() {
        let settings = PageSettings {
            compression: None,
            raster_command: RasterCommand::LowerG,
            ..sample_settings()
        };
        let page = encode_page(&settings, &[[0u8; 16]]);
        // ESC i a, ESC i z, ESC i M, ESC i A, ESC i K, ESC i d, then the line.
        let line_at = 4 + 13 + 4 + 4 + 4 + 5;
        assert_eq!(&page[line_at..line_at + 3], &[0x67, 0x10, 0x00]);
        assert_eq!(page.len(), line_at + 19 + 1);
    }

    #[test]
    fn job_start_is_invalidate_and_initialize() {
        for n in [100, 200] {
            let start = job_start(n);
            assert_eq!(start.len(), n + 2);
            assert!(start[..n].iter().all(|&b| b == 0));
            assert_eq!(&start[n..], &[0x1B, 0x40]);
        }
    }
}
