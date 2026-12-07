use std::f32::consts::{FRAC_1_SQRT_2, SQRT_2};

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

    /// Draws a solid axis-aligned rectangle with anti-aliased rounded corners (zero heap allocations).
    pub fn fill_rounded_rect(
        &mut self,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        radius_px: f32,
        color: Rgb,
    ) {
        if w == 0 || h == 0 || self.width == 0 || self.eff_height == 0 {
            return;
        }
        let r = if radius_px.is_finite() && radius_px > 0.0 {
            radius_px.min(w as f32 * 0.5).min(h as f32 * 0.5)
        } else {
            0.0
        };
        if r <= 0.5 {
            self.fill_rect(x, y, w, h, color);
            return;
        }
        let x_end = x.saturating_add(w).min(self.width);
        let y_end = y.saturating_add(h).min(self.eff_height);
        if x >= x_end || y >= y_end {
            return;
        }

        let cx = x as f32 + w as f32 * 0.5;
        let cy = y as f32 + h as f32 * 0.5;
        let inner_hx = w as f32 * 0.5 - r;
        let inner_hy = h as f32 * 0.5 - r;
        let solid_px = color.to_argb8888().to_le_bytes();
        let width = self.width;
        let (pixels, _) = self.bytes.as_chunks_mut::<4>();

        for py in y..y_end {
            let dy = (py as f32 + 0.5 - cy).abs() - inner_hy;
            let row_start = py * width;
            for px in x..x_end {
                let dx = (px as f32 + 0.5 - cx).abs() - inner_hx;
                let sd = if dx > 0.0 && dy > 0.0 {
                    dx.hypot(dy) - r
                } else {
                    dx.max(dy) - r
                };
                if sd <= -0.5 {
                    pixels[row_start + px] = solid_px;
                } else if sd < 0.5 {
                    let cov = (0.5 - sd).clamp(0.0, 1.0);
                    let alpha = (cov * 255.0 + 0.5) as u8;
                    blend_pixel(&mut pixels[row_start + px], color, solid_px, alpha);
                }
            }
        }
    }

    /// Draws a crisp, anti-aliased geometric `×` icon centered inside `(x, y, w, h)` using exact
    /// point-to-diagonal-segment distance coverage (zero heap allocations, HiDPI-sharp at any scale).
    pub fn draw_close_icon(
        &mut self,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        stroke_px: f32,
        color: Rgb,
    ) {
        if w < 3
            || h < 3
            || self.width == 0
            || self.eff_height == 0
            || !stroke_px.is_finite()
            || stroke_px <= 0.0
        {
            return;
        }
        let x_end = x.saturating_add(w).min(self.width);
        let y_end = y.saturating_add(h).min(self.eff_height);
        if x >= x_end || y >= y_end {
            return;
        }

        let cx = x as f32 + w as f32 * 0.5;
        let cy = y as f32 + h as f32 * 0.5;
        let half_t = (stroke_px * 0.5).max(0.5);
        let half_span = (w.min(h) as f32 * 0.5 - half_t - 0.5).max(0.5);
        let seg_half = half_span * SQRT_2;
        let solid_px = color.to_argb8888().to_le_bytes();
        let width = self.width;
        let (pixels, _) = self.bytes.as_chunks_mut::<4>();

        for py in y..y_end {
            let dy = (py as f32 + 0.5) - cy;
            let row_start = py * width;
            for px in x..x_end {
                let dx = (px as f32 + 0.5) - cx;
                let u = (dx + dy) * FRAC_1_SQRT_2;
                let v = (dx - dy) * FRAC_1_SQRT_2;

                let du1 = (u.abs() - seg_half).max(0.0);
                let d1 = du1.hypot(v);

                let dv2 = (v.abs() - seg_half).max(0.0);
                let d2 = dv2.hypot(u);

                let dist = d1.min(d2);
                let cov = (half_t + 0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let alpha = (cov * 255.0 + 0.5) as u8;
                    blend_pixel(&mut pixels[row_start + px], color, solid_px, alpha);
                }
            }
        }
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
        self.blend_bitmap_clipped(
            x0,
            y0,
            bmp_w,
            bmp_h,
            bitmap,
            fg,
            0,
            0,
            self.width,
            self.eff_height,
        );
    }

    /// Alpha-blends an 8-bit coverage bitmap (glyph mask) onto the canvas, strictly clipped to
    /// `[clip_x0..clip_x1)` × `[clip_y0..clip_y1)` outside the inner scanline loop.
    pub fn blend_bitmap_clipped(
        &mut self,
        x0: isize,
        y0: isize,
        bmp_w: usize,
        bmp_h: usize,
        bitmap: &[u8],
        fg: Rgb,
        clip_x0: usize,
        clip_y0: usize,
        clip_x1: usize,
        clip_y1: usize,
    ) {
        let width = self.width;
        let eff_height = self.eff_height;
        if bmp_w == 0 || bmp_h == 0 || width == 0 || eff_height == 0 {
            return;
        }
        let cx0 = clip_x0.min(width);
        let cy0 = clip_y0.min(eff_height);
        let cx1 = clip_x1.min(width);
        let cy1 = clip_y1.min(eff_height);
        if cx0 >= cx1 || cy0 >= cy1 {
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

        let row_start = (cy0 as isize).saturating_sub(y0).clamp(0, max_rows_i) as usize;
        let row_end = (cy1 as isize).saturating_sub(y0).clamp(0, max_rows_i) as usize;
        let col_start = (cx0 as isize).saturating_sub(x0).clamp(0, bmp_w_i) as usize;
        let col_end = (cx1 as isize).saturating_sub(x0).clamp(0, bmp_w_i) as usize;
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
        self.blend_bitmap_italic_clipped(
            x0,
            y0,
            bmp_w,
            bmp_h,
            bitmap,
            fg,
            0,
            0,
            self.width,
            self.eff_height,
        );
    }

    /// Alpha-blends an 8-bit coverage bitmap with a subtle ~14° synthetic italic horizontal shear,
    /// strictly clipped to `[clip_x0..clip_x1)` × `[clip_y0..clip_y1)` per scanline.
    pub fn blend_bitmap_italic_clipped(
        &mut self,
        x0: isize,
        y0: isize,
        bmp_w: usize,
        bmp_h: usize,
        bitmap: &[u8],
        fg: Rgb,
        clip_x0: usize,
        clip_y0: usize,
        clip_x1: usize,
        clip_y1: usize,
    ) {
        let width = self.width;
        let eff_height = self.eff_height;
        if bmp_w == 0 || bmp_h == 0 || width == 0 || eff_height == 0 {
            return;
        }
        let cx0 = clip_x0.min(width);
        let cy0 = clip_y0.min(eff_height);
        let cx1 = clip_x1.min(width);
        let cy1 = clip_y1.min(eff_height);
        if cx0 >= cx1 || cy0 >= cy1 {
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

        let row_start = (cy0 as isize).saturating_sub(y0).clamp(0, max_rows_i) as usize;
        let row_end = (cy1 as isize).saturating_sub(y0).clamp(0, max_rows_i) as usize;
        if row_start >= row_end {
            return;
        }

        let (pixels, _) = self.bytes.as_chunks_mut::<4>();
        let solid_px = [fg.2, fg.1, fg.0, 0xFF];
        let half_h = (bmp_h / 2) as isize;
        let cx0_i = cx0 as isize;
        let cx1_i = cx1 as isize;

        for row in row_start..row_end {
            let shift = (half_h - row as isize) >> 2;
            let row_x0 = x0.saturating_add(shift);
            let col_start = cx0_i.saturating_sub(row_x0).clamp(0, bmp_w_i) as usize;
            let col_end = cx1_i.saturating_sub(row_x0).clamp(0, bmp_w_i) as usize;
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
fn blend_pixel(dst: &mut [u8; 4], fg: Rgb, solid_px: [u8; 4], alpha: u8) {
    if alpha == 0 {
        return;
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

#[inline(always)]
fn blend_scanline(dst_slice: &mut [[u8; 4]], src_slice: &[u8], fg: Rgb, solid_px: [u8; 4]) {
    for (dst, &alpha) in dst_slice.iter_mut().zip(src_slice) {
        blend_pixel(dst, fg, solid_px, alpha);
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

    #[test]
    fn draw_close_icon_is_symmetric_crisp_and_clips_safely() {
        let mut raw = vec![0u8; 20 * 20 * 4];
        let mut canvas = Canvas::new(&mut raw, 20, 20);
        let bg = Rgb(0x11, 0x11, 0x1b);
        let fg = Rgb(0xf3, 0x8b, 0xa8);
        canvas.clear(bg);

        canvas.draw_close_icon(5, 5, 10, 10, 1.4, fg);

        let pixel = |x: usize, y: usize| -> [u8; 4] {
            let idx = (y * 20 + x) * 4;
            [
                canvas.bytes[idx],
                canvas.bytes[idx + 1],
                canvas.bytes[idx + 2],
                canvas.bytes[idx + 3],
            ]
        };

        // Center of the 10x10 icon box (pixels (9,9) and (10,10)) must be fully covered.
        let fg_px = fg.to_argb8888().to_le_bytes();
        assert_eq!(pixel(9, 9), fg_px);
        assert_eq!(pixel(10, 10), fg_px);
        assert_eq!(pixel(9, 10), fg_px);
        assert_eq!(pixel(10, 9), fg_px);

        // Must exhibit 4-way mirror symmetry inside the 10x10 icon box.
        for dy in 0..10 {
            for dx in 0..10 {
                let p = pixel(5 + dx, 5 + dy);
                assert_eq!(p, pixel(5 + (9 - dx), 5 + dy), "horizontal asymmetry at ({dx},{dy})");
                assert_eq!(p, pixel(5 + dx, 5 + (9 - dy)), "vertical asymmetry at ({dx},{dy})");
                assert_eq!(p, pixel(5 + dy, 5 + dx), "diagonal asymmetry at ({dx},{dy})");
            }
        }

        // Pixels outside the bounding box must remain untouched background.
        let bg_px = bg.to_argb8888().to_le_bytes();
        for y in 0..20 {
            for x in 0..20 {
                if !(5..15).contains(&x) || !(5..15).contains(&y) {
                    assert_eq!(pixel(x, y), bg_px, "leaked outside icon bounds at ({x},{y})");
                }
            }
        }

        // Clipping, tiny sizes, and non-finite strokes must never panic.
        canvas.draw_close_icon(16, 16, 10, 10, 2.0, fg);
        canvas.draw_close_icon(0, 0, 2, 2, 1.0, fg);
        canvas.draw_close_icon(0, 0, 10, 10, f32::NAN, fg);
        canvas.draw_close_icon(0, 0, 10, 10, -1.0, fg);
    }

    #[test]
    fn fill_rounded_rect_paints_solid_interior_antialiased_corners_and_clips_safely() {
        let mut raw = vec![0u8; 24 * 24 * 4];
        let mut canvas = Canvas::new(&mut raw, 24, 24);
        let bg = Rgb(0x11, 0x11, 0x1b);
        let pill = Rgb(0x45, 0x26, 0x30);
        canvas.clear(bg);

        canvas.fill_rounded_rect(2, 2, 20, 20, 4.0, pill);

        let pixel = |x: usize, y: usize| -> [u8; 4] {
            let idx = (y * 24 + x) * 4;
            [
                canvas.bytes[idx],
                canvas.bytes[idx + 1],
                canvas.bytes[idx + 2],
                canvas.bytes[idx + 3],
            ]
        };

        let bg_px = bg.to_argb8888().to_le_bytes();
        let pill_px = pill.to_argb8888().to_le_bytes();

        // Interior center is exact solid pill color.
        assert_eq!(pixel(12, 12), pill_px);
        // Outer corner of the bounding box is rounded off (remains background).
        assert_eq!(pixel(2, 2), bg_px);
        assert_eq!(pixel(21, 2), bg_px);
        assert_eq!(pixel(2, 21), bg_px);
        assert_eq!(pixel(21, 21), bg_px);

        // Edge clipping & invalid radius must never panic.
        canvas.fill_rounded_rect(20, 20, 12, 12, 4.0, pill);
        canvas.fill_rounded_rect(0, 0, 8, 8, f32::NAN, pill);
        canvas.fill_rounded_rect(0, 0, 0, 8, 4.0, pill);
    }

    #[test]
    fn blend_bitmap_clipped_never_writes_outside_clip_rect() {
        let mut raw = vec![0u8; 16 * 16 * 4];
        let mut canvas = Canvas::new(&mut raw, 16, 16);
        let bg = Rgb(0x10, 0x10, 0x10);
        let white = Rgb(0xFF, 0xFF, 0xFF);
        canvas.clear(bg);

        // Oversized 16x16 bitmap blitted across the whole canvas, clipped to [4..10) x [3..9).
        let mask = [255u8; 16 * 16];
        canvas.blend_bitmap_clipped(0, 0, 16, 16, &mask, white, 4, 3, 10, 9);
        // Also blit with negative origin and partially overlapping clip rect.
        canvas.blend_bitmap_clipped(-4, -4, 16, 16, &mask, white, 4, 3, 10, 9);

        let bg_px = bg.to_argb8888().to_le_bytes();
        let white_px = white.to_argb8888().to_le_bytes();
        for y in 0..16 {
            for x in 0..16 {
                let idx = (y * 16 + x) * 4;
                let px = &canvas.bytes[idx..idx + 4];
                if (4..10).contains(&x) && (3..9).contains(&y) {
                    assert_eq!(px, &white_px, "expected lit pixel inside clip at ({x},{y})");
                } else {
                    assert_eq!(px, &bg_px, "leaked pixel outside clip rect at ({x},{y})");
                }
            }
        }

        // Italic shear must also strictly respect the clip rect.
        canvas.clear(bg);
        canvas.blend_bitmap_italic_clipped(2, 1, 12, 14, &mask, white, 5, 4, 11, 10);
        for y in 0..16 {
            for x in 0..16 {
                let idx = (y * 16 + x) * 4;
                let px = &canvas.bytes[idx..idx + 4];
                if !(5..11).contains(&x) || !(4..10).contains(&y) {
                    assert_eq!(
                        px, &bg_px,
                        "italic clipped blit leaked pixel outside clip rect at ({x},{y})"
                    );
                }
            }
        }

        // Degenerate/inverted/out-of-bounds clip rects and extreme coordinates never panic.
        canvas.blend_bitmap_clipped(0, 0, 16, 16, &mask, white, 10, 4, 4, 10);
        canvas.blend_bitmap_clipped(0, 0, 16, 16, &mask, white, 4, 10, 10, 4);
        canvas.blend_bitmap_clipped(isize::MIN, isize::MIN, 16, 16, &mask, white, 0, 0, 100, 100);
        canvas.blend_bitmap_clipped(isize::MAX, isize::MAX, 16, 16, &mask, white, 0, 0, 100, 100);
        canvas.blend_bitmap_italic_clipped(
            isize::MIN,
            isize::MAX,
            16,
            16,
            &mask,
            white,
            0,
            0,
            100,
            100,
        );
    }
}
