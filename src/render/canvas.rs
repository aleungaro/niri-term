use crate::term::color::Rgb;

/// Safe, SIMD-friendly 2D drawing wrapper over a Wayland `Argb8888` (`[B, G, R, A]`) slice.
pub struct Canvas<'a> {
    pub bytes: &'a mut [u8],
    pub width: usize,
    pub height: usize,
}

impl<'a> Canvas<'a> {
    pub fn new(bytes: &'a mut [u8], width: usize, height: usize) -> Self {
        Self {
            bytes,
            width,
            height,
        }
    }

    /// Fills the entire surface with a solid color using slice-wide 32-bit stores (`rep stosd` / AVX2).
    #[cfg(test)]
    #[inline]
    pub fn clear(&mut self, color: Rgb) {
        let px = color.to_argb8888().to_le_bytes();
        let (pixels, _) = self.bytes.as_chunks_mut::<4>();
        pixels.fill(px);
    }

    /// Draws a solid axis-aligned rectangle using contiguous row slice fills.
    #[inline]
    pub fn fill_rect(&mut self, x: usize, y: usize, w: usize, h: usize, color: Rgb) {
        let x_end = x.saturating_add(w).min(self.width);
        let y_end = y.saturating_add(h).min(self.height);
        if x >= x_end || y >= y_end {
            return;
        }

        let px = color.to_argb8888().to_le_bytes();
        let (pixels, _) = self.bytes.as_chunks_mut::<4>();
        if x == 0 && x_end == self.width {
            pixels[y * self.width..y_end * self.width].fill(px);
            return;
        }
        for py in y..y_end {
            let row_start = py * self.width;
            pixels[row_start + x..row_start + x_end].fill(px);
        }
    }

    /// Blends a semi-transparent rectangle onto existing canvas pixels (used for shade blocks).
    pub fn fill_rect_alpha(
        &mut self,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        color: Rgb,
        alpha: u8,
    ) {
        if alpha == 0 {
            return;
        }
        if alpha == 255 {
            self.fill_rect(x, y, w, h, color);
            return;
        }
        let x_end = x.saturating_add(w).min(self.width);
        let y_end = y.saturating_add(h).min(self.height);
        if x >= x_end || y >= y_end {
            return;
        }

        let a = alpha as u32;
        let inv = 255 - a;
        let (pixels, _) = self.bytes.as_chunks_mut::<4>();
        for py in y..y_end {
            let row_start = py * self.width;
            for dst in &mut pixels[row_start + x..row_start + x_end] {
                dst[0] = fast_div255(color.2 as u32 * a + dst[0] as u32 * inv);
                dst[1] = fast_div255(color.1 as u32 * a + dst[1] as u32 * inv);
                dst[2] = fast_div255(color.0 as u32 * a + dst[2] as u32 * inv);
                dst[3] = 0xFF;
            }
        }
    }

    /// Draws a 1px hollow rectangle outline (used for unfocused cursor).
    pub fn stroke_rect(&mut self, x: usize, y: usize, w: usize, h: usize, color: Rgb) {
        if w == 0 || h == 0 {
            return;
        }
        self.fill_rect(x, y, w, 1, color);
        self.fill_rect(x, y + h - 1, w, 1, color);
        self.fill_rect(x, y, 1, h, color);
        self.fill_rect(x + w - 1, y, 1, h, color);
    }

    /// Alpha-blends an 8-bit coverage bitmap (glyph mask) onto the canvas without integer division.
    /// Pre-clips source and destination bounds outside the loops so the inner pixel blend is
    /// branch-minimal and bounds-check-free.
    pub fn blend_bitmap(
        &mut self,
        x0: isize,
        y0: isize,
        bmp_w: usize,
        bmp_h: usize,
        bitmap: &[u8],
        fg: Rgb,
    ) {
        let width = self.width;
        let height = self.height;
        if bmp_w == 0 || bmp_h == 0 || width == 0 || height == 0 {
            return;
        }

        let (pixels, _) = self.bytes.as_chunks_mut::<4>();
        let eff_height = height.min(pixels.len() / width);
        let max_rows = bmp_h.min(bitmap.len() / bmp_w);

        let row_start = y0.saturating_neg().max(0) as usize;
        let row_end = (eff_height as isize)
            .saturating_sub(y0)
            .clamp(0, max_rows as isize) as usize;
        let col_start = x0.saturating_neg().max(0) as usize;
        let col_end = (width as isize)
            .saturating_sub(x0)
            .clamp(0, bmp_w as isize) as usize;
        if row_start >= row_end || col_start >= col_end {
            return;
        }

        let solid_px = [fg.2, fg.1, fg.0, 0xFF];
        let span = col_end - col_start;
        let dst_x_start = (x0 + col_start as isize) as usize;

        for row in row_start..row_end {
            let py = (y0 + row as isize) as usize;
            let dst_base = py * width + dst_x_start;
            let bmp_base = row * bmp_w + col_start;
            let dst_slice = &mut pixels[dst_base..dst_base + span];
            let src_slice = &bitmap[bmp_base..bmp_base + span];

            for (dst, &alpha) in dst_slice.iter_mut().zip(src_slice) {
                if alpha == 0 {
                    continue;
                }
                if alpha == 255 {
                    *dst = solid_px;
                } else {
                    let a = alpha as u32;
                    let inv = 255 - a;
                    dst[0] = fast_div255(fg.2 as u32 * a + dst[0] as u32 * inv);
                    dst[1] = fast_div255(fg.1 as u32 * a + dst[1] as u32 * inv);
                    dst[2] = fast_div255(fg.0 as u32 * a + dst[2] as u32 * inv);
                    dst[3] = 0xFF;
                }
            }
        }
    }
}

/// Exact division by 255 for `v` in `0..=65025` (`(v + 128 + ((v + 128) >> 8)) >> 8`), avoiding hardware `div`.
#[inline(always)]
const fn fast_div255(v: u32) -> u8 {
    let t = v + 128;
    ((t + (t >> 8)) >> 8) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_bitmap_clips_safely_on_all_edges() {
        let mut raw = vec![0u8; 8 * 8 * 4];
        let mut canvas = Canvas::new(&mut raw, 8, 8);
        canvas.clear(Rgb(0, 0, 0));

        let mask = [255u8; 4 * 4];
        let white = Rgb(0xFF, 0xFF, 0xFF);
        // Partially off top-left
        canvas.blend_bitmap(-2, -2, 4, 4, &mask, white);
        // Partially off bottom-right
        canvas.blend_bitmap(6, 6, 4, 4, &mask, white);
        // Completely off-screen
        canvas.blend_bitmap(-20, 20, 4, 4, &mask, white);
        canvas.blend_bitmap(100, -100, 4, 4, &mask, white);

        let lit = canvas
            .bytes
            .chunks_exact(4)
            .filter(|px| *px == [0xFF, 0xFF, 0xFF, 0xFF])
            .count();
        // 2x2 top-left + 2x2 bottom-right = 8 pixels
        assert_eq!(lit, 8);
    }
}
