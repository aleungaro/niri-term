use crate::term::color::Rgb;

/// Safe, SIMD-friendly 2D drawing wrapper over a Wayland `Argb8888` (`[B, G, R, A]`) slice.
pub struct Canvas<'a> {
    pub bytes: &'a mut [u8],
    pub width: usize,
    pub height: usize,
    eff_height: usize,
}

impl<'a> Canvas<'a> {
    pub fn new(bytes: &'a mut [u8], width: usize, height: usize) -> Self {
        let eff_height = if width == 0 {
            0
        } else {
            height.min((bytes.len() / 4) / width)
        };
        Self {
            bytes,
            width,
            height,
            eff_height,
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
        if self.width == 0 || self.eff_height == 0 {
            return;
        }
        let x_end = x.saturating_add(w).min(self.width);
        let y_end = y.saturating_add(h).min(self.eff_height);
        if x >= x_end || y >= y_end {
            return;
        }
        let (pixels, _) = self.bytes.as_chunks_mut::<4>();

        let px = color.to_argb8888().to_le_bytes();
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
        if alpha == 0 || self.width == 0 || self.eff_height == 0 {
            return;
        }
        if alpha == 255 {
            self.fill_rect(x, y, w, h, color);
            return;
        }
        let x_end = x.saturating_add(w).min(self.width);
        let y_end = y.saturating_add(h).min(self.eff_height);
        if x >= x_end || y >= y_end {
            return;
        }
        let (pixels, _) = self.bytes.as_chunks_mut::<4>();

        let a = alpha as u32;
        let inv = 255 - a;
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

    /// Draws a hollow rectangle outline with configurable stroke thickness (for unfocused cursor).
    pub fn stroke_rect(
        &mut self,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        thickness: usize,
        color: Rgb,
    ) {
        if w == 0 || h == 0 {
            return;
        }
        let t = thickness.max(1).min(w).min(h);
        self.fill_rect(x, y, w, t, color);
        self.fill_rect(x, y + h - t, w, t, color);
        self.fill_rect(x, y, t, h, color);
        self.fill_rect(x + w - t, y, t, h, color);
    }

    /// Draws a crisp integer triangle-wave undercurl (`amplitude` px around center, period `4 * amplitude`).
    pub fn draw_undercurl(
        &mut self,
        x: usize,
        base_y: usize,
        w: usize,
        amplitude: usize,
        stroke: usize,
        color: Rgb,
    ) {
        let x_end = x.saturating_add(w).min(self.width);
        let eff_height = self.eff_height;
        if x >= x_end || base_y >= eff_height {
            return;
        }
        let amp = amplitude.max(1);
        let stroke = stroke.max(1);
        let period = 4 * amp;
        let half = 2 * amp;
        let px = color.to_argb8888().to_le_bytes();
        let width = self.width;
        let (pixels, _) = self.bytes.as_chunks_mut::<4>();

        for gx in x..x_end {
            let phase = gx % period;
            let dy = if phase < half { phase } else { period - phase };
            let py_start = base_y.saturating_add(dy);
            let py_end = py_start.saturating_add(stroke).min(eff_height);
            for py in py_start..py_end {
                pixels[py * width + gx] = px;
            }
        }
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
        let eff_height = self.eff_height;
        if bmp_w == 0 || bmp_h == 0 || width == 0 || eff_height == 0 {
            return;
        }

        let max_rows = match bmp_w.checked_mul(bmp_h) {
            Some(needed) if bitmap.len() >= needed => bmp_h,
            _ => bmp_h.min(bitmap.len() / bmp_w),
        };
        if max_rows == 0 {
            return;
        }
        let max_rows_i = max_rows.min(isize::MAX as usize) as isize;
        let bmp_w_i = bmp_w.min(isize::MAX as usize) as isize;

        let row_start = y0.saturating_neg().max(0) as usize;
        let row_end = (eff_height as isize)
            .saturating_sub(y0)
            .clamp(0, max_rows_i) as usize;
        let col_start = x0.saturating_neg().max(0) as usize;
        let col_end = (width as isize)
            .saturating_sub(x0)
            .clamp(0, bmp_w_i) as usize;
        if row_start >= row_end || col_start >= col_end {
            return;
        }

        let (pixels, _) = self.bytes.as_chunks_mut::<4>();
        let solid_px = [fg.2, fg.1, fg.0, 0xFF];
        let span = col_end - col_start;
        let dst_x_start = (x0 + col_start as isize) as usize;

        for row in row_start..row_end {
            let py = (y0 + row as isize) as usize;
            let dst_base = py * width + dst_x_start;
            let bmp_base = row * bmp_w + col_start;
            let dst_slice = &mut pixels[dst_base..dst_base + span];
            let src_slice = &bitmap[bmp_base..bmp_base + span];

            blend_scanline(dst_slice, src_slice, fg, solid_px);
        }
    }

    /// Alpha-blends an 8-bit coverage bitmap with a subtle ~14° synthetic italic horizontal shear.
    /// Zero extra glyph cache memory is required; clipping is performed per scanline.
    pub fn blend_bitmap_italic(
        &mut self,
        x0: isize,
        y0: isize,
        bmp_w: usize,
        bmp_h: usize,
        bitmap: &[u8],
        fg: Rgb,
    ) {
        let width = self.width;
        let eff_height = self.eff_height;
        if bmp_w == 0 || bmp_h == 0 || width == 0 || eff_height == 0 {
            return;
        }

        let max_rows = match bmp_w.checked_mul(bmp_h) {
            Some(needed) if bitmap.len() >= needed => bmp_h,
            _ => bmp_h.min(bitmap.len() / bmp_w),
        };
        if max_rows == 0 {
            return;
        }
        let max_rows_i = max_rows.min(isize::MAX as usize) as isize;
        let bmp_w_i = bmp_w.min(isize::MAX as usize) as isize;

        let row_start = y0.saturating_neg().max(0) as usize;
        let row_end = (eff_height as isize)
            .saturating_sub(y0)
            .clamp(0, max_rows_i) as usize;
        if row_start >= row_end {
            return;
        }

        let (pixels, _) = self.bytes.as_chunks_mut::<4>();
        let solid_px = [fg.2, fg.1, fg.0, 0xFF];
        let half_h = (bmp_h / 2) as isize;

        for row in row_start..row_end {
            let shift = (half_h - row as isize) >> 2;
            let row_x0 = x0.saturating_add(shift);
            let col_start = row_x0.saturating_neg().max(0) as usize;
            let col_end = (width as isize)
                .saturating_sub(row_x0)
                .clamp(0, bmp_w_i) as usize;
            if col_start >= col_end {
                continue;
            }

            let py = (y0 + row as isize) as usize;
            let dst_x_start = (row_x0 + col_start as isize) as usize;
            let span = col_end - col_start;
            let dst_base = py * width + dst_x_start;
            let bmp_base = row * bmp_w + col_start;
            let dst_slice = &mut pixels[dst_base..dst_base + span];
            let src_slice = &bitmap[bmp_base..bmp_base + span];

            blend_scanline(dst_slice, src_slice, fg, solid_px);
        }
    }
}

#[inline(always)]
fn blend_scanline(dst_slice: &mut [[u8; 4]], src_slice: &[u8], fg: Rgb, solid_px: [u8; 4]) {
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

    #[test]
    fn blend_bitmap_italic_shears_top_right_and_bottom_left_safely() {
        let mut raw = vec![0u8; 16 * 16 * 4];
        let mut canvas = Canvas::new(&mut raw, 16, 16);
        canvas.clear(Rgb(0, 0, 0));

        // 1px-wide vertical bar of height 12 drawn at x=6, y=2
        let mask = [255u8; 12];
        let white = Rgb(0xFF, 0xFF, 0xFF);
        canvas.blend_bitmap_italic(6, 2, 1, 12, &mask, white);

        let pixel_lit = |x: usize, y: usize| -> bool {
            let idx = (y * 16 + x) * 4;
            canvas.bytes[idx..idx + 4] == [0xFF, 0xFF, 0xFF, 0xFF]
        };

        // Top row (row=0, half_h=6 -> shift=(6-0)>>2 = +1) leans right to x=7
        assert!(pixel_lit(7, 2), "top of italic stem should shear right");
        // Bottom row (row=11, half_h=6 -> shift=(6-11)>>2 = -2) leans left to x=4
        assert!(pixel_lit(4, 13), "bottom of italic stem should shear left");

        // Edge clipping must never panic
        canvas.blend_bitmap_italic(-1, -1, 1, 12, &mask, white);
        canvas.blend_bitmap_italic(15, 10, 1, 12, &mask, white);
    }

    #[test]
    fn draw_undercurl_produces_periodic_triangle_wave() {
        let mut raw = vec![0u8; 16 * 8 * 4];
        let mut canvas = Canvas::new(&mut raw, 16, 8);
        canvas.clear(Rgb(0, 0, 0));

        let red = Rgb(0xFF, 0x00, 0x00);
        canvas.draw_undercurl(0, 4, 8, 1, 1, red);

        let red_px = [0x00, 0x00, 0xFF, 0xFF];
        let expected_y = [4usize, 5, 6, 5, 4, 5, 6, 5];
        for (x, &ey) in expected_y.iter().enumerate() {
            let idx = (ey * 16 + x) * 4;
            assert_eq!(&canvas.bytes[idx..idx + 4], &red_px, "wave mismatch at x={x}, y={ey}");
        }
    }

    #[test]
    fn fill_rect_and_alpha_never_panic_on_undersized_or_zero_width_canvas() {
        // Backing buffer only holds 8x2 pixels, while Canvas claims 8x8.
        let mut raw = vec![0u8; 8 * 2 * 4];
        let mut canvas = Canvas::new(&mut raw, 8, 8);
        let white = Rgb(0xFF, 0xFF, 0xFF);

        // Full-width fast path & partial-width path must clamp to 2 available rows.
        canvas.fill_rect(0, 0, 8, 8, white);
        canvas.fill_rect(2, 0, 4, 8, Rgb(0x10, 0x20, 0x30));
        canvas.fill_rect(0, 4, 8, 4, white);
        canvas.fill_rect_alpha(0, 0, 8, 8, white, 128);
        canvas.fill_rect_alpha(0, 5, 8, 3, white, 128);

        // Zero-width canvas must return cleanly without dividing by zero.
        let mut zero_canvas = Canvas::new(&mut raw, 0, 8);
        zero_canvas.fill_rect(0, 0, 4, 4, white);
        zero_canvas.fill_rect_alpha(0, 0, 4, 4, white, 128);
    }

    #[test]
    fn blend_bitmap_italic_saturates_extreme_x0_without_overflow() {
        let mut raw = vec![0u8; 8 * 8 * 4];
        let mut canvas = Canvas::new(&mut raw, 8, 8);
        let mask = [255u8; 8];
        let white = Rgb(0xFF, 0xFF, 0xFF);
        canvas.blend_bitmap_italic(isize::MAX, 0, 1, 8, &mask, white);
        canvas.blend_bitmap_italic(isize::MIN, 0, 1, 8, &mask, white);
    }

    #[test]
    fn blend_bitmap_handles_truncated_and_overflowing_dimensions_without_panic() {
        let mut raw = vec![0u8; 8 * 8 * 4];
        let mut canvas = Canvas::new(&mut raw, 8, 8);
        let white = Rgb(0xFF, 0xFF, 0xFF);
        // Truncated bitmap: claims 4x4 (16 bytes) but only supplies 6 bytes (1 full row).
        let short_mask = [255u8; 6];
        canvas.blend_bitmap(0, 0, 4, 4, &short_mask, white);
        canvas.blend_bitmap_italic(0, 2, 4, 4, &short_mask, white);
        // Overflowing bmp_w * bmp_h must fall back safely without overflow or panic.
        canvas.blend_bitmap(0, 0, usize::MAX, 2, &short_mask, white);
        canvas.blend_bitmap_italic(0, 0, usize::MAX, 2, &short_mask, white);
    }
}
