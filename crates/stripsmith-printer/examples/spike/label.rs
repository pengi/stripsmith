//! Hard-coded test bitmap for the spike labels.

/// Builds the test bitmap: `lines` raster lines of `pins` dots each.
///
/// Contents: a frame 2 dots thick, a solid block in the corner at raster
/// line 0 / dot 0 (shows which tape edge pin 0 is and which end prints
/// first), a diagonal from that corner to the opposite one (shows mirroring),
/// and `page_no` short bars in the middle (tells pages of one job apart).
/// `feed_scale` is 2 in high-resolution mode so features keep their size.
pub fn test_bitmap(pins: usize, lines: usize, page_no: usize, feed_scale: usize) -> Vec<Vec<bool>> {
    let mut bmp = vec![vec![false; pins]; lines];
    if pins == 0 || lines == 0 {
        return bmp;
    }
    let frame_l = 2 * feed_scale;
    for (l, row) in bmp.iter_mut().enumerate() {
        for (p, dot) in row.iter_mut().enumerate() {
            *dot = l < frame_l || l + frame_l >= lines || p < 2 || p + 2 >= pins;
        }
    }
    let block_pins = (pins / 3).clamp(1, 10);
    let block_lines = (10 * feed_scale).min(lines);
    for row in bmp.iter_mut().take(block_lines) {
        for dot in row.iter_mut().take(block_pins) {
            *dot = true;
        }
    }
    for (l, row) in bmp.iter_mut().enumerate() {
        let p = if lines > 1 {
            l * (pins - 1) / (lines - 1)
        } else {
            0
        };
        row[p] = true;
    }
    let bar_l = 2 * feed_scale;
    let gap_l = 3 * feed_scale;
    let bars = page_no.min(9);
    let span = bars * (bar_l + gap_l);
    let start = lines.saturating_sub(span) / 2;
    let (p0, p1) = (pins / 3, (2 * pins / 3).max(pins / 3 + 1));
    for b in 0..bars {
        for l in start + b * (bar_l + gap_l)..start + b * (bar_l + gap_l) + bar_l {
            if let Some(row) = bmp.get_mut(l) {
                for dot in row.iter_mut().take(p1).skip(p0) {
                    *dot = true;
                }
            }
        }
    }
    bmp
}
