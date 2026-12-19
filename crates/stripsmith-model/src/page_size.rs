//! Page sizes of page printers, named by PWG 5101.1 self-describing media
//! names (`iso_a4_210x297mm`, `na_letter_8.5x11in`): a class, a size name
//! and the dimensions, joined by `_`. The dimensions are width by height of
//! the portrait page as named, in `mm` or `in`.

use crate::error::ModelError;
use crate::profile::{MM_PER_INCH, format_mm};

/// Largest difference per side, in mm, at which a size matches a table
/// entry. Printers report sizes in hundredths of a mm, rounded from inches.
const MATCH_TOLERANCE_MM: f64 = 0.5;

/// Common page sizes: PWG name and display name.
const PAGE_SIZES: &[(&str, &str)] = &[
    ("iso_a3_297x420mm", "A3"),
    ("iso_a4_210x297mm", "A4"),
    ("iso_a5_148x210mm", "A5"),
    ("iso_a6_105x148mm", "A6"),
    ("iso_b5_176x250mm", "B5"),
    ("na_letter_8.5x11in", "Letter"),
    ("na_legal_8.5x14in", "Legal"),
    ("na_executive_7.25x10.5in", "Executive"),
    ("iso_dl_110x220mm", "DL envelope"),
    ("iso_c5_162x229mm", "C5 envelope"),
    ("iso_c6_114x162mm", "C6 envelope"),
    ("na_number-10_4.125x9.5in", "#10 envelope"),
];

/// Unit of the dimensions in a PWG media name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PwgUnit {
    Mm,
    In,
}

impl PwgUnit {
    fn suffix(self) -> &'static str {
        match self {
            PwgUnit::Mm => "mm",
            PwgUnit::In => "in",
        }
    }

    fn to_mm(self, v: f64) -> f64 {
        match self {
            PwgUnit::Mm => v,
            PwgUnit::In => v * MM_PER_INCH,
        }
    }
}

/// Size of a page as a PWG media name states it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageSize {
    /// First dimension of the name, in its unit.
    pub width: f64,
    /// Second dimension of the name, in its unit.
    pub height: f64,
    pub unit: PwgUnit,
}

impl PageSize {
    /// Returns a size in mm.
    pub fn mm(width: f64, height: f64) -> Self {
        Self {
            width,
            height,
            unit: PwgUnit::Mm,
        }
    }

    /// Parses the dimensions of a PWG self-describing media name
    /// (`class_name_WxHunit`). The size name may itself contain `_`, as
    /// in the `custom_<W>x<H>mm_<W>x<H>mm` names CUPS generates.
    pub fn from_pwg(name: &str) -> Result<Self, ModelError> {
        let invalid = || ModelError::InvalidValue {
            what: format!("PWG media name `{name}`"),
            reason: "expected `class_name_WxHunit`".to_owned(),
        };
        let (prefix, dims) = name.rsplit_once('_').ok_or_else(invalid)?;
        if prefix.is_empty() {
            return Err(invalid());
        }
        let (dims, unit) = if let Some(d) = dims.strip_suffix("mm") {
            (d, PwgUnit::Mm)
        } else if let Some(d) = dims.strip_suffix("in") {
            (d, PwgUnit::In)
        } else {
            return Err(invalid());
        };
        let (w, h) = dims.split_once('x').ok_or_else(invalid)?;
        let dim = |s: &str| {
            s.parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v > 0.0)
                .ok_or_else(invalid)
        };
        Ok(Self {
            width: dim(w)?,
            height: dim(h)?,
            unit,
        })
    }

    /// Returns the width in mm.
    pub fn width_mm(&self) -> f64 {
        self.unit.to_mm(self.width)
    }

    /// Returns the height in mm.
    pub fn height_mm(&self) -> f64 {
        self.unit.to_mm(self.height)
    }

    /// Returns the size as text in its unit, e.g. `210 × 297 mm`.
    pub fn dimensions(&self) -> String {
        format!(
            "{} × {} {}",
            format_dim(self.width),
            format_dim(self.height),
            self.unit.suffix()
        )
    }
}

/// Formats a dimension with up to three decimals, trailing zeros removed:
/// inch sizes such as 4.125 need the third.
fn format_dim(v: f64) -> String {
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Returns the PWG name of a page of `width_mm` × `height_mm`: the name of
/// a common size within 0.5 mm per side, in either orientation, else
/// `custom_<W>x<H>mm_<W>x<H>mm` as CUPS forms custom names.
pub fn pwg_name_for(width_mm: f64, height_mm: f64) -> String {
    let near = |a: f64, b: f64| (a - b).abs() <= MATCH_TOLERANCE_MM;
    let known = PAGE_SIZES.iter().find(|(name, _)| {
        let Ok(s) = PageSize::from_pwg(name) else {
            return false;
        };
        let (w, h) = (s.width_mm(), s.height_mm());
        (near(w, width_mm) && near(h, height_mm)) || (near(w, height_mm) && near(h, width_mm))
    });
    match known {
        Some((name, _)) => (*name).to_owned(),
        None => {
            let dims = format!("{}x{}mm", format_mm(width_mm), format_mm(height_mm));
            format!("custom_{dims}_{dims}")
        }
    }
}

/// Returns the display name of a PWG media name: the common name (`A4`)
/// for a size in the table, else its dimensions (`100 × 150 mm`). `None`
/// for a name that is not self-describing.
pub fn page_display_name(pwg_name: &str) -> Option<String> {
    if let Some((_, display)) = PAGE_SIZES.iter().find(|(name, _)| *name == pwg_name) {
        return Some((*display).to_owned());
    }
    PageSize::from_pwg(pwg_name).ok().map(|s| s.dimensions())
}

/// Returns the PWG names of the common sizes, in table order.
pub fn common_page_sizes() -> impl Iterator<Item = &'static str> {
    PAGE_SIZES.iter().map(|(name, _)| *name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_self_describing_names() {
        let a4 = PageSize::from_pwg("iso_a4_210x297mm").unwrap();
        assert_eq!((a4.width_mm(), a4.height_mm()), (210.0, 297.0));
        let letter = PageSize::from_pwg("na_letter_8.5x11in").unwrap();
        assert!((letter.width_mm() - 215.9).abs() < 1e-9);
        assert!((letter.height_mm() - 279.4).abs() < 1e-9);
        let env = PageSize::from_pwg("na_number-10_4.125x9.5in").unwrap();
        assert_eq!((env.width, env.height, env.unit), (4.125, 9.5, PwgUnit::In));
        let custom = PageSize::from_pwg("custom_100x150mm_100x150mm").unwrap();
        assert_eq!((custom.width_mm(), custom.height_mm()), (100.0, 150.0));
        assert_eq!(
            PageSize::from_pwg("custom_62.5x80mm").unwrap(),
            PageSize::mm(62.5, 80.0)
        );
    }

    #[test]
    fn rejects_other_names() {
        for name in [
            "a4",
            "_210x297mm",
            "iso_a4_210x297",
            "iso_a4_210mm",
            "iso_a4_0x297mm",
            "iso_a4_axbmm",
            "iso_a4_210x297pt",
        ] {
            assert!(PageSize::from_pwg(name).is_err(), "{name}");
        }
        assert_eq!(
            PageSize::from_pwg("a4").unwrap_err().to_string(),
            "[model error]: Invalid PWG media name `a4`: expected `class_name_WxHunit`"
        );
    }

    #[test]
    fn names_for_sizes() {
        assert_eq!(pwg_name_for(210.0, 297.0), "iso_a4_210x297mm");
        assert_eq!(pwg_name_for(297.0, 210.0), "iso_a4_210x297mm");
        assert_eq!(pwg_name_for(209.6, 297.4), "iso_a4_210x297mm");
        assert_eq!(pwg_name_for(215.9, 279.4), "na_letter_8.5x11in");
        assert_eq!(pwg_name_for(216.0, 279.0), "na_letter_8.5x11in");
        assert_eq!(pwg_name_for(209.0, 297.0), "custom_209x297mm_209x297mm");
        assert_eq!(pwg_name_for(100.0, 62.5), "custom_100x62.5mm_100x62.5mm");
    }

    #[test]
    fn display_names() {
        assert_eq!(page_display_name("iso_a4_210x297mm").unwrap(), "A4");
        assert_eq!(page_display_name("na_letter_8.5x11in").unwrap(), "Letter");
        assert_eq!(
            page_display_name("custom_100x150mm_100x150mm").unwrap(),
            "100 × 150 mm"
        );
        assert_eq!(page_display_name("na_index-4x6_4x6in").unwrap(), "4 × 6 in");
        assert_eq!(page_display_name("a4"), None);
    }

    #[test]
    fn table_names_parse() {
        for name in common_page_sizes() {
            let s = PageSize::from_pwg(name).unwrap();
            assert!(s.width <= s.height, "{name} portrait");
            assert_eq!(pwg_name_for(s.width_mm(), s.height_mm()), name);
        }
    }
}
