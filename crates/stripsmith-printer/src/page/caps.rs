//! Page printer capabilities from Get-Printer-Attributes.

use super::{JobMedia, Margins};
use crate::error::{Error, Result};
use crate::ipp::{Group, IppValue, Message, UNIT_DPCM, UNIT_DPI, group};
use crate::probe::PrinterState;

/// MIME type of PWG raster documents (PWG 5102.4 section 9.1).
pub const PWG_RASTER: &str = "image/pwg-raster";
/// MIME type of PDF documents.
pub const PDF: &str = "application/pdf";

/// Attributes [`PageCapabilities`] reads. `media-col-database` is asked
/// for by name: printers leave it out of `all` (PWG 5100.7).
pub const CAPABILITY_ATTRIBUTES: [&str; 21] = [
    "printer-make-and-model",
    "printer-state",
    "printer-state-reasons",
    "document-format-supported",
    "media-supported",
    "media-ready",
    "media-default",
    "media-col-supported",
    "media-col-database",
    "media-col-ready",
    "media-top-margin-supported",
    "media-bottom-margin-supported",
    "media-left-margin-supported",
    "media-right-margin-supported",
    "printer-resolution-supported",
    "printer-resolution-default",
    "pwg-raster-document-resolution-supported",
    "pwg-raster-document-type-supported",
    "print-color-mode-supported",
    "print-scaling-supported",
    "sides-supported",
];

/// A resolution in dots per inch, cross-feed `x` by feed `y`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Resolution {
    pub x: u32,
    pub y: u32,
}

impl Resolution {
    /// Converts an IPP resolution value (RFC 8011 section 5.1.16); dots
    /// per centimetre become dots per inch, rounded.
    fn from_value(v: &IppValue) -> Option<Self> {
        let IppValue::Resolution { x, y, unit } = *v else {
            return None;
        };
        let (x, y) = (u32::try_from(x).ok()?, u32::try_from(y).ok()?);
        let conv = |d: u32| (u64::from(d) * 254 + 50) / 100;
        let r = match unit {
            UNIT_DPI => Self { x, y },
            UNIT_DPCM => Self {
                x: u32::try_from(conv(x)).ok()?,
                y: u32::try_from(conv(y)).ok()?,
            },
            _ => return None,
        };
        (r.x > 0 && r.y > 0).then_some(r)
    }

    /// Returns the dpi of a resolution with equal axes.
    pub fn square(&self) -> Option<u32> {
        (self.x == self.y).then_some(self.x)
    }
}

/// One media dimension of a `media-col-database` entry, in hundredths of a
/// millimetre (PWG 5100.7 section 6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dimension {
    Exact(u32),
    /// Custom or roll media: any length in the range.
    Range {
        min: u32,
        max: u32,
    },
}

impl Dimension {
    fn from_value(v: &IppValue) -> Option<Self> {
        match *v {
            IppValue::Integer(n) => Some(Self::Exact(u32::try_from(n).ok()?)),
            IppValue::Range(a, b) => Some(Self::Range {
                min: u32::try_from(a).ok()?,
                max: u32::try_from(b).ok()?,
            }),
            _ => None,
        }
    }
}

/// One `media-col-database` or `media-col-ready` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaCol {
    /// `media-size-name`, a PWG 5101.1 name such as `iso_a4_210x297mm`.
    pub size_name: Option<String>,
    pub width: Dimension,
    pub height: Dimension,
    /// Margins when the entry gives all four.
    pub margins: Option<Margins>,
}

impl MediaCol {
    fn from_value(v: &IppValue) -> Option<Self> {
        let size = v.member("media-size")?;
        let width = Dimension::from_value(size.member("x-dimension")?)?;
        let height = Dimension::from_value(size.member("y-dimension")?)?;
        let margin = |name: &str| {
            v.member(name)
                .and_then(IppValue::as_int)
                .and_then(|n| u32::try_from(n).ok())
        };
        let margins = match (
            margin("media-top-margin"),
            margin("media-bottom-margin"),
            margin("media-left-margin"),
            margin("media-right-margin"),
        ) {
            (Some(top), Some(bottom), Some(left), Some(right)) => Some(Margins {
                top,
                bottom,
                left,
                right,
            }),
            _ => None,
        };
        Some(Self {
            size_name: v
                .member("media-size-name")
                .and_then(IppValue::as_text)
                .map(str::to_owned),
            width,
            height,
            margins,
        })
    }

    /// Returns the entry as a page media when its size is fixed and its
    /// margins are known. A nameless entry gets a `custom_` name.
    pub fn job_media(&self) -> Option<JobMedia> {
        let (Dimension::Exact(width), Dimension::Exact(height)) = (self.width, self.height) else {
            return None;
        };
        let name = self
            .size_name
            .clone()
            .unwrap_or_else(|| custom_name(width, height));
        Some(JobMedia {
            name,
            width,
            height,
            margins: self.margins?,
        })
    }
}

/// Returns a PWG 5101.1 self-describing custom size name in millimetres.
fn custom_name(width: u32, height: u32) -> String {
    let mm = |v: u32| {
        let s = format!("{:.2}", f64::from(v) / 100.0);
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    };
    format!("custom_{0}x{1}mm_{0}x{1}mm", mm(width), mm(height))
}

/// Returns width and height in hundredths of a millimetre of a PWG 5101.1
/// self-describing media name, e.g. `iso_a4_210x297mm` or
/// `na_letter_8.5x11in`. Custom range names (`custom_min_...`) give `None`.
pub fn pwg_media_size(name: &str) -> Option<(u32, u32)> {
    if name.starts_with("custom_min_") || name.starts_with("custom_max_") {
        return None;
    }
    let dims = name.rsplit('_').next()?;
    let (dims, per_unit) = match dims.strip_suffix("mm") {
        Some(d) => (d, 100.0),
        None => (dims.strip_suffix("in")?, 2540.0),
    };
    let (w, h) = dims.split_once('x')?;
    let conv = |s: &str| -> Option<u32> {
        let v: f64 = s.parse().ok()?;
        let v = (v * per_unit).round();
        (v.is_finite() && v > 0.0 && v < 10_000_000.0).then_some(v as u32)
    };
    Some((conv(w)?, conv(h)?))
}

/// Margins a printer supports per side, from `media-*-margin-supported`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MarginsSupported {
    pub top: Vec<u32>,
    pub bottom: Vec<u32>,
    pub left: Vec<u32>,
    pub right: Vec<u32>,
}

impl MarginsSupported {
    /// Returns the smallest non-zero margin of each side, or 0 for a side
    /// that supports only 0; `None` when a side reports nothing.
    fn smallest_bordered(&self) -> Option<Margins> {
        let pick = |v: &[u32]| {
            v.iter()
                .copied()
                .filter(|&m| m > 0)
                .min()
                .or_else(|| v.first().copied())
        };
        Some(Margins {
            top: pick(&self.top)?,
            bottom: pick(&self.bottom)?,
            left: pick(&self.left)?,
            right: pick(&self.right)?,
        })
    }
}

/// Bit layout of a PWG raster page (PWG 5102.4 section 5.1.3, table 12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RasterType {
    /// `black_1`: 1 bit per pixel, 1 is black.
    Black1,
    /// `sgray_8`: 8 bits per pixel, 0 is black, 255 is white.
    Sgray8,
}

impl RasterType {
    /// Returns the `pwg-raster-document-type-supported` keyword.
    pub fn keyword(self) -> &'static str {
        match self {
            Self::Black1 => "black_1",
            Self::Sgray8 => "sgray_8",
        }
    }
}

/// Document format of a page job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentFormat {
    PwgRaster(RasterType),
    Pdf,
}

impl DocumentFormat {
    /// Returns the MIME type sent as `document-format`.
    pub fn mime_type(self) -> &'static str {
        match self {
            Self::PwgRaster(_) => PWG_RASTER,
            Self::Pdf => PDF,
        }
    }
}

/// Scaling a job prints with (`print-scaling`, PWG 5100.13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageScaling {
    /// `none`: the printer keeps the page at its size.
    Off,
    /// The printer does not take `none`. Its own default applies, which may
    /// shrink or enlarge the page.
    PrinterDefault,
}

/// What a page printer reports about itself. Attributes the printer leaves
/// out are empty lists or `None`.
#[derive(Debug, Clone, PartialEq)]
pub struct PageCapabilities {
    pub make_and_model: Option<String>,
    pub state: PrinterState,
    /// `printer-state-reasons` without `none`.
    pub state_reasons: Vec<String>,
    /// `document-format-supported`, lowercase.
    pub document_formats: Vec<String>,
    pub media_supported: Vec<String>,
    pub media_ready: Vec<String>,
    pub media_default: Option<String>,
    /// `media-col-supported`: member names the printer accepts in
    /// `media-col`.
    pub media_col_supported: Vec<String>,
    pub media_col_database: Vec<MediaCol>,
    pub media_col_ready: Vec<MediaCol>,
    pub margins_supported: MarginsSupported,
    pub resolutions: Vec<Resolution>,
    pub resolution_default: Option<Resolution>,
    pub pwg_raster_resolutions: Vec<Resolution>,
    /// `pwg-raster-document-type-supported`, lowercase.
    pub pwg_raster_types: Vec<String>,
    pub color_modes: Vec<String>,
    /// `print-scaling-supported`.
    pub scaling_modes: Vec<String>,
    pub sides: Vec<String>,
}

fn ints(g: &Group, name: &str) -> Vec<u32> {
    g.get(name)
        .map(|a| {
            a.values
                .iter()
                .filter_map(IppValue::as_int)
                .filter_map(|n| u32::try_from(n).ok())
                .collect()
        })
        .unwrap_or_default()
}

fn lower(v: Vec<String>) -> Vec<String> {
    v.into_iter().map(|s| s.to_ascii_lowercase()).collect()
}

fn resolutions(g: &Group, name: &str) -> Vec<Resolution> {
    g.get(name)
        .map(|a| a.values.iter().filter_map(Resolution::from_value).collect())
        .unwrap_or_default()
}

fn media_cols(g: &Group, name: &str) -> Vec<MediaCol> {
    g.get(name)
        .map(|a| a.values.iter().filter_map(MediaCol::from_value).collect())
        .unwrap_or_default()
}

impl PageCapabilities {
    /// Reads the capabilities from a Get-Printer-Attributes response.
    pub fn from_response(resp: &Message) -> Result<Self> {
        let g = resp
            .group(group::PRINTER)
            .ok_or_else(|| Error::Ipp("Missing printer attributes in response".to_owned()))?;
        // RFC 8011 section 5.4.11: 3 idle, 4 processing, 5 stopped.
        let state = match g.first("printer-state").and_then(IppValue::as_int) {
            Some(3) => PrinterState::Idle,
            Some(4) => PrinterState::Processing,
            Some(5) => PrinterState::Stopped,
            _ => PrinterState::Unknown,
        };
        Ok(Self {
            make_and_model: g
                .text("printer-make-and-model")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            state,
            state_reasons: g
                .strings("printer-state-reasons")
                .into_iter()
                .filter(|r| r != "none")
                .collect(),
            document_formats: lower(g.strings("document-format-supported")),
            media_supported: g.strings("media-supported"),
            media_ready: g.strings("media-ready"),
            media_default: g.text("media-default").map(str::to_owned),
            media_col_supported: g.strings("media-col-supported"),
            media_col_database: media_cols(g, "media-col-database"),
            media_col_ready: media_cols(g, "media-col-ready"),
            margins_supported: MarginsSupported {
                top: ints(g, "media-top-margin-supported"),
                bottom: ints(g, "media-bottom-margin-supported"),
                left: ints(g, "media-left-margin-supported"),
                right: ints(g, "media-right-margin-supported"),
            },
            resolutions: resolutions(g, "printer-resolution-supported"),
            resolution_default: g
                .first("printer-resolution-default")
                .and_then(Resolution::from_value),
            pwg_raster_resolutions: resolutions(g, "pwg-raster-document-resolution-supported"),
            pwg_raster_types: lower(g.strings("pwg-raster-document-type-supported")),
            color_modes: g.strings("print-color-mode-supported"),
            scaling_modes: g.strings("print-scaling-supported"),
            sides: g.strings("sides-supported"),
        })
    }

    fn accepts(&self, mime: &str) -> bool {
        self.document_formats.iter().any(|f| f == mime)
    }

    /// Returns the PWG raster type to use: `black_1` before `sgray_8`;
    /// `None` without PWG raster support.
    pub fn raster_type(&self) -> Option<RasterType> {
        if !self.accepts(PWG_RASTER) {
            return None;
        }
        [RasterType::Black1, RasterType::Sgray8]
            .into_iter()
            .find(|t| self.pwg_raster_types.iter().any(|k| k == t.keyword()))
    }

    /// Returns the resolutions with equal axes the printer takes PWG
    /// raster at, ascending; empty without a usable raster type.
    pub fn raster_dpis(&self) -> Vec<u32> {
        if self.raster_type().is_none() {
            return Vec::new();
        }
        let mut v: Vec<u32> = self
            .pwg_raster_resolutions
            .iter()
            .filter_map(Resolution::square)
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// Tells whether the printer accepts PDF.
    pub fn accepts_pdf(&self) -> bool {
        self.accepts(PDF)
    }

    /// Returns the format a job at `dpi` is sent in: PWG raster when the
    /// printer takes it at `dpi`, else PDF, whose image scales to the page
    /// at any dpi.
    pub fn choose_format(&self, dpi: u32) -> Result<DocumentFormat> {
        let raster_dpis = self.raster_dpis();
        if let Some(t) = self.raster_type()
            && raster_dpis.contains(&dpi)
        {
            return Ok(DocumentFormat::PwgRaster(t));
        }
        if self.accepts_pdf() {
            return Ok(DocumentFormat::Pdf);
        }
        if !raster_dpis.is_empty() {
            let list: Vec<String> = raster_dpis.iter().map(u32::to_string).collect();
            return Err(Error::InvalidJob(format!(
                "Unsupported resolution {dpi} dpi for {PWG_RASTER}, printer supports {} dpi",
                list.join(", ")
            )));
        }
        Err(Error::UnsupportedFormat {
            supported: self.document_formats.clone(),
        })
    }

    /// Returns the dpi to render pages at: for PWG raster the highest
    /// supported resolution up to 600 dpi (else the lowest), for PDF the
    /// printer's default resolution up to 600 dpi, else 300 dpi.
    pub fn preferred_dpi(&self) -> Result<u32> {
        let raster = self.raster_dpis();
        if let Some(&dpi) = raster.iter().rev().find(|&&d| d <= 600) {
            return Ok(dpi);
        }
        if let Some(&dpi) = raster.first() {
            return Ok(dpi);
        }
        if self.accepts_pdf() {
            return Ok(self
                .resolution_default
                .and_then(|r| r.square())
                .filter(|&d| (72..=600).contains(&d))
                .unwrap_or(300));
        }
        Err(Error::UnsupportedFormat {
            supported: self.document_formats.clone(),
        })
    }

    /// Returns the scaling jobs ask for: off when the printer lists `none`
    /// in `print-scaling-supported`.
    pub fn scaling(&self) -> PageScaling {
        if self.scaling_modes.iter().any(|m| m == "none") {
            PageScaling::Off
        } else {
            PageScaling::PrinterDefault
        }
    }

    /// Tells whether jobs may carry `media-col` with a size: the printer
    /// lists `media-size` in `media-col-supported`.
    pub fn supports_media_col(&self) -> bool {
        self.media_col_supported.iter().any(|m| m == "media-size")
    }

    /// Returns the page media the printer offers: every fixed-size
    /// `media-col-database` entry with margins, then every
    /// `media-supported` size not listed there, with the smallest bordered
    /// margins of `media-*-margin-supported` (skipped when the printer
    /// reports no margins).
    pub fn media_options(&self) -> Vec<JobMedia> {
        let mut out: Vec<JobMedia> = Vec::new();
        for m in self
            .media_col_database
            .iter()
            .filter_map(MediaCol::job_media)
        {
            if !out.contains(&m) {
                out.push(m);
            }
        }
        if let Some(margins) = self.margins_supported.smallest_bordered() {
            for name in &self.media_supported {
                if out.iter().any(|m| &m.name == name) {
                    continue;
                }
                if let Some((width, height)) = pwg_media_size(name) {
                    out.push(JobMedia {
                        name: name.clone(),
                        width,
                        height,
                        margins,
                    });
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipp::{Member, decode};

    fn col(name: Option<&str>, x: IppValue, y: IppValue, margins: Option<[i32; 4]>) -> IppValue {
        let mut members = vec![Member::new(
            "media-size",
            IppValue::Collection(vec![
                Member::new("x-dimension", x),
                Member::new("y-dimension", y),
            ]),
        )];
        if let Some(n) = name {
            members.push(Member::new("media-size-name", IppValue::Keyword(n.into())));
        }
        if let Some([t, b, l, r]) = margins {
            for (k, v) in [
                ("media-top-margin", t),
                ("media-bottom-margin", b),
                ("media-left-margin", l),
                ("media-right-margin", r),
            ] {
                members.push(Member::new(k, IppValue::Integer(v)));
            }
        }
        IppValue::Collection(members)
    }

    fn kw(v: &[&str]) -> Vec<IppValue> {
        v.iter().map(|s| IppValue::Keyword((*s).into())).collect()
    }

    fn dpi(x: i32) -> IppValue {
        IppValue::Resolution {
            x,
            y: x,
            unit: UNIT_DPI,
        }
    }

    /// Encodes a printer reply like ippeveprinter's and decodes it again, so
    /// the parser runs on wire bytes.
    fn fixture() -> Message {
        let mut m = Message::request(0, 1, None);
        m.code = 0;
        let g = m.group_mut(group::PRINTER);
        g.push(
            "printer-make-and-model",
            vec![IppValue::Text("Example Printer".into())],
        );
        g.push("printer-state", vec![IppValue::Enum(3)]);
        g.push("printer-state-reasons", kw(&["none"]));
        g.push(
            "document-format-supported",
            vec![
                IppValue::MimeMediaType("application/octet-stream".into()),
                IppValue::MimeMediaType("application/PDF".into()),
                IppValue::MimeMediaType("image/pwg-raster".into()),
            ],
        );
        g.push(
            "media-supported",
            kw(&["na_letter_8.5x11in", "iso_a4_210x297mm", "iso_a5_148x210mm"]),
        );
        g.push("media-ready", kw(&["iso_a4_210x297mm"]));
        g.push("media-default", kw(&["iso_a4_210x297mm"]));
        g.push(
            "media-col-supported",
            kw(&["media-size", "media-top-margin"]),
        );
        g.push(
            "media-col-database",
            vec![
                col(
                    Some("na_letter_8.5x11in"),
                    IppValue::Integer(21590),
                    IppValue::Integer(27940),
                    Some([635, 635, 635, 635]),
                ),
                col(
                    Some("iso_a4_210x297mm"),
                    IppValue::Integer(21000),
                    IppValue::Integer(29700),
                    Some([500, 500, 400, 400]),
                ),
                col(
                    None,
                    IppValue::Range(7620, 21590),
                    IppValue::Range(12700, 35560),
                    None,
                ),
            ],
        );
        g.push(
            "media-top-margin-supported",
            vec![IppValue::Integer(0), IppValue::Integer(102)],
        );
        g.push(
            "media-bottom-margin-supported",
            vec![IppValue::Integer(102)],
        );
        g.push("media-left-margin-supported", vec![IppValue::Integer(102)]);
        g.push("media-right-margin-supported", vec![IppValue::Integer(102)]);
        g.push("printer-resolution-supported", vec![dpi(600)]);
        g.push("printer-resolution-default", vec![dpi(600)]);
        g.push(
            "pwg-raster-document-resolution-supported",
            vec![
                dpi(300),
                dpi(600),
                IppValue::Resolution {
                    x: 600,
                    y: 1200,
                    unit: UNIT_DPI,
                },
                IppValue::Resolution {
                    x: 472,
                    y: 472,
                    unit: UNIT_DPCM,
                },
            ],
        );
        g.push(
            "pwg-raster-document-type-supported",
            kw(&["sgray_8", "black_1"]),
        );
        g.push("print-color-mode-supported", kw(&["monochrome"]));
        g.push("sides-supported", kw(&["one-sided"]));
        decode(&m.encode()).unwrap()
    }

    #[test]
    fn parses_capabilities() {
        let c = PageCapabilities::from_response(&fixture()).unwrap();
        assert_eq!(c.make_and_model.as_deref(), Some("Example Printer"));
        assert_eq!(c.state, PrinterState::Idle);
        assert!(c.state_reasons.is_empty());
        assert_eq!(
            c.document_formats,
            [
                "application/octet-stream",
                "application/pdf",
                "image/pwg-raster"
            ]
        );
        assert_eq!(c.media_default.as_deref(), Some("iso_a4_210x297mm"));
        assert_eq!(c.media_col_database.len(), 3);
        assert_eq!(
            c.media_col_database[2].width,
            Dimension::Range {
                min: 7620,
                max: 21590
            }
        );
        assert_eq!(c.media_col_database[2].margins, None);
        assert_eq!(c.resolution_default, Some(Resolution { x: 600, y: 600 }));
        // 472 dpcm is 1199 dpi.
        assert_eq!(c.raster_dpis(), [300, 600, 1199]);
        assert_eq!(c.raster_type(), Some(RasterType::Black1));
        assert!(c.supports_media_col());
        assert_eq!(c.color_modes, ["monochrome"]);
        assert_eq!(c.sides, ["one-sided"]);
    }

    #[test]
    fn media_options_from_database_then_names() {
        let c = PageCapabilities::from_response(&fixture()).unwrap();
        let opts = c.media_options();
        let names: Vec<_> = opts.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(
            names,
            ["na_letter_8.5x11in", "iso_a4_210x297mm", "iso_a5_148x210mm"]
        );
        assert_eq!(
            opts[1],
            JobMedia {
                name: "iso_a4_210x297mm".into(),
                width: 21000,
                height: 29700,
                margins: Margins {
                    top: 500,
                    bottom: 500,
                    left: 400,
                    right: 400
                },
            }
        );
        // From media-supported with the smallest bordered margins.
        assert_eq!(opts[2].width, 14800);
        assert_eq!(opts[2].margins.top, 102);
    }

    #[test]
    fn chooses_format() {
        let mut c = PageCapabilities::from_response(&fixture()).unwrap();
        assert_eq!(
            c.choose_format(600).unwrap(),
            DocumentFormat::PwgRaster(RasterType::Black1)
        );
        assert_eq!(c.choose_format(203).unwrap(), DocumentFormat::Pdf);
        assert_eq!(c.preferred_dpi().unwrap(), 600);

        c.pwg_raster_types = vec!["sgray_8".into(), "srgb_8".into()];
        assert_eq!(
            c.choose_format(300).unwrap(),
            DocumentFormat::PwgRaster(RasterType::Sgray8)
        );

        c.document_formats = vec!["image/pwg-raster".into()];
        assert_eq!(
            c.choose_format(203).unwrap_err().to_string(),
            "[job error]: Unsupported resolution 203 dpi for image/pwg-raster, printer supports 300, 600, 1199 dpi"
        );

        c.pwg_raster_types = vec!["srgb_8".into()];
        assert_eq!(
            c.choose_format(300).unwrap_err().to_string(),
            "[printer error]: Unsupported document formats, printer accepts: image/pwg-raster"
        );
        assert!(c.preferred_dpi().is_err());

        c.document_formats = vec!["application/pdf".into()];
        c.resolution_default = None;
        assert_eq!(c.preferred_dpi().unwrap(), 300);
    }

    #[test]
    fn empty_reply_gives_empty_lists() {
        let mut m = Message::request(0, 1, None);
        m.group_mut(group::PRINTER);
        let c = PageCapabilities::from_response(&m).unwrap();
        assert_eq!(c.state, PrinterState::Unknown);
        assert!(c.media_col_database.is_empty());
        assert!(c.media_options().is_empty());
        assert!(c.choose_format(300).is_err());
        let m = Message::request(0, 1, None);
        assert!(PageCapabilities::from_response(&m).is_err());
    }

    #[test]
    fn media_names() {
        assert_eq!(pwg_media_size("iso_a4_210x297mm"), Some((21000, 29700)));
        assert_eq!(pwg_media_size("na_letter_8.5x11in"), Some((21590, 27940)));
        assert_eq!(
            pwg_media_size("na_number-10_4.125x9.5in"),
            Some((10478, 24130))
        );
        assert_eq!(pwg_media_size("custom_min_3x5in"), None);
        assert_eq!(pwg_media_size("roll_current_9x0mm"), None);
        assert_eq!(pwg_media_size("oops"), None);
        assert_eq!(custom_name(10050, 20000), "custom_100.5x200mm_100.5x200mm");
    }
}
