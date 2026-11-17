use std::collections::HashMap;
use std::env;
use std::fs;
use std::process::Command;

use fontdue::{Font, FontSettings, Metrics};

use crate::term::{ DEFAULT_BG, Rgb, Terminal };

struct CachedGlyph {
    metrics: Metrics,
    bitmap: Vec<u8>,
}

/// CPU font rasterizer and glyph cache backed by `fontdue`.
pub struct FontRenderer {
    primary: Font,
    fallback: Option<Font>,
    base_px: f32,
    px: f32,
    pub cell_width: usize,
    pub cell_height: usize,
    baseline: isize,
    cache: HashMap<char, CachedGlyph>,
}

impl FontRenderer {
    pub fn new(base_px: f32) -> Result<Self, String> {
        let primary_bytes = load_primary_font_bytes()?;
        let primary = Font::from_bytes(primary_bytes, FontSettings::default())
            .map_err(|e| format!("Failed to parse font: {e}"))?;

        let fallback = fs::read("/usr/share/fonts/noto/NotoSansMono-Regular.ttf")
            .ok()
            .and_then(|b| Font::from_bytes(b, FontSettings::default()).ok());

        let mut renderer = Self {
            primary,
            fallback,
            base_px,
            px: base_px,
            cell_width: 9,
            cell_height: 18,
            baseline: 14,
            cache: HashMap::new(),
        };
        renderer.recompute_metrics(1);
        Ok(renderer)
    }

    pub fn set_scale(&mut self, scale: i32) {
        let new_px = self.base_px * (scale.max(1) as f32);
        if (new_px - self.px).abs() > 0.1 {
            self.recompute_metrics(scale.max(1));
        }
    }

    fn recompute_metrics(&mut self, scale: i32) {
        self.px = self.base_px * (scale as f32);
        self.cache.clear();

        let m_metrics = self.primary.metrics('M', self.px);
        let cell_w = m_metrics.advance_width.round().max(4.0) as usize;

        let (ascent, descent, line_gap) =
            if let Some(lm) = self.primary.horizontal_line_metrics(self.px) {
                (lm.ascent, lm.descent, lm.line_gap)
            } else {
                (self.px * 0.8, -self.px * 0.2, 0.0)
            };

        let raw_h = (ascent - descent + line_gap).ceil().max(self.px);
        self.cell_width = cell_w;
        self.cell_height = (raw_h as usize).max(8);
        self.baseline = ascent.ceil() as isize;
    }

    fn glyph(&mut self, ch: char) -> &CachedGlyph {
        self.cache.entry(ch).or_insert_with(|| {
            let font = if self.primary.has_glyph(ch) {
                &self.primary
            } else if let Some(ref fb) = self.fallback {
                if fb.has_glyph(ch) { fb } else { &self.primary }
            } else {
                &self.primary
            };
            let (metrics, bitmap) = font.rasterize(ch, self.px);
            CachedGlyph { metrics, bitmap }
        })
    }

    /// Renders the entire terminal grid into a Wayland `Argb8888` pixel buffer.
    pub fn render_terminal(
        &mut self,
        term: &Terminal,
        canvas: &mut [u8],
        width: usize,
        height: usize,
        padding: usize,
        focused: bool,
    ) {
        // 1. Clear full window surface to terminal default background.
        let bg_pixel = DEFAULT_BG.to_argb8888().to_le_bytes();
        for pixel in canvas.chunks_exact_mut(4) {
            pixel.copy_from_slice(&bg_pixel);
        }

        // 2. Pass 1: Draw non-default cell background rectangles.
        for row in 0..term.rows {
            let py = padding + row * self.cell_height;
            if py >= height {
                break;
            }
            for col in 0..term.cols {
                let px = padding + col * self.cell_width;
                if px >= width {
                    break;
                }
                let cell = term.cells[row * term.cols + col];
                if cell.bg != DEFAULT_BG {
                    fill_rect(
                        canvas,
                        width,
                        height,
                        px,
                        py,
                        self.cell_width,
                        self.cell_height,
                        cell.bg,
                    );
                }
            }
        }

        // 3. Draw cursor background (if visible) before glyphs or invert cursor cell.
        let cursor_visible =
            term.cursor_visible && term.cursor_x < term.cols && term.cursor_y < term.rows;
        if cursor_visible {
            let cx = padding + term.cursor_x * self.cell_width;
            let cy = padding + term.cursor_y * self.cell_height;
            let cursor_color = Rgb(0xf5, 0xe0, 0xdc); // Soft rosewater cursor
            if focused {
                fill_rect(
                    canvas,
                    width,
                    height,
                    cx,
                    cy,
                    self.cell_width,
                    self.cell_height,
                    cursor_color,
                );
            } else {
                stroke_rect(
                    canvas,
                    width,
                    height,
                    cx,
                    cy,
                    self.cell_width,
                    self.cell_height,
                    cursor_color,
                );
            }
        }

        // 4. Pass 2: Blit foreground character glyphs.
        for row in 0..term.rows {
            let cell_y = padding + row * self.cell_height;
            if cell_y >= height {
                break;
            }
            for col in 0..term.cols {
                let cell_x = padding + col * self.cell_width;
                if cell_x >= width {
                    break;
                }
                let cell = term.cells[row * term.cols + col];
                if cell.ch == ' ' || cell.ch == '\0' {
                    continue;
                }

                let fg = if cursor_visible
                    && focused
                    && row == term.cursor_y
                    && col == term.cursor_x
                {
                    DEFAULT_BG
                } else {
                    cell.fg
                };

                self.draw_glyph(canvas, width, height, cell_x, cell_y, cell.ch, fg);
            }
        }
    }

    fn draw_glyph(
        &mut self,
        canvas: &mut [u8],
        canvas_w: usize,
        canvas_h: usize,
        cell_x: usize,
        cell_y: usize,
        ch: char,
        fg: Rgb,
    ) {
        let baseline = self.baseline;
        let glyph = self.glyph(ch);
        if glyph.metrics.width == 0 || glyph.metrics.height == 0 {
            return;
        }

        let gx0 = cell_x as isize + glyph.metrics.xmin as isize;
        let gy0 = cell_y as isize + baseline
            - glyph.metrics.height as isize
            - glyph.metrics.ymin as isize;

        for row in 0..glyph.metrics.height {
            let py = gy0 + row as isize;
            if py < 0 || py >= canvas_h as isize {
                continue;
            }
            let py = py as usize;
            let bmp_row = row * glyph.metrics.width;

            for col in 0..glyph.metrics.width {
                let alpha = glyph.bitmap[bmp_row + col];
                if alpha == 0 {
                    continue;
                }
                let px = gx0 + col as isize;
                if px < 0 || px >= canvas_w as isize {
                    continue;
                }
                let idx = (py * canvas_w + px as usize) * 4;
                if alpha == 255 {
                    canvas[idx] = fg.2;
                    canvas[idx + 1] = fg.1;
                    canvas[idx + 2] = fg.0;
                    canvas[idx + 3] = 0xFF;
                } else {
                    let a = alpha as u32;
                    let inv = 255 - a;
                    canvas[idx] = ((fg.2 as u32 * a + canvas[idx] as u32 * inv) / 255) as u8;
                    canvas[idx + 1] =
                        ((fg.1 as u32 * a + canvas[idx + 1] as u32 * inv) / 255) as u8;
                    canvas[idx + 2] =
                        ((fg.0 as u32 * a + canvas[idx + 2] as u32 * inv) / 255) as u8;
                    canvas[idx + 3] = 0xFF;
                }
            }
        }
    }
}

fn fill_rect(
    canvas: &mut [u8],
    canvas_w: usize,
    canvas_h: usize,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    color: Rgb,
) {
    let x_end = (x + w).min(canvas_w);
    let y_end = (y + h).min(canvas_h);
    let px_bytes = color.to_argb8888().to_le_bytes();

    for py in y..y_end {
        let row_offset = py * canvas_w * 4;
        for px in x..x_end {
            let idx = row_offset + px * 4;
            canvas[idx..idx + 4].copy_from_slice(&px_bytes);
        }
    }
}

fn stroke_rect(
    canvas: &mut [u8],
    canvas_w: usize,
    canvas_h: usize,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    color: Rgb,
) {
    if w == 0 || h == 0 {
        return;
    }
    fill_rect(canvas, canvas_w, canvas_h, x, y, w, 1, color);
    fill_rect(canvas, canvas_w, canvas_h, x, y + h - 1, w, 1, color);
    fill_rect(canvas, canvas_w, canvas_h, x, y, 1, h, color);
    fill_rect(canvas, canvas_w, canvas_h, x + w - 1, y, 1, h, color);
}

fn load_primary_font_bytes() -> Result<Vec<u8>, String> {
    if let Ok(custom) = env::var("NIRI_TERM_FONT") {
        if let Ok(bytes) = fs::read(&custom) {
            return Ok(bytes);
        }
    }

    // Prefer Nerd Fonts first (for zsh/Powerlevel10k icons), then standard Linux monospace fonts.
    let candidates = [
        "/usr/share/fonts/TTF/MesloLGSNerdFontMono-Regular.ttf",
        "/usr/share/fonts/TTF/JetBrainsMonoNerdFontMono-Regular.ttf",
        "/usr/share/fonts/noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
        "/usr/share/fonts/liberation/LiberationMono-Regular.ttf",
    ];

    for path in candidates {
        if let Ok(bytes) = fs::read(path) {
            return Ok(bytes);
        }
    }

    // Dynamic fallback via fontconfig (`fc-match`).
    if let Ok(output) = Command::new("fc-match")
        .args(["-f", "%{file}", "monospace"])
        .output()
    {
        if output.status.success() {
            let path = String::from_utf8_lossy(&output.stdout);
            if let Ok(bytes) = fs::read(path.trim()) {
                return Ok(bytes);
            }
        }
    }

    Err("Could not locate any monospace TTF font on the system".to_string())
}
