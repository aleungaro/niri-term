use std::time::{Duration, Instant};

use smithay_client_toolkit::{
    reexports::client::protocol::wl_pointer,
    seat::pointer::AxisScroll,
};

use crate::clipboard::{GridPoint, Selection};
use crate::render::topbar::TOPBAR_HEIGHT_LOGICAL;
use crate::term::Terminal;

use super::MAX_SCALE_FACTOR;

const DOUBLE_CLICK_MS: u64 = 350;
pub const WHEEL_LINES_PER_NOTCH: isize = 3;

/// Computed scroll step from a Wayland pointer axis frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct ScrollDelta {
    pub wheel_notches: isize,
    pub smooth_lines: isize,
}

/// Encapsulates Wayland pointer handle, cursor coordinates, selection drag, and scroll accumulators.
#[derive(Default)]
pub struct PointerState {
    pub pointer: Option<wl_pointer::WlPointer>,
    pub pos: (f64, f64),
    selecting: bool,
    last_click: Option<(Instant, usize, usize)>,
    scroll_px_accum: f64,
    scroll_v120_accum: i32,
}

impl PointerState {
    pub fn cancel_drag(&mut self) {
        self.selecting = false;
    }

    pub fn grid_cell(
        &self,
        scale_factor: i32,
        padding_logical: usize,
        cell_width: usize,
        cell_height: usize,
        cols: usize,
        rows: usize,
    ) -> (usize, usize) {
        let scale = scale_factor.clamp(1, MAX_SCALE_FACTOR) as f64;
        let px = (self.pos.0 * scale).max(0.0) as usize;
        let py = (self.pos.1 * scale).max(0.0) as usize;

        let origin_x = padding_logical * (scale as usize);
        let origin_y = (TOPBAR_HEIGHT_LOGICAL + padding_logical) * (scale as usize);

        let col = (px.saturating_sub(origin_x) / cell_width.max(1)).min(cols.saturating_sub(1));
        let row = (py.saturating_sub(origin_y) / cell_height.max(1)).min(rows.saturating_sub(1));
        (col, row)
    }

    pub fn begin_selection(&mut self, term: &mut Terminal, col: usize, screen_row: usize) {
        let now = Instant::now();
        if let Some((prev_time, prev_col, prev_row)) = self.last_click {
            if prev_col == col
                && prev_row == screen_row
                && now.saturating_duration_since(prev_time) <= Duration::from_millis(DOUBLE_CLICK_MS)
            {
                term.select_word_at(screen_row, col);
                self.selecting = false;
                self.last_click = None;
                return;
            }
        }

        self.last_click = Some((now, col, screen_row));
        let abs_row = term.screen_to_abs_row(screen_row);
        term.selection = Some(Selection::new(GridPoint { abs_row, col }));
        self.selecting = true;
    }

    pub fn update_selection(&self, term: &mut Terminal, col: usize, screen_row: usize) -> bool {
        if !self.selecting {
            return false;
        }
        let abs_row = term.screen_to_abs_row(screen_row);
        if let Some(ref mut sel) = term.selection {
            let next_end = GridPoint { abs_row, col };
            if sel.end != next_end {
                sel.end = next_end;
                return true;
            }
        }
        false
    }

    pub fn end_selection(&mut self, term: &mut Terminal) -> bool {
        if !self.selecting {
            return false;
        }
        self.selecting = false;
        if term.selection.is_some_and(|s| s.is_empty()) {
            term.selection = None;
            return true;
        }
        false
    }

    /// Accumulates discrete (`value120`/`discrete`) or smooth touchpad (`absolute`) vertical motion.
    pub fn accumulate_vertical_scroll(
        &mut self,
        vertical: AxisScroll,
        scale_factor: i32,
        cell_height: usize,
    ) -> ScrollDelta {
        let mut out = ScrollDelta::default();

        if vertical.value120 != 0 {
            self.scroll_px_accum = 0.0;
            self.scroll_v120_accum += vertical.value120;
            let ticks = self.scroll_v120_accum / 120;
            self.scroll_v120_accum %= 120;
            out.wheel_notches = -(ticks as isize);
        } else if vertical.discrete != 0 {
            self.scroll_px_accum = 0.0;
            out.wheel_notches = -(vertical.discrete as isize);
        } else if vertical.absolute.abs() > f64::EPSILON {
            let scale = scale_factor.clamp(1, MAX_SCALE_FACTOR) as f64;
            let cell_h = (cell_height.max(8)) as f64;
            self.scroll_px_accum += vertical.absolute * scale;
            let rows = (self.scroll_px_accum / cell_h).trunc() as isize;
            self.scroll_px_accum -= (rows as f64) * cell_h;
            out.smooth_lines = -rows;
        }

        if vertical.stop {
            self.scroll_px_accum = 0.0;
            self.scroll_v120_accum = 0;
        }

        out
    }
}
