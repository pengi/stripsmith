use crate::error::ModelError;

/// 1-bit raster of a label, stored as the Brother raster format sends it.
///
/// `width` counts pins across the tape, `length` counts raster lines along
/// the tape. Each line is packed into `bytes_per_line()` bytes, MSB first:
/// bit 7 of byte 0 is pin 0. Bits past `width` in the last byte stay zero.
/// A set bit prints a dot.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Bitmap {
    width: usize,
    length: usize,
    bytes_per_line: usize,
    data: Vec<u8>,
}

impl Bitmap {
    /// Returns a blank bitmap.
    pub fn new(width: usize, length: usize) -> Self {
        let bytes_per_line = width.div_ceil(8);
        Self {
            width,
            length,
            bytes_per_line,
            data: vec![0; bytes_per_line * length],
        }
    }

    /// Builds a bitmap from pixels in line order: all pins of line 0, then
    /// line 1, and so on.
    pub fn from_bools(
        width: usize,
        length: usize,
        pixels: impl IntoIterator<Item = bool>,
    ) -> Result<Self, ModelError> {
        let mut bitmap = Self::new(width, length);
        let expected = width * length;
        let mut count = 0;
        for (i, on) in pixels.into_iter().enumerate() {
            if i < expected && on {
                bitmap.set(i / width, i % width, true);
            }
            count = i + 1;
        }
        if count != expected {
            return Err(ModelError::BitmapSize {
                expected,
                actual: count,
            });
        }
        Ok(bitmap)
    }

    /// Returns the number of pins across the tape.
    pub fn width(&self) -> usize {
        self.width
    }

    /// Returns the number of raster lines along the tape.
    pub fn length(&self) -> usize {
        self.length
    }

    pub fn bytes_per_line(&self) -> usize {
        self.bytes_per_line
    }

    /// Returns the pixel at `line`, `pin`; `false` outside the bitmap.
    pub fn get(&self, line: usize, pin: usize) -> bool {
        if line >= self.length || pin >= self.width {
            return false;
        }
        let byte = self.data[line * self.bytes_per_line + pin / 8];
        byte & (0x80 >> (pin % 8)) != 0
    }

    /// Sets the pixel at `line`, `pin`. Writes outside the bitmap are
    /// ignored, so renderers can clip by drawing past the edges.
    pub fn set(&mut self, line: usize, pin: usize, on: bool) {
        if line >= self.length || pin >= self.width {
            return;
        }
        let byte = &mut self.data[line * self.bytes_per_line + pin / 8];
        let mask = 0x80 >> (pin % 8);
        if on {
            *byte |= mask;
        } else {
            *byte &= !mask;
        }
    }

    /// Returns the packed bytes of one raster line.
    ///
    /// # Panics
    /// Panics if `line >= length()`.
    pub fn line(&self, line: usize) -> &[u8] {
        let start = line * self.bytes_per_line;
        &self.data[start..start + self.bytes_per_line]
    }

    /// Iterates over the packed raster lines.
    pub fn lines(&self) -> impl ExactSizeIterator<Item = &[u8]> {
        // chunks_exact(0) panics; a zero-width bitmap yields `length` empty
        // lines instead.
        (0..self.length).map(move |l| self.line(l))
    }

    /// Returns whether a raster line has no dots (sent as an empty-line
    /// command instead of data).
    pub fn is_line_blank(&self, line: usize) -> bool {
        self.line(line).iter().all(|&b| b == 0)
    }

    /// Returns all packed lines concatenated.
    pub fn as_bytes(&self) -> &[u8] {
        &self.data
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packing_msb_first() {
        let mut b = Bitmap::new(10, 2);
        assert_eq!(b.bytes_per_line(), 2);
        b.set(0, 0, true);
        b.set(0, 9, true);
        b.set(1, 7, true);
        b.set(5, 0, true); // ignored
        assert_eq!(b.line(0), &[0x80, 0x40]);
        assert_eq!(b.line(1), &[0x01, 0x00]);
        assert!(b.get(0, 9));
        assert!(!b.get(0, 10));
        b.set(0, 0, false);
        assert_eq!(b.line(0), &[0x00, 0x40]);
        assert!(!b.is_line_blank(0));
        assert_eq!(b.as_bytes().len(), 4);
    }

    #[test]
    fn from_bools() {
        let pixels = [true, false, false, true, true, true, false, false];
        let b = Bitmap::from_bools(4, 2, pixels).unwrap();
        assert_eq!(b.line(0), &[0b1001_0000]);
        assert_eq!(b.line(1), &[0b1100_0000]);
        assert_eq!(b.lines().count(), 2);
        let err = Bitmap::from_bools(4, 2, [true; 7]).unwrap_err();
        assert_eq!(err.to_string(), "[bitmap error]: Expected 8 pixels, got 7");
        assert!(Bitmap::from_bools(4, 2, [true; 9]).is_err());
    }

    #[test]
    fn zero_width() {
        let b = Bitmap::new(0, 3);
        assert_eq!(b.lines().count(), 3);
        assert!(b.is_line_blank(2));
    }
}
