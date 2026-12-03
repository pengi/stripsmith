//! Cassette media by media ID (`data/media.csv`): nominal and physical
//! width and the status width code, shared by every printer family. The
//! tape width table and the product list refer to these rows by media ID.

use std::fmt;
use std::sync::LazyLock;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::printer_table;
use crate::tape::{TapeFamily, TapeSpec, widths_match};

/// Parsed media table.
static MEDIA: LazyLock<Vec<MediaEntry>> = LazyLock::new(|| {
    // A test parses the same data, so this never fails at run time.
    printer_table::builtin_media().expect("built-in media table parses")
});

/// Cassette series of the media table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum MediaSeries {
    /// TZe flat tape.
    Tze,
    /// HSe heat-shrink tube 2:1.
    Hs2,
    /// HSe heat-shrink tube 3:1.
    Hs3,
    /// SL self-laminating labels. No [`crate::MediaKind`] matches them yet,
    /// so device profiles leave these rows out.
    Sl,
}

impl MediaSeries {
    /// Returns the series' name in the printer tables (`tze`, …).
    pub fn as_str(self) -> &'static str {
        match self {
            MediaSeries::Tze => "tze",
            MediaSeries::Hs2 => "hs2",
            MediaSeries::Hs3 => "hs3",
            MediaSeries::Sl => "sl",
        }
    }

    /// Returns the geometry family of the series; `None` for SL, which no
    /// [`crate::MediaKind`] maps to.
    pub fn family(self) -> Option<TapeFamily> {
        match self {
            MediaSeries::Tze => Some(TapeFamily::Tape),
            MediaSeries::Hs2 => Some(TapeFamily::HeatShrink2To1),
            MediaSeries::Hs3 => Some(TapeFamily::HeatShrink3To1),
            MediaSeries::Sl => None,
        }
    }

    /// Returns the status media type code (byte 11) a model must list in
    /// [`crate::RasterProtocol::status_media_types`] to take the series;
    /// `None` for TZe, whose codes differ per family and which every model
    /// takes.
    pub fn status_media_type(self) -> Option<u8> {
        match self {
            MediaSeries::Tze => None,
            MediaSeries::Hs2 => Some(0x11),
            MediaSeries::Hs3 => Some(0x17),
            MediaSeries::Sl => Some(0x16),
        }
    }
}

impl fmt::Display for MediaSeries {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One row of the media table: a cassette width of one series.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MediaEntry {
    /// Media ID of the raster reference's tape tables.
    pub media_id: u16,
    pub series: MediaSeries,
    /// Nominal width in mm.
    pub nominal_mm: f64,
    /// Physical width of the tape in mm (e.g. 3.38 for nominal 3.5 mm).
    pub physical_mm: f64,
    /// Width code the status block (byte 10) reports, and `ESC i z` n3
    /// takes.
    pub status_width_code: u8,
}

/// Returns the built-in media table, in the order of `data/media.csv`.
pub fn media_table() -> &'static [MediaEntry] {
    &MEDIA
}

/// Returns the media row with `media_id`.
pub fn media_by_id(media_id: u16) -> Option<&'static MediaEntry> {
    MEDIA.iter().find(|m| m.media_id == media_id)
}

/// Returns the media row of a geometry family and nominal width. SL rows
/// have no family and never match.
pub fn media_for(family: TapeFamily, width_mm: f64) -> Option<&'static MediaEntry> {
    MEDIA
        .iter()
        .find(|m| m.series.family() == Some(family) && widths_match(m.nominal_mm, width_mm))
}

/// Returns the media row of a tape spec, keyed by the family of its media
/// and its width.
pub fn media_for_tape(tape: &TapeSpec) -> Option<&'static MediaEntry> {
    media_for(tape.media.family(), tape.width_mm)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tape::{Color, MediaKind};

    #[test]
    fn lookups() {
        assert_eq!(media_table().len(), 18);
        let t12 = media_by_id(259).unwrap();
        assert_eq!(
            (t12.series, t12.nominal_mm, t12.physical_mm),
            (MediaSeries::Tze, 12.0, 12.0)
        );
        assert_eq!(t12.status_width_code, 12);
        assert!(media_by_id(1).is_none());
        // 9 mm exists as TZe and as HS 3:1 9.0 mm.
        assert_eq!(media_for(TapeFamily::Tape, 9.0).unwrap().media_id, 258);
        assert_eq!(
            media_for(TapeFamily::HeatShrink3To1, 9.0).unwrap().media_id,
            421
        );
        assert!(media_for(TapeFamily::HeatShrink2To1, 9.0).is_none());
        let hs = TapeSpec {
            width_mm: 17.7,
            media: MediaKind::HeatShrink,
            ..TapeSpec::laminated(17.7, Color::White, Color::Black)
        };
        assert_eq!(media_for_tape(&hs).unwrap().media_id, 418);
        // SL 24 mm is not flat tape: 24 mm resolves to TZe.
        assert_eq!(media_for(TapeFamily::Tape, 24.0).unwrap().media_id, 261);
    }

    #[test]
    fn every_row_has_a_status_width_code() {
        let codes = |series| {
            media_table()
                .iter()
                .filter(|m| m.series == series)
                .map(|m| m.status_width_code)
                .collect::<Vec<_>>()
        };
        assert_eq!(codes(MediaSeries::Hs2), [6, 9, 12, 18, 24]);
        assert_eq!(codes(MediaSeries::Hs3), [5, 9, 11, 21, 31]);
        assert_eq!(codes(MediaSeries::Tze), [4, 6, 9, 12, 18, 24, 36]);
    }
}
