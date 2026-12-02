//! 1D barcodes and QR codes at whole-dot module widths.

use rxing::oned::{
    CodaBarWriter, Code39Writer, Code93Writer, Code128Writer, EAN8Writer, EAN13Writer, ITFWriter,
    OneDimensionalCodeWriter, UPCEWriter,
};
use rxing::{BarcodeFormat, EncodeHints, Exceptions, MultiFormatWriter, Writer};
use stripsmith_model::{AlignH, AlignV, BarcodeProps, FontRef, QrEcc, QrProps, Symbology};

use crate::fonts::FontStore;
use crate::issue::RenderIssueCode;
use crate::raster::Coverage;
use crate::text::{BoxPx, SizeRule, TextSpec, draw_text};

/// QR quiet zone in modules (ISO/IEC 18004).
const QR_QUIET: usize = 4;

/// Share of the frame height the human-readable text takes.
const TEXT_SHARE: f32 = 0.28;

pub(crate) type Note = (RenderIssueCode, String);

/// Bar pattern of a 1D symbol, one entry per module, plus its quiet zones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pattern {
    pub modules: Vec<bool>,
    pub quiet_left: usize,
    pub quiet_right: usize,
    /// Human-readable text (data plus computed check digit where the
    /// symbology has one).
    pub text: String,
}

pub(crate) fn symbology_name(s: Symbology) -> &'static str {
    match s {
        Symbology::Code128 => "Code 128",
        Symbology::Code39 => "Code 39",
        Symbology::Code93 => "Code 93",
        Symbology::Codabar => "Codabar",
        Symbology::Ean13 => "EAN-13",
        Symbology::Ean8 => "EAN-8",
        Symbology::UpcA => "UPC-A",
        Symbology::UpcE => "UPC-E",
        Symbology::Itf => "ITF",
    }
}

fn quiet_zone(s: Symbology) -> (usize, usize) {
    match s {
        Symbology::Ean13 => (11, 7),
        Symbology::Ean8 => (7, 7),
        Symbology::UpcA => (9, 9),
        Symbology::UpcE => (9, 7),
        _ => (10, 10),
    }
}

/// Returns the GS1 mod-10 check digit of `digits`.
fn gs1_check_digit(digits: &str) -> char {
    let sum: u32 = digits
        .bytes()
        .rev()
        .enumerate()
        .map(|(i, b)| u32::from(b - b'0') * if i % 2 == 0 { 3 } else { 1 })
        .sum();
    char::from(b'0' + ((10 - sum % 10) % 10) as u8)
}

fn exception_text(e: &Exceptions) -> String {
    let s = e.to_string();
    match s.split_once(" - ") {
        Some((_, detail)) => detail.to_owned(),
        None => s,
    }
}

/// Checks numeric symbologies up front for clearer messages than the
/// encoder gives. Returns the human-readable text.
fn check_numeric(s: Symbology, data: &str) -> Result<String, String> {
    let lengths: &[usize] = match s {
        Symbology::Ean13 => &[12, 13],
        Symbology::Ean8 => &[7, 8],
        Symbology::UpcA => &[11, 12],
        Symbology::UpcE => &[7, 8],
        Symbology::Itf => &[],
        _ => return Ok(data.to_owned()),
    };
    if !data.bytes().all(|b| b.is_ascii_digit()) {
        return Err("expected digits only".to_owned());
    }
    if s == Symbology::Itf {
        if !data.len().is_multiple_of(2) {
            return Err("expected even number of digits".to_owned());
        }
        return Ok(data.to_owned());
    }
    if !lengths.contains(&data.len()) {
        return Err(format!(
            "expected {} or {} digits, got {}",
            lengths[0],
            lengths[1],
            data.len()
        ));
    }
    if s == Symbology::UpcE && !data.starts_with(['0', '1']) {
        return Err("expected number system 0 or 1".to_owned());
    }
    let full = if data.len() == lengths[0] && s != Symbology::UpcE {
        format!("{data}{}", gs1_check_digit(data))
    } else {
        data.to_owned()
    };
    if s != Symbology::UpcE {
        let (body, check) = full.split_at(full.len() - 1);
        if !check.starts_with(gs1_check_digit(body)) {
            return Err(format!("expected check digit {}", gs1_check_digit(body)));
        }
    }
    Ok(full)
}

/// Encodes `data` into a bar pattern; the error is a short reason.
pub(crate) fn encode_1d(s: Symbology, data: &str) -> Result<Pattern, String> {
    if data.is_empty() {
        return Err("expected non-empty data".to_owned());
    }
    let text = check_numeric(s, data)?;
    let modules = match s {
        Symbology::Code128 => Code128Writer.encode_oned(data),
        Symbology::Code39 => Code39Writer.encode_oned(data),
        Symbology::Code93 => Code93Writer.encode_oned(data),
        Symbology::Codabar => CodaBarWriter.encode_oned(data),
        Symbology::Ean13 => EAN13Writer.encode_oned(data),
        Symbology::Ean8 => EAN8Writer.encode_oned(data),
        // UPC-A is EAN-13 with number system digit 0; the bars are identical.
        Symbology::UpcA => EAN13Writer.encode_oned(&format!("0{data}")),
        Symbology::UpcE => UPCEWriter.encode_oned(data),
        Symbology::Itf => ITFWriter.encode_oned(data),
    }
    .map_err(|e| exception_text(&e))?;
    let (quiet_left, quiet_right) = quiet_zone(s);
    Ok(Pattern {
        modules,
        quiet_left,
        quiet_right,
        text,
    })
}

/// Encodes `data` as a QR matrix (rows of modules, no quiet zone).
pub(crate) fn encode_qr(data: &str, ecc: QrEcc) -> Result<Vec<Vec<bool>>, String> {
    if data.is_empty() {
        return Err("expected non-empty data".to_owned());
    }
    let level = match ecc {
        QrEcc::Low => "L",
        QrEcc::Medium => "M",
        QrEcc::Quartile => "Q",
        QrEcc::High => "H",
    };
    let hints = EncodeHints {
        ErrorCorrection: Some(level.to_owned()),
        Margin: Some("0".to_owned()),
        ..EncodeHints::default()
    };
    let m = MultiFormatWriter
        .encode_with_hints(data, &BarcodeFormat::QR_CODE, 0, 0, &hints)
        .map_err(|e| exception_text(&e))?;
    let n = m.getWidth();
    Ok((0..n)
        .map(|y| (0..n).map(|x| m.get(x, y)).collect())
        .collect())
}

/// Returns the largest whole-dot module width at which `modules` fit into
/// `available` dots, with the left offset that centres them; `None` when
/// even one dot per module does not fit.
pub(crate) fn module_layout(modules: usize, available: usize) -> Option<(usize, usize)> {
    if modules == 0 {
        return None;
    }
    let module = available / modules;
    (module > 0).then(|| (module, (available - module * modules) / 2))
}

fn fill(cov: &mut Coverage, x: usize, y: usize, w: usize, h: usize) {
    for yy in y..y + h {
        for xx in x..x + w {
            cov.set(xx, yy, 255);
        }
    }
}

pub(crate) fn draw_barcode(
    store: &mut FontStore,
    cov: &mut Coverage,
    props: &BarcodeProps,
    px_per_pt: f64,
    dots_per_mm: f64,
    id: &str,
) -> Result<Vec<Note>, Note> {
    let name = symbology_name(props.symbology);
    let pattern = encode_1d(props.symbology, &props.data).map_err(|reason| {
        (
            RenderIssueCode::InvalidBarcodeData,
            format!("Invalid {name} data `{}` in `{id}`: {reason}", props.data),
        )
    })?;
    let total = pattern.quiet_left + pattern.modules.len() + pattern.quiet_right;
    let (module, offset) = module_layout(total, cov.width()).ok_or_else(|| {
        (
            RenderIssueCode::BarcodeTooSmall,
            format!(
                "Cannot fit {name} `{id}` in {:.1} mm frame, needs {:.1} mm",
                cov.width() as f64 / dots_per_mm,
                total as f64 / dots_per_mm
            ),
        )
    })?;
    let h = cov.height();
    let x_bars = offset + pattern.quiet_left * module;
    let bars_w = pattern.modules.len() * module;
    let mut notes = Vec::new();
    let mut bar_h = h;
    if props.show_text && !pattern.text.is_empty() {
        let text_h = (h as f32 * TEXT_SHARE).round();
        let gap = (h as f32 / 40.0).round().max(1.0);
        if (h as f32) - text_h - gap >= 1.0 {
            bar_h = (h as f32 - text_h - gap) as usize;
            let area = BoxPx {
                x: x_bars as f32,
                y: h as f32 - text_h,
                w: bars_w as f32,
                h: text_h,
            };
            let font = FontRef::default();
            let spec = TextSpec {
                element: id,
                content: &pattern.text,
                font: &font,
                size: SizeRule::Fit(f64::from(text_h) / px_per_pt),
                align_h: AlignH::Center,
                align_v: AlignV::Center,
                line_spacing: 1.0,
                px_per_pt,
            };
            let out = draw_text(store, cov, area, &spec);
            notes.extend(out.notes);
        }
    }
    for (i, on) in pattern.modules.iter().enumerate() {
        if *on {
            fill(cov, x_bars + i * module, 0, module, bar_h);
        }
    }
    Ok(notes)
}

pub(crate) fn draw_qr(
    cov: &mut Coverage,
    props: &QrProps,
    dots_per_mm: f64,
    id: &str,
) -> Result<Option<Note>, Note> {
    let matrix = encode_qr(&props.data, props.ecc).map_err(|reason| {
        (
            RenderIssueCode::InvalidBarcodeData,
            format!("Invalid QR code data in `{id}`: {reason}"),
        )
    })?;
    let n = matrix.len() + 2 * QR_QUIET;
    let side = cov.width().min(cov.height());
    let (module, _) = module_layout(n, side).ok_or_else(|| {
        (
            RenderIssueCode::BarcodeTooSmall,
            format!(
                "Cannot fit QR code `{id}` in {:.1} mm frame, needs {:.1} mm",
                side as f64 / dots_per_mm,
                n as f64 / dots_per_mm
            ),
        )
    })?;
    // One-dot modules (0.14 mm at 180 dpi) scan poorly with most readers.
    let warning = (module == 1).then(|| {
        (
            RenderIssueCode::BarcodeLowResolution,
            format!(
                "QR code `{id}` has 1-dot modules, expected at least 2 dots: enlarge frame to {:.1} mm",
                (n * 2) as f64 / dots_per_mm
            ),
        )
    });
    let x0 = (cov.width() - module * n) / 2 + QR_QUIET * module;
    let y0 = (cov.height() - module * n) / 2 + QR_QUIET * module;
    for (y, row) in matrix.iter().enumerate() {
        for (x, on) in row.iter().enumerate() {
            if *on {
                fill(cov, x0 + x * module, y0 + y * module, module, module);
            }
        }
    }
    Ok(warning)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_width_is_whole_dots_and_centred() {
        assert_eq!(module_layout(95, 300), Some((3, 7)));
        assert_eq!(module_layout(95, 95), Some((1, 0)));
        assert_eq!(module_layout(95, 94), None);
        for avail in 100..400 {
            let (m, off) = module_layout(113, avail).unwrap_or((0, 0));
            if m > 0 {
                assert!(m * 113 <= avail && (m + 1) * 113 > avail);
                assert_eq!(off, (avail - m * 113) / 2);
            }
        }
    }

    #[test]
    fn ean13_check_digit_added_and_verified() {
        let p = encode_1d(Symbology::Ean13, "400638133393").unwrap();
        assert_eq!(p.text, "4006381333931");
        assert_eq!(p.modules.len(), 95);
        assert!(encode_1d(Symbology::Ean13, "4006381333931").is_ok());
        assert_eq!(
            encode_1d(Symbology::Ean13, "4006381333932").unwrap_err(),
            "expected check digit 1"
        );
        assert_eq!(
            encode_1d(Symbology::Ean13, "40063813339AB").unwrap_err(),
            "expected digits only"
        );
    }

    #[test]
    fn all_symbologies_encode() {
        let cases = [
            (Symbology::Code128, "ABC-123"),
            (Symbology::Code39, "ABC-123"),
            (Symbology::Code93, "ABC-123"),
            (Symbology::Codabar, "A40156B"),
            (Symbology::Ean13, "590123412345"),
            (Symbology::Ean8, "9638507"),
            (Symbology::UpcA, "03600029145"),
            (Symbology::UpcE, "01234565"),
            (Symbology::Itf, "12345678"),
        ];
        for (s, data) in cases {
            let p = encode_1d(s, data).unwrap_or_else(|e| panic!("{s:?}: {e}"));
            assert!(p.modules.len() > 20, "{s:?}");
            assert!(p.modules[0], "{s:?} starts with a bar");
        }
        assert!(encode_1d(Symbology::Itf, "123").is_err());
        assert!(encode_1d(Symbology::Code128, "").is_err());
    }

    #[test]
    fn qr_matrix_and_utf8() {
        let m = encode_qr("Ada Lovelace", QrEcc::Medium).unwrap();
        assert_eq!(m.len(), 21);
        assert!(m[0][0] && m[0][6] && !m[0][7]);
        assert!(encode_qr("Grüße 東京", QrEcc::High).is_ok());
        assert!(encode_qr("", QrEcc::Low).is_err());
    }

    #[test]
    fn qr_too_small_gives_note() {
        let mut cov = Coverage::new(20, 20);
        let props = QrProps {
            data: "x".into(),
            ecc: QrEcc::Low,
        };
        let err = draw_qr(&mut cov, &props, 180.0 / 25.4, "qr-1").unwrap_err();
        assert_eq!(err.0, RenderIssueCode::BarcodeTooSmall);
        assert_eq!(
            err.1,
            "Cannot fit QR code `qr-1` in 2.8 mm frame, needs 4.1 mm"
        );
    }

    #[test]
    fn qr_with_one_dot_modules_warns() {
        let props = QrProps {
            data: "x".into(),
            ecc: QrEcc::Low,
        };
        let mut cov = Coverage::new(29, 29);
        let note = draw_qr(&mut cov, &props, 180.0 / 25.4, "qr-1")
            .unwrap()
            .unwrap();
        assert_eq!(note.0, RenderIssueCode::BarcodeLowResolution);
        let mut cov = Coverage::new(58, 58);
        assert!(
            draw_qr(&mut cov, &props, 180.0 / 25.4, "qr-1")
                .unwrap()
                .is_none()
        );
    }
}
