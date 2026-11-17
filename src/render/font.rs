use std::collections::HashMap;
use std::env;
use std::fs;
use std::process::Command;

use fontdue::{Font, FontSettings, Metrics};

use crate::term::color::Rgb;

use super::canvas::Canvas;

/// Maximum cached glyph bitmaps before eviction (prevents unbounded RAM on random Unicode streams).
const MAX_CACHED_GLYPHS: usize = 4096;

pub struct CachedGlyph {
    pub metrics: Metrics,
    pub bitmap: Vec<u8>,
}

/// Manages monospace font loading, DPI metrics, and cached glyph rasterization.
pub struct FontRenderer {
    primary: Font,
    fallback: Option<Font>,
    base_px: f32,
    scale: i32,
    px: f32,
    pub cell_width: usize,
    pub cell_height: usize,
    baseline: isize,
    cache: HashMap<(char, u16), CachedGlyph>,
}

impl FontRenderer {
    pub fn new(base_px: f32) -> Result<Self, String> {
        let primary_bytes = load_primary_font_bytes()?;
        let primary = Font::from_bytes(primary_bytes, FontSettings::default())
            .map_err(|e| format!("Failed to parse font: {e}"))?;

        let fallback = read_bounded_font_file("/usr/share/fonts/noto/NotoSansMono-Regular.ttf")
            .and_then(|b| Font::from_bytes(b, FontSettings::default()).ok());

        let mut renderer = Self {
            primary,
            fallback,
            base_px,
            scale: 1,
            px: base_px,
            cell_width: 9,
            cell_height: 18,
            baseline: 14,
            cache: HashMap::new(),
        };
        renderer.recompute_metrics();
        Ok(renderer)
    }

    pub fn set_scale(&mut self, scale: i32) {
        let scale = scale.max(1);
        if self.scale != scale {
            self.scale = scale;
            self.recompute_metrics();
        }
    }

    pub fn set_base_px(&mut self, base_px: f32) {
        if (self.base_px - base_px).abs() > 0.1 {
            self.base_px = base_px;
            self.recompute_metrics();
        }
    }

    pub fn base_px(&self) -> f32 {
        self.base_px
    }

    fn recompute_metrics(&mut self) {
        self.px = self.base_px * (self.scale as f32);
        self.cache.clear();

        let (cell_w, cell_h, baseline) = Self::metrics_for_size(&self.primary, self.px);
        self.cell_width = cell_w;
        self.cell_height = cell_h;
        self.baseline = baseline;
    }

    pub fn metrics_for_px(&self, px: f32) -> (usize, usize, isize) {
        Self::metrics_for_size(&self.primary, px)
    }

    fn metrics_for_size(font: &Font, px: f32) -> (usize, usize, isize) {
        let m = font.metrics('M', px);
        let cell_w = m.advance_width.round().max(4.0) as usize;
        let (ascent, descent, gap) = if let Some(lm) = font.horizontal_line_metrics(px) {
            (lm.ascent, lm.descent, lm.line_gap)
        } else {
            (px * 0.8, -px * 0.2, 0.0)
        };
        let cell_h = ((ascent - descent + gap).ceil().max(px) as usize).max(8);
        (cell_w, cell_h, ascent.ceil() as isize)
    }

    fn glyph_at(&mut self, ch: char, px: f32) -> &CachedGlyph {
        let key = (ch, (px * 10.0).round() as u16);
        if !self.cache.contains_key(&key) && self.cache.len() >= MAX_CACHED_GLYPHS {
            self.cache.clear();
        }
        self.cache.entry(key).or_insert_with(|| {
            let font = if self.primary.has_glyph(ch) {
                &self.primary
            } else if let Some(ref fb) = self.fallback {
                if fb.has_glyph(ch) { fb } else { &self.primary }
            } else {
                &self.primary
            };
            let (metrics, bitmap) = font.rasterize(ch, px);
            CachedGlyph { metrics, bitmap }
        })
    }

    /// Draws a single character cell using the active terminal grid font size.
    pub fn draw_grid_char(
        &mut self,
        canvas: &mut Canvas<'_>,
        cell_x: usize,
        cell_y: usize,
        ch: char,
        fg: Rgb,
    ) {
        let px = self.px;
        let baseline = self.baseline;
        self.draw_char_with_metrics(canvas, cell_x, cell_y, baseline, px, ch, fg);
    }

    /// Draws a character at an explicit pixel size and baseline (used by UI chrome like the top bar).
    pub fn draw_char_with_metrics(
        &mut self,
        canvas: &mut Canvas<'_>,
        cell_x: usize,
        cell_y: usize,
        baseline: isize,
        px: f32,
        ch: char,
        fg: Rgb,
    ) {
        let glyph = self.glyph_at(ch, px);
        if glyph.metrics.width == 0 || glyph.metrics.height == 0 {
            return;
        }
        let x0 = cell_x as isize + glyph.metrics.xmin as isize;
        let y0 = cell_y as isize + baseline
            - glyph.metrics.height as isize
            - glyph.metrics.ymin as isize;

        canvas.blend_bitmap(
            x0,
            y0,
            glyph.metrics.width,
            glyph.metrics.height,
            &glyph.bitmap,
            fg,
        );
    }
}

const MAX_FONT_FILE_BYTES: u64 = 64 * 1024 * 1024;

fn read_bounded_font_file(path: &str) -> Option<Vec<u8>> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_FONT_FILE_BYTES {
        return None;
    }
    fs::read(path).ok()
}

fn load_primary_font_bytes() -> Result<Vec<u8>, String> {
    if let Ok(custom) = env::var("NIRI_TERM_FONT") {
        if let Some(bytes) = read_bounded_font_file(&custom) {
            return Ok(bytes);
        }
    }

    let candidates = [
        "/usr/share/fonts/TTF/MesloLGSNerdFontMono-Regular.ttf",
        "/usr/share/fonts/TTF/JetBrainsMonoNerdFontMono-Regular.ttf",
        "/usr/share/fonts/noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
        "/usr/share/fonts/liberation/LiberationMono-Regular.ttf",
    ];

    for path in candidates {
        if let Some(bytes) = read_bounded_font_file(path) {
            return Ok(bytes);
        }
    }

    if let Ok(output) = Command::new("fc-match")
        .args(["-f", "%{file}", "monospace"])
        .output()
    {
        if output.status.success() {
            let path = String::from_utf8_lossy(&output.stdout);
            if let Some(bytes) = read_bounded_font_file(path.trim()) {
                return Ok(bytes);
            }
        }
    }

    Err("Could not locate any monospace TTF font on the system".to_string())
}
