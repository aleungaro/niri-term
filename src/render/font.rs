use std::collections::HashMap;
use std::env;
use std::process::Command;

use ttf_parser::{Face, GlyphId};

use crate::term::color::Rgb;

use super::canvas::Canvas;
use super::font_mmap::MappedFont;
use super::raster::{RasterizedGlyph, rasterize_glyph};

/// Maximum cached glyph bitmaps before eviction (prevents unbounded RAM on random Unicode streams).
const MAX_CACHED_GLYPHS: usize = 4096;
const FALLBACK_FONT_PATH: &str = "/usr/share/fonts/noto/NotoSansMono-Regular.ttf";

enum FallbackFont {
    Unloaded,
    Loaded(MappedFont),
    Unavailable,
}

/// Manages memory-mapped TrueType parsing, cached DPI metrics, and lazy glyph rasterization.
pub struct FontRenderer {
    primary: MappedFont,
    fallback: FallbackFont,
    base_px: f32,
    scale: i32,
    px: f32,
    pub cell_width: usize,
    pub cell_height: usize,
    baseline: isize,
    metrics_cache: HashMap<u16, (usize, usize, isize)>,
    cache: HashMap<(char, u16), RasterizedGlyph>,
}

impl FontRenderer {
    #[cfg(test)]
    pub fn new(base_px: f32) -> Result<Self, String> {
        Self::with_font(base_px, None)
    }

    pub fn with_font(base_px: f32, config_font_path: Option<&str>) -> Result<Self, String> {
        let primary = load_primary_font(config_font_path)?;
        Face::parse(primary.as_bytes(), 0).map_err(|e| format!("Failed to parse font: {e:?}"))?;

        let mut renderer = Self {
            primary,
            fallback: FallbackFont::Unloaded,
            base_px,
            scale: 1,
            px: base_px,
            cell_width: 9,
            cell_height: 18,
            baseline: 14,
            metrics_cache: HashMap::new(),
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
        self.metrics_cache.clear();

        let (cell_w, cell_h, baseline) = self.metrics_for_px(self.px);
        self.cell_width = cell_w;
        self.cell_height = cell_h;
        self.baseline = baseline;
    }

    pub fn metrics_for_px(&mut self, px: f32) -> (usize, usize, isize) {
        let key = (px * 10.0).round() as u16;
        if let Some(&cached) = self.metrics_cache.get(&key) {
            return cached;
        }
        let computed = compute_face_metrics(self.primary.as_bytes(), px);
        self.metrics_cache.insert(key, computed);
        computed
    }

    fn glyph_at(&mut self, ch: char, px: f32) -> &RasterizedGlyph {
        let key = (ch, (px * 10.0).round() as u16);
        if self.cache.len() >= MAX_CACHED_GLYPHS && !self.cache.contains_key(&key) {
            self.cache.clear();
        }
        let primary_bytes = self.primary.as_bytes();
        let fallback = &mut self.fallback;
        self.cache
            .entry(key)
            .or_insert_with(|| rasterize_uncached(primary_bytes, fallback, ch, px))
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

fn compute_face_metrics(font_bytes: &[u8], px: f32) -> (usize, usize, isize) {
    let Ok(face) = Face::parse(font_bytes, 0) else {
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

fn rasterize_uncached(
    primary_bytes: &[u8],
    fallback: &mut FallbackFont,
    ch: char,
    px: f32,
) -> RasterizedGlyph {
    if let Ok(primary) = Face::parse(primary_bytes, 0) {
        if let Some(gid) = primary.glyph_index(ch) {
            return rasterize_glyph(&primary, gid, px);
        }
    }

    if matches!(fallback, FallbackFont::Unloaded) {
        *fallback = match MappedFont::open(FALLBACK_FONT_PATH) {
            Some(mapped) if Face::parse(mapped.as_bytes(), 0).is_ok() => FallbackFont::Loaded(mapped),
            _ => FallbackFont::Unavailable,
        };
    }

    if let FallbackFont::Loaded(fb_mapped) = fallback {
        if let Ok(fb_face) = Face::parse(fb_mapped.as_bytes(), 0) {
            if let Some(gid) = fb_face.glyph_index(ch) {
                return rasterize_glyph(&fb_face, gid, px);
            }
        }
    }

    if let Ok(primary) = Face::parse(primary_bytes, 0) {
        return rasterize_glyph(&primary, GlyphId(0), px);
    }

    RasterizedGlyph {
        xmin: 0,
        ymin: 0,
        width: 0,
        height: 0,
        bitmap: Box::default(),
    }
}

fn load_primary_font(config_font_path: Option<&str>) -> Result<MappedFont, String> {
    if let Ok(custom) = env::var("NIRI_TERM_FONT") {
        if let Some(mapped) = MappedFont::open(&custom) {
            return Ok(mapped);
        }
    }

    if let Some(cfg_path) = config_font_path {
        return MappedFont::open(cfg_path)
            .ok_or_else(|| format!("configured font file '{cfg_path}' could not be loaded"));
    }

    let candidates = [
        "/usr/share/fonts/TTF/MesloLGSNerdFontMono-Regular.ttf",
        "/usr/share/fonts/TTF/JetBrainsMonoNerdFontMono-Regular.ttf",
        "/usr/share/fonts/noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
        "/usr/share/fonts/liberation/LiberationMono-Regular.ttf",
    ];

    for path in candidates {
        if let Some(mapped) = MappedFont::open(path) {
            return Ok(mapped);
        }
    }

    if let Ok(output) = Command::new("fc-match")
        .args(["-f", "%{file}", "monospace"])
        .output()
    {
        if output.status.success() {
            let path = String::from_utf8_lossy(&output.stdout);
            if let Some(mapped) = MappedFont::open(path.trim()) {
                return Ok(mapped);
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

        let o = renderer.glyph_at('O', 24.0);
        assert!(o.width >= 8 && o.height >= 12);
        let center_idx = (o.height / 2) * o.width + (o.width / 2);
        assert_eq!(o.bitmap[center_idx], 0, "expected hollow counter inside 'O'");
        assert!(o.bitmap.iter().any(|&a| a > 200), "expected opaque stroke on 'O'");
    }
}
