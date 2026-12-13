//! Parses the printer tables (`data/printer-models.csv`,
//! `data/printer-tape-widths.csv`, `data/media.csv`) into device profiles.
//! The tape width table holds the pin geometry per family and media ID; the
//! media table holds what the families share (widths, status width code).
//! An empty cell means not applicable or unknown.

use std::collections::HashSet;

use crate::media_table::{MediaEntry, MediaSeries};
use crate::profile::{
    DeviceProfile, DotLimits, DotRange, PrinterFamily, ProfileWarning, RasterCommand,
    RasterProtocol, StatusByteKind, TapeWidth, TubeWidth, dots_to_mm, supported_tapes,
};
use crate::tape::{TapeFamily, widths_match};

/// One row per printer model.
pub(crate) const MODELS_CSV: &str = include_str!("../data/printer-models.csv");

/// One row per family and media ID.
pub(crate) const WIDTHS_CSV: &str = include_str!("../data/printer-tape-widths.csv");

/// One row per media ID.
pub(crate) const MEDIA_CSV: &str = include_str!("../data/media.csv");

const MODEL_COLUMNS: [&str; 33] = [
    "model",
    "family",
    "status_model_code",
    "dpi_across",
    "dpi_along",
    "high_res_dpi_along",
    "head_pins",
    "raster_line_bytes",
    "max_tape_mm",
    "media_types",
    "half_cut",
    "chain_printing",
    "cut_every",
    "compression",
    "min_len_dots",
    "max_len_dots",
    "min_len_dots_hr",
    "max_len_dots_hr",
    "min_len_dots_tube",
    "max_len_dots_tube",
    "margin_min_dots",
    "margin_max_dots",
    "margin_min_dots_hr",
    "margin_max_dots_hr",
    "min_fed_mm",
    "invalidate_bytes",
    "raster_cmd",
    "print_info_media_type_tape",
    "print_info_media_type_hr",
    "last_page_flag",
    "status_byte6",
    "status_byte7",
    "warn",
];

const WIDTH_COLUMNS: [&str; 6] = [
    "family",
    "media_id",
    "printable_mm",
    "left_margin_pins",
    "print_pins",
    "right_margin_pins",
];

const MEDIA_COLUMNS: [&str; 5] = [
    "media_id",
    "media",
    "nominal_mm",
    "physical_mm",
    "status_width_code",
];

const MODELS_TABLE: &str = "printer model table";
const WIDTHS_TABLE: &str = "tape width table";
const MEDIA_TABLE: &str = "media table";

/// One row of the tape width table.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WidthRow {
    pub line: usize,
    pub family: PrinterFamily,
    pub media_id: u16,
    pub printable_mm: f64,
    pub left_margin_pins: u32,
    pub print_pins: u32,
    pub right_margin_pins: u32,
}

/// One row of the printer model table: a profile without tape widths and
/// catalogue.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ModelRow {
    pub line: usize,
    pub profile: DeviceProfile,
    /// `min_len_dots_tube` and `max_len_dots_tube`.
    pub tube_length: Option<DotRange>,
}

/// Cells of one CSV row, addressed by column name.
struct Row<'a> {
    table: &'static str,
    line: usize,
    columns: &'static [&'static str],
    cells: Vec<&'a str>,
}

impl<'a> Row<'a> {
    fn cell(&self, column: &str) -> &'a str {
        let i = self
            .columns
            .iter()
            .position(|c| *c == column)
            .unwrap_or_else(|| panic!("column `{column}` is in the column list"));
        self.cells[i]
    }

    fn invalid(&self, column: &str, value: &str) -> String {
        format!(
            "[data error]: Invalid `{column}` value `{value}` in {} line {}",
            self.table, self.line
        )
    }

    /// Returns the cell, or `None` if it is empty.
    fn opt(&self, column: &str) -> Option<&'a str> {
        Some(self.cell(column)).filter(|v| !v.is_empty())
    }

    fn req(&self, column: &str) -> Result<&'a str, String> {
        self.opt(column).ok_or_else(|| {
            format!(
                "[data error]: Missing `{column}` in {} line {}",
                self.table, self.line
            )
        })
    }

    fn parse_with<T>(
        &self,
        column: &str,
        parse: impl Fn(&str) -> Option<T>,
    ) -> Result<Option<T>, String> {
        self.opt(column)
            .map(|v| parse(v).ok_or_else(|| self.invalid(column, v)))
            .transpose()
    }

    fn req_with<T>(&self, column: &str, parse: impl Fn(&str) -> Option<T>) -> Result<T, String> {
        let v = self.req(column)?;
        parse(v).ok_or_else(|| self.invalid(column, v))
    }

    fn u32(&self, column: &str) -> Result<u32, String> {
        self.req_with(column, |v| v.parse().ok())
    }

    fn opt_u32(&self, column: &str) -> Result<Option<u32>, String> {
        self.parse_with(column, |v| v.parse().ok())
    }

    fn mm(&self, column: &str) -> Result<f64, String> {
        self.req_with(column, |v| {
            v.parse::<f64>().ok().filter(|x| x.is_finite() && *x > 0.0)
        })
    }

    fn yes_no(&self, column: &str) -> Result<bool, String> {
        self.req_with(column, |v| match v {
            "yes" => Some(true),
            "no" => Some(false),
            _ => None,
        })
    }

    /// Returns the range of two columns that are both set or both empty.
    fn range(&self, min: &str, max: &str) -> Result<Option<DotRange>, String> {
        match (self.opt_u32(min)?, self.opt_u32(max)?) {
            (Some(min), Some(max)) if min <= max => Ok(Some(DotRange { min, max })),
            (None, None) => Ok(None),
            _ => Err(format!(
                "[data error]: Invalid range `{min}`..`{max}` in {} line {}",
                self.table, self.line
            )),
        }
    }

    fn req_range(&self, min: &str, max: &str) -> Result<DotRange, String> {
        self.range(min, max)?.ok_or_else(|| {
            format!(
                "[data error]: Missing `{min}` and `{max}` in {} line {}",
                self.table, self.line
            )
        })
    }
}

/// Splits a table into rows after checking its header.
fn rows<'a>(
    text: &'a str,
    table: &'static str,
    columns: &'static [&'static str],
) -> Result<Vec<Row<'a>>, String> {
    let mut lines = text
        .lines()
        .enumerate()
        .map(|(i, l)| (i + 1, l.trim()))
        .filter(|(_, l)| !l.is_empty() && !l.starts_with('#'));
    let header: Vec<&str> = match lines.next() {
        Some((_, h)) => h.split(',').map(str::trim).collect(),
        None => Vec::new(),
    };
    if header != columns {
        return Err(format!(
            "[data error]: Invalid header in {table}, expected `{}`",
            columns.join(",")
        ));
    }
    lines
        .map(|(line, l)| {
            let cells: Vec<&str> = l.split(',').map(str::trim).collect();
            if cells.len() != columns.len() {
                return Err(format!(
                    "[data error]: Invalid {table} line {line}: expected {} fields, got {}",
                    columns.len(),
                    cells.len()
                ));
            }
            Ok(Row {
                table,
                line,
                columns,
                cells,
            })
        })
        .collect()
}

fn hex_u8(v: &str) -> Option<u8> {
    let digits = v.strip_prefix("0x").or_else(|| v.strip_prefix("0X"))?;
    u8::from_str_radix(digits, 16).ok()
}

fn family(v: &str) -> Option<PrinterFamily> {
    Some(match v {
        "p750w" => PrinterFamily::P750w,
        "h500" => PrinterFamily::H500,
        "p900" => PrinterFamily::P900,
        "e3e5" => PrinterFamily::E3e5,
        _ => return None,
    })
}

fn status_byte(v: &str) -> Option<StatusByteKind> {
    Some(match v {
        "reserved" => StatusByteKind::Reserved,
        "battery" => StatusByteKind::Battery,
        "extended_error" => StatusByteKind::ExtendedError,
        _ => return None,
    })
}

fn warning(v: &str) -> Option<ProfileWarning> {
    Some(match v {
        "high_res_unconfirmed" => ProfileWarning::HighResUnconfirmed,
        "half_cut_unconfirmed" => ProfileWarning::HalfCutUnconfirmed,
        "pin_orientation_unverified" => ProfileWarning::PinOrientationUnverified,
        _ => return None,
    })
}

/// Parses `;`-separated cells; an empty cell is an empty list.
fn list<T>(v: &str, parse: impl Fn(&str) -> Option<T>) -> Option<Vec<T>> {
    if v.is_empty() {
        return Some(Vec::new());
    }
    v.split(';').map(|x| parse(x.trim())).collect()
}

/// Parses the printer model table.
pub(crate) fn parse_models(text: &str) -> Result<Vec<ModelRow>, String> {
    rows(text, MODELS_TABLE, &MODEL_COLUMNS)?
        .iter()
        .map(parse_model)
        .collect()
}

fn parse_model(r: &Row<'_>) -> Result<ModelRow, String> {
    let model = r.req("model")?;
    let dpi_x = r.u32("dpi_along")?;
    let head_pins = r.u32("head_pins")?;
    let line_bytes = r.u32("raster_line_bytes")?;
    if line_bytes * 8 != head_pins {
        return Err(r.invalid("raster_line_bytes", r.cell("raster_line_bytes")));
    }
    let high_res_dpi_x = r.opt_u32("high_res_dpi_along")?;
    let limits = DotLimits {
        length: r.req_range("min_len_dots", "max_len_dots")?,
        length_high_res: r.range("min_len_dots_hr", "max_len_dots_hr")?,
        length_tube: r.range("min_len_dots_tube", "max_len_dots_tube")?,
        margin: r.req_range("margin_min_dots", "margin_max_dots")?,
        margin_high_res: r.range("margin_min_dots_hr", "margin_max_dots_hr")?,
    };
    // High-resolution jobs need their own limits; the driver has no other
    // source for them.
    if high_res_dpi_x.is_some()
        && (limits.length_high_res.is_none() || limits.margin_high_res.is_none())
    {
        return Err(format!(
            "[data error]: Missing high-resolution limits in {MODELS_TABLE} line {}",
            r.line
        ));
    }
    let mm = |dots: u32| dots_to_mm(f64::from(dots), dpi_x);
    let protocol = RasterProtocol {
        line_bytes,
        compression: r.yes_no("compression")?,
        invalidate_bytes: r.u32("invalidate_bytes")?,
        raster_command: r.req_with("raster_cmd", |v| match v {
            "G" => Some(RasterCommand::UpperG),
            "g" => Some(RasterCommand::LowerG),
            _ => None,
        })?,
        media_type_tape: r.req_with("print_info_media_type_tape", hex_u8)?,
        media_type_high_res: r.parse_with("print_info_media_type_hr", hex_u8)?,
        last_page_flag: r.yes_no("last_page_flag")?,
        status_byte6: r.req_with("status_byte6", status_byte)?,
        status_byte7: r.req_with("status_byte7", status_byte)?,
        status_media_types: r.req_with("media_types", |v| list(v, hex_u8))?,
        limits,
    };
    let profile = DeviceProfile {
        id: format!("brother-{}", model.to_lowercase()),
        name: format!("Brother {model}"),
        model: model.to_owned(),
        family: r.req_with("family", family)?,
        status_model_code: r.req_with("status_model_code", hex_u8)?,
        dpi_x,
        dpi_y: r.u32("dpi_across")?,
        high_res_dpi_x,
        head_pins,
        max_tape_width_mm: r.mm("max_tape_mm")?,
        tape_widths: Vec::new(),
        tube_widths: Vec::new(),
        min_length_mm: mm(limits.length.min),
        max_length_mm: mm(limits.length.max),
        min_feed_mm: r.mm("min_fed_mm")?,
        supports_half_cut: r.yes_no("half_cut")?,
        supports_chain_printing: r.yes_no("chain_printing")?,
        supports_cut_every: r.yes_no("cut_every")?,
        protocol,
        warnings: list(r.cell("warn"), warning).ok_or_else(|| r.invalid("warn", r.cell("warn")))?,
        catalogue: Vec::new(),
    };
    Ok(ModelRow {
        line: r.line,
        tube_length: limits.length_tube,
        profile,
    })
}

/// Parses the tape width table.
pub(crate) fn parse_widths(text: &str) -> Result<Vec<WidthRow>, String> {
    let rows = rows(text, WIDTHS_TABLE, &WIDTH_COLUMNS)?;
    let mut keys = HashSet::new();
    let mut out = Vec::with_capacity(rows.len());
    for r in &rows {
        let w = WidthRow {
            line: r.line,
            family: r.req_with("family", family)?,
            media_id: r.req_with("media_id", |v| v.parse().ok())?,
            printable_mm: r.mm("printable_mm")?,
            left_margin_pins: r.u32("left_margin_pins")?,
            print_pins: r.u32("print_pins")?,
            right_margin_pins: r.u32("right_margin_pins")?,
        };
        if !keys.insert((w.family, w.media_id)) {
            return Err(format!(
                "[data error]: Duplicate media_id `{}` for family `{}` in {WIDTHS_TABLE} line {}",
                w.media_id, w.family, w.line
            ));
        }
        out.push(w);
    }
    Ok(out)
}

/// Parses the media table.
pub(crate) fn parse_media(text: &str) -> Result<Vec<MediaEntry>, String> {
    let rows = rows(text, MEDIA_TABLE, &MEDIA_COLUMNS)?;
    let mut out: Vec<MediaEntry> = Vec::with_capacity(rows.len());
    for r in &rows {
        let m = MediaEntry {
            media_id: r.req_with("media_id", |v| v.parse().ok())?,
            series: r.req_with("media", |v| {
                Some(match v {
                    "tze" => MediaSeries::Tze,
                    "hs2" => MediaSeries::Hs2,
                    "hs3" => MediaSeries::Hs3,
                    "sl" => MediaSeries::Sl,
                    _ => return None,
                })
            })?,
            nominal_mm: r.mm("nominal_mm")?,
            physical_mm: r.mm("physical_mm")?,
            status_width_code: r.req_with("status_width_code", |v| v.parse().ok())?,
        };
        if out.iter().any(|o| o.media_id == m.media_id) {
            return Err(format!(
                "[data error]: Duplicate media_id `{}` in {MEDIA_TABLE} line {}",
                m.media_id, r.line
            ));
        }
        // Profiles and products look rows up by series and width.
        if out
            .iter()
            .any(|o| o.series == m.series && widths_match(o.nominal_mm, m.nominal_mm))
        {
            return Err(format!(
                "[data error]: Duplicate {} width {} mm in {MEDIA_TABLE} line {}",
                m.series, m.nominal_mm, r.line
            ));
        }
        out.push(m);
    }
    Ok(out)
}

/// Joins the tape width table with the media table on `media_id`.
fn join_media<'w, 'm>(
    widths: &'w [WidthRow],
    media: &'m [MediaEntry],
) -> Result<Vec<(&'w WidthRow, &'m MediaEntry)>, String> {
    widths
        .iter()
        .map(|w| {
            media
                .iter()
                .find(|m| m.media_id == w.media_id)
                .map(|m| (w, m))
                .ok_or_else(|| {
                    format!(
                        "[data error]: Unknown media_id `{}` in {WIDTHS_TABLE} line {}",
                        w.media_id, w.line
                    )
                })
        })
        .collect()
}

/// Builds the profiles of `models` with the widths of their families.
pub(crate) fn build_profiles(
    models: Vec<ModelRow>,
    widths: &[WidthRow],
    media: &[MediaEntry],
) -> Result<Vec<DeviceProfile>, String> {
    let widths = join_media(widths, media)?;
    let mut ids = HashSet::new();
    let mut codes = HashSet::new();
    let mut out = Vec::with_capacity(models.len());
    for ModelRow {
        line,
        mut profile,
        tube_length,
    } in models
    {
        if !ids.insert(profile.id.clone()) {
            return Err(format!(
                "[data error]: Duplicate model `{}` in {MODELS_TABLE} line {line}",
                profile.model
            ));
        }
        if !codes.insert(profile.status_model_code) {
            return Err(format!(
                "[data error]: Duplicate status model code `{:#04X}` in {MODELS_TABLE} line {line}",
                profile.status_model_code
            ));
        }
        let min_margin_mm =
            dots_to_mm(f64::from(profile.protocol.limits.margin.min), profile.dpi_x);
        let tube_max_dots = tube_length.unwrap_or(profile.protocol.limits.length).max;
        let tube_max_mm = dots_to_mm(f64::from(tube_max_dots), profile.dpi_x);
        for &(w, m) in widths.iter().filter(|(w, _)| w.family == profile.family) {
            if w.left_margin_pins + w.print_pins + w.right_margin_pins != profile.head_pins {
                return Err(format!(
                    "[data error]: Invalid pin columns in {WIDTHS_TABLE} line {}: sum differs from {} head pins of `{}`",
                    w.line, profile.head_pins, profile.model
                ));
            }
            // The width table is per family; a model whose status block
            // reports no such media (PT-P910BT: no tubes) cannot take it.
            if let Some(code) = m.series.status_media_type()
                && !profile.protocol.status_media_types.contains(&code)
            {
                continue;
            }
            let Some(tape_family) = m.series.family() else {
                continue;
            };
            if profile.tape_geometry(tape_family, m.nominal_mm).is_some() {
                return Err(format!(
                    "[data error]: Duplicate width {} mm in {WIDTHS_TABLE} line {}",
                    m.nominal_mm, w.line
                ));
            }
            let geometry = TapeWidth {
                width_mm: m.nominal_mm,
                physical_width_mm: m.physical_mm,
                printable_width_mm: w.printable_mm,
                pin_offset: w.left_margin_pins,
                pin_count: w.print_pins,
                min_margin_mm,
                media_id: m.media_id,
                status_width_code: Some(m.status_width_code),
            };
            if tape_family == TapeFamily::Tape {
                profile.tape_widths.push(geometry);
            } else {
                profile.tube_widths.push(TubeWidth {
                    family: tape_family,
                    geometry,
                    max_length_mm: tube_max_mm,
                });
            }
        }
        if profile.tape_widths.is_empty() {
            return Err(format!(
                "[data error]: Missing tape widths for family `{}` of `{}` in {WIDTHS_TABLE}",
                profile.family, profile.model
            ));
        }
        if !profile
            .tape_widths
            .iter()
            .any(|t| widths_match(t.width_mm, profile.max_tape_width_mm))
        {
            // The widest width row must exist, or the model's max width is
            // a typo.
            return Err(format!(
                "[data error]: Missing {} mm tape row for `{}` in {WIDTHS_TABLE}",
                profile.max_tape_width_mm, profile.model
            ));
        }
        profile.catalogue = supported_tapes(&profile);
        out.push(profile);
    }
    Ok(out)
}

/// Builds the profiles of the built-in tables.
pub(crate) fn builtin_profiles() -> Result<Vec<DeviceProfile>, String> {
    build_profiles(
        parse_models(MODELS_CSV)?,
        &parse_widths(WIDTHS_CSV)?,
        crate::media_table::media_table(),
    )
}

/// Parses the built-in media table.
pub(crate) fn builtin_media() -> Result<Vec<MediaEntry>, String> {
    parse_media(MEDIA_CSV)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn models() -> Vec<ModelRow> {
        parse_models(MODELS_CSV).unwrap()
    }

    fn widths() -> Vec<WidthRow> {
        parse_widths(WIDTHS_CSV).unwrap()
    }

    fn media() -> Vec<MediaEntry> {
        parse_media(MEDIA_CSV).unwrap()
    }

    /// Returns the media series of a width row.
    fn series(w: &WidthRow) -> MediaSeries {
        media()
            .into_iter()
            .find(|m| m.media_id == w.media_id)
            .unwrap()
            .series
    }

    fn profile(model: &str) -> DeviceProfile {
        builtin_profiles()
            .unwrap()
            .into_iter()
            .find(|p| p.model == model)
            .unwrap()
    }

    /// Returns the data lines of a table (header excluded).
    fn data_lines(text: &str) -> usize {
        text.lines().filter(|l| !l.trim().is_empty()).count() - 1
    }

    #[test]
    fn every_row_parses() {
        assert_eq!(models().len(), data_lines(MODELS_CSV));
        assert_eq!(widths().len(), data_lines(WIDTHS_CSV));
        assert_eq!(media().len(), data_lines(MEDIA_CSV));
        assert_eq!(crate::media_table::media_table(), media());
        let profiles = builtin_profiles().unwrap();
        assert_eq!(profiles.len(), 13);
        let families: HashSet<_> = profiles.iter().map(|p| p.family).collect();
        assert_eq!(families.len(), 4);
    }

    #[test]
    fn pin_columns_fill_the_head() {
        let models = models();
        for w in widths() {
            let heads: HashSet<u32> = models
                .iter()
                .filter(|m| m.profile.family == w.family)
                .map(|m| m.profile.head_pins)
                .collect();
            assert_eq!(heads.len(), 1, "{} models disagree on head pins", w.family);
            let head = heads.into_iter().next().unwrap();
            assert_eq!(
                w.left_margin_pins + w.print_pins + w.right_margin_pins,
                head,
                "line {}",
                w.line
            );
        }
    }

    #[test]
    fn printable_width_matches_pins() {
        for p in builtin_profiles().unwrap() {
            for t in p
                .widths(TapeFamily::Tape)
                .into_iter()
                .chain(p.tube_widths.iter().map(|t| &t.geometry))
            {
                let mm = dots_to_mm(f64::from(t.pin_count), p.dpi_y);
                assert!(
                    (mm - t.printable_width_mm).abs() < 0.06,
                    "{} {} mm",
                    p.model,
                    t.width_mm
                );
            }
        }
    }

    #[test]
    fn every_model_has_tape_rows() {
        let widths = widths();
        for m in models() {
            assert!(
                widths
                    .iter()
                    .any(|w| w.family == m.profile.family && series(w) == MediaSeries::Tze),
                "{}",
                m.profile.model
            );
        }
        for p in builtin_profiles().unwrap() {
            assert!(!p.tape_widths.is_empty(), "{}", p.model);
            assert!(!p.catalogue.is_empty(), "{}", p.model);
            assert!(
                p.catalogue.iter().all(|t| p.supports_tape(t)),
                "{}",
                p.model
            );
        }
    }

    #[test]
    fn ids_and_status_codes_are_unique() {
        let profiles = builtin_profiles().unwrap();
        let ids: HashSet<_> = profiles.iter().map(|p| p.id.as_str()).collect();
        let codes: HashSet<_> = profiles.iter().map(|p| p.status_model_code).collect();
        assert_eq!(ids.len(), profiles.len());
        assert_eq!(codes.len(), profiles.len());
        assert!(
            profiles
                .iter()
                .all(|p| p.id == format!("brother-{}", p.model.to_lowercase()))
        );
    }

    #[test]
    fn widths_come_from_the_media_table() {
        let media = media();
        for p in builtin_profiles().unwrap() {
            for (family, t) in p
                .tape_widths
                .iter()
                .map(|t| (TapeFamily::Tape, t))
                .chain(p.tube_widths.iter().map(|t| (t.family, &t.geometry)))
            {
                let m = media.iter().find(|m| m.media_id == t.media_id).unwrap();
                assert_eq!(m.series.family(), Some(family), "{}", p.model);
                assert_eq!(t.width_mm, m.nominal_mm, "{}", p.model);
                assert_eq!(t.physical_width_mm, m.physical_mm, "{}", p.model);
                assert_eq!(t.status_width_code, Some(m.status_width_code));
            }
        }
    }

    #[test]
    fn sl_rows_are_left_out() {
        assert!(widths().iter().any(|w| series(w) == MediaSeries::Sl));
        let e3 = profile("PT-E560BT");
        assert!(e3.protocol.status_media_types.contains(&0x16));
        let rows = widths()
            .iter()
            .filter(|w| w.family == PrinterFamily::E3e5 && series(w) != MediaSeries::Sl)
            .count();
        assert_eq!(e3.tape_widths.len() + e3.tube_widths.len(), rows);
    }

    /// The width table is per family; a model takes only the series its
    /// status block reports.
    #[test]
    fn series_follow_status_media_types() {
        for p in builtin_profiles().unwrap() {
            let types = &p.protocol.status_media_types;
            for t in &p.tube_widths {
                let code = match t.family {
                    TapeFamily::HeatShrink2To1 => 0x11,
                    TapeFamily::HeatShrink3To1 => 0x17,
                    TapeFamily::Tape => unreachable!(),
                };
                assert!(types.contains(&code), "{} {}", p.model, t.geometry.width_mm);
            }
            assert!(
                p.catalogue.iter().all(|t| p.supports_tape(t)),
                "{}",
                p.model
            );
        }
        let p910 = profile("PT-P910BT");
        assert!(p910.tube_widths.is_empty());
        assert!(
            p910.catalogue
                .iter()
                .all(|t| !t.material.r#type.is_heat_shrink())
        );
        assert_eq!(p910.tape_widths.len(), 7);
        let p950 = profile("PT-P950NW");
        assert!(
            p950.catalogue
                .iter()
                .any(|t| t.material.r#type.is_heat_shrink())
        );
    }

    #[test]
    fn p900_family_values() {
        let p = builtin_profiles()
            .unwrap()
            .into_iter()
            .find(|p| p.model == "PT-P950NW")
            .unwrap();
        assert_eq!(
            (p.dpi_x, p.head_pins, p.protocol.line_bytes),
            (360, 560, 70)
        );
        assert_eq!(p.max_tape_width_mm, 36.0);
        let t36 = p.tape_geometry(TapeFamily::Tape, 36.0).unwrap();
        assert_eq!((t36.pin_offset, t36.pin_count), (45, 454));
        assert_eq!(p.tube_widths.len(), 10);
        assert_eq!(p.protocol.media_type_high_res, Some(0x09));
        assert_eq!(p.protocol.status_byte7, StatusByteKind::ExtendedError);
        assert_eq!(p.warnings, [ProfileWarning::PinOrientationUnverified]);
        let h500 = builtin_profiles()
            .unwrap()
            .into_iter()
            .find(|p| p.model == "PT-H500")
            .unwrap();
        assert_eq!(h500.protocol.raster_command, RasterCommand::LowerG);
        assert_eq!(h500.high_res_dpi_x, None);
        assert!(!h500.supports_half_cut);
    }

    #[test]
    fn errors_name_line_and_column() {
        let header = MODEL_COLUMNS.join(",");
        let p750w = MODELS_CSV
            .lines()
            .find(|l| l.starts_with("PT-P750W,"))
            .unwrap();
        let bad = p750w.replace(",0x68,", ",0xZZ,");
        assert_eq!(
            parse_models(&format!("{header}\n{bad}\n")).unwrap_err(),
            "[data error]: Invalid `status_model_code` value `0xZZ` in printer model table line 2"
        );
        assert_eq!(
            parse_models("model\n").unwrap_err(),
            format!("[data error]: Invalid header in printer model table, expected `{header}`")
        );
        let short = parse_widths(&format!("{}\np750w,263\n", WIDTH_COLUMNS.join(","))).unwrap_err();
        assert_eq!(
            short,
            "[data error]: Invalid tape width table line 2: expected 6 fields, got 2"
        );
        let dup = format!("{header}\n{p750w}\n{p750w}\n");
        let err = build_profiles(parse_models(&dup).unwrap(), &widths(), &media()).unwrap_err();
        assert_eq!(
            err,
            "[data error]: Duplicate model `PT-P750W` in printer model table line 3"
        );
    }

    #[test]
    fn media_ids_must_join() {
        let header = WIDTH_COLUMNS.join(",");
        let unknown = parse_widths(&format!("{header}\np750w,999,3.40,52,24,52\n")).unwrap();
        let err = build_profiles(models(), &unknown, &media()).unwrap_err();
        assert_eq!(
            err,
            "[data error]: Unknown media_id `999` in tape width table line 2"
        );
        let dup = parse_widths(&format!(
            "{header}\np750w,263,3.40,52,24,52\np750w,263,3.40,52,24,52\n"
        ))
        .unwrap_err();
        assert_eq!(
            dup,
            "[data error]: Duplicate media_id `263` for family `p750w` in tape width table line 3"
        );
        let media_header = MEDIA_COLUMNS.join(",");
        assert_eq!(
            parse_media(&format!(
                "{media_header}\n263,tze,3.5,3.38,4\n263,tze,6,6.00,6\n"
            ))
            .unwrap_err(),
            "[data error]: Duplicate media_id `263` in media table line 3"
        );
        assert_eq!(
            parse_media(&format!(
                "{media_header}\n263,tze,3.5,3.38,4\n264,tze,3.5,3.38,4\n"
            ))
            .unwrap_err(),
            "[data error]: Duplicate tze width 3.5 mm in media table line 3"
        );
        assert_eq!(
            parse_media(&format!("{media_header}\n263,tze,3.5,3.38,\n")).unwrap_err(),
            "[data error]: Missing `status_width_code` in media table line 2"
        );
    }
}
