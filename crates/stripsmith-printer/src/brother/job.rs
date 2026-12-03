//! Byte stream of whole print jobs: label pages, margins and the finish page.
//!
//! Job layout (manual p. 5–7 and the PT-P750W driver sample on p. 11):
//! invalidate + `ESC @` once, then per page the full set of control codes
//! (`ESC i a`, `ESC i z`, `ESC i M`, `ESC i A`, `ESC i K`, `ESC i d`, `M`),
//! the raster lines and `FF`; the last page ends with `Control-Z`.
//! `ESC i z` n9 is 0 on the first page and 1 on the others (p. 32).
//!
//! Margins: the printer feeds the `ESC i d` amount before and after the
//! printed lines (p. 17, p. 34; the plan's print experiments measured
//! trailing + leading margin = 4 mm between chained labels with 14 dots).
//! A label's template margins are produced with that feed where possible:
//! the feed is the smaller of the two margins, at least the 2 mm minimum
//! (p. 17), and the same number of blank lines is removed from each end of
//! the raster. The rest of the larger margin stays as blank lines, so the
//! label on tape has the length of the preview.

use stripsmith_model::{DeviceProfile, MediaKind, TapeFamily, TapeWidth, mm_to_dots};

use super::commands::{AdvancedMode, Compression, VariousMode};
use super::media::{
    self, HEAD_PINS, LENGTH_HEAT_SHRINK, LENGTH_TZE_HIGH_RES, LENGTH_TZE_NORMAL, LengthLimits,
    MARGIN_HIGH_RES, MARGIN_NORMAL, MarginLimits, RASTER_LINE_BYTES,
};
use super::page::{self, PageSettings};
use crate::error::{Error, Mm, Result};
use crate::job::{CutMode, JobOptions, Label, blank_ends};

/// Raster lines of the finish page. The cutter sits a little over 25 mm
/// behind the print head, so the page must be longer than that distance:
/// the boundary between the waiting label and the page then reaches the
/// cutter during this job and cuts the label. The page is chained so the
/// blank itself is not cut off (verification run 4); it stays in the
/// printer as the lead-in of the next job.
pub const FINISH_LINES: usize = 200;

/// Encoded job ready to send.
#[derive(Debug, Clone, PartialEq)]
pub struct EncodedJob {
    pub bytes: Vec<u8>,
    pub pages: usize,
    /// Tape length of all pages including feed margins, mm.
    pub tape_mm: f64,
    pub warnings: Vec<String>,
}

/// Per-job settings derived from the profile and options.
struct Setup<'p> {
    tape: &'p TapeWidth,
    width_code: u8,
    media_type: Option<u8>,
    dpi: u32,
    margins: MarginLimits,
    lengths: LengthLimits,
    min_margin_dots: usize,
}

/// Returns the `ESC i z` media type code (p. 32) of a media kind, if the
/// manual defines one.
pub fn media_type_code(media: &MediaKind) -> Option<u8> {
    match media {
        MediaKind::Laminated => Some(0x01),
        MediaKind::NonLaminated => Some(0x03),
        MediaKind::HeatShrink => Some(0x11),
        MediaKind::HeatShrink3To1 => Some(0x17),
        _ => None,
    }
}

/// Returns the media family of a job; unknown media prints as flat tape.
pub fn job_family(opts: &JobOptions) -> TapeFamily {
    opts.media
        .as_ref()
        .map_or(TapeFamily::Tape, MediaKind::family)
}

fn setup<'p>(
    profile: &'p DeviceProfile,
    opts: &JobOptions,
    warnings: &mut Vec<String>,
) -> Result<Setup<'p>> {
    if profile.head_pins as usize != HEAD_PINS {
        return Err(Error::InvalidJob(format!(
            "Unsupported print head of {} pins, expected {HEAD_PINS}",
            profile.head_pins
        )));
    }
    let family = job_family(opts);
    let tape = profile
        .tape_geometry(family, opts.tape_width_mm)
        .ok_or_else(|| {
            let what = match family {
                TapeFamily::Tape => "tape".to_owned(),
                tube => tube.to_string(),
            };
            Error::InvalidJob(format!(
                "Unknown {what} width {} mm for {}",
                Mm(opts.tape_width_mm),
                profile.name
            ))
        })?;
    let width_code = if family == TapeFamily::Tape {
        // Status width codes are whole millimetres; 3.5 mm tape is code 4
        // (p. 27).
        let code = tape.width_mm.round() as u8;
        if media::tze_by_status_width(code).is_none() {
            return Err(super::Error::UnknownTapeWidth(code).into());
        }
        code
    } else {
        // p. 32 asks for the width in mm; a tube reports its nearest whole
        // mm (HS 17.7 mm: 18). Only verified codes are sent; 0 leaves the
        // WIDTH flag off, so the printer does not check the width.
        media::geometry(family, tape.width_mm).map_or(0, |g| g.status_width_mm)
    };
    if family != TapeFamily::Tape {
        // Tubes take full cuts only: the cutter must sever the sleeve.
        match opts.cut {
            CutMode::FullCut => {}
            CutMode::HalfCut => {
                return Err(Error::InvalidJob(format!(
                    "Cannot half cut {family}: full cut only"
                )));
            }
            CutMode::None => {
                return Err(Error::InvalidJob(format!(
                    "Missing cuts on {family}: full cut only"
                )));
            }
        }
        if opts.high_res {
            // p. 18 lists only 180 x 180 dpi limits for tubes.
            return Err(Error::InvalidJob(format!(
                "Unsupported high resolution on {family}"
            )));
        }
    }
    let media_type = match &opts.media {
        None => None,
        Some(m) => {
            let code = media_type_code(m);
            if code.is_none() {
                warnings.push(format!(
                    "Media {m} has no printer media code; media type not checked by printer"
                ));
            }
            code
        }
    };
    if opts.cut == CutMode::HalfCut {
        let media_ok = opts.media.as_ref().is_none_or(MediaKind::supports_half_cut);
        if !profile.supports_half_cut || !media_ok {
            let what = opts
                .media
                .as_ref()
                .map_or_else(|| profile.name.clone(), |m| format!("{m} tape"));
            return Err(Error::InvalidJob(format!("Cannot half cut on {what}")));
        }
    }
    if opts.chain && !profile.supports_chain_printing {
        return Err(Error::InvalidJob(format!(
            "Unsupported chain printing on {}",
            profile.name
        )));
    }
    let (dpi, margins, lengths) = if family != TapeFamily::Tape {
        (profile.dpi_x, MARGIN_NORMAL, LENGTH_HEAT_SHRINK)
    } else if opts.high_res {
        let dpi = profile.high_res_dpi_x.ok_or_else(|| {
            Error::InvalidJob(format!("Unsupported high resolution on {}", profile.name))
        })?;
        (dpi, MARGIN_HIGH_RES, LENGTH_TZE_HIGH_RES)
    } else {
        (profile.dpi_x, MARGIN_NORMAL, LENGTH_TZE_NORMAL)
    };
    let profile_min = mm_to_dots(tape.min_margin_mm, dpi).round().max(0.0) as usize;
    Ok(Setup {
        tape,
        width_code,
        media_type,
        dpi,
        margins,
        lengths,
        min_margin_dots: profile_min.max(usize::from(margins.min_dots)),
    })
}

fn page_settings(
    s: &Setup<'_>,
    opts: &JobOptions,
    margin_dots: u16,
    index: usize,
    count: usize,
) -> PageSettings {
    let last = index + 1 == count;
    // A feed-and-cut job ends with no chain printing on its last page; the
    // printer then feeds and full-cuts after it even with auto cut off
    // (verification run 3). The cut before a page follows that page's
    // settings, so the last page keeps the cut mode of the others: auto cut
    // on there would turn a strip's last half cut into a full cut.
    let end_cut = last && opts.feed_and_cut;
    let auto_cut = opts.cut == CutMode::FullCut;
    PageSettings {
        media_type: s.media_type,
        width_mm: s.width_code,
        starting_page: index == 0,
        various: VariousMode {
            auto_cut,
            mirror: false,
        },
        // `ESC i A` with auto cut on makes every label its own piece; with
        // half cut, auto cut stays off and the command is omitted, or the
        // labels get separated and padded (plan.md "Verification run 2").
        cut_every: auto_cut.then_some(1),
        advanced: AdvancedMode {
            half_cut: opts.cut == CutMode::HalfCut,
            no_chain_printing: end_cut || !opts.chain,
            special_tape: false,
            high_resolution: opts.high_res,
            no_buffer_clearing: false,
        },
        margin_dots,
        compression: Compression::Tiff,
        last_page: last,
    }
}

/// One label prepared for its page.
struct PreparedPage {
    lines: Vec<[u8; RASTER_LINE_BYTES]>,
    margin_dots: usize,
    /// Lines on tape: printed lines plus feed before and after.
    tape_dots: usize,
}

fn prepare(
    s: &Setup<'_>,
    label: &Label<'_>,
    number: usize,
    warnings: &mut Vec<String>,
) -> Result<PreparedPage> {
    let bitmap = label.bitmap;
    if bitmap.width() != HEAD_PINS {
        return Err(Error::InvalidJob(format!(
            "Invalid raster width of label {number}: {} pins, expected {HEAD_PINS}",
            bitmap.width()
        )));
    }
    if bitmap.length() == 0 {
        return Err(Error::InvalidJob(format!(
            "Invalid label {number}: no raster lines"
        )));
    }
    let scale = if label.dpi_x == s.dpi {
        1
    } else if label.dpi_x * 2 == s.dpi {
        // A normal-resolution raster printed in high resolution: doubling
        // each line keeps the length on tape.
        2
    } else {
        return Err(Error::InvalidJob(format!(
            "Invalid resolution of label {number}: {} dpi, expected {} dpi",
            label.dpi_x, s.dpi
        )));
    };
    let first = s.tape.pin_offset as usize;
    let last = first + s.tape.pin_count as usize;
    let mut lines = Vec::with_capacity(bitmap.length() * scale);
    for (i, row) in bitmap.lines().enumerate() {
        let mut line = [0u8; RASTER_LINE_BYTES];
        line.copy_from_slice(row);
        if let Some(pin) = (0..HEAD_PINS)
            .find(|&p| (p < first || p >= last) && super::raster::pin_is_set(&line, p))
        {
            return Err(Error::InvalidJob(format!(
                "Invalid label {number}: dot on pin {pin} at line {i}, outside printable pins {first}-{} of {} mm tape",
                last - 1,
                Mm(s.tape.width_mm)
            )));
        }
        for _ in 0..scale {
            lines.push(line);
        }
    }

    let total = lines.len();
    let (blank_lead, blank_trail) = blank_ends(bitmap);
    let all_blank = blank_lead == bitmap.length();
    let (blank_lead, blank_trail) = (blank_lead * scale, blank_trail * scale);
    // Template margins, never more than the blank lines actually there.
    let lead = (label.leading_dots * scale).min(blank_lead);
    let trail =
        (label.trailing_dots * scale).min(if all_blank { total - lead } else { blank_trail });
    let max_margin = usize::from(s.margins.max_dots);
    let margin = lead.min(trail).clamp(s.min_margin_dots, max_margin);

    // Blank lines that may go; at least one line stays, since the printer
    // ignores a page with no raster lines (plan, "Print experiments").
    let (cap_lead, cap_trail) = if all_blank {
        let lead_cap = (total - 1).min(blank_lead);
        (lead_cap, (total - 1 - lead_cap).min(blank_trail))
    } else {
        (blank_lead, blank_trail)
    };
    let want = 2 * margin;
    let mut cut_lead = margin.min(cap_lead);
    let cut_trail = (want - cut_lead).min(cap_trail);
    cut_lead = (want - cut_trail).min(cap_lead);
    let lines: Vec<_> = lines[cut_lead..total - cut_trail].to_vec();

    let mm = |dots: usize| dots as f64 * 25.4 / f64::from(s.dpi);
    let shortfall = want - cut_lead - cut_trail;
    if shortfall > 0 {
        warnings.push(format!(
            "Label {number}: {} mm longer than preview, margins below printer minimum {} mm",
            Mm(mm(shortfall)),
            Mm(mm(s.min_margin_dots))
        ));
    } else if cut_lead != margin {
        let shift = cut_lead.abs_diff(margin);
        warnings.push(format!(
            "Label {number}: content shifted {} mm, margin below printer minimum {} mm",
            Mm(mm(shift)),
            Mm(mm(s.min_margin_dots))
        ));
    }

    let tape_dots = lines.len() + want;
    if tape_dots > s.lengths.max_dots as usize {
        return Err(Error::InvalidJob(format!(
            "Invalid length of label {number}: {} mm, maximum {} mm",
            Mm(mm(tape_dots)),
            Mm(mm(s.lengths.max_dots as usize))
        )));
    }
    if tape_dots < s.lengths.min_dots as usize {
        warnings.push(format!(
            "Label {number}: {} mm shorter than printer minimum {} mm",
            Mm(mm(tape_dots)),
            Mm(mm(s.lengths.min_dots as usize))
        ));
    }
    Ok(PreparedPage {
        lines,
        margin_dots: margin,
        tape_dots,
    })
}

/// Encodes one job with one page per label.
pub fn encode_job(
    profile: &DeviceProfile,
    labels: &[Label<'_>],
    opts: &JobOptions,
) -> Result<EncodedJob> {
    if labels.is_empty() {
        return Err(Error::InvalidJob("Missing labels: job has none".to_owned()));
    }
    let mut warnings = Vec::new();
    let s = setup(profile, opts, &mut warnings)?;
    let pages = labels
        .iter()
        .enumerate()
        .map(|(i, l)| prepare(&s, l, i + 1, &mut warnings))
        .collect::<Result<Vec<_>>>()?;
    let mut bytes = page::job_start();
    let mut tape_dots = 0;
    for (i, p) in pages.iter().enumerate() {
        // margin_dots <= MarginLimits::max_dots, which fits u16.
        let settings = page_settings(&s, opts, p.margin_dots as u16, i, pages.len());
        bytes.extend(page::encode_page(&settings, &p.lines));
        tape_dots += p.tape_dots;
    }
    Ok(EncodedJob {
        bytes,
        pages: pages.len(),
        tape_mm: tape_dots as f64 * 25.4 / f64::from(s.dpi),
        warnings,
    })
}

/// Encodes the finish job: one blank page of [`FINISH_LINES`] lines with
/// chain printing, auto cut and `ESC i A 1`, half cut off, at normal
/// resolution with the minimum margins, as verified on the printer. The
/// cut at the boundary before the page follows the settings of the page,
/// so auto cut is on. Only `tape_width_mm` and `media` of `opts` apply.
pub fn encode_finish(profile: &DeviceProfile, opts: &JobOptions) -> Result<EncodedJob> {
    let opts = JobOptions {
        chain: true,
        feed_and_cut: false,
        cut: CutMode::FullCut,
        high_res: false,
        ..opts.clone()
    };
    let mut warnings = Vec::new();
    let s = setup(profile, &opts, &mut warnings)?;
    let lines = vec![[0u8; RASTER_LINE_BYTES]; FINISH_LINES];
    let margin = usize::from(s.margins.min_dots);
    let settings = page_settings(&s, &opts, margin as u16, 0, 1);
    let mut bytes = page::job_start();
    bytes.extend(page::encode_page(&settings, &lines));
    // The printer feeds at least the cutter distance (p. 18).
    let tape_mm =
        ((FINISH_LINES + 2 * margin) as f64 * 25.4 / f64::from(s.dpi)).max(profile.min_feed_mm);
    Ok(EncodedJob {
        bytes,
        pages: 1,
        tape_mm,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brother::annotate::annotate;
    use stripsmith_model::{Bitmap, pt_p750w};

    /// Returns a 9 mm label raster of `len` lines with ink on lines
    /// `ink` (pin 50, inside 39..89).
    fn raster(len: usize, ink: std::ops::Range<usize>) -> Bitmap {
        let mut b = Bitmap::new(128, len);
        for l in ink {
            b.set(l, 50, true);
        }
        b
    }

    fn texts(bytes: &[u8]) -> Vec<String> {
        annotate(bytes).into_iter().map(|i| i.text).collect()
    }

    fn margins_of(bytes: &[u8]) -> Vec<String> {
        texts(bytes)
            .into_iter()
            .filter(|t| t.contains("ESC i d") || t.contains("ESC i z"))
            .collect()
    }

    #[test]
    fn symmetric_margins_use_feed() {
        let p = pt_p750w();
        let b = raster(100, 14..86);
        let l = Label::with_margins_mm(&b, 180, 2.0, 2.0);
        let job = encode_job(&p, &[l], &JobOptions::new(9.0)).unwrap();
        let m = margins_of(&job.bytes);
        assert!(m[0].contains("72 raster lines"), "{m:?}");
        assert!(m[1].ends_with("14 dots"));
        assert!(job.warnings.is_empty(), "{:?}", job.warnings);
        assert!((job.tape_mm - 100.0 * 25.4 / 180.0).abs() < 1e-9);
    }

    #[test]
    fn asymmetric_margins_keep_remainder() {
        let p = pt_p750w();
        // Leading 3 mm (21 dots), trailing 6 mm (43 dots).
        let b = raster(164, 21..121);
        let l = Label::with_margins_mm(&b, 180, 3.0, 6.0);
        let job = encode_job(&p, &[l], &JobOptions::new(9.0)).unwrap();
        let t = texts(&job.bytes);
        assert!(t.iter().any(|t| t.contains("122 raster lines")), "{t:?}");
        assert!(t.iter().any(|t| t.ends_with("(ESC i d): 21 dots")));
        // 22 blank lines of the trailing margin stay in the raster.
        assert!(
            t.iter().any(|t| t == "Zero raster graphics (Z) x22"),
            "{t:?}"
        );
        assert!(job.warnings.is_empty());
    }

    #[test]
    fn small_margin_shifts_content_but_keeps_length() {
        let p = pt_p750w();
        let b = raster(100, 7..60);
        let l = Label::with_margins_mm(&b, 180, 1.0, 2.0);
        let job = encode_job(&p, &[l], &JobOptions::new(9.0)).unwrap();
        assert!(margins_of(&job.bytes)[0].contains("72 raster lines"));
        assert!((job.tape_mm - 100.0 * 25.4 / 180.0).abs() < 1e-9);
        assert_eq!(job.warnings.len(), 1);
        assert!(
            job.warnings[0].contains("content shifted 1 mm"),
            "{:?}",
            job.warnings
        );
    }

    #[test]
    fn no_margins_lengthen_label() {
        let p = pt_p750w();
        let b = raster(50, 0..50);
        let job = encode_job(&p, &[Label::new(&b, 180)], &JobOptions::new(9.0)).unwrap();
        assert!(
            job.warnings[0].contains("4 mm longer than preview"),
            "{:?}",
            job.warnings
        );
    }

    #[test]
    fn all_blank_label_keeps_one_line() {
        let p = pt_p750w();
        let b = Bitmap::new(128, 20);
        let job = encode_job(&p, &[Label::new(&b, 180)], &JobOptions::new(9.0)).unwrap();
        assert!(margins_of(&job.bytes)[0].contains("1 raster lines"));
        assert!(
            job.warnings
                .iter()
                .any(|w| w.contains("longer than preview"))
        );
    }

    #[test]
    fn high_res_doubles_lines() {
        let p = pt_p750w();
        let b = raster(100, 14..86);
        let l = Label::with_margins_mm(&b, 180, 2.0, 2.0);
        let opts = JobOptions {
            high_res: true,
            ..JobOptions::new(9.0)
        };
        let job = encode_job(&p, &[l], &opts).unwrap();
        let m = margins_of(&job.bytes);
        assert!(m[0].contains("144 raster lines"), "{m:?}");
        assert!(m[1].ends_with("28 dots"));
        assert!(
            texts(&job.bytes)
                .iter()
                .any(|t| t.contains("high resolution on"))
        );
    }

    #[test]
    fn rejects_bad_input() {
        let p = pt_p750w();
        let b = raster(100, 14..86);
        let l = Label::new(&b, 180);
        let err = |labels: &[Label<'_>], o: JobOptions| {
            encode_job(&p, labels, &o).unwrap_err().to_string()
        };
        assert_eq!(
            err(&[], JobOptions::new(9.0)),
            "[job error]: Missing labels: job has none"
        );
        assert_eq!(
            err(&[l], JobOptions::new(13.0)),
            "[job error]: Unknown tape width 13 mm for Brother PT-P750W"
        );
        let mut wide = Bitmap::new(128, 10);
        wide.set(5, 10, true);
        assert!(
            err(&[Label::new(&wide, 180)], JobOptions::new(9.0))
                .contains("outside printable pins 39-88")
        );
        let narrow = Bitmap::new(70, 10);
        assert!(
            err(&[Label::new(&narrow, 180)], JobOptions::new(12.0))
                .contains("70 pins, expected 128")
        );
        assert!(err(&[Label::new(&b, 300)], JobOptions::new(9.0)).contains("300 dpi"));
        let o = JobOptions {
            cut: CutMode::HalfCut,
            media: Some(MediaKind::NonLaminated),
            ..JobOptions::new(9.0)
        };
        assert_eq!(
            err(&[l], o),
            "[job error]: Cannot half cut on non-laminated tape"
        );
        let long = Bitmap::new(128, 8000);
        assert!(
            err(&[Label::new(&long, 180)], JobOptions::new(9.0))
                .contains("Invalid length of label 1: 1128.9 mm, maximum 999.9 mm")
        );
    }

    #[test]
    fn heat_shrink_full_cut_only() {
        let p = pt_p750w();
        let mut b = Bitmap::new(128, 100);
        b.set(50, 60, true);
        let l = Label::new(&b, 180);
        let tube = |width, media, cut| JobOptions {
            cut,
            media: Some(media),
            ..JobOptions::new(width)
        };
        let err = |o: JobOptions| encode_job(&p, &[l], &o).unwrap_err().to_string();
        assert_eq!(
            err(tube(17.7, MediaKind::HeatShrink, CutMode::HalfCut)),
            "[job error]: Cannot half cut heat-shrink tube 2:1: full cut only"
        );
        assert_eq!(
            err(tube(17.7, MediaKind::HeatShrink, CutMode::None)),
            "[job error]: Missing cuts on heat-shrink tube 2:1: full cut only"
        );
        assert_eq!(
            err(JobOptions {
                high_res: true,
                ..tube(17.7, MediaKind::HeatShrink, CutMode::FullCut)
            }),
            "[job error]: Unsupported high resolution on heat-shrink tube 2:1"
        );
        assert_eq!(
            err(tube(18.0, MediaKind::HeatShrink, CutMode::FullCut)),
            "[job error]: Unknown heat-shrink tube 2:1 width 18 mm for Brother PT-P750W"
        );
        let long = Bitmap::new(128, 3600);
        assert!(
            encode_job(
                &p,
                &[Label::new(&long, 180)],
                &tube(17.7, MediaKind::HeatShrink, CutMode::FullCut)
            )
            .unwrap_err()
            .to_string()
            .contains("Invalid length of label 1")
        );

        // HS 3:1 9.0 mm: own pin range (42..86), media 17h, width unchecked.
        let job = encode_job(
            &p,
            &[l],
            &tube(9.0, MediaKind::HeatShrink3To1, CutMode::FullCut),
        )
        .unwrap();
        let t = texts(&job.bytes);
        let info = t.iter().find(|t| t.contains("ESC i z")).unwrap();
        assert!(
            info.contains("valid 82h") && info.contains("media type 17h"),
            "{info}"
        );
        let mut edge = Bitmap::new(128, 100);
        edge.set(50, 40, true);
        assert!(
            err_on(
                &p,
                &edge,
                tube(9.0, MediaKind::HeatShrink3To1, CutMode::FullCut)
            )
            .contains("outside printable pins 42-85")
        );
        // The same dot fits 9 mm tape (pins 39..89).
        assert!(encode_job(&p, &[Label::new(&edge, 180)], &JobOptions::new(9.0)).is_ok());
    }

    fn err_on(p: &DeviceProfile, b: &Bitmap, o: JobOptions) -> String {
        encode_job(p, &[Label::new(b, 180)], &o)
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn page_flags_and_bits() {
        let p = pt_p750w();
        let b = raster(60, 14..46);
        let l = Label::new(&b, 180);
        let opts = JobOptions {
            chain: true,
            cut: CutMode::HalfCut,
            media: Some(MediaKind::Laminated),
            ..JobOptions::new(9.0)
        };
        let job = encode_job(&p, &[l, l, l], &opts).unwrap();
        assert_eq!(job.pages, 3);
        let t = texts(&job.bytes);
        let infos: Vec<_> = t.iter().filter(|t| t.contains("ESC i z")).collect();
        assert!(infos[0].contains("valid 86h") && infos[0].contains("media type 01h"));
        assert!(infos[0].ends_with("starting page"));
        assert!(infos[1].ends_with("other page") && infos[2].ends_with("other page"));
        assert_eq!(t.iter().filter(|t| t.contains("ESC i K) 04h")).count(), 3);
        assert_eq!(t.iter().filter(|t| t.contains("(FF)")).count(), 2);
        assert_eq!(t.iter().filter(|t| t.contains("Control-Z")).count(), 1);
        assert!(t.last().unwrap().contains("Control-Z"));
    }

    /// Returns `ESC i M`, `ESC i A` (if sent) and `ESC i K` of each page as
    /// annotated, e.g. `("40h", Some("1"), "08h")`.
    fn page_modes(bytes: &[u8]) -> Vec<(String, Option<String>, String)> {
        let mut pages: Vec<(String, Option<String>, String)> = Vec::new();
        for t in texts(bytes) {
            if t.contains("(ESC i z)") {
                pages.push(Default::default());
            }
            let Some(p) = pages.last_mut() else {
                continue;
            };
            if let Some((_, v)) = t.split_once("(ESC i M) ") {
                p.0 = v[..3].to_owned();
            } else if let Some((_, v)) = t.split_once("(ESC i A): ") {
                p.1 = Some(v.to_owned());
            } else if let Some((_, v)) = t.split_once("(ESC i K) ") {
                p.2 = v[..3].to_owned();
            }
        }
        pages
    }

    fn modes(m: &str, a: Option<&str>, k: &str) -> (String, Option<String>, String) {
        (m.to_owned(), a.map(str::to_owned), k.to_owned())
    }

    #[test]
    fn feed_and_cut_changes_last_page_only() {
        let p = pt_p750w();
        let b = raster(60, 14..46);
        let l = Label::new(&b, 180);
        let job = |cut, chain, feed_and_cut, high_res, n: usize| {
            let opts = JobOptions {
                chain,
                feed_and_cut,
                cut,
                high_res,
                media: Some(MediaKind::Laminated),
                ..JobOptions::new(9.0)
            };
            let job = encode_job(&p, &vec![l; n], &opts).unwrap();
            page_modes(&job.bytes)
        };
        // Full cuts without chain printing.
        let end = modes("40h", Some("1"), "08h");

        // Half-cut strip: every page half cut without auto cut and without
        // `ESC i A`; only the last page drops chain printing, so the printer
        // full-cuts after it and the half cut before it stays (verification
        // run 3).
        let half = modes("00h", None, "04h");
        let half_end = modes("00h", None, "0Ch");
        assert_eq!(
            job(CutMode::HalfCut, true, true, false, 3),
            [half.clone(), half.clone(), half_end.clone()]
        );
        // Chained strip as before: every page alike, nothing cut at the end.
        assert_eq!(
            job(CutMode::HalfCut, true, false, false, 3),
            [half.clone(), half.clone(), half.clone()]
        );
        // A single label is its own last page.
        assert_eq!(
            job(CutMode::HalfCut, true, true, false, 1),
            std::slice::from_ref(&half_end)
        );

        // Full cuts: only the chain bit of the last page changes.
        let full = modes("40h", Some("1"), "00h");
        assert_eq!(
            job(CutMode::FullCut, true, true, false, 2),
            [full.clone(), end.clone()]
        );
        assert_eq!(
            job(CutMode::FullCut, true, false, false, 2),
            [full.clone(), full.clone()]
        );
        // Without chain printing every page has the end settings already.
        assert_eq!(
            job(CutMode::FullCut, false, false, false, 2),
            [end.clone(), end.clone()]
        );

        // No cuts between labels, one cut after the last.
        assert_eq!(
            job(CutMode::None, true, true, false, 2),
            [modes("00h", None, "00h"), modes("00h", None, "08h")]
        );
        // High resolution stays on the last page.
        assert_eq!(
            job(CutMode::HalfCut, true, true, true, 2),
            [modes("00h", None, "44h"), modes("00h", None, "4Ch")]
        );
    }

    #[test]
    fn heat_shrink_feed_and_cut() {
        let p = pt_p750w();
        let mut b = Bitmap::new(128, 100);
        b.set(50, 60, true);
        let l = Label::new(&b, 180);
        let opts = JobOptions {
            chain: true,
            feed_and_cut: true,
            cut: CutMode::FullCut,
            media: Some(MediaKind::HeatShrink),
            ..JobOptions::new(17.7)
        };
        let job = encode_job(&p, &[l, l], &opts).unwrap();
        assert_eq!(
            page_modes(&job.bytes),
            [
                modes("40h", Some("1"), "00h"),
                modes("40h", Some("1"), "08h")
            ]
        );
    }

    #[test]
    fn finish_is_verified_blank_page() {
        let p = pt_p750w();
        let job = encode_finish(
            &p,
            &JobOptions {
                chain: false,
                cut: CutMode::HalfCut,
                high_res: true,
                ..JobOptions::new(9.0)
            },
        )
        .unwrap();
        let t = texts(&job.bytes);
        assert!(
            t.iter()
                .any(|t| t.contains("200 raster lines, starting page"))
        );
        assert!(t.iter().any(|t| t.contains("ESC i M) 40h")));
        assert!(t.iter().any(|t| t.contains("ESC i A): 1")));
        assert!(t.iter().any(|t| t.contains("ESC i K) 00h")));
        assert!(t.iter().any(|t| t.ends_with("14 dots")));
        assert!(t.iter().any(|t| t == "Zero raster graphics (Z) x200"));
        assert!((job.tape_mm - 228.0 * 25.4 / 180.0).abs() < 1e-9);
    }
}
