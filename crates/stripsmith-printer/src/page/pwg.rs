//! PWG raster writer (PWG 5102.4-2012): sync word, then per page a
//! 1796-octet header and the compressed bitmap.

use stripsmith_model::Bitmap;

use super::JobMedia;
use super::caps::RasterType;

/// Synchronization word "RaS2" (PWG 5102.4 section 4.2).
pub const SYNC: &[u8; 4] = b"RaS2";
/// Size of the page header (PWG 5102.4 section 4.3, table 1).
pub const HEADER_LEN: usize = 1796;

// Byte offsets of the page header fields (PWG 5102.4 table 1).
const PWG_RASTER: usize = 0;
const HW_RESOLUTION: usize = 276;
const NUM_COPIES: usize = 340;
const PAGE_SIZE: usize = 352;
const WIDTH: usize = 372;
const HEIGHT: usize = 376;
const BITS_PER_COLOR: usize = 384;
const BITS_PER_PIXEL: usize = 388;
const BYTES_PER_LINE: usize = 392;
const COLOR_SPACE: usize = 400;
const NUM_COLORS: usize = 420;
const TOTAL_PAGE_COUNT: usize = 452;
const CROSS_FEED_TRANSFORM: usize = 456;
const FEED_TRANSFORM: usize = 460;
const PAGE_SIZE_NAME: usize = 1732;

/// ColorSpaceEnum values (PWG 5102.4 table 3).
const COLOR_SPACE_BLACK: u32 = 3;
const COLOR_SPACE_SGRAY: u32 = 18;

fn put_u32(h: &mut [u8], at: usize, v: u32) {
    h[at..at + 4].copy_from_slice(&v.to_be_bytes());
}

/// Writes a CString field: up to 63 ASCII characters and NUL padding
/// (PWG 5102.4 section 4.3.1.2). Other characters are dropped.
fn put_cstring(h: &mut [u8], at: usize, s: &str) {
    let ascii: Vec<u8> = s
        .bytes()
        .filter(|b| b.is_ascii() && *b != 0)
        .take(63)
        .collect();
    h[at..at + ascii.len()].copy_from_slice(&ascii);
}

/// Returns one page header. All fields not set here are 0: reserved
/// fields, one-sided, portrait, default media source, type, colour and
/// quality, unknown image box (PWG 5102.4 section 4.3).
fn header(
    page: &Bitmap,
    dpi: u32,
    kind: RasterType,
    media: &JobMedia,
    pages: usize,
) -> [u8; HEADER_LEN] {
    let mut h = [0u8; HEADER_LEN];
    put_cstring(&mut h, PWG_RASTER, "PwgRaster");
    put_u32(&mut h, HW_RESOLUTION, dpi);
    put_u32(&mut h, HW_RESOLUTION + 4, dpi);
    put_u32(&mut h, NUM_COPIES, 1);
    let (w_pt, h_pt) = media.size_points();
    put_u32(&mut h, PAGE_SIZE, w_pt.round() as u32);
    put_u32(&mut h, PAGE_SIZE + 4, h_pt.round() as u32);
    let width = u32::try_from(page.width()).unwrap_or(u32::MAX);
    put_u32(&mut h, WIDTH, width);
    put_u32(
        &mut h,
        HEIGHT,
        u32::try_from(page.length()).unwrap_or(u32::MAX),
    );
    let (bits, space, bytes_per_line) = match kind {
        RasterType::Black1 => (1, COLOR_SPACE_BLACK, page.bytes_per_line()),
        RasterType::Sgray8 => (8, COLOR_SPACE_SGRAY, page.width()),
    };
    put_u32(&mut h, BITS_PER_COLOR, bits);
    put_u32(&mut h, BITS_PER_PIXEL, bits);
    put_u32(
        &mut h,
        BYTES_PER_LINE,
        u32::try_from(bytes_per_line).unwrap_or(u32::MAX),
    );
    // ColorOrder 0 (chunky) stays zero.
    put_u32(&mut h, COLOR_SPACE, space);
    put_u32(&mut h, NUM_COLORS, 1);
    put_u32(&mut h, TOTAL_PAGE_COUNT, u32::try_from(pages).unwrap_or(0));
    // Front sides use the normal orientation (PWG 5102.4 section 4.3.2.8).
    put_u32(&mut h, CROSS_FEED_TRANSFORM, 1);
    put_u32(&mut h, FEED_TRANSFORM, 1);
    put_cstring(&mut h, PAGE_SIZE_NAME, &media.name);
    h
}

/// Appends one line in the PackBits-like encoding of PWG 5102.4 section
/// 4.4, after its repeat count: runs of 1-128 equal octets as `count - 1`
/// and the octet, runs of 2-128 differing octets as `257 - count` and the
/// octets. Every pixel is one octet: 8 packed pixels for `black_1`, one
/// grey value for `sgray_8`.
pub fn encode_line(line: &[u8], out: &mut Vec<u8>) {
    let mut i = 0;
    while i < line.len() {
        let b = line[i];
        let run = line[i..].iter().take(128).take_while(|&&x| x == b).count();
        if run >= 2 || i + 1 == line.len() {
            out.push((run - 1) as u8);
            out.push(b);
            i += run;
            continue;
        }
        // Literal: extend until two equal octets start a run.
        let mut j = i + 1;
        while j < line.len() && j - i < 128 && !(j + 1 < line.len() && line[j] == line[j + 1]) {
            j += 1;
        }
        let n = j - i;
        if n == 1 {
            out.push(0);
            out.push(b);
        } else {
            out.push((257 - n) as u8);
            out.extend_from_slice(&line[i..j]);
        }
        i = j;
    }
}

/// Expands a packed 1-bit line to `sgray_8`: set bits (black) become 0,
/// clear bits 255 (PWG 5102.4 table 3: sGray is a grey level, 0 black).
fn expand_sgray(page: &Bitmap, line: usize, out: &mut Vec<u8>) {
    out.clear();
    out.extend((0..page.width()).map(|pin| if page.get(line, pin) { 0 } else { 255 }));
}

/// Writes `pages` as one PWG raster document at `dpi` on `media`. Line 0 of
/// a bitmap is the top row of the page, pin 0 its left column; each bitmap
/// fills the whole page (PWG 5102.4 section 4.3.2.4).
pub fn write(pages: &[Bitmap], dpi: u32, kind: RasterType, media: &JobMedia) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(SYNC);
    let mut buf = Vec::new();
    let mut next = Vec::new();
    for page in pages {
        out.extend_from_slice(&header(page, dpi, kind, media, pages.len()));
        let mut line = 0;
        while line < page.length() {
            // Up to 256 equal lines share one encoding (repeat count
            // `count - 1`).
            let mut repeat = 1;
            while repeat < 256
                && line + repeat < page.length()
                && page.line(line + repeat) == page.line(line)
            {
                repeat += 1;
            }
            out.push((repeat - 1) as u8);
            match kind {
                RasterType::Black1 => encode_line(page.line(line), &mut out),
                RasterType::Sgray8 => {
                    expand_sgray(page, line, &mut buf);
                    next.clear();
                    encode_line(&buf, &mut next);
                    out.extend_from_slice(&next);
                }
            }
            line += repeat;
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::page::Margins;

    /// Decodes one compressed page body for tests: returns the lines.
    pub(crate) fn decode_page(
        data: &[u8],
        bytes_per_line: usize,
        height: usize,
    ) -> (Vec<Vec<u8>>, usize) {
        let mut lines = Vec::new();
        let mut i = 0;
        while lines.len() < height {
            let repeat = usize::from(data[i]) + 1;
            i += 1;
            let mut line = Vec::new();
            while line.len() < bytes_per_line {
                let c = data[i];
                i += 1;
                if c <= 127 {
                    line.extend(std::iter::repeat_n(data[i], usize::from(c) + 1));
                    i += 1;
                } else {
                    let n = 257 - usize::from(c);
                    line.extend_from_slice(&data[i..i + n]);
                    i += n;
                }
            }
            assert_eq!(line.len(), bytes_per_line);
            for _ in 0..repeat {
                lines.push(line.clone());
            }
        }
        assert_eq!(lines.len(), height);
        (lines, i)
    }

    fn enc(line: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        encode_line(line, &mut out);
        out
    }

    #[test]
    fn spec_sample_lines() {
        // PWG 5102.4 section 4.4.1, sample gray bitmap.
        assert_eq!(enc(&[0x8F, 0x78, 0xF7]), [0xFE, 0x8F, 0x78, 0xF7]);
        assert_eq!(enc(&[0x77, 0x77, 0x77]), [0x02, 0x77]);
        assert_eq!(enc(&[0xFF, 0xFF, 0xFF]), [0x02, 0xFF]);
    }

    #[test]
    fn line_encoding_edges() {
        assert_eq!(enc(&[5]), [0x00, 5]);
        assert_eq!(enc(&[1, 2, 2]), [0x00, 1, 0x01, 2]);
        assert_eq!(enc(&[1, 2, 3, 3, 4]), [0xFF, 1, 2, 0x01, 3, 0x00, 4]);
        // 300 equal octets: 128 + 128 + 44.
        assert_eq!(enc(&[9; 300]), [127, 9, 127, 9, 43, 9]);
        // 200 differing octets: literal of 128, then 72.
        let lit: Vec<u8> = (0..200u32)
            .map(|i| (i % 2) as u8 * 0x55 + (i / 2) as u8)
            .collect();
        let e = enc(&lit);
        assert_eq!(e[0], 129);
        assert_eq!(e[129], (257 - 72) as u8);
        assert_eq!(e.len(), 2 + 200);
    }

    fn a6() -> JobMedia {
        JobMedia {
            name: "iso_a6_105x148mm".into(),
            width: 10500,
            height: 14800,
            margins: Margins::default(),
        }
    }

    fn sample(width: usize, length: usize) -> Bitmap {
        let mut b = Bitmap::new(width, length);
        for l in 0..length {
            for p in 0..width {
                if (l / 7 + p / 5) % 3 == 0 || l == 40 {
                    b.set(l, p, true);
                }
            }
        }
        b
    }

    #[test]
    fn writes_header_and_round_trips() {
        let media = a6();
        let (w, h) = media.size_dots(75);
        assert_eq!((w, h), (310, 437));
        let pages = [sample(w, h), Bitmap::new(w, h)];
        let doc = write(&pages, 75, RasterType::Black1, &media);
        assert_eq!(&doc[..4], b"RaS2");
        let hd = &doc[4..4 + HEADER_LEN];
        let u = |at: usize| u32::from_be_bytes(hd[at..at + 4].try_into().unwrap());
        assert_eq!(&hd[..10], b"PwgRaster\0");
        assert_eq!((u(276), u(280)), (75, 75));
        // 105 x 148 mm is 297.6 x 419.5 points.
        assert_eq!((u(352), u(356)), (298, 420));
        assert_eq!((u(372), u(376)), (310, 437));
        assert_eq!((u(384), u(388), u(392)), (1, 1, 39));
        assert_eq!((u(396), u(400), u(420)), (0, 3, 1));
        assert_eq!(u(452), 2);
        assert_eq!((u(456), u(460)), (1, 1));
        assert_eq!(&hd[1732..1749], b"iso_a6_105x148mm\0");
        let (lines, used) = decode_page(&doc[4 + HEADER_LEN..], 39, 437);
        for (i, l) in lines.iter().enumerate() {
            assert_eq!(l.as_slice(), pages[0].line(i), "line {i}");
        }
        let second = 4 + HEADER_LEN + used;
        assert_eq!(&doc[second..second + 9], b"PwgRaster");
        let (lines, used2) = decode_page(&doc[second + HEADER_LEN..], 39, 437);
        assert!(lines.iter().all(|l| l.iter().all(|&b| b == 0)));
        assert_eq!(second + HEADER_LEN + used2, doc.len());
        // A blank page is a group of 256 lines and one of 181, 3 octets
        // each.
        assert_eq!(used2, 6);
    }

    #[test]
    fn writes_sgray_8() {
        let media = a6();
        let (w, h) = media.size_dots(30);
        let page = sample(w, h);
        let doc = write(std::slice::from_ref(&page), 30, RasterType::Sgray8, &media);
        let hd = &doc[4..4 + HEADER_LEN];
        let u = |at: usize| u32::from_be_bytes(hd[at..at + 4].try_into().unwrap());
        assert_eq!((u(384), u(388), u(392), u(400)), (8, 8, w as u32, 18));
        let (lines, used) = decode_page(&doc[4 + HEADER_LEN..], w, h);
        assert_eq!(4 + HEADER_LEN + used, doc.len());
        for (l, line) in lines.iter().enumerate() {
            for (p, &v) in line.iter().enumerate() {
                assert_eq!(v, if page.get(l, p) { 0 } else { 255 }, "{l},{p}");
            }
        }
    }
}
