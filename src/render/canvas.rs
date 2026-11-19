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
    #[inline]
    pub fn clear(&mut self, color: Rgb) {
        let px = color.to_argb8888().to_le_bytes();
        let (pixels, _) = self.bytes.as_chunks_mut::<4>();
        pixels.fill(px);
    }

    /// Draws a solid axis-aligned rectangle using contiguous row slice fills.
    #[inline]
    pub fn fill_rect(&mut self, x: usize, y: usize, w: usize, h: usize, color: Rgb) {
        let x_end = (x + w).min(self.width);
        let y_end = (y + h).min(self.height);
        if x >= x_end || y >= y_end {
            return;
        }

        let px = color.to_argb8888().to_le_bytes();
        let (pixels, _) = self.bytes.as_chunks_mut::<4>();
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
        let x_end = (x + w).min(self.width);
        let y_end = (y + h).min(self.height);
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
        let solid_px = [fg.2, fg.1, fg.0, 0xFF];
        let (pixels, _) = self.bytes.as_chunks_mut::<4>();

        for row in 0..bmp_h {
            let py = y0 + row as isize;
            if py < 0 || py >= height as isize {
                continue;
            }
            let dst_row = (py as usize) * width;
            let bmp_row = row * bmp_w;

            for col in 0..bmp_w {
                let alpha = bitmap[bmp_row + col];
                if alpha == 0 {
                    continue;
                }
                let px = x0 + col as isize;
                if px < 0 || px >= width as isize {
                    continue;
                }

                let dst = &mut pixels[dst_row + px as usize];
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

/// Exact division by 255 for `v` in `0..=65025` (`(v + 1 + (v >> 8)) >> 8`), avoiding hardware `div`.
#[inline(always)]
const fn fast_div255(v: u32) -> u8 {
    let t = v + 128;
    ((t + (t >> 8)) >> 8) as u8
}
