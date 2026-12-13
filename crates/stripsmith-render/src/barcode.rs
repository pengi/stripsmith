//! 1D barcodes and QR codes at whole-dot module widths.

use rxing::oned::{
    CodaBarWriter, Code39Writer, Code93Writer, Code128Writer, EAN8Writer, EAN13Writer, ITFWriter,
    OneDimensionalCodeWriter, UPCEWriter,
};
use rxing::{BarcodeFormat, EncodeHints, Exceptions, MultiFormatWriter, Writer};
use stripsmith_model::{
    AlignH, AlignV, BarcodeProps, FontRef, ModuleSize, QR_MAX_MODULE_SIZE, QR_MAX_QUIET_ZONE,
    QrEcc, QrProps, Symbology,
};

use crate::facts::{BarcodeFacts, QrFacts, round2};
use crate::fonts::FontStore;
use crate::issue::RenderIssueCode;
use crate::raster::Coverage;
use crate::text::{BoxPx, SizeRule, TextSpec, draw_text};

/// Share of the bounds height the human-readable text takes.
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

/// Failure of a barcode or QR element: the issue and, when the data
/// encoded, the facts of the symbol that did not fit.
pub(crate) type Failure<F> = (Note, Option<F>);

pub(crate) fn draw_barcode(
    store: &mut FontStore,
    cov: &mut Coverage,
    props: &BarcodeProps,
    px_per_pt: f64,
    dots_per_mm: f64,
    id: &str,
) -> Result<(Vec<Note>, BarcodeFacts), Failure<BarcodeFacts>> {
    let name = props.symbology.name();
    let pattern = encode_1d(props.symbology, &props.data).map_err(|reason| {
        (
            (
                RenderIssueCode::InvalidBarcodeData,
                format!("Invalid {name} data `{}` in `{id}`: {reason}", props.data),
            ),
            None,
        )
    })?;
    let total = pattern.quiet_left + pattern.modules.len() + pattern.quiet_right;
    let mm = |dots: usize| dots as f64 / dots_per_mm;
    let facts = |module: usize| BarcodeFacts {
        modules: total,
        bar_dots: module,
        width_mm: round2(mm(total * module)),
        min_width_mm: round2(mm(total)),
    };
    let Some((module, offset)) = module_layout(total, cov.width()) else {
        return Err((
            (
                RenderIssueCode::BarcodeTooSmall,
                format!(
                    "Cannot fit {name} `{id}` in {:.1} mm bounds, needs {:.1} mm",
                    mm(cov.width()),
                    mm(total)
                ),
            ),
            Some(facts(0)),
        ));
    };
    let h = cov.height();
    let x_bars = offset + pattern.quiet_left * module;
    let bars_w = pattern.modules.len() * module;
    let mut notes = Vec::new();
    // One-dot bars (0.14 mm at 180 dpi) blur with ink spread and scan
    // poorly, as one-dot QR modules do.
    if module == 1 {
        notes.push((
            RenderIssueCode::BarcodeLowResolution,
            format!(
                "{name} `{id}` has 1-dot bars: enlarge bounds to {:.1} mm for 2-dot bars",
                mm(total * 2)
            ),
        ));
    }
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
    Ok((notes, facts(module)))
}

/// Returns the quiet zone in modules. Validation reports out-of-range
/// values; clamping keeps the render defined meanwhile.
fn qr_quiet_zone(props: &QrProps) -> usize {
    usize::from(props.quiet_zone.min(QR_MAX_QUIET_ZONE))
}

/// Returns a fixed module size in dots, clamped like the quiet zone.
fn qr_module_dots(dots: u8) -> usize {
    usize::from(dots.clamp(1, QR_MAX_MODULE_SIZE))
}

/// Returns the side in dots of a QR code with a fixed module size, quiet
/// zone included, as [`draw_qr`] draws it; `None` for a module size that
/// fits the box and for data that does not encode.
pub(crate) fn qr_side_dots(props: &QrProps) -> Option<usize> {
    let ModuleSize::Fixed(dots) = props.module_size else {
        return None;
    };
    let module = qr_module_dots(dots);
    let matrix = encode_qr(&props.data, props.error_correction).ok()?;
    Some((matrix.len() + 2 * qr_quiet_zone(props)) * module)
}

pub(crate) fn draw_qr(
    cov: &mut Coverage,
    props: &QrProps,
    dots_per_mm: f64,
    id: &str,
) -> Result<(Option<Note>, QrFacts), Failure<QrFacts>> {
    let matrix = encode_qr(&props.data, props.error_correction).map_err(|reason| {
        (
            (
                RenderIssueCode::InvalidBarcodeData,
                format!("Invalid QR code data in `{id}`: {reason}"),
            ),
            None,
        )
    })?;
    let quiet = qr_quiet_zone(props);
    let n = matrix.len() + 2 * quiet;
    let side = cov.width().min(cov.height());
    let mm = |dots: usize| dots as f64 / dots_per_mm;
    let facts = |module: usize| QrFacts {
        modules: matrix.len(),
        quiet_zone: quiet,
        module_dots: module,
        size_mm: round2(mm(n * module)),
    };
    let mut warning = None;
    let module = match props.module_size {
        ModuleSize::Fixed(dots) => {
            let module = qr_module_dots(dots);
            if n * module > side {
                return Err((
                    (
                        RenderIssueCode::BarcodeTooSmall,
                        format!(
                            "QR code `{id}` needs {:.1} mm at {module}-dot modules, bounds are {:.1} mm",
                            mm(n * module),
                            mm(side)
                        ),
                    ),
                    Some(facts(module)),
                ));
            }
            module
        }
        ModuleSize::FitBox => {
            let Some((module, _)) = module_layout(n, side) else {
                return Err((
                    (
                        RenderIssueCode::BarcodeTooSmall,
                        format!(
                            "Cannot fit QR code `{id}` in {:.1} mm bounds, needs {:.1} mm",
                            mm(side),
                            mm(n)
                        ),
                    ),
                    Some(facts(0)),
                ));
            };
            // One-dot modules (0.14 mm at 180 dpi) scan poorly with most
            // readers. A fixed module size is the user's explicit choice.
            if module == 1 {
                warning = Some((
                    RenderIssueCode::BarcodeLowResolution,
                    format!(
                        "QR code `{id}` has 1-dot modules, expected at least 2 dots: enlarge bounds to {:.1} mm",
                        mm(n * 2)
                    ),
                ));
            }
            module
        }
    };
    let x0 = (cov.width() - module * n) / 2 + quiet * module;
    let y0 = (cov.height() - module * n) / 2 + quiet * module;
    for (y, row) in matrix.iter().enumerate() {
        for (x, on) in row.iter().enumerate() {
            if *on {
                fill(cov, x0 + x * module, y0 + y * module, module, module);
            }
        }
    }
    Ok((warning, facts(module)))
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

    const DPMM: f64 = 180.0 / 25.4;

    fn qr(data: &str) -> QrProps {
        QrProps {
            data: data.into(),
            error_correction: QrEcc::Low,
            ..QrProps::default()
        }
    }

    #[test]
    fn qr_too_small_gives_note() {
        let mut cov = Coverage::new(20, 20);
        let (err, facts) = draw_qr(&mut cov, &qr("x"), DPMM, "qr-1").unwrap_err();
        assert_eq!(err.0, RenderIssueCode::BarcodeTooSmall);
        assert_eq!(
            err.1,
            "Cannot fit QR code `qr-1` in 2.8 mm bounds, needs 4.1 mm"
        );
        assert_eq!(facts.unwrap().module_dots, 0);
    }

    #[test]
    fn qr_with_one_dot_modules_warns() {
        let mut cov = Coverage::new(29, 29);
        let (note, facts) = draw_qr(&mut cov, &qr("x"), DPMM, "qr-1").unwrap();
        assert_eq!(note.unwrap().0, RenderIssueCode::BarcodeLowResolution);
        assert_eq!(
            facts,
            QrFacts {
                modules: 21,
                quiet_zone: 4,
                module_dots: 1,
                size_mm: 4.09,
            }
        );
        let mut cov = Coverage::new(58, 58);
        let (note, facts) = draw_qr(&mut cov, &qr("x"), DPMM, "qr-1").unwrap();
        assert!(note.is_none());
        assert_eq!(facts.module_dots, 2);
    }

    #[test]
    fn qr_quiet_zone_frees_room_for_modules() {
        // 7 mm bounds on 9 mm tape: 49 dots. 29 modules give 1-dot modules,
        // 21 without quiet zone give 2-dot modules.
        let mut cov = Coverage::new(49, 49);
        let props = QrProps {
            quiet_zone: 0,
            ..qr("x")
        };
        let (note, facts) = draw_qr(&mut cov, &props, DPMM, "qr-1").unwrap();
        assert!(note.is_none());
        assert_eq!((facts.quiet_zone, facts.module_dots), (0, 2));
        // Centred: (49 - 42) / 2 = 3 dots offset; the finder pattern's
        // corner module is dark.
        assert_eq!(cov.get(3, 3), 255);
        assert_eq!(cov.get(2, 2), 0);
    }

    #[test]
    fn qr_fixed_module_size_is_centred_or_overflows() {
        let props = QrProps {
            module_size: ModuleSize::Fixed(2),
            ..qr("x")
        };
        // 29 modules at 2 dots = 58 dots, centred in 80: offset 11, finder
        // starts 4 modules (8 dots) further.
        let mut cov = Coverage::new(80, 70);
        let (note, facts) = draw_qr(&mut cov, &props, DPMM, "q").unwrap();
        assert!(note.is_none());
        assert_eq!(facts.module_dots, 2);
        assert_eq!(facts.size_mm, 8.18);
        assert_eq!(cov.get(11 + 8, 6 + 8), 255);
        assert_eq!(cov.get(11 + 7, 6 + 8), 0);

        let mut cov = Coverage::new(80, 35);
        let (err, facts) = draw_qr(&mut cov, &props, DPMM, "q").unwrap_err();
        assert_eq!(err.0, RenderIssueCode::BarcodeTooSmall);
        assert_eq!(
            err.1,
            "QR code `q` needs 8.2 mm at 2-dot modules, bounds are 4.9 mm"
        );
        assert_eq!(facts.unwrap().module_dots, 2);

        // A fixed one-dot module is the user's choice: no warning.
        let props = QrProps {
            module_size: ModuleSize::Fixed(1),
            ..qr("x")
        };
        let mut cov = Coverage::new(80, 80);
        let (note, facts) = draw_qr(&mut cov, &props, DPMM, "q").unwrap();
        assert!(note.is_none());
        assert_eq!(facts.module_dots, 1);
    }

    #[test]
    fn format_hints_match_encoder() {
        let accepted = [
            (Symbology::Code128, "abc ~!{}"),
            (Symbology::Code39, "abc-12"),
            (Symbology::Code93, "abc-12"),
            (Symbology::Codabar, "12-34$5"),
            (Symbology::Codabar, "A12:34/5.6+B"),
            (Symbology::Ean13, "590123412345"),
            (Symbology::Ean13, "5901234123457"),
            (Symbology::Ean8, "9638507"),
            (Symbology::Ean8, "96385074"),
            (Symbology::UpcA, "03600029145"),
            (Symbology::UpcA, "036000291452"),
            (Symbology::UpcE, "0123456"),
            (Symbology::UpcE, "01234565"),
            (Symbology::Itf, "1234"),
        ];
        for (s, data) in accepted {
            assert!(
                encode_1d(s, data).is_ok(),
                "{s:?} `{data}` ({})",
                s.format_hint()
            );
        }
        let long39 = "A".repeat(81);
        let lower80 = "a".repeat(41);
        let rejected = [
            (Symbology::Code128, "é"),
            (Symbology::Code39, long39.as_str()),
            (Symbology::Code39, lower80.as_str()),
            (Symbology::Code93, lower80.as_str()),
            (Symbology::Codabar, "12x"),
            (Symbology::Ean13, "59012341234"),
            (Symbology::Ean8, "963850"),
            (Symbology::UpcA, "0360002914"),
            (Symbology::UpcE, "2123456"),
            (Symbology::Itf, "123"),
        ];
        for (s, data) in rejected {
            assert!(
                encode_1d(s, data).is_err(),
                "{s:?} `{data}` ({})",
                s.format_hint()
            );
        }
        assert!(encode_1d(Symbology::Itf, &"1".repeat(82)).is_err());
        assert!(encode_1d(Symbology::Itf, &"1".repeat(80)).is_ok());
    }
}
