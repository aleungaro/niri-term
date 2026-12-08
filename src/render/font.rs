use std::cell::OnceCell;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::env;
use std::io::{self, Read};
use std::mem;
use std::os::fd::AsFd;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use ttf_parser::{Face, GlyphId};

use crate::term::color::Rgb;

use super::canvas::{Canvas, fast_div255};
use super::font_mmap::MappedFont;
use super::raster::{RasterizedGlyph, empty_glyph, rasterize_glyph};

/// Strict 2 MiB ceiling across the 2-generation (`hot` + `cold`) non-ASCII/UI glyph cache.
const MAX_CACHE_BYTES: usize = 2 * 1024 * 1024;
/// Estimated HashMap key + bucket + control-byte overhead per cached glyph entry.
const HASHMAP_ENTRY_OVERHEAD_BYTES: usize = 64;
const ASCII_FIRST: usize = 0x20;
const ASCII_COUNT: usize = 95; // Printable ASCII 0x20..=0x7E
const FALLBACK_FONT_PATH: &str = "/usr/share/fonts/noto/NotoSansMono-Regular.ttf";
const FC_MATCH_PATHS: &[&str] = &[
    "/usr/bin/fc-match",
    "/usr/local/bin/fc-match",
    "/bin/fc-match",
];
const FC_MATCH_MAX_OUTPUT_BYTES: usize = 4096;
const FC_MATCH_TIMEOUT: Duration = Duration::from_secs(2);
const FC_MATCH_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Optional synthetic glyph styling applied during bitmap blitting (zero extra cache memory).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GlyphStyle {
    pub bold: bool,
    pub italic: bool,
    pub bold_dx: usize,
}

/// Per-frame glyph drawing session that lazily parses the primary and fallback TrueType `Face`s
/// at most once across all cache misses in a frame, while providing O(1) direct-indexed ASCII
/// lookups and single-lookup hot-cache hits.
pub struct GlyphBatch<'a> {
    primary_bytes: &'a [u8],
    primary_face: Option<Face<'a>>,
    fallback: &'a OnceCell<Option<MappedFont>>,
    fallback_face: Option<Face<'a>>,
    px: f32,
    px_key: u16,
    baseline: isize,
    ascii_cache: &'a mut [Option<RasterizedGlyph>; ASCII_COUNT],
    ascii_bold_cache: &'a mut Option<Box<[Option<RasterizedGlyph>; ASCII_COUNT]>>,
    ascii_bold_dx: &'a mut usize,
    hot_cache: &'a mut HashMap<(char, u16), RasterizedGlyph>,
    cold_cache: &'a mut HashMap<(char, u16), RasterizedGlyph>,
    hot_bytes: &'a mut usize,
    cold_bytes: &'a mut usize,
    max_cache_bytes: usize,
}

impl<'a> GlyphBatch<'a> {
    /// Draws a grid character at `(cell_x, cell_y)` with optional bold/italic styling,
    /// strictly clipped to `[cell_x, cell_x + span_w)` × `[cell_y, cell_y + cell_h)`.
    /// When `solid_bg` is `Some(bg)`, the single-pass (or first-pass) blit blends against `bg`
    /// directly without reading framebuffer pixels.
    pub fn draw_grid_char_styled(
        &mut self,
        canvas: &mut Canvas<'_>,
        cell_x: usize,
        cell_y: usize,
        span_w: usize,
        cell_h: usize,
        ch: char,
        fg: Rgb,
        solid_bg: Option<Rgb>,
        style: GlyphStyle,
    ) {
        let baseline = self.baseline;
        let clip = (
            cell_x,
            cell_y,
            cell_x.saturating_add(span_w),
            cell_y.saturating_add(cell_h),
        );
        if (' '..='~').contains(&ch) {
            let idx = (ch as usize) - ASCII_FIRST;
            if style.bold && !style.italic {
                let dx = style.bold_dx.max(1);
                if dx <= 4 {
                    if *self.ascii_bold_dx != dx
                        || self
                            .ascii_bold_cache
                            .as_deref()
                            .and_then(|table| table[idx].as_ref())
                            .is_none()
                    {
                        self.rasterize_ascii_bold_miss(idx, ch, dx);
                    }
                    if let Some(bold_glyph) = self
                        .ascii_bold_cache
                        .as_deref()
                        .and_then(|table| table[idx].as_ref())
                    {
                        blit_glyph_clipped(
                            canvas,
                            cell_x,
                            cell_y,
                            baseline,
                            bold_glyph,
                            fg,
                            solid_bg,
                            GlyphStyle::default(),
                            clip,
                        );
                    }
                    return;
                }
            }

            if self.ascii_cache[idx].is_none() {
                self.rasterize_ascii_miss(idx, ch);
            }
            if let Some(glyph) = self.ascii_cache[idx].as_ref() {
                blit_glyph_clipped(
                    canvas, cell_x, cell_y, baseline, glyph, fg, solid_bg, style, clip,
                );
            }
            return;
        }

        let key = (ch, self.px_key);
        if let Some(glyph) = self.hot_cache.get(&key) {
            blit_glyph_clipped(
                canvas, cell_x, cell_y, baseline, glyph, fg, solid_bg, style, clip,
            );
            return;
        }
        let glyph = self.promote_or_rasterize_hot(key, ch, self.px);
        blit_glyph_clipped(
            canvas, cell_x, cell_y, baseline, glyph, fg, solid_bg, style, clip,
        );
    }

    /// Draws a character at an explicit pixel size and baseline (used by UI chrome like the top bar),
    /// reusing this batch's lazily-parsed primary and fallback `Face`s across cache misses.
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
        let key = (ch, px_key(px));
        if let Some(glyph) = self.hot_cache.get(&key) {
            blit_glyph(
                canvas,
                cell_x,
                cell_y,
                baseline,
                glyph,
                fg,
                GlyphStyle::default(),
            );
            return;
        }
        let glyph = self.promote_or_rasterize_hot(key, ch, px);
        blit_glyph(
            canvas,
            cell_x,
            cell_y,
            baseline,
            glyph,
            fg,
            GlyphStyle::default(),
        );
    }

    #[cold]
    #[inline(never)]
    fn rasterize_ascii_miss(&mut self, idx: usize, ch: char) {
        let Some(slot) = self.ascii_cache.get_mut(idx) else {
            return;
        };
        let face = ensure_primary_face(&mut self.primary_face, self.primary_bytes);
        *slot = Some(rasterize_with_face(
            face,
            self.fallback,
            &mut self.fallback_face,
            ch,
            self.px,
        ));
    }

    #[cold]
    #[inline(never)]
    fn rasterize_ascii_bold_miss(&mut self, idx: usize, ch: char, dx: usize) {
        if *self.ascii_bold_dx != dx {
            *self.ascii_bold_cache = None;
            *self.ascii_bold_dx = dx;
        }
        let bold_table = self
            .ascii_bold_cache
            .get_or_insert_with(|| Box::new(std::array::from_fn(|_| None)));
        let Some(bold_slot) = bold_table.get_mut(idx) else {
            return;
        };
        let Some(base_slot) = self.ascii_cache.get_mut(idx) else {
            return;
        };
        let primary_face = &mut self.primary_face;
        let primary_bytes = self.primary_bytes;
        let fallback = self.fallback;
        let fallback_face = &mut self.fallback_face;
        let px = self.px;
        let _ = bold_slot.get_or_insert_with(|| {
            let base = base_slot.get_or_insert_with(|| {
                let face = ensure_primary_face(primary_face, primary_bytes);
                rasterize_with_face(face, fallback, fallback_face, ch, px)
            });
            dilate_glyph_horizontal(base, dx)
        });
    }

    #[cold]
    #[inline(never)]
    fn promote_or_rasterize_hot(
        &mut self,
        key: (char, u16),
        ch: char,
        px: f32,
    ) -> &RasterizedGlyph {
        let glyph = if let Some(promoted) = self.cold_cache.remove(&key) {
            *self.cold_bytes = self.cold_bytes.saturating_sub(glyph_bytes(&promoted));
            promoted
        } else {
            let primary_face = ensure_primary_face(&mut self.primary_face, self.primary_bytes);
            rasterize_with_face(
                primary_face,
                self.fallback,
                &mut self.fallback_face,
                ch,
                px,
            )
        };
        insert_hot(
            self.hot_cache,
            self.cold_cache,
            self.hot_bytes,
            self.cold_bytes,
            self.max_cache_bytes,
            key,
            glyph,
        )
    }
}

/// Manages memory-mapped TrueType parsing, cached DPI metrics, direct-indexed ASCII cache,
/// and a byte-budgeted 2-generation (`hot` + `cold`) glyph bitmap cache.
pub struct FontRenderer {
    primary: MappedFont,
    fallback: OnceCell<Option<MappedFont>>,
    base_px: f32,
    scale_120: u32,
    px: f32,
    pub cell_width: usize,
    pub cell_height: usize,
    baseline: isize,
    metrics_cache: HashMap<u16, (usize, usize, isize)>,
    ascii_cache: Box<[Option<RasterizedGlyph>; ASCII_COUNT]>,
    ascii_bold_cache: Option<Box<[Option<RasterizedGlyph>; ASCII_COUNT]>>,
    ascii_bold_dx: usize,
    hot_cache: HashMap<(char, u16), RasterizedGlyph>,
    cold_cache: HashMap<(char, u16), RasterizedGlyph>,
    hot_bytes: usize,
    cold_bytes: usize,
    max_cache_bytes: usize,
}

impl FontRenderer {
    #[cfg(test)]
    pub fn new(base_px: f32) -> Result<Self, String> {
        Self::with_font(base_px, None)
    }

    pub fn with_font(base_px: f32, config_font_path: Option<&str>) -> Result<Self, String> {
        let (primary, primary_is_fallback) = load_primary_font(config_font_path)?;
        let (cell_width, cell_height, baseline) = {
            let face = Face::parse(primary.as_bytes(), 0)
                .map_err(|e| format!("Failed to parse font: {e:?}"))?;
            compute_metrics_from_face(&face, base_px)
        };
        let mut metrics_cache = HashMap::new();
        metrics_cache.insert(px_key(base_px), (cell_width, cell_height, baseline));
        let fallback = OnceCell::new();
        if primary_is_fallback {
            let _ = fallback.set(None);
        }

        Ok(Self {
            primary,
            fallback,
            base_px,
            scale_120: 120,
            px: base_px,
            cell_width,
            cell_height,
            baseline,
            metrics_cache,
            ascii_cache: Box::new(std::array::from_fn(|_| None)),
            ascii_bold_cache: None,
            ascii_bold_dx: 0,
            hot_cache: HashMap::new(),
            cold_cache: HashMap::new(),
            hot_bytes: 0,
            cold_bytes: 0,
            max_cache_bytes: MAX_CACHE_BYTES,
        })
    }

    /// Sets fractional scale in 1/120th increments (120 = 1.0x, 150 = 1.25x, 180 = 1.5x, 240 = 2.0x).
    pub fn set_scale_120(&mut self, scale_120: u32) {
        let scale_120 = scale_120.clamp(120, 960);
        if self.scale_120 != scale_120 {
            self.scale_120 = scale_120;
            self.recompute_metrics();
        }
    }

    /// Updates logical base font size; returns `true` only when `self.base_px` actually changed.
    pub fn set_base_px(&mut self, base_px: f32) -> bool {
        if base_px.is_finite() && base_px > 0.0 && (self.base_px - base_px).abs() > 0.1 {
            self.base_px = base_px;
            self.recompute_metrics();
            true
        } else {
            false
        }
    }

    pub fn base_px(&self) -> f32 {
        self.base_px
    }

    /// Starts a per-frame glyph rendering batch sharing lazily-parsed primary and fallback `Face`s.
    pub fn begin_frame(&mut self) -> GlyphBatch<'_> {
        GlyphBatch {
            primary_bytes: self.primary.as_bytes(),
            primary_face: None,
            fallback: &self.fallback,
            fallback_face: None,
            px: self.px,
            px_key: px_key(self.px),
            baseline: self.baseline,
            ascii_cache: &mut self.ascii_cache,
            ascii_bold_cache: &mut self.ascii_bold_cache,
            ascii_bold_dx: &mut self.ascii_bold_dx,
            hot_cache: &mut self.hot_cache,
            cold_cache: &mut self.cold_cache,
            hot_bytes: &mut self.hot_bytes,
            cold_bytes: &mut self.cold_bytes,
            max_cache_bytes: self.max_cache_bytes,
        }
    }

    fn recompute_metrics(&mut self) {
        self.px = self.base_px * (self.scale_120 as f32 / 120.0);
        for slot in self.ascii_cache.iter_mut() {
            *slot = None;
        }
        self.ascii_bold_cache = None;
        self.ascii_bold_dx = 0;
        let _ = mem::take(&mut self.hot_cache);
        let _ = mem::take(&mut self.cold_cache);
        self.hot_bytes = 0;
        self.cold_bytes = 0;
        let _ = mem::take(&mut self.metrics_cache);

        let (cell_w, cell_h, baseline) = self.metrics_for_px(self.px);
        self.cell_width = cell_w;
        self.cell_height = cell_h;
        self.baseline = baseline;
    }

    pub fn metrics_for_px(&mut self, px: f32) -> (usize, usize, isize) {
        let key = px_key(px);
        if let Some(&cached) = self.metrics_cache.get(&key) {
            return cached;
        }
        let computed = compute_face_metrics(self.primary.as_bytes(), px);
        self.metrics_cache.insert(key, computed);
        computed
    }

    #[cfg(test)]
    fn glyph_at(&mut self, ch: char, px: f32) -> &RasterizedGlyph {
        let key = (ch, px_key(px));
        if !self.hot_cache.contains_key(&key) {
            let glyph = if let Some(promoted) = self.cold_cache.remove(&key) {
                self.cold_bytes = self.cold_bytes.saturating_sub(glyph_bytes(&promoted));
                promoted
            } else {
                let primary = Face::parse(self.primary.as_bytes(), 0).ok();
                let mut fb_face = None;
                rasterize_with_face(primary.as_ref(), &self.fallback, &mut fb_face, ch, px)
            };
            insert_hot(
                &mut self.hot_cache,
                &mut self.cold_cache,
                &mut self.hot_bytes,
                &mut self.cold_bytes,
                self.max_cache_bytes,
                key,
                glyph,
            );
        }
        self.hot_cache.entry(key).or_insert_with(empty_glyph)
    }

    /// Draws a single character cell using the active terminal grid font size.
    #[cfg(test)]
    pub fn draw_grid_char(
        &mut self,
        canvas: &mut Canvas<'_>,
        cell_x: usize,
        cell_y: usize,
        ch: char,
        fg: Rgb,
    ) {
        let cell_w = self.cell_width;
        let cell_h = self.cell_height;
        let mut batch = self.begin_frame();
        batch.draw_grid_char_styled(
            canvas,
            cell_x,
            cell_y,
            cell_w,
            cell_h,
            ch,
            fg,
            None,
            GlyphStyle::default(),
        );
    }
}

#[inline]
fn px_key(px: f32) -> u16 {
    (px * 10.0).round().clamp(0.0, u16::MAX as f32) as u16
}

#[inline]
fn glyph_bytes(glyph: &RasterizedGlyph) -> usize {
    glyph.bitmap.len() + size_of::<RasterizedGlyph>() + HASHMAP_ENTRY_OVERHEAD_BYTES
}

fn insert_hot<'b>(
    hot_cache: &'b mut HashMap<(char, u16), RasterizedGlyph>,
    cold_cache: &mut HashMap<(char, u16), RasterizedGlyph>,
    hot_bytes: &mut usize,
    cold_bytes: &mut usize,
    max_cache_bytes: usize,
    key: (char, u16),
    glyph: RasterizedGlyph,
) -> &'b RasterizedGlyph {
    let gbytes = glyph_bytes(&glyph);
    let half_budget = (max_cache_bytes / 2).max(1);
    if (*hot_bytes >= half_budget || hot_bytes.saturating_add(gbytes) > half_budget)
        && !hot_cache.is_empty()
    {
        *cold_cache = mem::take(hot_cache);
        *cold_bytes = *hot_bytes;
        *hot_bytes = 0;
    }
    *hot_bytes = hot_bytes.saturating_add(gbytes);
    match hot_cache.entry(key) {
        Entry::Occupied(mut occ) => {
            let old = occ.insert(glyph);
            *hot_bytes = hot_bytes.saturating_sub(glyph_bytes(&old));
            occ.into_mut()
        }
        Entry::Vacant(vac) => vac.insert(glyph),
    }
}

#[inline]
fn blit_glyph(
    canvas: &mut Canvas<'_>,
    cell_x: usize,
    cell_y: usize,
    baseline: isize,
    glyph: &RasterizedGlyph,
    fg: Rgb,
    style: GlyphStyle,
) {
    if glyph.width == 0 || glyph.height == 0 {
        return;
    }
    let bmp_w = glyph.width as usize;
    let bmp_h = glyph.height as usize;
    let x0 = (cell_x as isize).saturating_add(glyph.xmin as isize);
    let y0 = (cell_y as isize)
        .saturating_add(baseline)
        .saturating_sub(bmp_h as isize)
        .saturating_sub(glyph.ymin as isize);

    if style.italic {
        canvas.blend_bitmap_italic(x0, y0, bmp_w, bmp_h, &glyph.bitmap, fg);
        if style.bold {
            let dx = style.bold_dx.max(1) as isize;
            canvas.blend_bitmap_italic(x0.saturating_add(dx), y0, bmp_w, bmp_h, &glyph.bitmap, fg);
        }
    } else {
        canvas.blend_bitmap(x0, y0, bmp_w, bmp_h, &glyph.bitmap, fg);
        if style.bold {
            let dx = style.bold_dx.max(1) as isize;
            canvas.blend_bitmap(x0.saturating_add(dx), y0, bmp_w, bmp_h, &glyph.bitmap, fg);
        }
    }
}

/// Pre-dilates a glyph horizontally by `dx` pixels via exact Porter-Duff Over
/// (`a1 + a2 - fast_div255(a1 * a2)`), allowing bold ASCII glyphs to blit in a single pass.
fn dilate_glyph_horizontal(base: &RasterizedGlyph, dx: usize) -> RasterizedGlyph {
    let src_w = base.width as usize;
    let src_h = base.height as usize;
    if src_w == 0 || src_h == 0 || dx == 0 {
        return empty_glyph();
    }
    let Some(src_len) = src_w.checked_mul(src_h) else {
        return empty_glyph();
    };
    if base.bitmap.len() < src_len {
        return empty_glyph();
    }
    let Some(out_w) = src_w.checked_add(dx).filter(|&w| w <= u16::MAX as usize) else {
        return empty_glyph();
    };
    let Some(out_len) = out_w.checked_mul(src_h) else {
        return empty_glyph();
    };

    let mut bitmap = vec![0u8; out_len];
    for row in 0..src_h {
        let src_row = &base.bitmap[row * src_w..(row + 1) * src_w];
        let dst_row = &mut bitmap[row * out_w..(row + 1) * out_w];
        for (col, dst) in dst_row.iter_mut().enumerate() {
            let a1 = if col < src_w { src_row[col] } else { 0 };
            let a2 = if col >= dx { src_row[col - dx] } else { 0 };
            *dst = porter_duff_over_alpha(a1, a2);
        }
    }

    RasterizedGlyph {
        xmin: base.xmin,
        ymin: base.ymin,
        width: out_w as u16,
        height: base.height,
        bitmap: bitmap.into_boxed_slice(),
    }
}

#[inline(always)]
const fn porter_duff_over_alpha(a1: u8, a2: u8) -> u8 {
    (a1 as u16 + a2 as u16 - fast_div255(a1 as u32 * a2 as u32) as u16) as u8
}

#[inline]
fn blit_glyph_clipped(
    canvas: &mut Canvas<'_>,
    cell_x: usize,
    cell_y: usize,
    baseline: isize,
    glyph: &RasterizedGlyph,
    fg: Rgb,
    solid_bg: Option<Rgb>,
    style: GlyphStyle,
    clip: (usize, usize, usize, usize),
) {
    if glyph.width == 0 || glyph.height == 0 {
        return;
    }
    let bmp_w = glyph.width as usize;
    let bmp_h = glyph.height as usize;
    let x0 = (cell_x as isize).saturating_add(glyph.xmin as isize);
    let y0 = (cell_y as isize)
        .saturating_add(baseline)
        .saturating_sub(bmp_h as isize)
        .saturating_sub(glyph.ymin as isize);
    let (cx0, cy0, cx1, cy1) = clip;

    if style.italic {
        if let Some(bg) = solid_bg {
            canvas.blend_bitmap_italic_clipped_solid_bg(
                x0,
                y0,
                bmp_w,
                bmp_h,
                &glyph.bitmap,
                fg,
                bg,
                cx0,
                cy0,
                cx1,
                cy1,
            );
        } else {
            canvas.blend_bitmap_italic_clipped(
                x0,
                y0,
                bmp_w,
                bmp_h,
                &glyph.bitmap,
                fg,
                cx0,
                cy0,
                cx1,
                cy1,
            );
        }
        if style.bold {
            let dx = style.bold_dx.max(1) as isize;
            // Second pass must read framebuffer output from pass 1 (never solid_bg).
            canvas.blend_bitmap_italic_clipped(
                x0.saturating_add(dx),
                y0,
                bmp_w,
                bmp_h,
                &glyph.bitmap,
                fg,
                cx0,
                cy0,
                cx1,
                cy1,
            );
        }
    } else {
        if let Some(bg) = solid_bg {
            canvas.blend_bitmap_clipped_solid_bg(
                x0,
                y0,
                bmp_w,
                bmp_h,
                &glyph.bitmap,
                fg,
                bg,
                cx0,
                cy0,
                cx1,
                cy1,
            );
        } else {
            canvas.blend_bitmap_clipped(
                x0,
                y0,
                bmp_w,
                bmp_h,
                &glyph.bitmap,
                fg,
                cx0,
                cy0,
                cx1,
                cy1,
            );
        }
        if style.bold {
            let dx = style.bold_dx.max(1) as isize;
            // Second pass must read framebuffer output from pass 1 (never solid_bg).
            canvas.blend_bitmap_clipped(
                x0.saturating_add(dx),
                y0,
                bmp_w,
                bmp_h,
                &glyph.bitmap,
                fg,
                cx0,
                cy0,
                cx1,
                cy1,
            );
        }
    }
}

fn ensure_primary_face<'a, 'b>(
    slot: &'b mut Option<Face<'a>>,
    primary_bytes: &'a [u8],
) -> Option<&'b Face<'a>> {
    if slot.is_none() {
        *slot = Face::parse(primary_bytes, 0).ok();
    }
    slot.as_ref()
}

fn ensure_fallback_face<'a, 'b>(
    slot: &'b mut Option<Face<'a>>,
    fallback: &'a OnceCell<Option<MappedFont>>,
) -> Option<&'b Face<'a>> {
    if slot.is_none() {
        let mapped = fallback.get_or_init(|| {
            MappedFont::open(FALLBACK_FONT_PATH)
                .filter(|m| Face::parse(m.as_bytes(), 0).is_ok())
        });
        if let Some(fb_mapped) = mapped {
            *slot = Face::parse(fb_mapped.as_bytes(), 0).ok();
        }
    }
    slot.as_ref()
}

fn compute_metrics_from_face(face: &Face<'_>, px: f32) -> (usize, usize, isize) {
    if !px.is_finite() || px <= 0.0 {
        return (9, 18, 14);
    }
    let upem = face.units_per_em().max(1) as f32;
    let scale = px / upem;

    let m_id = face.glyph_index('M').unwrap_or(GlyphId(0));
    let adv = face
        .glyph_hor_advance(m_id)
        .unwrap_or(face.units_per_em() / 2) as f32
        * scale;
    let cell_w = (adv.round() as usize).clamp(4, 512);

    let ascent = face.ascender() as f32 * scale;
    let descent = face.descender() as f32 * scale;
    let gap = face.line_gap() as f32 * scale;
    let cell_h = ((ascent - descent + gap).ceil().max(px) as usize).clamp(8, 512);
    let baseline = (ascent.ceil() as isize).clamp(0, cell_h as isize);

    (cell_w, cell_h, baseline)
}

fn compute_face_metrics(font_bytes: &[u8], px: f32) -> (usize, usize, isize) {
    if !px.is_finite() || px <= 0.0 {
        return (9, 18, 14);
    }
    let Ok(face) = Face::parse(font_bytes, 0) else {
        return (9, 18, 14);
    };
    compute_metrics_from_face(&face, px)
}

fn rasterize_with_face<'a>(
    primary: Option<&Face<'a>>,
    fallback: &'a OnceCell<Option<MappedFont>>,
    fallback_face: &mut Option<Face<'a>>,
    ch: char,
    px: f32,
) -> RasterizedGlyph {
    if let Some(face) = primary {
        if let Some(gid) = face.glyph_index(ch) {
            return rasterize_glyph(face, gid, px);
        }
    }

    if let Some(fb_face) = ensure_fallback_face(fallback_face, fallback) {
        if let Some(gid) = fb_face.glyph_index(ch) {
            return rasterize_glyph(fb_face, gid, px);
        }
    }

    if let Some(face) = primary {
        return rasterize_glyph(face, GlyphId(0), px);
    }

    empty_glyph()
}

fn is_fallback_font_path(path: &str) -> bool {
    Path::new(path) == Path::new(FALLBACK_FONT_PATH)
}

fn load_primary_font(config_font_path: Option<&str>) -> Result<(MappedFont, bool), String> {
    if let Ok(custom) = env::var("NIRI_TERM_FONT") {
        if let Some(mapped) = MappedFont::open(&custom) {
            return Ok((mapped, is_fallback_font_path(&custom)));
        }
    }

    if let Some(cfg_path) = config_font_path {
        return MappedFont::open(cfg_path)
            .map(|mapped| (mapped, is_fallback_font_path(cfg_path)))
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
            return Ok((mapped, is_fallback_font_path(path)));
        }
    }

    if let Some(fc_match) = FC_MATCH_PATHS.iter().copied().find(|p| Path::new(p).is_file()) {
        if let Some(stdout) = run_command_bounded_stdout(
            fc_match,
            &["-f", "%{file}", "monospace"],
            FC_MATCH_MAX_OUTPUT_BYTES,
            FC_MATCH_TIMEOUT,
        ) {
            let path = String::from_utf8_lossy(&stdout);
            let trimmed = path.trim();
            if !trimmed.is_empty() {
                if let Some(mapped) = MappedFont::open(trimmed) {
                    return Ok((mapped, is_fallback_font_path(trimmed)));
                }
            }
        }
    }

    Err("Could not locate any monospace TTF font on the system".to_string())
}

/// Runs `program` with `args`, stripping startup-notification env vars, reading stdout
/// non-blockingly up to `max_bytes` within `timeout`, and killing/reaping the child if
/// the output cap or deadline is exceeded.
fn run_command_bounded_stdout(
    program: &str,
    args: &[&str],
    max_bytes: usize,
    timeout: Duration,
) -> Option<Vec<u8>> {
    let mut child = Command::new(program)
        .args(args)
        .env_remove("XDG_ACTIVATION_TOKEN")
        .env_remove("DESKTOP_STARTUP_ID")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;

    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };

    if crate::pty::set_nonblocking(stdout.as_fd()).is_err() {
        drop(stdout);
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }

    let deadline = Instant::now() + timeout;
    let mut out = Vec::new();
    let mut chunk = [0u8; 512];
    loop {
        match stdout.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if out.len().saturating_add(n) > max_bytes {
                    drop(stdout);
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                out.extend_from_slice(&chunk[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let now = Instant::now();
                if now >= deadline {
                    drop(stdout);
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                let remaining = deadline.saturating_duration_since(now);
                thread::sleep(FC_MATCH_POLL_INTERVAL.min(remaining));
            }
            Err(_) => {
                drop(stdout);
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    drop(stdout);

    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                let remaining = deadline.saturating_duration_since(now);
                thread::sleep(FC_MATCH_POLL_INTERVAL.min(remaining));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };

    if status.success() {
        Some(out)
    } else {
        None
    }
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
        let center_idx = (o.height as usize / 2) * (o.width as usize) + (o.width as usize / 2);
        assert_eq!(o.bitmap[center_idx], 0, "expected hollow counter inside 'O'");
        assert!(
            o.bitmap.iter().any(|&a| a > 200),
            "expected opaque stroke on 'O'"
        );
    }

    #[test]
    fn fractional_scale_120_updates_metrics_and_clamps_bounds() {
        let mut renderer = FontRenderer::new(16.0).expect("init font");
        let w1 = renderer.cell_width;
        let h1 = renderer.cell_height;

        renderer.set_scale_120(180); // 1.5x
        assert!(renderer.cell_width > w1);
        assert!(renderer.cell_height > h1);

        renderer.set_scale_120(240); // 2.0x
        assert!(renderer.cell_height >= h1 * 2 - 2);

        // Below 120 clamps to 120 (1.0x)
        renderer.set_scale_120(60);
        assert_eq!(renderer.scale_120, 120);
        assert_eq!(renderer.cell_width, w1);
        assert_eq!(renderer.cell_height, h1);

        // Above 960 clamps to 960 (8.0x)
        renderer.set_scale_120(5000);
        assert_eq!(renderer.scale_120, 960);
    }

    #[test]
    fn ascii_grid_cache_bypasses_hashmap_and_clears_on_scale_change() {
        let mut renderer = FontRenderer::new(16.0).expect("init font");
        let mut raw = vec![0u8; 32 * 32 * 4];
        let mut canvas = Canvas::new(&mut raw, 32, 32);

        renderer.draw_grid_char(&mut canvas, 0, 0, 'A', Rgb(0xFF, 0xFF, 0xFF));
        assert!(
            renderer.ascii_cache[('A' as usize) - ASCII_FIRST].is_some(),
            "printable ASCII must populate direct-indexed table"
        );
        assert!(
            renderer.hot_cache.is_empty(),
            "printable ASCII grid draws must not touch HashMap"
        );

        // Non-ASCII grid char goes into 2-gen HashMap
        renderer.draw_grid_char(&mut canvas, 0, 0, 'é', Rgb(0xFF, 0xFF, 0xFF));
        assert_eq!(renderer.hot_cache.len(), 1);

        // Scale change clears caches and frees HashMap bucket allocations
        renderer.set_scale_120(180);
        assert!(renderer.ascii_cache[('A' as usize) - ASCII_FIRST].is_none());
        assert!(renderer.hot_cache.is_empty());
        assert_eq!(renderer.hot_cache.capacity(), 0);
        assert_eq!(renderer.cold_cache.capacity(), 0);
        assert_eq!(renderer.hot_bytes, 0);
        assert_eq!(renderer.cold_bytes, 0);
    }

    #[test]
    fn two_gen_byte_budgeted_cache_rotates_promotes_and_enforces_ceiling() {
        let mut renderer = FontRenderer::new(16.0).expect("init font");
        // Small budget so a handful of glyphs triggers hot -> cold rotation cleanly
        renderer.max_cache_bytes = 1200;

        let sample_chars = ['A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L'];
        for &ch in &sample_chars[..6] {
            let _ = renderer.glyph_at(ch, 20.0);
        }
        assert!(
            !renderer.cold_cache.is_empty(),
            "expected hot -> cold rotation once half-budget exceeded"
        );
        assert!(
            renderer.hot_bytes + renderer.cold_bytes <= renderer.max_cache_bytes + 512,
            "byte budget should bound combined generations (hot={}, cold={})",
            renderer.hot_bytes,
            renderer.cold_bytes
        );

        // Pick a glyph currently in cold_cache and verify accessing it promotes it back to hot_cache
        let cold_key = *renderer
            .cold_cache
            .keys()
            .next()
            .expect("at least one cold glyph");
        let _ = renderer.glyph_at(cold_key.0, 20.0);
        assert!(
            renderer.hot_cache.contains_key(&cold_key),
            "accessing cold glyph must promote it to hot generation"
        );
        assert!(
            !renderer.cold_cache.contains_key(&cold_key),
            "promoted glyph must be removed from cold generation"
        );

        // Keep inserting more glyphs to verify old cold entries are evicted without clearing hot
        for &ch in &sample_chars[6..] {
            let _ = renderer.glyph_at(ch, 20.0);
        }
        assert!(
            renderer.hot_bytes <= renderer.max_cache_bytes / 2 + 512
                && renderer.cold_bytes <= renderer.max_cache_bytes / 2 + 512,
            "both generations stay bounded under continuous churn"
        );
    }

    #[test]
    fn compute_face_metrics_clamps_extreme_cell_dimensions() {
        let renderer = FontRenderer::new(16.0).expect("init font");
        let bytes = renderer.primary.as_bytes();

        let (tiny_w, tiny_h, tiny_base) = compute_face_metrics(bytes, 0.1);
        assert_eq!(tiny_w, 4);
        assert_eq!(tiny_h, 8);
        assert!((0..=tiny_h as isize).contains(&tiny_base));

        let (huge_w, huge_h, huge_base) = compute_face_metrics(bytes, 10_000.0);
        assert_eq!(huge_w, 512);
        assert_eq!(huge_h, 512);
        assert!(
            (0..=huge_h as isize).contains(&huge_base),
            "baseline must be clamped within 0..=cell_h, got {huge_base}"
        );

        let (max_w, max_h, max_base) = compute_face_metrics(bytes, f32::MAX);
        assert_eq!(max_w, 512);
        assert_eq!(max_h, 512);
        assert!((0..=max_h as isize).contains(&max_base));
    }

    #[test]
    fn compute_face_metrics_rejects_non_finite_and_non_positive_px() {
        let renderer = FontRenderer::new(16.0).expect("init font");
        let bytes = renderer.primary.as_bytes();

        for bad_px in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -1.0] {
            assert_eq!(
                compute_face_metrics(bytes, bad_px),
                (9, 18, 14),
                "expected fallback metrics for px={bad_px}"
            );
        }
    }

    #[test]
    fn blit_glyph_saturates_extreme_coordinates_without_panic() {
        let mut raw = vec![0u8; 8 * 8 * 4];
        let mut canvas = Canvas::new(&mut raw, 8, 8);
        let glyph = RasterizedGlyph {
            xmin: i16::MAX,
            ymin: i16::MIN,
            width: 2,
            height: 2,
            bitmap: vec![255u8; 4].into_boxed_slice(),
        };
        let style = GlyphStyle {
            bold: true,
            italic: true,
            bold_dx: usize::MAX / 2,
        };
        blit_glyph(&mut canvas, isize::MAX as usize, isize::MAX as usize, isize::MAX, &glyph, Rgb(255, 255, 255), style);
        blit_glyph(
            &mut canvas,
            isize::MAX as usize,
            0,
            isize::MIN,
            &glyph,
            Rgb(255, 255, 255),
            GlyphStyle {
                bold: true,
                italic: false,
                bold_dx: 2,
            },
        );
    }

    #[test]
    fn fc_match_paths_are_fixed_absolute_paths() {
        assert!(!FC_MATCH_PATHS.is_empty());
        for path in FC_MATCH_PATHS {
            assert!(
                Path::new(path).is_absolute(),
                "fc-match candidate must be an absolute path: {path}"
            );
        }
    }

    #[test]
    fn run_command_bounded_stdout_reads_output_and_enforces_cap_and_timeout() {
        // Normal bounded output succeeds.
        let out = run_command_bounded_stdout(
            "/bin/sh",
            &["-c", "printf '/usr/share/fonts/test.ttf\n'"],
            64,
            Duration::from_secs(2),
        )
        .expect("bounded stdout read should succeed");
        assert_eq!(out, b"/usr/share/fonts/test.ttf\n");

        // Output exceeding max_bytes is rejected cleanly.
        let over = run_command_bounded_stdout(
            "/bin/sh",
            &["-c", "printf '0123456789abcdef'"],
            8,
            Duration::from_secs(2),
        );
        assert_eq!(over, None, "output exceeding cap must return None");

        // Non-zero exit status returns None.
        let failed = run_command_bounded_stdout(
            "/bin/sh",
            &["-c", "printf '/tmp/font.ttf'; exit 1"],
            64,
            Duration::from_secs(2),
        );
        assert_eq!(failed, None, "non-zero exit must return None");

        // Hanging process with stdout open is killed at deadline.
        let start = Instant::now();
        let timed_out = run_command_bounded_stdout(
            "/bin/sh",
            &["-c", "exec sleep 5"],
            64,
            Duration::from_millis(120),
        );
        assert_eq!(timed_out, None, "timed out child must return None");
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "timeout kill took too long: {:?}",
            start.elapsed()
        );

        // Hanging process that closes stdout early is also killed at deadline.
        let start_closed = Instant::now();
        let closed_out = run_command_bounded_stdout(
            "/bin/sh",
            &["-c", "exec >&-; exec sleep 5"],
            64,
            Duration::from_millis(120),
        );
        assert_eq!(
            closed_out, None,
            "child that closes stdout and hangs must return None"
        );
        assert!(
            start_closed.elapsed() < Duration::from_secs(2),
            "closed-stdout timeout kill took too long: {:?}",
            start_closed.elapsed()
        );
    }

    #[test]
    fn with_font_populates_initial_metrics_cache_on_startup() {
        let renderer = FontRenderer::new(15.0).expect("init font");
        assert_eq!(
            renderer.metrics_cache.get(&px_key(15.0)),
            Some(&(renderer.cell_width, renderer.cell_height, renderer.baseline))
        );
    }

    #[test]
    fn empty_glyph_overhead_enforces_cache_budget() {
        let mut renderer = FontRenderer::new(16.0).expect("init font");
        renderer.max_cache_bytes = 512;
        assert_eq!(
            glyph_bytes(&empty_glyph()),
            size_of::<RasterizedGlyph>() + HASHMAP_ENTRY_OVERHEAD_BYTES
        );

        // Insert many zero-bitmap glyphs directly via insert_hot and confirm budget rotation caps memory.
        for code in 0xE000u32..0xE040u32 {
            if let Some(ch) = char::from_u32(code) {
                insert_hot(
                    &mut renderer.hot_cache,
                    &mut renderer.cold_cache,
                    &mut renderer.hot_bytes,
                    &mut renderer.cold_bytes,
                    renderer.max_cache_bytes,
                    (ch, px_key(16.0)),
                    empty_glyph(),
                );
            }
        }
        assert!(
            !renderer.cold_cache.is_empty(),
            "empty glyphs must still trigger hot -> cold rotation"
        );
        assert!(
            renderer.hot_bytes + renderer.cold_bytes <= renderer.max_cache_bytes + 128,
            "combined byte accounting must stay bounded for empty glyphs (hot={}, cold={})",
            renderer.hot_bytes,
            renderer.cold_bytes
        );
    }

    #[test]
    fn glyph_batch_caches_primary_face_and_draws_metrics_chars() {
        let mut renderer = FontRenderer::new(15.0).expect("init font");
        let mut raw = vec![0u8; 64 * 32 * 4];
        let mut canvas = Canvas::new(&mut raw, 64, 32);
        let (_, _, baseline) = renderer.metrics_for_px(13.5);

        {
            let mut batch = renderer.begin_frame();
            assert!(batch.primary_face.is_none());
            assert!(batch.fallback_face.is_none());
            batch.draw_char_with_metrics(
                &mut canvas,
                0,
                0,
                baseline,
                13.5,
                'A',
                Rgb(0xFF, 0xFF, 0xFF),
            );
            assert!(
                batch.primary_face.is_some(),
                "first cache miss must lazily parse primary_face"
            );
            // Second draw of same glyph hits hot_cache single-lookup fast path cleanly.
            batch.draw_char_with_metrics(
                &mut canvas,
                10,
                0,
                baseline,
                13.5,
                'A',
                Rgb(0xFF, 0xFF, 0xFF),
            );
        }
        assert!(renderer.hot_cache.contains_key(&('A', px_key(13.5))));
    }

    #[test]
    fn ascii_bold_cache_is_lazy_dilates_exact_porter_duff_and_clears_on_dx_or_scale() {
        assert_eq!(
            size_of::<Option<Box<[Option<RasterizedGlyph>; ASCII_COUNT]>>>(),
            size_of::<usize>(),
            "lazy ascii_bold_cache must be niche-optimized to one pointer when empty"
        );

        // Exhaustively verify Porter-Duff Over alpha across all 256x256 pairs.
        for a1 in 0u8..=255 {
            for a2 in 0u8..=255 {
                let out = porter_duff_over_alpha(a1, a2);
                if a1 == 0 {
                    assert_eq!(out, a2);
                } else if a2 == 0 {
                    assert_eq!(out, a1);
                } else if a1 == 255 || a2 == 255 {
                    assert_eq!(out, 255);
                } else {
                    assert!(out >= a1.max(a2));
                }
            }
        }

        let mut renderer = FontRenderer::new(16.0).expect("init font");
        assert!(
            renderer.ascii_bold_cache.is_none(),
            "ascii_bold_cache must remain unallocated until first bold ASCII char"
        );

        let cell_w = renderer.cell_width;
        let cell_h = renderer.cell_height;
        let mut raw = vec![0u8; 64 * 64 * 4];
        let mut canvas = Canvas::new(&mut raw, 64, 64);
        let bg = Rgb(0x1E, 0x1E, 0x2E);
        let fg = Rgb(0xCD, 0xD6, 0xF4);
        canvas.clear(bg);

        // Normal and italic ASCII must NOT allocate ascii_bold_cache.
        {
            let mut batch = renderer.begin_frame();
            assert_eq!(batch.px_key, px_key(16.0));
            batch.draw_grid_char_styled(
                &mut canvas,
                0,
                0,
                cell_w,
                cell_h,
                'H',
                fg,
                Some(bg),
                GlyphStyle::default(),
            );
            batch.draw_grid_char_styled(
                &mut canvas,
                cell_w,
                0,
                cell_w,
                cell_h,
                'H',
                fg,
                Some(bg),
                GlyphStyle {
                    bold: false,
                    italic: true,
                    bold_dx: 1,
                },
            );
        }
        assert!(renderer.ascii_bold_cache.is_none());

        // Bold non-italic ASCII populates ascii_bold_cache with exact Porter-Duff dilation.
        {
            let mut batch = renderer.begin_frame();
            batch.draw_grid_char_styled(
                &mut canvas,
                cell_w * 2,
                0,
                cell_w,
                cell_h,
                'H',
                fg,
                Some(bg),
                GlyphStyle {
                    bold: true,
                    italic: false,
                    bold_dx: 1,
                },
            );
        }
        let idx = ('H' as usize) - ASCII_FIRST;
        let base_w = {
            let base = renderer.ascii_cache[idx].as_ref().expect("base 'H' cached");
            let bold_table = renderer
                .ascii_bold_cache
                .as_ref()
                .expect("ascii_bold_cache lazily populated");
            let dilated = bold_table[idx].as_ref().expect("bold 'H' cached");
            assert_eq!(renderer.ascii_bold_dx, 1);
            assert_eq!(dilated.width, base.width + 1);
            assert_eq!(dilated.height, base.height);
            assert_eq!(dilated.xmin, base.xmin);
            assert_eq!(dilated.ymin, base.ymin);
            let sw = base.width as usize;
            let dw = dilated.width as usize;
            for row in 0..base.height as usize {
                for col in 0..dw {
                    let a1 = if col < sw { base.bitmap[row * sw + col] } else { 0 };
                    let a2 = if col >= 1 { base.bitmap[row * sw + col - 1] } else { 0 };
                    assert_eq!(
                        dilated.bitmap[row * dw + col],
                        porter_duff_over_alpha(a1, a2),
                        "dilation mismatch at ({col},{row})"
                    );
                }
            }
            base.width
        };

        // Changing bold_dx invalidates and rebuilds with the new dilation width.
        {
            let mut batch = renderer.begin_frame();
            batch.draw_grid_char_styled(
                &mut canvas,
                cell_w * 3,
                0,
                cell_w,
                cell_h,
                'H',
                fg,
                Some(bg),
                GlyphStyle {
                    bold: true,
                    italic: false,
                    bold_dx: 2,
                },
            );
        }
        assert_eq!(renderer.ascii_bold_dx, 2);
        let dilated2 = renderer
            .ascii_bold_cache
            .as_ref()
            .expect("rebuilt bold table")[idx]
            .as_ref()
            .expect("bold 'H' at dx=2");
        assert_eq!(dilated2.width, base_w + 2);

        // Scale change frees ascii_bold_cache back to None.
        renderer.set_scale_120(180);
        assert!(renderer.ascii_bold_cache.is_none());
        assert_eq!(renderer.ascii_bold_dx, 0);
    }

    #[test]
    fn set_base_px_returns_true_only_when_changed() {
        let mut renderer = FontRenderer::new(15.0).expect("init font");
        assert!(!renderer.set_base_px(15.0));
        assert!(!renderer.set_base_px(15.05));
        assert!(!renderer.set_base_px(f32::NAN));
        assert!(!renderer.set_base_px(f32::INFINITY));
        assert!(!renderer.set_base_px(0.0));
        assert!(!renderer.set_base_px(-12.0));
        assert_eq!(renderer.base_px(), 15.0);

        assert!(renderer.set_base_px(18.0));
        assert_eq!(renderer.base_px(), 18.0);
        assert!(!renderer.set_base_px(18.0));
    }

    #[test]
    fn fallback_font_path_detection_skips_duplicate_open() {
        assert!(is_fallback_font_path(FALLBACK_FONT_PATH));
        assert!(!is_fallback_font_path("/usr/share/fonts/TTF/DejaVuSansMono.ttf"));

        if Path::new(FALLBACK_FONT_PATH).is_file() {
            let renderer = FontRenderer::with_font(15.0, Some(FALLBACK_FONT_PATH))
                .expect("open fallback font as primary");
            assert!(
                matches!(renderer.fallback.get(), Some(None)),
                "when primary equals FALLBACK_FONT_PATH, fallback OnceCell must be pre-set to None"
            );
        }
    }
}
