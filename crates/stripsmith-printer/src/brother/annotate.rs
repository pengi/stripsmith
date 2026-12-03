//! Splits a raster byte stream into commands with their meaning, for
//! inspecting dumps.

use std::ops::Range;

use stripsmith_model::RasterProtocol;

use super::commands::{self, AdvancedMode, ESC, PageKind, PrintInfo, VariousMode, esc_i};
use super::packbits;
use super::raster::pin_is_set;

/// One command (or run of identical commands) found in a stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Byte range in the stream.
    pub range: Range<usize>,
    pub text: String,
    /// Expanded raster line for `G` commands, as `#`/`.` per head pin.
    pub pins: Option<String>,
}

/// Splits `stream` into commands of a model speaking `protocol`, whose
/// raster command and line length decode the raster lines. Unknown bytes
/// become one item each.
pub fn annotate(stream: &[u8], protocol: &RasterProtocol) -> Vec<Item> {
    let line_bytes = protocol.line_bytes as usize;
    let raster_command = protocol.raster_command.byte();
    let mut items = Vec::new();
    let mut tiff = false;
    let mut i = 0;
    let item = |range: Range<usize>, text: String| Item {
        range,
        text,
        pins: None,
    };
    while i < stream.len() {
        let start = i;
        let rest = &stream[i..];
        match rest[0] {
            0x00 => {
                let n = rest.iter().take_while(|&&b| b == 0).count();
                i += n;
                items.push(item(start..i, format!("Invalidate (NULL) x{n}")));
            }
            commands::ZERO_RASTER => {
                let n = rest
                    .iter()
                    .take_while(|&&b| b == commands::ZERO_RASTER)
                    .count();
                i += n;
                let note = if tiff {
                    ""
                } else {
                    " [invalid: TIFF mode not selected]"
                };
                items.push(item(
                    start..i,
                    format!("Zero raster graphics (Z) x{n}{note}"),
                ));
            }
            commands::PRINT => {
                i += 1;
                items.push(item(
                    start..i,
                    "Print command (FF): end of page, not last".into(),
                ));
            }
            commands::PRINT_WITH_FEED => {
                i += 1;
                items.push(item(
                    start..i,
                    "Print command with feeding (Control-Z): end of last page".into(),
                ));
            }
            commands::SELECT_COMPRESSION if rest.len() >= 2 => {
                i += 2;
                tiff = rest[1] == 2;
                let mode = match rest[1] {
                    0 => "no compression",
                    1 => "reserved (disabled)",
                    2 => "TIFF (PackBits)",
                    _ => "unknown",
                };
                items.push(item(
                    start..i,
                    format!("Select compression mode (M): {mode}"),
                ));
            }
            c if c == raster_command && rest.len() >= 3 => {
                let k = usize::from(u16::from_le_bytes([rest[1], rest[2]]));
                let name = char::from(c);
                let Some(data) = rest.get(3..3 + k) else {
                    i = stream.len();
                    items.push(item(
                        start..i,
                        format!("Raster graphics transfer ({name}) k={k}: truncated"),
                    ));
                    continue;
                };
                i += 3 + k;
                items.push(raster_item(start..i, name, k, data, tiff, line_bytes));
            }
            ESC if rest.len() >= 2 && rest[1] == b'@' => {
                i += 2;
                items.push(item(start..i, "Initialize (ESC @)".into()));
            }
            ESC if rest.len() >= 3 && rest[1] == b'i' => {
                let (len, text) = esc_i_command(rest);
                i += len.min(rest.len());
                items.push(item(start..i, text));
            }
            other => {
                i += 1;
                items.push(item(start..i, format!("Unknown byte {other:02X}h")));
            }
        }
    }
    items
}

fn raster_item(
    range: Range<usize>,
    name: char,
    k: usize,
    data: &[u8],
    tiff: bool,
    line_bytes: usize,
) -> Item {
    let expanded = if tiff {
        packbits::decode(data)
    } else {
        Ok(data.to_vec())
    };
    let mut line = vec![0u8; line_bytes];
    let note = match expanded {
        Ok(bytes) => {
            // Over-long data is cut off and short data zero-filled (p. 37).
            let n = bytes.len().min(line_bytes);
            line[..n].copy_from_slice(&bytes[..n]);
            if bytes.len() == line_bytes {
                String::new()
            } else {
                format!(" [expands to {} bytes, expected {line_bytes}]", bytes.len())
            }
        }
        Err(e) => format!(" [{e}]"),
    };
    let head_pins = line_bytes * 8;
    let on = (0..head_pins).filter(|&p| pin_is_set(&line, p)).count();
    let pins: String = (0..head_pins)
        .map(|p| if pin_is_set(&line, p) { '#' } else { '.' })
        .collect();
    Item {
        range,
        text: format!("Raster graphics transfer ({name}) k={k}, {on} pins on{note}"),
        pins: Some(pins),
    }
}

/// Returns the length and description of an `ESC i x` command.
fn esc_i_command(rest: &[u8]) -> (usize, String) {
    let param = |n: usize| rest.get(3 + n).copied();
    let truncated = |name: &str| (rest.len(), format!("{name}: truncated"));
    match rest[2] {
        esc_i::STATUS_REQUEST => (3, "Status information request (ESC i S)".into()),
        esc_i::COMMAND_MODE => match param(0) {
            Some(m) => {
                let mode = match m {
                    0 => "ESC/P",
                    1 => "raster",
                    3 => "P-touch Template",
                    _ => "unknown",
                };
                (4, format!("Switch dynamic command mode (ESC i a): {mode}"))
            }
            None => truncated("Switch dynamic command mode"),
        },
        esc_i::AUTO_STATUS => match param(0) {
            Some(n) => {
                let mode = if n == 0 { "notify" } else { "do not notify" };
                (
                    4,
                    format!("Switch automatic status notification mode (ESC i !): {mode}"),
                )
            }
            None => truncated("Switch automatic status notification mode"),
        },
        esc_i::PRINT_INFO => match rest.get(3..13) {
            Some(p) => {
                let pi = PrintInfo::decode(p.try_into().expect("slice of 10"));
                (13, describe_print_info(&pi))
            }
            None => truncated("Print information command"),
        },
        esc_i::VARIOUS_MODE => match param(0) {
            Some(b) => {
                let m = VariousMode::from_byte(b);
                let unused = if b & 0x3F != 0 {
                    ", unused bits set"
                } else {
                    ""
                };
                (
                    4,
                    format!(
                        "Various mode settings (ESC i M) {b:02X}h: auto cut {}, mirror {}{unused}",
                        on_off(m.auto_cut),
                        on_off(m.mirror)
                    ),
                )
            }
            None => truncated("Various mode settings"),
        },
        esc_i::CUT_EVERY => match param(0) {
            Some(n) => (
                4,
                format!("Specify page number in \"cut each * labels\" (ESC i A): {n}"),
            ),
            None => truncated("Specify page number in \"cut each * labels\""),
        },
        esc_i::ADVANCED_MODE => match param(0) {
            Some(b) => {
                let m = AdvancedMode::from_byte(b);
                let unused = if b & 0x23 != 0 {
                    ", unused bits set"
                } else {
                    ""
                };
                (
                    4,
                    format!(
                        "Advanced mode settings (ESC i K) {b:02X}h: half cut {}, {}, special tape {}, high resolution {}, no buffer clearing {}{unused}",
                        on_off(m.half_cut),
                        if m.no_chain_printing {
                            "no chain printing"
                        } else {
                            "chain printing"
                        },
                        on_off(m.special_tape),
                        on_off(m.high_resolution),
                        on_off(m.no_buffer_clearing)
                    ),
                )
            }
            None => truncated("Advanced mode settings"),
        },
        esc_i::MARGIN => match rest.get(3..5) {
            Some(p) => {
                let dots = u16::from_le_bytes([p[0], p[1]]);
                (5, format!("Specify margin amount (ESC i d): {dots} dots"))
            }
            None => truncated("Specify margin amount"),
        },
        other => (
            3,
            format!("Unknown command ESC i {other:02X}h (parameter length unknown)"),
        ),
    }
}

fn describe_print_info(pi: &PrintInfo) -> String {
    let flags: Vec<&str> = [
        (0x02, "KIND"),
        (0x04, "WIDTH"),
        (0x08, "LENGTH"),
        (0x40, "QUALITY"),
        (0x80, "RECOVER"),
    ]
    .iter()
    .filter(|(m, _)| pi.valid_flags & m != 0)
    .map(|(_, n)| *n)
    .collect();
    format!(
        "Print information command (ESC i z): valid {:02X}h [{}], media type {:02X}h, width {} mm, length {} mm, {} raster lines, {}",
        pi.valid_flags,
        flags.join(" "),
        pi.media_type,
        pi.width_mm,
        pi.length_mm,
        pi.raster_lines,
        match pi.page {
            PageKind::Starting => "starting page".to_owned(),
            PageKind::Other => "other page".to_owned(),
            PageKind::Last => "last page".to_owned(),
            PageKind::Unknown(b) => format!("unknown page kind {b}"),
        }
    )
}

fn on_off(b: bool) -> &'static str {
    if b { "on" } else { "off" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brother::commands::Compression;
    use crate::brother::page::{PageSettings, encode_page, job_start};
    use stripsmith_model::{RasterCommand, device_profile, pt_p750w};

    #[test]
    fn annotates_full_job() {
        let settings = PageSettings {
            media_type: 1,
            check_media_type: true,
            width_mm: 12,
            page: PageKind::Starting,
            various: VariousMode {
                auto_cut: true,
                mirror: false,
            },
            cut_every: Some(1),
            advanced: AdvancedMode::default(),
            margin_dots: 14,
            compression: Some(Compression::Tiff),
            raster_command: RasterCommand::UpperG,
            last_page: true,
        };
        let mut line = [0u8; 16];
        line[3] = 0x04;
        let mut stream = job_start(100);
        stream.extend(encode_page(&settings, &[[0; 16], [0; 16], line]));
        let items = annotate(&stream, &pt_p750w().protocol);
        let texts: Vec<&str> = items.iter().map(|i| i.text.as_str()).collect();
        assert_eq!(texts[0], "Invalidate (NULL) x100");
        assert_eq!(texts[1], "Initialize (ESC @)");
        assert!(texts[3].contains("valid 86h [KIND WIDTH RECOVER]"));
        assert!(texts[3].contains("3 raster lines, starting page"));
        assert!(texts[6].contains("chain printing"));
        assert_eq!(texts[8], "Select compression mode (M): TIFF (PackBits)");
        assert_eq!(texts[9], "Zero raster graphics (Z) x2");
        assert!(texts[10].starts_with("Raster graphics transfer (G)"));
        let pins = items[10].pins.as_ref().unwrap();
        assert_eq!(pins.find('#'), Some(29));
        assert!(texts[11].contains("Control-Z"));
        assert_eq!(items.last().unwrap().range.end, stream.len());
    }

    #[test]
    fn annotates_wide_lower_g_and_last_page() {
        // `g` lines decode only for a model that uses `g`.
        let h500 = device_profile("brother-pt-h500").unwrap();
        let items = annotate(&[0x4D, 0x02, 0x67, 0x02, 0x00, 0xF1, 0x00], &h500.protocol);
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].text, "Raster graphics transfer (g) k=2, 0 pins on");
        assert_eq!(
            annotate(&[0x67], &pt_p750w().protocol)[0].text,
            "Unknown byte 67h"
        );

        let p950 = device_profile("brother-pt-p950nw").unwrap();
        let mut line = vec![0u8; 70];
        line[69] = 0x01;
        let mut stream = vec![0x4D, 0x02];
        stream.extend(crate::brother::commands::raster_line(
            &line,
            Compression::Tiff,
            RasterCommand::UpperG,
        ));
        let items = annotate(&stream, &p950.protocol);
        assert_eq!(items[1].text, "Raster graphics transfer (G) k=4, 1 pins on");
        let pins = items[1].pins.as_ref().unwrap();
        assert_eq!((pins.len(), pins.find('#')), (560, Some(559)));

        let mut info = vec![
            0x1B, 0x69, 0x7A, 0x84, 0x00, 0x18, 0x00, 0xAA, 0x02, 0x00, 0x00,
        ];
        info.extend([0x02, 0x00]);
        let items = annotate(&info, &p950.protocol);
        assert!(
            items[0].text.ends_with("682 raster lines, last page"),
            "{}",
            items[0].text
        );
    }

    #[test]
    fn unknown_bytes_do_not_stall() {
        let items = annotate(&[0xAB, 0x1B, 0x69, 0x55, 0x4A], &pt_p750w().protocol);
        assert_eq!(items.len(), 3);
        assert!(items[1].text.contains("ESC i 55h"));
    }
}
