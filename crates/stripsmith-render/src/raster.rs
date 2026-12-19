//! Coverage buffers, bounds placement, rotation and the 1-bit conversion.

use stripsmith_model::{Bitmap, Rotation, TapeWidth};
use tiny_skia::Pixmap;

use crate::PageGeometry;

/// Coverage at or above this value prints a dot (50 %).
pub const INK_THRESHOLD: u8 = 128;

/// Returns the head pin that prints row `row` of the printable area.
///
/// Row 0 is the top of the printable area (model y = 0). Every conversion
/// between model y and pins goes through this function, so a change in the
/// pin orientation (which tape edge pin 0 faces, still unverified against the
/// manual) is a change here only.
pub fn row_to_pin(tape: &TapeWidth, row: usize) -> usize {
    tape.pin_offset as usize + row
}

/// 8-bit coverage raster: 0 blank, 255 full ink. `x` runs left to right,
/// `y` top to bottom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coverage {
    width: usize,
    height: usize,
    data: Vec<u8>,
}

impl Coverage {
    /// Returns a blank buffer.
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            data: vec![0; width * height],
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    /// Returns the coverage at `x`, `y`; 0 outside.
    pub fn get(&self, x: usize, y: usize) -> u8 {
        if x >= self.width || y >= self.height {
            return 0;
        }
        self.data[y * self.width + x]
    }

    /// Sets the coverage at `x`, `y`; writes outside are ignored.
    pub fn set(&mut self, x: usize, y: usize, value: u8) {
        if x < self.width && y < self.height {
            self.data[y * self.width + x] = value;
        }
    }

    /// Composites `value` over the existing coverage (source-over on alpha).
    pub fn blend(&mut self, x: i64, y: i64, value: u8) {
        if x < 0 || y < 0 {
            return;
        }
        let (x, y) = (x as usize, y as usize);
        if x >= self.width || y >= self.height || value == 0 {
            return;
        }
        let dst = &mut self.data[y * self.width + x];
        *dst = over(*dst, value);
    }

    /// Composites the alpha channel of `pixmap` with its corner at `x`,
    /// `y`; parts outside clip.
    pub fn blend_pixmap(&mut self, pixmap: &Pixmap, (x, y): (i64, i64)) {
        let w = pixmap.width() as usize;
        for (row, pixels) in pixmap.pixels().chunks_exact(w).enumerate() {
            for (col, px) in pixels.iter().enumerate() {
                let a = px.alpha();
                if a != 0 {
                    self.blend(x + col as i64, y + row as i64, a);
                }
            }
        }
    }

    /// Returns row `y`.
    pub(crate) fn row(&self, y: usize) -> &[u8] {
        &self.data[y * self.width..(y + 1) * self.width]
    }

    /// Returns whether the pixel prints.
    pub fn is_ink(&self, x: usize, y: usize) -> bool {
        self.get(x, y) >= INK_THRESHOLD
    }
}

fn over(dst: u8, src: u8) -> u8 {
    let (d, s) = (u32::from(dst), u32::from(src));
    (s + (d * (255 - s) + 127) / 255).min(255) as u8
}

/// Element bounds snapped to whole dots on the canvas. Edges round to the
/// nearest dot, so adjacent bounds share edges without gaps or overlap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DotBounds {
    pub x0: i64,
    pub y0: i64,
    pub x1: i64,
    pub y1: i64,
    pub rotation: Rotation,
}

impl DotBounds {
    /// Returns the content size (width, height) before rotation: for `r90`
    /// and `r270` the content width runs along the canvas y axis.
    pub fn content_size(&self) -> (usize, usize) {
        let w = (self.x1 - self.x0).max(0) as usize;
        let h = (self.y1 - self.y0).max(0) as usize;
        match self.rotation {
            Rotation::R0 | Rotation::R180 => (w, h),
            Rotation::R90 | Rotation::R270 => (h, w),
        }
    }

    /// Maps a content pixel to its canvas pixel, turning the content
    /// clockwise by the bounds rotation.
    pub fn to_canvas(&self, u: i64, v: i64) -> (i64, i64) {
        match self.rotation {
            Rotation::R0 => (self.x0 + u, self.y0 + v),
            Rotation::R90 => (self.x1 - 1 - v, self.y0 + u),
            Rotation::R180 => (self.x1 - 1 - u, self.y1 - 1 - v),
            Rotation::R270 => (self.x0 + v, self.y1 - 1 - u),
        }
    }

    /// Composites rendered content onto the canvas; parts outside clip.
    pub fn composite(&self, content: &Coverage, canvas: &mut Coverage) {
        for v in 0..content.height() {
            for u in 0..content.width() {
                let c = content.get(u, v);
                if c != 0 {
                    let (x, y) = self.to_canvas(u as i64, v as i64);
                    canvas.blend(x, y, c);
                }
            }
        }
    }
}

/// Thresholds the printable-area canvas into a head-wide bitmap. Canvas x
/// is the raster line, canvas y the printable row.
pub fn to_bitmap(canvas: &Coverage, tape: &TapeWidth, head_pins: usize) -> Bitmap {
    let mut bitmap = Bitmap::new(head_pins, canvas.width());
    for row in 0..canvas.height() {
        let pin = row_to_pin(tape, row);
        for line in 0..canvas.width() {
            if canvas.is_ink(line, row) {
                bitmap.set(line, pin, true);
            }
        }
    }
    bitmap
}

/// Thresholds the page canvas (design view, whole page) into a bitmap in
/// feed order. Ink in the margins is clipped: the margins are the
/// printer's unprintable edges.
pub fn to_page_bitmap(canvas: &Coverage, page: &PageGeometry) -> Bitmap {
    let (pins, lines) = page.feed_size();
    let mut bitmap = Bitmap::new(pins, lines);
    let (x0, y0, x1, y1) = page.content_dots();
    for y in y0..y1 {
        for x in x0..x1 {
            if canvas.is_ink(x, y) {
                let (line, pin) = page.to_feed(x, y);
                bitmap.set(line, pin, true);
            }
        }
    }
    bitmap
}

/// Copies the ink of `src` into `dst`, with line 0 and pin 0 of `src` at
/// `line` and `pin`. Dots of `dst` that `src` leaves blank stay; parts
/// outside clip.
pub(crate) fn blit(dst: &mut Bitmap, src: &Bitmap, (line, pin): (isize, isize)) {
    for (l, bytes) in src.lines().enumerate() {
        let Some(to) = l.checked_add_signed(line) else {
            continue;
        };
        for (i, &byte) in bytes.iter().enumerate() {
            let mut rest = byte;
            while rest != 0 {
                let bit = rest.leading_zeros() as usize;
                rest &= !(0x80 >> bit);
                if let Some(p) = (i * 8 + bit).checked_add_signed(pin) {
                    dst.set(to, p, true);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tape() -> TapeWidth {
        TapeWidth {
            width_mm: 12.0,
            physical_width_mm: 12.0,
            printable_width_mm: 9.9,
            pin_offset: 29,
            pin_count: 70,
            min_margin_mm: 2.0,
            media_id: 259,
            status_width_code: Some(12),
        }
    }

    #[test]
    fn row_maps_to_offset_pin() {
        let t = tape();
        assert_eq!(row_to_pin(&t, 0), 29);
        assert_eq!(row_to_pin(&t, 69), 98);
    }

    #[test]
    fn threshold_at_half_coverage() {
        let t = tape();
        let mut c = Coverage::new(3, 70);
        c.set(0, 0, 127);
        c.set(1, 0, 128);
        c.set(2, 69, 255);
        let b = to_bitmap(&c, &t, 128);
        assert_eq!(b.width(), 128);
        assert_eq!(b.length(), 3);
        assert!(!b.get(0, 29));
        assert!(b.get(1, 29));
        assert!(b.get(2, 98));
        assert_eq!(b.as_bytes().iter().map(|x| x.count_ones()).sum::<u32>(), 2);
    }

    #[test]
    fn blit_shifts_and_clips() {
        let mut src = Bitmap::new(10, 3);
        for (line, pin) in [(0, 0), (1, 9), (2, 4)] {
            src.set(line, pin, true);
        }
        let mut dst = Bitmap::new(12, 4);
        dst.set(0, 0, true);
        blit(&mut dst, &src, (1, 2));
        let ink = |b: &Bitmap| -> Vec<(usize, usize)> {
            (0..b.length())
                .flat_map(|l| (0..b.width()).map(move |p| (l, p)))
                .filter(|&(l, p)| b.get(l, p))
                .collect()
        };
        assert_eq!(ink(&dst), [(0, 0), (1, 2), (2, 11), (3, 6)]);
        let mut dst = Bitmap::new(12, 4);
        blit(&mut dst, &src, (-1, -5));
        assert_eq!(ink(&dst), [(0, 4)]);
        let mut dst = Bitmap::new(12, 4);
        blit(&mut dst, &src, (2, 5));
        assert_eq!(ink(&dst), [(2, 5)]);
    }

    #[test]
    fn blend_is_source_over() {
        assert_eq!(over(0, 128), 128);
        assert_eq!(over(128, 128), 192);
        assert_eq!(over(255, 1), 255);
    }

    #[test]
    fn rotation_turns_clockwise() {
        // Content 3 wide, 2 high; the top-left pixel marks the orientation.
        let mut content = Coverage::new(3, 2);
        content.set(0, 0, 255);
        let bounds = |rotation| DotBounds {
            x0: 0,
            y0: 0,
            x1: if matches!(rotation, Rotation::R90 | Rotation::R270) {
                2
            } else {
                3
            },
            y1: if matches!(rotation, Rotation::R90 | Rotation::R270) {
                3
            } else {
                2
            },
            rotation,
        };
        let cases = [
            (Rotation::R0, (0, 0)),
            (Rotation::R90, (1, 0)),
            (Rotation::R180, (2, 1)),
            (Rotation::R270, (0, 2)),
        ];
        for (rotation, (x, y)) in cases {
            let f = bounds(rotation);
            assert_eq!(f.content_size(), (3, 2));
            let mut canvas = Coverage::new(3, 3);
            f.composite(&content, &mut canvas);
            assert_eq!(canvas.get(x, y), 255, "{rotation:?}");
        }
    }
}
