use ttf_parser::{Face, GlyphId, OutlineBuilder};

const MAX_GLYPH_DIM: usize = 512;
const MAX_FLATTEN_DEPTH: u8 = 8;

/// Rasterized glyph metrics and compact 8-bit coverage mask produced lazily on demand.
pub struct RasterizedGlyph {
    pub xmin: i32,
    pub ymin: i32,
    pub width: usize,
    pub height: usize,
    pub bitmap: Box<[u8]>,
}

#[derive(Clone, Copy)]
struct Pt {
    x: f32,
    y: f32,
}

impl Pt {
    fn midpoint(self, other: Self) -> Self {
        Self {
            x: 0.5 * (self.x + other.x),
            y: 0.5 * (self.y + other.y),
        }
    }
}

/// Rasterizes a single `GlyphId` from `face` at pixel size `px` using exact analytic area coverage.
pub fn rasterize_glyph(face: &Face<'_>, glyph_id: GlyphId, px: f32) -> RasterizedGlyph {
    let upem = face.units_per_em().max(1) as f32;
    let scale = px / upem;

    let Some(bbox) = face.glyph_bounding_box(glyph_id) else {
        return empty_glyph();
    };

    let x_min_px = (bbox.x_min as f32 * scale).floor();
    let x_max_px = (bbox.x_max as f32 * scale).ceil();
    let y_min_px = (bbox.y_min as f32 * scale).floor();
    let y_max_px = (bbox.y_max as f32 * scale).ceil();

    let width = (x_max_px - x_min_px).max(0.0) as usize;
    let height = (y_max_px - y_min_px).max(0.0) as usize;
    if width == 0 || height == 0 || width > MAX_GLYPH_DIM || height > MAX_GLYPH_DIM {
        return empty_glyph();
    }

    let mut builder = CoverageBuilder::new(width, height, scale, x_min_px, y_max_px);
    if face.outline_glyph(glyph_id, &mut builder).is_none() {
        return empty_glyph();
    }

    RasterizedGlyph {
        xmin: x_min_px as i32,
        ymin: y_min_px as i32,
        width,
        height,
        bitmap: builder.into_bitmap(),
    }
}

pub(crate) fn empty_glyph() -> RasterizedGlyph {
    RasterizedGlyph {
        xmin: 0,
        ymin: 0,
        width: 0,
        height: 0,
        bitmap: Box::default(),
    }
}

struct CoverageBuilder {
    width: usize,
    height: usize,
    stride: usize,
    scale: f32,
    x_min_px: f32,
    y_max_px: f32,
    start: Pt,
    curr: Pt,
    accum: Vec<f32>,
}

impl CoverageBuilder {
    fn new(width: usize, height: usize, scale: f32, x_min_px: f32, y_max_px: f32) -> Self {
        let stride = width + 1;
        Self {
            width,
            height,
            stride,
            scale,
            x_min_px,
            y_max_px,
            start: Pt { x: 0.0, y: 0.0 },
            curr: Pt { x: 0.0, y: 0.0 },
            accum: vec![0.0; stride * height],
        }
    }

    fn map(&self, fx: f32, fy: f32) -> Pt {
        Pt {
            x: fx * self.scale - self.x_min_px,
            y: self.y_max_px - fy * self.scale,
        }
    }

    fn add_line(&mut self, p0: Pt, p1: Pt) {
        if (p1.y - p0.y).abs() < 1e-6 {
            return;
        }
        let (dir, xa, ya, xb, yb) = if p0.y < p1.y {
            (1.0f32, p0.x, p0.y, p1.x, p1.y)
        } else {
            (-1.0f32, p1.x, p1.y, p0.x, p0.y)
        };

        let h_f = self.height as f32;
        let w_f = self.width as f32;
        let y_start = ya.max(0.0);
        let y_end = yb.min(h_f);
        if y_start >= y_end {
            return;
        }

        let dx_dy = (xb - xa) / (yb - ya);
        let first_row = y_start.floor() as usize;
        let last_row = (y_end.ceil() as usize).min(self.height);

        for row in first_row..last_row {
            let ry0 = y_start.max(row as f32);
            let ry1 = y_end.min((row + 1) as f32);
            let dy = (ry1 - ry0) * dir;
            if dy.abs() < 1e-7 {
                continue;
            }

            let sx0 = (xa + (ry0 - ya) * dx_dy).clamp(0.0, w_f);
            let sx1 = (xa + (ry1 - ya) * dx_dy).clamp(0.0, w_f);
            let (x_left, x_right) = if sx0 <= sx1 { (sx0, sx1) } else { (sx1, sx0) };

            let c0 = (x_left.floor() as usize).min(self.width - 1);
            let c1 = (x_right.floor() as usize).min(self.width - 1);
            let row_base = row * self.stride;

            if c0 == c1 || (x_right - x_left) < 1e-6 {
                let x_mid = (0.5 * (x_left + x_right) - c0 as f32).clamp(0.0, 1.0);
                self.accum[row_base + c0] += dy * (1.0 - x_mid);
                self.accum[row_base + c0 + 1] += dy * x_mid;
            } else {
                let inv_span = 1.0 / (x_right - x_left);
                for c in c0..=c1 {
                    let xl = x_left.max(c as f32);
                    let xr = x_right.min((c + 1) as f32);
                    if xr <= xl {
                        continue;
                    }
                    let sub_dy = dy * (xr - xl) * inv_span;
                    let x_mid = (0.5 * (xl + xr) - c as f32).clamp(0.0, 1.0);
                    self.accum[row_base + c] += sub_dy * (1.0 - x_mid);
                    self.accum[row_base + c + 1] += sub_dy * x_mid;
                }
            }
        }
    }

    fn flatten_quad(&mut self, p0: Pt, p1: Pt, p2: Pt, depth: u8) {
        let dx = p0.x + p2.x - 2.0 * p1.x;
        let dy = p0.y + p2.y - 2.0 * p1.y;
        if depth == 0 || (dx * dx + dy * dy) <= 0.25 {
            self.add_line(p0, p2);
            return;
        }
        let q0 = p0.midpoint(p1);
        let q1 = p1.midpoint(p2);
        let mid = q0.midpoint(q1);
        self.flatten_quad(p0, q0, mid, depth - 1);
        self.flatten_quad(mid, q1, p2, depth - 1);
    }

    fn flatten_cubic(&mut self, p0: Pt, p1: Pt, p2: Pt, p3: Pt, depth: u8) {
        let dx1 = 3.0 * p1.x - 2.0 * p0.x - p3.x;
        let dy1 = 3.0 * p1.y - 2.0 * p0.y - p3.y;
        let dx2 = 3.0 * p2.x - p0.x - 2.0 * p3.x;
        let dy2 = 3.0 * p2.y - p0.y - 2.0 * p3.y;
        let err_sq = (dx1 * dx1).max(dx2 * dx2) + (dy1 * dy1).max(dy2 * dy2);
        if depth == 0 || err_sq <= 0.36 {
            self.add_line(p0, p3);
            return;
        }
        let p01 = p0.midpoint(p1);
        let p12 = p1.midpoint(p2);
        let p23 = p2.midpoint(p3);
        let p012 = p01.midpoint(p12);
        let p123 = p12.midpoint(p23);
        let mid = p012.midpoint(p123);
        self.flatten_cubic(p0, p01, p012, mid, depth - 1);
        self.flatten_cubic(mid, p123, p23, p3, depth - 1);
    }

    fn into_bitmap(self) -> Box<[u8]> {
        let mut out = vec![0u8; self.width * self.height];
        for row in 0..self.height {
            let mut acc = 0.0f32;
            let row_base = row * self.stride;
            let out_base = row * self.width;
            for col in 0..self.width {
                acc += self.accum[row_base + col];
                let coverage = acc.abs().min(1.0);
                out[out_base + col] = (coverage * 255.0 + 0.5) as u8;
            }
        }
        out.into_boxed_slice()
    }
}

impl OutlineBuilder for CoverageBuilder {
    fn move_to(&mut self, x: f32, y: f32) {
        let pt = self.map(x, y);
        self.start = pt;
        self.curr = pt;
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let next = self.map(x, y);
        self.add_line(self.curr, next);
        self.curr = next;
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let p1 = self.map(x1, y1);
        let p2 = self.map(x, y);
        self.flatten_quad(self.curr, p1, p2, MAX_FLATTEN_DEPTH);
        self.curr = p2;
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let p1 = self.map(x1, y1);
        let p2 = self.map(x2, y2);
        let p3 = self.map(x, y);
        self.flatten_cubic(self.curr, p1, p2, p3, MAX_FLATTEN_DEPTH);
        self.curr = p3;
    }

    fn close(&mut self) {
        if (self.curr.x - self.start.x).abs() > 1e-6
            || (self.curr.y - self.start.y).abs() > 1e-6
        {
            self.add_line(self.curr, self.start);
            self.curr = self.start;
        }
    }
}
