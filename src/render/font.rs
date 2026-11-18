use std::collections::HashMap;
use std::env;
use std::fs;
use std::process::Command;

use ttf_parser::{Face, GlyphId};

use crate::term::color::Rgb;

use super::canvas::Canvas;
use super::raster::{RasterizedGlyph, rasterize_glyph};

/// Maximum cached glyph bitmaps before eviction (prevents unbounded RAM on random Unicode streams).
const MAX_CACHED_GLYPHS: usize = 4096;
const MAX_FONT_FILE_BYTES: u64 = 64 * 1024 * 1024;
const FALLBACK_FONT_PATH: &str = "/usr/share/fonts/noto/NotoSansMono-Regular.ttf";

enum FallbackFont {
    Unloaded,
    Loaded(Vec<u8>),
    Unavailable,
}

/// Manages lazy on-demand TrueType parsing, DPI metrics, and cached glyph rasterization.
pub struct FontRenderer {
    primary_bytes: Vec<u8>,
    fallback: FallbackFont,
    base_px: f32,
    scale: i32,
    px: f32,
    pub cell_width: usize,
    pub cell_height: usize,
    baseline: isize,
    cache: HashMap<(char, u16), RasterizedGlyph>,
}

impl FontRenderer {
    #[allow(dead_code)]
    pub fn new(base_px: f32) -> Result<Self, String> {
        Self::with_font(base_px, None)
    }

    pub fn with_font(base_px: f32, config_font_path: Option<&str>) -> Result<Self, String> {
        let primary_bytes = load_primary_font_bytes(config_font_path)?;
        // Validate that the TTF header/tables parse cleanly upfront (zero heap allocation).
        Face::parse(&primary_bytes, 0).map_err(|e| format!("Failed to parse font: {e:?}"))?;

        let mut renderer = Self {
            primary_bytes,
            fallback: FallbackFont::Unloaded,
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

        let (cell_w, cell_h, baseline) = self.metrics_for_px(self.px);
        self.cell_width = cell_w;
        self.cell_height = cell_h;
        self.baseline = baseline;
    }

    pub fn metrics_for_px(&self, px: f32) -> (usize, usize, isize) {
        let Ok(face) = Face::parse(&self.primary_bytes, 0) else {
            return (9, 18, 14);
        };
        let upem = face.units_per_em().max(1) as f32;
        let scale = px / upem;

        let m_id = face.glyph_index('M').unwrap_or(GlyphId(0));
        let adv = face
            .glyph_hor_advance(m_id)
            .unwrap_or(face.units_per_em() / 2) as f32
            * scale;
        let cell_w = adv.round().max(4.0) as usize;

        let ascent = face.ascender() as f32 * scale;
        let descent = face.descender() as f32 * scale;
        let gap = face.line_gap() as f32 * scale;
        let cell_h = ((ascent - descent + gap).ceil().max(px) as usize).max(8);

        (cell_w, cell_h, ascent.ceil() as isize)
    }

    fn rasterize_uncached(&mut self, ch: char, px: f32) -> RasterizedGlyph {
        if let Ok(primary) = Face::parse(&self.primary_bytes, 0) {
            if let Some(gid) = primary.glyph_index(ch) {
                return rasterize_glyph(&primary, gid, px);
            }
        }

        // Lazy-load the fallback font from disk only on the first missing codepoint.
        if matches!(self.fallback, FallbackFont::Unloaded) {
            self.fallback = match read_bounded_font_file(FALLBACK_FONT_PATH) {
                Some(bytes) if Face::parse(&bytes, 0).is_ok() => FallbackFont::Loaded(bytes),
                _ => FallbackFont::Unavailable,
            };
        }

        if let FallbackFont::Loaded(ref fb_bytes) = self.fallback {
            if let Ok(fb_face) = Face::parse(fb_bytes, 0) {
                if let Some(gid) = fb_face.glyph_index(ch) {
                    return rasterize_glyph(&fb_face, gid, px);
                }
            }
        }

        // Render `.notdef` (glyph 0) from primary font if neither font maps `ch`.
        if let Ok(primary) = Face::parse(&self.primary_bytes, 0) {
            return rasterize_glyph(&primary, GlyphId(0), px);
        }

        RasterizedGlyph {
            xmin: 0,
            ymin: 0,
            width: 0,
            height: 0,
            bitmap: Vec::new(),
        }
    }

    fn glyph_at(&mut self, ch: char, px: f32) -> &RasterizedGlyph {
        let key = (ch, (px * 10.0).round() as u16);
        if !self.cache.contains_key(&key) {
            if self.cache.len() >= MAX_CACHED_GLYPHS {
                self.cache.clear();
            }
            let glyph = self.rasterize_uncached(ch, px);
            self.cache.insert(key, glyph);
        }
        self.cache.get(&key).expect("glyph just inserted")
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
        if glyph.width == 0 || glyph.height == 0 {
            return;
        }
        let x0 = cell_x as isize + glyph.xmin as isize;
        let y0 = cell_y as isize + baseline - glyph.height as isize - glyph.ymin as isize;

        canvas.blend_bitmap(x0, y0, glyph.width, glyph.height, &glyph.bitmap, fg);
    }
}

fn read_bounded_font_file(path: &str) -> Option<Vec<u8>> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_FONT_FILE_BYTES {
        return None;
    }
    fs::read(path).ok()
}

fn load_primary_font_bytes(config_font_path: Option<&str>) -> Result<Vec<u8>, String> {
    if let Ok(custom) = env::var("NIRI_TERM_FONT") {
        if let Some(bytes) = read_bounded_font_file(&custom) {
            return Ok(bytes);
        }
    }

    if let Some(cfg_path) = config_font_path {
        let bytes = read_bounded_font_file(cfg_path)
            .ok_or_else(|| format!("configured font file '{cfg_path}' could not be loaded"))?;
        return Ok(bytes);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rasterizes_ascii_and_hollow_counters_lazily() {
        let mut renderer = FontRenderer::new(18.0).expect("init font");
        assert!(renderer.cell_width >= 6);
        assert!(renderer.cell_height >= 16);

        // 'O' should have opaque ring pixels and a transparent center hole.
        let o = renderer.glyph_at('O', 24.0);
        assert!(o.width >= 8 && o.height >= 12);
        let center_idx = (o.height / 2) * o.width + (o.width / 2);
        assert_eq!(o.bitmap[center_idx], 0, "expected hollow counter inside 'O'");
        assert!(o.bitmap.iter().any(|&a| a > 200), "expected opaque stroke on 'O'");
    }
}
