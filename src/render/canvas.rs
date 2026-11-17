use crate::term::color::Rgb;

/// Safe 2D drawing wrapper over a Wayland `Argb8888` (`[B, G, R, A]`) shared-memory slice.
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

    /// Fills the entire surface with a solid color.
    pub fn clear(&mut self, color: Rgb) {
        let px = color.to_argb8888().to_le_bytes();
        for chunk in self.bytes.chunks_exact_mut(4) {
            chunk.copy_from_slice(&px);
        }
    }

    /// Draws a solid axis-aligned rectangle clipped to canvas bounds.
    pub fn fill_rect(&mut self, x: usize, y: usize, w: usize, h: usize, color: Rgb) {
        let x_end = (x + w).min(self.width);
        let y_end = (y + h).min(self.height);
        if x >= x_end || y >= y_end {
            return;
        }

        let px = color.to_argb8888().to_le_bytes();
        for py in y..y_end {
            let row_offset = py * self.width * 4;
            for cx in x..x_end {
                let idx = row_offset + cx * 4;
                self.bytes[idx..idx + 4].copy_from_slice(&px);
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

    /// Alpha-blends an 8-bit coverage bitmap (glyph mask) onto the canvas.
    pub fn blend_bitmap(
        &mut self,
        x0: isize,
        y0: isize,
        bmp_w: usize,
        bmp_h: usize,
        bitmap: &[u8],
        fg: Rgb,
    ) {
        for row in 0..bmp_h {
            let py = y0 + row as isize;
            if py < 0 || py >= self.height as isize {
                continue;
            }
            let py = py as usize;
            let bmp_row = row * bmp_w;

            for col in 0..bmp_w {
                let alpha = bitmap[bmp_row + col];
                if alpha == 0 {
                    continue;
                }
                let px = x0 + col as isize;
                if px < 0 || px >= self.width as isize {
                    continue;
                }

                let idx = (py * self.width + px as usize) * 4;
                if alpha == 255 {
                    self.bytes[idx] = fg.2;
                    self.bytes[idx + 1] = fg.1;
                    self.bytes[idx + 2] = fg.0;
                    self.bytes[idx + 3] = 0xFF;
                } else {
                    let a = alpha as u32;
                    let inv = 255 - a;
                    self.bytes[idx] =
                        ((fg.2 as u32 * a + self.bytes[idx] as u32 * inv) / 255) as u8;
                    self.bytes[idx + 1] =
                        ((fg.1 as u32 * a + self.bytes[idx + 1] as u32 * inv) / 255) as u8;
                    self.bytes[idx + 2] =
                        ((fg.0 as u32 * a + self.bytes[idx + 2] as u32 * inv) / 255) as u8;
                    self.bytes[idx + 3] = 0xFF;
                }
            }
        }
    }
}
