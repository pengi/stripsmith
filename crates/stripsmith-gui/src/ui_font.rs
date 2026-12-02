//! Preparation of the bundled UI fonts for egui.
//!
//! egui picks, per character, the first font of a family that maps it.
//! Inter maps hundreds of Private Use Area code points (alternate glyphs)
//! that collide with the Phosphor icons, so icons inside labels would show
//! Inter glyphs. Inter stays first in the family, since the first font
//! sets the row height, and loses its PUA mappings at load time: the font
//! file is the official release, only the in-memory copy gets a new
//! character map.

use std::collections::BTreeMap;

use ttf_parser::{RawFace, Tag};

/// Private Use Area of the Basic Multilingual Plane.
const PRIVATE_USE: std::ops::RangeInclusive<u32> = 0xE000..=0xF8FF;

fn be16(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

/// Returns a copy of the font in `data` whose character map leaves out
/// the Private Use Area. The new map is a single format 12 subtable
/// (Unicode full repertoire), appended to the file; the table directory
/// points at it. `None` for fonts without a Unicode character map.
pub fn without_private_use(data: &[u8]) -> Option<Vec<u8>> {
    let raw = RawFace::parse(data, 0).ok()?;
    let cmap = ttf_parser::cmap::Table::parse(raw.table(Tag::from_bytes(b"cmap"))?)?;
    let mut map: BTreeMap<u32, u16> = BTreeMap::new();
    for sub in cmap.subtables {
        if !sub.is_unicode() {
            continue;
        }
        sub.codepoints(|cp| {
            if !PRIVATE_USE.contains(&cp)
                && let Some(g) = sub.glyph_index(cp)
            {
                map.entry(cp).or_insert(g.0);
            }
        });
    }
    if map.is_empty() {
        return None;
    }

    // Groups of consecutive code points with consecutive glyph ids.
    let mut groups: Vec<(u32, u32, u32)> = Vec::new();
    for (&cp, &g) in &map {
        let g = u32::from(g);
        match groups.last_mut() {
            Some((start, end, start_glyph))
                if *end + 1 == cp && *start_glyph + (cp - *start) == g =>
            {
                *end = cp;
            }
            _ => groups.push((cp, cp, g)),
        }
    }
    let sub_len = 16 + 12 * groups.len();
    let mut table = Vec::with_capacity(12 + sub_len);
    table.extend_from_slice(&0_u16.to_be_bytes()); // version
    table.extend_from_slice(&1_u16.to_be_bytes()); // one encoding record
    table.extend_from_slice(&3_u16.to_be_bytes()); // platform: Windows
    table.extend_from_slice(&10_u16.to_be_bytes()); // encoding: Unicode full
    table.extend_from_slice(&12_u32.to_be_bytes()); // subtable offset
    table.extend_from_slice(&12_u16.to_be_bytes()); // format
    table.extend_from_slice(&0_u16.to_be_bytes());
    table.extend_from_slice(&(sub_len as u32).to_be_bytes());
    table.extend_from_slice(&0_u32.to_be_bytes()); // language
    table.extend_from_slice(&(groups.len() as u32).to_be_bytes());
    for (start, end, glyph) in &groups {
        for v in [start, end, glyph] {
            table.extend_from_slice(&v.to_be_bytes());
        }
    }

    // Table records follow the 12-byte offset table: tag, checksum,
    // offset, length.
    let num_tables = usize::from(be16(data, 4)?);
    let record = (0..num_tables)
        .map(|i| 12 + 16 * i)
        .find(|&at| data.get(at..at + 4) == Some(b"cmap"))?;
    let mut out = data.to_vec();
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
    let offset = out.len() as u32;
    out.extend_from_slice(&table);
    let checksum = table
        .chunks(4)
        .map(|c| {
            let mut b = [0_u8; 4];
            b[..c.len()].copy_from_slice(c);
            u32::from_be_bytes(b)
        })
        .fold(0_u32, u32::wrapping_add);
    out[record + 4..record + 8].copy_from_slice(&checksum.to_be_bytes());
    out[record + 8..record + 12].copy_from_slice(&offset.to_be_bytes());
    out[record + 12..record + 16].copy_from_slice(&(table.len() as u32).to_be_bytes());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inter_loses_private_use_only() {
        let original = include_bytes!("../assets/fonts/Inter-Regular.ttf");
        let face = ttf_parser::Face::parse(original, 0).unwrap();
        assert!(face.glyph_index('\u{E000}').is_some(), "Inter maps PUA");
        let patched = without_private_use(original).unwrap();
        let new = ttf_parser::Face::parse(&patched, 0).unwrap();
        assert_eq!(new.glyph_index('\u{E000}'), None);
        for c in ['A', 'z', '°', '×', '•', '—', '…', '→', 'ß', 'Ж'] {
            assert_eq!(new.glyph_index(c), face.glyph_index(c), "{c}");
            assert!(new.glyph_index(c).is_some(), "{c}");
        }
        assert_eq!(new.number_of_glyphs(), face.number_of_glyphs());
    }
}
