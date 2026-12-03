//! TIFF PackBits codec for raster lines (manual p. 35, "Select compression mode").

use super::Error;

/// Longest run or literal block one count byte can describe.
const MAX_BLOCK: usize = 128;

/// Encodes `data` with PackBits.
///
/// Runs of two or more equal bytes become repeat blocks (count byte
/// `1 - run`), everything else becomes literal blocks (count byte
/// `len - 1`). The manual's example on p. 35 encodes a run of two (`22 22`)
/// as `FF 22`, so runs of two are not folded into literals.
pub fn encode(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / MAX_BLOCK + 1);
    let mut i = 0;
    while i < data.len() {
        let mut run = 1;
        while i + run < data.len() && data[i + run] == data[i] && run < MAX_BLOCK {
            run += 1;
        }
        if run >= 2 {
            // run <= 128, so 1 - run fits in i8 (-127..=-1).
            out.push((1 - run as i16) as i8 as u8);
            out.push(data[i]);
            i += run;
            continue;
        }
        let start = i;
        while i < data.len() && i - start < MAX_BLOCK {
            if i + 1 < data.len() && data[i] == data[i + 1] {
                break;
            }
            i += 1;
        }
        out.push((i - start - 1) as u8);
        out.extend_from_slice(&data[start..i]);
    }
    out
}

/// Decodes PackBits data.
///
/// Count byte 0x80 (-128) is skipped, as in TIFF 6.0; the manual does not
/// mention it.
pub fn decode(data: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let n = data[i] as i8;
        i += 1;
        match n {
            0..=127 => {
                let len = n as usize + 1;
                let block = data
                    .get(i..i + len)
                    .ok_or(Error::PackBitsTruncated(i - 1))?;
                out.extend_from_slice(block);
                i += len;
            }
            -127..=-1 => {
                let byte = *data.get(i).ok_or(Error::PackBitsTruncated(i - 1))?;
                out.extend(std::iter::repeat_n(byte, (1 - n as i16) as usize));
                i += 1;
            }
            -128 => {}
        }
    }
    Ok(out)
}

/// Encodes one raster line for the `G` command in TIFF mode.
///
/// The manual (p. 35) requires a line whose compressed form exceeds the
/// line length to be sent as one literal block of the line plus its count
/// byte: 17 bytes for 16-byte lines, 71 for the 70-byte lines of the
/// PT-P900 family. Lines are at most 128 bytes, one literal block.
pub fn encode_raster_line(line: &[u8]) -> Vec<u8> {
    let packed = encode(line);
    if packed.len() > line.len() && !line.is_empty() && line.len() <= MAX_BLOCK {
        let mut literal = Vec::with_capacity(line.len() + 1);
        literal.push((line.len() - 1) as u8);
        literal.extend_from_slice(line);
        literal
    } else {
        packed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decodes PackBits independently of [`decode`], one block at a time,
    /// as the round-trip reference.
    fn reference_decode(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut it = data.iter().copied();
        while let Some(count) = it.next() {
            if count < 0x80 {
                for _ in 0..=count {
                    out.push(it.next().expect("literal block truncated"));
                }
            } else if count > 0x80 {
                let byte = it.next().expect("repeat block truncated");
                for _ in 0..(257 - count as usize) {
                    out.push(byte);
                }
            }
        }
        out
    }

    /// Generates deterministic pseudo-random test vectors (xorshift32).
    fn vectors() -> Vec<Vec<u8>> {
        let mut state = 0x1234_5678u32;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        let mut v: Vec<Vec<u8>> = vec![
            vec![],
            vec![0],
            vec![1, 2],
            vec![7, 7],
            vec![0; 16],
            vec![0xFF; 300],
            (0..=255).collect(),
            (0..300).map(|i| (i % 3) as u8).collect(),
        ];
        for _ in 0..500 {
            let len = (next() % 400) as usize;
            // A small alphabet makes runs frequent.
            let alphabet = 1 + next() % 4;
            v.push((0..len).map(|_| (next() % alphabet) as u8 * 0x55).collect());
        }
        v
    }

    #[test]
    fn manual_example_p35() {
        let mut line = vec![0u8; 20];
        line.extend_from_slice(&[0x22, 0x22, 0x23, 0xBA, 0xBF, 0xA2, 0x22, 0x2B]);
        assert_eq!(
            encode(&line),
            [
                0xED, 0x00, 0xFF, 0x22, 0x05, 0x23, 0xBA, 0xBF, 0xA2, 0x22, 0x2B
            ]
        );
    }

    #[test]
    fn round_trip_against_reference_decoder() {
        for data in vectors() {
            let packed = encode(&data);
            assert_eq!(
                reference_decode(&packed),
                data,
                "reference decode of {packed:02X?}"
            );
            assert_eq!(decode(&packed).unwrap(), data);
        }
    }

    #[test]
    fn blocks_never_exceed_128_bytes() {
        let packed = encode(&[5u8; 1000]);
        assert_eq!(reference_decode(&packed), vec![5u8; 1000]);
        assert!(packed.chunks(2).all(|c| c[0] >= 0x81));
    }

    #[test]
    fn raster_line_falls_back_to_literal() {
        let line: [u8; 16] = [1, 2, 1, 2, 1, 2, 1, 2, 1, 2, 1, 2, 1, 2, 1, 2];
        let enc = encode_raster_line(&line);
        assert_eq!(enc.len(), 17);
        assert_eq!(enc[0], 0x0F);
        assert_eq!(&enc[1..], &line);

        let mixed: [u8; 16] = [0, 0, 1, 2, 3, 3, 4, 5, 6, 6, 7, 8, 9, 9, 10, 11];
        let enc = encode_raster_line(&mixed);
        assert!(enc.len() <= 17);
        assert_eq!(decode(&enc).unwrap(), mixed);
    }

    #[test]
    fn raster_line_zero_compresses() {
        assert_eq!(encode_raster_line(&[0; 16]), [0xF1, 0x00]);
    }

    #[test]
    fn wide_raster_line_falls_back_to_literal() {
        let line: Vec<u8> = (0..70).map(|i| (i % 2) as u8 + 1).collect();
        let enc = encode_raster_line(&line);
        assert_eq!(enc.len(), 71);
        assert_eq!(enc[0], 0x45);
        assert_eq!(decode(&enc).unwrap(), line);
        assert_eq!(encode_raster_line(&[0; 70]), [0xBB, 0x00]);
    }

    #[test]
    fn decode_rejects_truncated() {
        assert_eq!(decode(&[0x03, 1, 2]), Err(Error::PackBitsTruncated(0)));
        assert_eq!(decode(&[0x00, 9, 0xFE]), Err(Error::PackBitsTruncated(2)));
    }

    #[test]
    fn decode_skips_0x80() {
        assert_eq!(decode(&[0x80, 0x00, 0x42]).unwrap(), [0x42]);
    }
}
