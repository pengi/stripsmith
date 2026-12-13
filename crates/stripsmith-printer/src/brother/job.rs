//! Byte stream of whole print jobs: label pages, margins and the finish page.
//!
//! Job layout (manual p. 5–7 and the PT-P750W driver sample on p. 11; the
//! PT-H500, PT-P900 and PT-E310BT references give the same sequence):
//! invalidate + `ESC @` once, then per page the full set of control codes
//! (`ESC i a`, `ESC i z`, `ESC i M`, `ESC i A`, `ESC i K`, `ESC i d`, `M`),
//! the raster lines and `FF`; the last page ends with `Control-Z`.
//! `ESC i z` n9 is 0 on the first page and 1 on the others (p. 32); models
//! with a last-page value mark the last page, and a one-page job, with 2.
//! Every model-specific value comes from the [`DeviceProfile`]: line
//! length, invalidate length, raster command, media codes, limits and the
//! commands the model lacks (`ESC i A`, half cut, high resolution).
//!
//! Margins: the printer feeds the `ESC i d` amount before and after the
//! printed lines (p. 17, p. 34; the plan's print experiments measured
//! trailing + leading margin = 4 mm between chained labels with 14 dots).
//! A label's template margins are produced with that feed where possible:
//! the feed is the smaller of the two margins, at least the model's minimum
//! (p. 17), and the same number of blank lines is removed from each end of
//! the raster. The rest of the larger margin stays as blank lines, so the
//! label on tape has the length of the preview.

use stripsmith_model::{
    DeviceProfile, DotRange, MaterialType, ProfileWarning, TapeFamily, TapeWidth, mm_to_dots,
};

use super::commands::{AdvancedMode, Compression, PageKind, VariousMode};
use super::media;
use super::page::{self, PageSettings};
use crate::error::{Error, Mm, Result};
use crate::job::{CutMode, JobOptions, Label, blank_ends};

/// Raster lines of the finish page on the PT-P750W, at 180 dpi (28.2 mm).
/// The cutter sits a little over 25 mm behind the print head, so the page
/// must be longer than that distance: the boundary between the waiting
/// label and the page then reaches the cutter during this job and cuts the
/// label. The page is chained so the blank itself is not cut off
/// (verification run 4); it stays in the printer as the lead-in of the next
/// job. Other models get the same overrun beyond their own minimum feed
/// ([`finish_lines`]).
pub const FINISH_LINES: usize = 200;

/// Length of the finish page beyond the model's minimum feed (the cutter
/// distance), mm: [`FINISH_LINES`] at 180 dpi is 3.7 mm beyond the
/// PT-P750W's 24.5 mm.
pub const FINISH_OVERRUN_MM: f64 = 3.7;

/// Returns the raster lines of the finish page at the model's normal
/// resolution: the minimum feed plus [`FINISH_OVERRUN_MM`], rounded up
/// ([`FINISH_LINES`] on the PT-P750W).
pub fn finish_lines(profile: &DeviceProfile) -> usize {
    mm_to_dots(profile.min_feed_mm + FINISH_OVERRUN_MM, profile.dpi_x).ceil() as usize
}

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
    profile: &'p DeviceProfile,
    tape: &'p TapeWidth,
    width_code: u8,
    /// `ESC i z` n2 and whether the KIND flag is set.
    media_type: u8,
    check_media_type: bool,
    dpi: u32,
    margins: DotRange,
    lengths: DotRange,
    min_margin_dots: usize,
}

impl Setup<'_> {
    fn line_bytes(&self) -> usize {
        self.profile.protocol.line_bytes as usize
    }

    fn head_pins(&self) -> usize {
        self.profile.head_pins as usize
    }
}

/// Returns the media family of a job; unknown media prints as flat tape.
pub fn job_family(opts: &JobOptions) -> TapeFamily {
    opts.media
        .as_ref()
        .map_or(TapeFamily::Tape, MaterialType::family)
}

fn setup<'p>(
    profile: &'p DeviceProfile,
    opts: &JobOptions,
    warnings: &mut Vec<String>,
) -> Result<Setup<'p>> {
    let protocol = &profile.protocol;
    if protocol.line_bytes * 8 != profile.head_pins {
        return Err(Error::InvalidJob(format!(
            "Invalid profile {}: {} pins in {}-byte raster lines",
            profile.id, profile.head_pins, protocol.line_bytes
        )));
    }
    let family = job_family(opts);
    let unknown_width = || {
        let what = match family {
            TapeFamily::Tape => "tape".to_owned(),
            tube => tube.to_string(),
        };
        Error::InvalidJob(format!(
            "Unknown {what} width {} mm for {}",
            Mm(opts.tape_width_mm),
            profile.name
        ))
    };
    let tape = profile
        .tape_geometry(family, opts.tape_width_mm)
        .ok_or_else(unknown_width)?;
    if let Some(code) = media::tube_status_media_type(family)
        && !protocol.status_media_types.contains(&code)
    {
        // A model that reports no such media (PT-P910BT) takes no tubes.
        // Built-in profiles already leave these rows out; profiles from
        // elsewhere may not.
        return Err(unknown_width());
    }
    let width_code = match (family, tape.status_width_code) {
        (_, Some(code)) => code,
        (TapeFamily::Tape, None) => {
            return Err(super::Error::UnknownTapeWidth(tape.width_mm.round() as u8).into());
        }
        // p. 32 asks for the width in mm; tubes without a confirmed code
        // send 0, which leaves the WIDTH flag off, so the printer does not
        // check the width.
        (_, None) => 0,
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
            // p. 18 lists only normal resolution limits for tubes.
            return Err(Error::InvalidJob(format!(
                "Unsupported high resolution on {family}"
            )));
        }
    }
    if opts.cut == CutMode::HalfCut {
        if !profile.supports_half_cut {
            return Err(Error::InvalidJob(format!(
                "Cannot half cut on {}",
                profile.name
            )));
        }
        if let Some(m) = opts.media.as_ref().filter(|m| !m.supports_half_cut()) {
            return Err(Error::InvalidJob(format!("Cannot half cut on {m} tape")));
        }
        if profile
            .warnings
            .contains(&ProfileWarning::HalfCutUnconfirmed)
        {
            warnings.push(format!("Unconfirmed half cut on {}", profile.name));
        }
    }
    if opts.chain && !profile.supports_chain_printing {
        return Err(Error::InvalidJob(format!(
            "Unsupported chain printing on {}",
            profile.name
        )));
    }
    let limits = &protocol.limits;
    let (dpi, margins, lengths) = if family != TapeFamily::Tape {
        (
            profile.dpi_x,
            limits.margin,
            limits.length_tube.unwrap_or(limits.length),
        )
    } else if opts.high_res {
        let unsupported =
            || Error::InvalidJob(format!("Unsupported high resolution on {}", profile.name));
        let dpi = profile.high_res_dpi_x.ok_or_else(unsupported)?;
        let margins = limits.margin_high_res.ok_or_else(unsupported)?;
        let lengths = limits.length_high_res.ok_or_else(unsupported)?;
        // The PT-P900 and PT-E310BT families print high resolution on
        // laminated tape only and code it as its own media type.
        if protocol.media_type_high_res.is_some()
            && let Some(m) = opts
                .media
                .as_ref()
                .filter(|m| **m != MaterialType::Laminated)
        {
            return Err(Error::InvalidJob(format!(
                "Unsupported high resolution on {m} tape: laminated tape only"
            )));
        }
        if profile
            .warnings
            .contains(&ProfileWarning::HighResUnconfirmed)
        {
            warnings.push(format!("Unconfirmed high resolution on {}", profile.name));
        }
        (dpi, margins, lengths)
    } else {
        (profile.dpi_x, limits.margin, limits.length)
    };
    let (media_type, check_media_type) = match &opts.media {
        // No media confirmed: no KIND flag. High resolution still needs its
        // media type on the models that code it so ("Please set to 09h").
        None => (high_res_media(profile, opts).unwrap_or(0), false),
        Some(m) => match media::media_type_code(profile, m, opts.high_res) {
            Some(code) => (code, true),
            None => {
                warnings.push(format!(
                    "Media {m} has no printer media code; media type not checked by printer"
                ));
                (high_res_media(profile, opts).unwrap_or(0), false)
            }
        },
    };
    let off_centre = pin_asymmetry(profile, tape);
    if off_centre > 0
        && profile
            .warnings
            .contains(&ProfileWarning::PinOrientationUnverified)
    {
        // Were pin 0 at the other tape edge, the off-centre range would
        // print mirrored about the centre: twice the offset away.
        warnings.push(format!(
            "Unverified print position across tape on {}: may be shifted {} mm",
            profile.name,
            Mm(profile.y_dots_to_mm(f64::from(2 * off_centre)))
        ));
    }
    let profile_min = mm_to_dots(tape.min_margin_mm, dpi).round().max(0.0) as usize;
    Ok(Setup {
        profile,
        tape,
        width_code,
        media_type,
        check_media_type,
        dpi,
        margins,
        lengths,
        min_margin_dots: profile_min.max(margins.min as usize),
    })
}

/// Returns the high-resolution media type of a high-resolution job, where
/// the model codes one.
fn high_res_media(profile: &DeviceProfile, opts: &JobOptions) -> Option<u8> {
    opts.high_res
        .then_some(profile.protocol.media_type_high_res)
        .flatten()
}

/// Returns how many pins the tape's print range sits off the head centre.
fn pin_asymmetry(profile: &DeviceProfile, tape: &TapeWidth) -> u32 {
    let after = profile.head_pins - tape.pin_offset - tape.pin_count;
    after.abs_diff(tape.pin_offset) / 2
}

fn page_settings(
    s: &Setup<'_>,
    opts: &JobOptions,
    margin_dots: u16,
    index: usize,
    count: usize,
) -> PageSettings {
    let profile = s.profile;
    let protocol = &profile.protocol;
    let last = index + 1 == count;
    // A feed-and-cut job ends with no chain printing on its last page; the
    // printer then feeds and full-cuts after it even with auto cut off
    // (verification run 3). The cut before a page follows that page's
    // settings, so the last page keeps the cut mode of the others: auto cut
    // on there would turn a strip's last half cut into a full cut.
    let end_cut = last && opts.feed_and_cut;
    let auto_cut = opts.cut == CutMode::FullCut;
    let page = if last && protocol.last_page_flag {
        PageKind::Last
    } else if index == 0 {
        PageKind::Starting
    } else {
        PageKind::Other
    };
    PageSettings {
        media_type: s.media_type,
        check_media_type: s.check_media_type,
        width_mm: s.width_code,
        page,
        various: VariousMode {
            auto_cut,
            mirror: false,
        },
        // `ESC i A` with auto cut on makes every label its own piece; with
        // half cut, auto cut stays off and the command is omitted, or the
        // labels get separated and padded (plan.md "Verification run 2").
        // Models without `ESC i A` cut after every label with auto cut on,
        // the command's default of 1.
        cut_every: (auto_cut && profile.supports_cut_every).then_some(1),
        advanced: AdvancedMode {
            half_cut: opts.cut == CutMode::HalfCut && profile.supports_half_cut,
            no_chain_printing: end_cut || !opts.chain,
            special_tape: false,
            high_resolution: opts.high_res && profile.high_res_dpi_x.is_some(),
            no_buffer_clearing: false,
        },
        margin_dots,
        compression: protocol.compression.then_some(Compression::Tiff),
        raster_command: protocol.raster_command,
        last_page: last,
    }
}

/// One label prepared for its page.
struct PreparedPage {
    lines: Vec<Vec<u8>>,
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
    let head_pins = s.head_pins();
    if bitmap.width() != head_pins {
        return Err(Error::InvalidJob(format!(
            "Invalid raster width of label {number}: {} pins, expected {head_pins}",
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
        // `bitmap.width() == head_pins`, so a row has the line length.
        debug_assert_eq!(row.len(), s.line_bytes());
        if let Some(pin) =
            (0..head_pins).find(|&p| (p < first || p >= last) && super::raster::pin_is_set(row, p))
        {
            return Err(Error::InvalidJob(format!(
                "Invalid label {number}: dot on pin {pin} at line {i}, outside printable pins {first}-{} of {} mm tape",
                last - 1,
                Mm(s.tape.width_mm)
            )));
        }
        for _ in 0..scale {
            lines.push(row.to_vec());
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
    let max_margin = s.margins.max as usize;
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
    lines.truncate(total - cut_trail);
    lines.drain(..cut_lead);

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
    if tape_dots > s.lengths.max as usize {
        return Err(Error::InvalidJob(format!(
            "Invalid length of label {number}: {} mm, maximum {} mm",
            Mm(mm(tape_dots)),
            Mm(mm(s.lengths.max as usize))
        )));
    }
    if tape_dots < s.lengths.min as usize {
        warnings.push(format!(
            "Label {number}: {} mm shorter than printer minimum {} mm",
            Mm(mm(tape_dots)),
            Mm(mm(s.lengths.min as usize))
        ));
    }
    Ok(PreparedPage {
        lines,
        margin_dots: margin,
        tape_dots,
    })
}

/// Returns the warnings that a job with `opts` carries from the profile
/// and the options alone, before any label: unconfirmed values of the
/// model (half cut, high resolution, pin orientation) and media without a
/// printer code. Fails where [`encode_job`] fails on the options.
pub fn job_warnings(profile: &DeviceProfile, opts: &JobOptions) -> Result<Vec<String>> {
    let mut warnings = Vec::new();
    setup(profile, opts, &mut warnings)?;
    Ok(warnings)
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
    let mut bytes = page::job_start(profile.protocol.invalidate_bytes as usize);
    let mut tape_dots = 0;
    for (i, p) in pages.iter().enumerate() {
        // margin_dots <= DotLimits margin max (3600 at most), which fits u16.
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

/// Encodes the finish job: one blank page of [`finish_lines`] lines with
/// chain printing, auto cut and `ESC i A 1` (where the model has it), half
/// cut off, at normal resolution with the minimum margins, as verified on
/// the PT-P750W. The cut at the boundary before the page follows the
/// settings of the page, so auto cut is on. Only `tape_width_mm` and
/// `media` of `opts` apply.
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
    let lines = finish_lines(profile);
    let blank = vec![vec![0u8; s.line_bytes()]; lines];
    let margin = s.margins.min as usize;
    let settings = page_settings(&s, &opts, margin as u16, 0, 1);
    let mut bytes = page::job_start(profile.protocol.invalidate_bytes as usize);
    bytes.extend(page::encode_page(&settings, &blank));
    // The printer feeds at least the cutter distance (p. 18).
    let tape_mm = ((lines + 2 * margin) as f64 * 25.4 / f64::from(s.dpi)).max(profile.min_feed_mm);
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
    use stripsmith_model::{Bitmap, device_profile, pt_p750w};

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
        annotate(bytes, &pt_p750w().protocol)
            .into_iter()
            .map(|i| i.text)
            .collect()
    }

    fn margins_of(bytes: &[u8]) -> Vec<String> {
        texts(bytes)
            .into_iter()
            .filter(|t| t.contains("ESC i d") || t.contains("ESC i z"))
            .collect()
    }

    #[test]
    fn job_warnings_name_unconfirmed_values() {
        let half = JobOptions {
            cut: CutMode::HalfCut,
            ..JobOptions::new(12.0)
        };
        assert!(job_warnings(&pt_p750w(), &half).unwrap().is_empty());
        let e310 = device_profile("brother-pt-e310bt").unwrap();
        assert_eq!(
            job_warnings(&e310, &half).unwrap(),
            ["Unconfirmed half cut on Brother PT-E310BT"]
        );
        assert!(
            job_warnings(&e310, &JobOptions::new(12.0))
                .unwrap()
                .is_empty()
        );
        let p950 = device_profile("brother-pt-p950nw").unwrap();
        let w = job_warnings(&p950, &JobOptions::new(12.0)).unwrap();
        assert_eq!(w.len(), 1);
        assert!(w[0].starts_with("Unverified print position across tape on Brother PT-P950NW"));
        let h500 = device_profile("brother-pt-h500").unwrap();
        assert_eq!(
            job_warnings(&h500, &half).unwrap_err().to_string(),
            "[job error]: Cannot half cut on Brother PT-H500"
        );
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
            media: Some(MaterialType::NonLaminated),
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
            err(tube(17.7, MaterialType::HeatShrink, CutMode::HalfCut)),
            "[job error]: Cannot half cut heat-shrink tube 2:1: full cut only"
        );
        assert_eq!(
            err(tube(17.7, MaterialType::HeatShrink, CutMode::None)),
            "[job error]: Missing cuts on heat-shrink tube 2:1: full cut only"
        );
        assert_eq!(
            err(JobOptions {
                high_res: true,
                ..tube(17.7, MaterialType::HeatShrink, CutMode::FullCut)
            }),
            "[job error]: Unsupported high resolution on heat-shrink tube 2:1"
        );
        assert_eq!(
            err(tube(18.0, MaterialType::HeatShrink, CutMode::FullCut)),
            "[job error]: Unknown heat-shrink tube 2:1 width 18 mm for Brother PT-P750W"
        );
        let long = Bitmap::new(128, 3600);
        assert!(
            encode_job(
                &p,
                &[Label::new(&long, 180)],
                &tube(17.7, MaterialType::HeatShrink, CutMode::FullCut)
            )
            .unwrap_err()
            .to_string()
            .contains("Invalid length of label 1")
        );

        // HS 3:1 9.0 mm: own pin range (42..86), media 17h, width code 9.
        let job = encode_job(
            &p,
            &[l],
            &tube(9.0, MaterialType::HeatShrink3To1, CutMode::FullCut),
        )
        .unwrap();
        let t = texts(&job.bytes);
        let info = t.iter().find(|t| t.contains("ESC i z")).unwrap();
        assert!(
            info.contains("valid 86h") && info.contains("media type 17h, width 9 mm"),
            "{info}"
        );
        let mut edge = Bitmap::new(128, 100);
        edge.set(50, 40, true);
        assert!(
            err_on(
                &p,
                &edge,
                tube(9.0, MaterialType::HeatShrink3To1, CutMode::FullCut)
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
            media: Some(MaterialType::Laminated),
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
                media: Some(MaterialType::Laminated),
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
            media: Some(MaterialType::HeatShrink),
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
    fn finish_length_follows_min_feed() {
        let lines = |id: &str| finish_lines(&device_profile(id).unwrap());
        assert_eq!(finish_lines(&pt_p750w()), FINISH_LINES);
        assert_eq!(lines("brother-pt-h500"), FINISH_LINES);
        // 24.7 mm + 3.7 mm at 180 dpi; 27 mm + 3.7 mm at 360 dpi.
        assert_eq!(lines("brother-pt-e560bt"), 202);
        assert_eq!(lines("brother-pt-p950nw"), 436);
    }

    /// PT-P710BT: no half cut, no `ESC i A` (PT-P750W reference p. 5,
    /// p. 33), high resolution unconfirmed.
    #[test]
    fn p710bt_without_half_cut_and_cut_every() {
        let p = device_profile("brother-pt-p710bt").unwrap();
        let b = raster(60, 14..46);
        let l = Label::new(&b, 180);
        let opts = |cut, high_res| JobOptions {
            chain: true,
            cut,
            high_res,
            media: Some(MaterialType::Laminated),
            ..JobOptions::new(9.0)
        };
        assert_eq!(
            encode_job(&p, &[l], &opts(CutMode::HalfCut, false))
                .unwrap_err()
                .to_string(),
            "[job error]: Cannot half cut on Brother PT-P710BT"
        );
        let job = encode_job(&p, &[l, l], &opts(CutMode::FullCut, false)).unwrap();
        assert_eq!(
            page_modes(&job.bytes),
            [modes("40h", None, "00h"), modes("40h", None, "00h")]
        );
        assert!(job.warnings.is_empty());
        let job = encode_job(&p, &[l], &opts(CutMode::FullCut, true)).unwrap();
        assert_eq!(
            job.warnings,
            ["Unconfirmed high resolution on Brother PT-P710BT"]
        );
        let finish = encode_finish(&p, &JobOptions::new(9.0)).unwrap();
        assert_eq!(page_modes(&finish.bytes), [modes("40h", None, "00h")]);
    }

    #[test]
    fn rejects_jobs_that_do_not_fit_the_model() {
        let p950 = device_profile("brother-pt-p950nw").unwrap();
        let err = |p: &DeviceProfile, b: &Bitmap, dpi, o: JobOptions| {
            encode_job(p, &[Label::new(b, dpi)], &o)
                .unwrap_err()
                .to_string()
        };
        // A 128-pin raster on the 560-pin head.
        assert_eq!(
            err(&p950, &raster(100, 14..86), 360, JobOptions::new(12.0)),
            "[job error]: Invalid raster width of label 1: 128 pins, expected 560"
        );
        // 12 mm tape prints on pins 197..347 of the PT-P950NW.
        let mut b = Bitmap::new(560, 100);
        b.set(50, 196, true);
        assert!(
            err(&p950, &b, 360, JobOptions::new(12.0))
                .contains("dot on pin 196 at line 50, outside printable pins 197-346")
        );
        assert!(err(&p950, &b, 300, JobOptions::new(12.0)).contains("300 dpi, expected 360 dpi"));
        let mut long = Bitmap::new(560, 14200);
        long.set(0, 250, true);
        long.set(14199, 250, true);
        assert!(
            err(&p950, &long, 360, JobOptions::new(12.0))
                .starts_with("[job error]: Invalid length of label 1: 1003")
        );
        assert_eq!(
            err(&p950, &b, 360, JobOptions::new(48.0)),
            "[job error]: Unknown tape width 48 mm for Brother PT-P950NW"
        );
        // The PT-P910BT reports no tubes; the PT-H500 has no high resolution.
        let p910 = device_profile("brother-pt-p910bt").unwrap();
        let mut b = Bitmap::new(560, 100);
        b.set(50, 250, true);
        let tube = JobOptions {
            media: Some(MaterialType::HeatShrink),
            ..JobOptions::new(17.7)
        };
        assert_eq!(
            err(&p910, &b, 360, tube),
            "[job error]: Unknown heat-shrink tube 2:1 width 17.7 mm for Brother PT-P910BT"
        );
        let h500 = device_profile("brother-pt-h500").unwrap();
        assert_eq!(
            err(
                &h500,
                &raster(100, 14..86),
                180,
                JobOptions {
                    high_res: true,
                    ..JobOptions::new(9.0)
                }
            ),
            "[job error]: Unsupported high resolution on Brother PT-H500"
        );
    }

    /// Tubes send the width code of their media row with the WIDTH flag;
    /// a row without a code sends 0 and leaves the flag off.
    #[test]
    fn tube_width_codes_from_the_rows() {
        let tube_info_on = |p: &DeviceProfile, media, width: f64| {
            let t = p
                .tape_geometry(MaterialType::family(&media), width)
                .unwrap();
            let mut b = Bitmap::new(p.head_pins as usize, 200);
            b.set(100, (t.pin_offset + 1) as usize, true);
            let o = JobOptions {
                media: Some(media),
                ..JobOptions::new(width)
            };
            let job = encode_job(p, &[Label::new(&b, p.dpi_x)], &o).unwrap();
            annotate(&job.bytes, &p.protocol)
                .into_iter()
                .find(|i| i.text.contains("ESC i z"))
                .unwrap()
                .text
        };
        let tube_info =
            |id: &str, media, width| tube_info_on(&device_profile(id).unwrap(), media, width);
        let t = tube_info("brother-pt-p950nw", MaterialType::HeatShrink, 8.8);
        assert!(
            t.contains("valid 86h") && t.contains("media type 11h, width 9 mm"),
            "{t}"
        );
        let t = tube_info("brother-pt-e560bt", MaterialType::HeatShrink3To1, 5.2);
        assert!(t.contains("media type 17h, width 5 mm"), "{t}");
        let t = tube_info("brother-pt-e560bt", MaterialType::HeatShrink3To1, 11.2);
        assert!(t.contains("valid 86h") && t.contains("width 11 mm"), "{t}");
        let t = tube_info("brother-pt-p750w", MaterialType::HeatShrink, 11.7);
        assert!(t.contains("valid 86h") && t.contains("width 12 mm"), "{t}");
        let t = tube_info("brother-pt-p750w", MaterialType::HeatShrink, 8.8);
        assert!(t.contains("valid 86h") && t.contains("width 9 mm"), "{t}");
        let t = tube_info("brother-pt-p750w", MaterialType::HeatShrink3To1, 21.0);
        assert!(t.contains("valid 86h") && t.contains("width 21 mm"), "{t}");
        // Every built-in row has a code; a profile row without one sends 0.
        let mut p = pt_p750w();
        for t in &mut p.tube_widths {
            t.geometry.status_width_code = None;
        }
        let t = tube_info_on(&p, MaterialType::HeatShrink, 8.8);
        assert!(t.contains("valid 82h") && t.contains("width 0 mm"), "{t}");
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
