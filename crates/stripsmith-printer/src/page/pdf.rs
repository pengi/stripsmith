//! PDF writer (ISO 32000-1): one page per bitmap, each page one 1-bit
//! image that fills the page.

use std::fmt::Write as _;

use stripsmith_model::Bitmap;

use super::JobMedia;

/// zlib compression level of the image streams; 1-bit label pages are
/// mostly blank, so higher levels gain little.
const LEVEL: u8 = 6;

/// Formats a PDF real with up to three decimals (ISO 32000-1 section
/// 7.3.3).
fn num(v: f64) -> String {
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

struct Writer {
    out: Vec<u8>,
    offsets: Vec<usize>,
}

impl Writer {
    /// Starts object `id` (ids count from 1 in order) and records its
    /// offset for the cross-reference table.
    fn begin(&mut self, id: usize) {
        debug_assert_eq!(id, self.offsets.len() + 1);
        self.offsets.push(self.out.len());
        self.out
            .extend_from_slice(format!("{id} 0 obj\n").as_bytes());
    }

    fn dict(&mut self, id: usize, dict: &str) {
        self.begin(id);
        self.out.extend_from_slice(dict.as_bytes());
        self.out.extend_from_slice(b"\nendobj\n");
    }

    /// Writes a stream object; `dict` holds the entries besides
    /// `/Length` (ISO 32000-1 section 7.3.8).
    fn stream(&mut self, id: usize, dict: &str, data: &[u8]) {
        self.begin(id);
        self.out
            .extend_from_slice(format!("<< {dict} /Length {} >>\nstream\n", data.len()).as_bytes());
        self.out.extend_from_slice(data);
        self.out.extend_from_slice(b"\nendstream\nendobj\n");
    }
}

/// Writes `pages` as a PDF document with pages of `media` size. Line 0 of
/// a bitmap is the top row of the page, pin 0 its left column; each bitmap
/// is stretched over the whole page, so its dots per inch follow from its
/// size.
pub fn write(pages: &[Bitmap], media: &JobMedia) -> Vec<u8> {
    let (w, h) = media.size_points();
    let (w, h) = (num(w), num(h));
    let mut wr = Writer {
        // The comment line of high bytes marks the file as binary (ISO
        // 32000-1 section 7.5.2).
        out: b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec(),
        offsets: Vec::new(),
    };
    // Objects: 1 catalog, 2 page tree, then per page: page, content,
    // image.
    let page_id = |i: usize| 3 + 3 * i;
    wr.dict(1, "<< /Type /Catalog /Pages 2 0 R >>");
    let mut kids = String::new();
    for i in 0..pages.len() {
        let _ = write!(kids, "{} 0 R ", page_id(i));
    }
    wr.dict(
        2,
        &format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.trim_end(),
            pages.len()
        ),
    );
    for (i, page) in pages.iter().enumerate() {
        let id = page_id(i);
        wr.dict(
            id,
            &format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] \
                 /Resources << /XObject << /Im0 {} 0 R >> >> /Contents {} 0 R >>",
                id + 2,
                id + 1
            ),
        );
        // The image maps to the unit square with its first row at the top
        // (ISO 32000-1 section 8.9.4); the matrix scales it to the page.
        let content = format!("q {w} 0 0 {h} 0 0 cm /Im0 Do Q");
        wr.stream(id + 1, "", content.as_bytes());
        // Bitmap rows are packed MSB first and padded to whole bytes, as
        // PDF image rows are (section 8.9.3). A set bit is a dot; /Decode
        // [1 0] maps 1 to black in DeviceGray.
        let data = miniz_oxide::deflate::compress_to_vec_zlib(page.as_bytes(), LEVEL);
        wr.stream(
            id + 2,
            &format!(
                "/Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceGray \
                 /BitsPerComponent 1 /Decode [1 0] /Filter /FlateDecode",
                page.width(),
                page.length()
            ),
            &data,
        );
    }
    // Cross-reference table: 20-byte entries (ISO 32000-1 section
    // 7.5.4).
    let xref = wr.out.len();
    let count = wr.offsets.len() + 1;
    let mut table = format!("xref\n0 {count}\n0000000000 65535 f\r\n");
    for off in &wr.offsets {
        let _ = write!(table, "{off:010} 00000 n\r\n");
    }
    let _ = write!(
        table,
        "trailer\n<< /Size {count} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    );
    wr.out.extend_from_slice(table.as_bytes());
    wr.out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::Margins;

    fn letter() -> JobMedia {
        JobMedia {
            name: "na_letter_8.5x11in".into(),
            width: 21590,
            height: 27940,
            margins: Margins::default(),
        }
    }

    fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
        hay.windows(needle.len()).position(|w| w == needle)
    }

    #[test]
    fn writes_valid_structure() {
        let media = letter();
        let (w, h) = media.size_dots(10);
        let mut b = Bitmap::new(w, h);
        b.set(0, 0, true);
        let doc = write(&[b, Bitmap::new(w, h)], &media);
        assert!(doc.starts_with(b"%PDF-1.4\n"));
        assert!(doc.ends_with(b"%%EOF\n"));
        // Letter is 612 x 792 points.
        assert!(find(&doc, b"/MediaBox [0 0 612 792]").is_some());
        assert!(find(&doc, b"/Count 2").is_some());
        assert!(find(&doc, b"/Width 85 /Height 110").is_some());
        // Every xref entry points at its object.
        let x = find(&doc, b"xref\n").unwrap();
        let start: usize = std::str::from_utf8(&doc[find(&doc, b"startxref\n").unwrap() + 10..])
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(start, x);
        let table = std::str::from_utf8(&doc[x..]).unwrap();
        let entries: Vec<&str> = table.split("\r\n").skip(1).take(8).collect();
        for (i, e) in entries.iter().enumerate() {
            let off: usize = e[..10].parse().unwrap();
            assert!(
                doc[off..].starts_with(format!("{} 0 obj\n", i + 1).as_bytes()),
                "object {}",
                i + 1
            );
        }
        // The image stream inflates to the packed bitmap.
        let s = find(&doc, b"/FlateDecode /Length ").unwrap();
        let digits: Vec<u8> = doc[s + 21..]
            .iter()
            .copied()
            .take_while(u8::is_ascii_digit)
            .collect();
        let len: usize = String::from_utf8(digits).unwrap().parse().unwrap();
        let data_at = s + find(&doc[s..], b"stream\n").unwrap() + 7;
        let raw =
            miniz_oxide::inflate::decompress_to_vec_zlib(&doc[data_at..data_at + len]).unwrap();
        assert_eq!(raw.len(), 11 * 110);
        assert_eq!(raw[0], 0x80);
    }

    #[test]
    fn numbers() {
        assert_eq!(num(595.2756), "595.276");
        assert_eq!(num(612.0), "612");
        assert_eq!(num(0.5), "0.5");
    }
}
