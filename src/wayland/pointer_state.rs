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
        let abs_row = term.screen_to_abs_row(screen_row);
        if let Some((prev_time, prev_col, prev_abs_row)) = self.last_click {
            if prev_col == col
                && prev_abs_row == abs_row
                && now.saturating_duration_since(prev_time) <= Duration::from_millis(DOUBLE_CLICK_MS)
            {
                term.select_word_at(screen_row, col);
                self.selecting = false;
                self.last_click = None;
                return;
            }
        }

        self.last_click = Some((now, col, abs_row));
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
                sel.active = true;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_cell_accounts_for_hidpi_scale_topbar_and_clamping() {
        let mut ptr = PointerState::default();
        // Scale 2, padding 10 -> origin_x = 20, origin_y = (TOPBAR_HEIGHT_LOGICAL + 10) * 2
        let padding = 10usize;
        let scale = 2usize;
        let cell_w = 16usize;
        let cell_h = 32usize;
        // Logical position matching cell (col=3, row=2):
        // phys_x = 20 + 3*16 + 4 = 72 -> logical 36.0
        // phys_y = (TOPBAR_HEIGHT_LOGICAL + 10)*2 + 2*32 + 8
        let logical_x = (padding * scale + 3 * cell_w + 4) as f64 / (scale as f64);
        let logical_y =
            ((TOPBAR_HEIGHT_LOGICAL + padding) * scale + 2 * cell_h + 8) as f64 / (scale as f64);
        ptr.pos = (logical_x, logical_y);
        assert_eq!(ptr.grid_cell(2, padding, cell_w, cell_h, 80, 24), (3, 2));

        // Negative / above topbar clamps to (0, 0)
        ptr.pos = (-50.0, 0.0);
        assert_eq!(ptr.grid_cell(2, padding, cell_w, cell_h, 80, 24), (0, 0));

        // Beyond grid bounds clamps to (cols - 1, rows - 1)
        ptr.pos = (9999.0, 9999.0);
        assert_eq!(ptr.grid_cell(2, padding, cell_w, cell_h, 80, 24), (79, 23));
    }

    #[test]
    fn vertical_scroll_accumulates_value120_and_smooth_pixels() {
        let mut ptr = PointerState::default();

        // Two half-notch value120 ticks accumulate into one wheel notch (negative value120 = scroll up = +1).
        let d1 = ptr.accumulate_vertical_scroll(
            AxisScroll {
                value120: -60,
                ..AxisScroll::default()
            },
            1,
            20,
        );
        assert_eq!(d1.wheel_notches, 0);
        let d2 = ptr.accumulate_vertical_scroll(
            AxisScroll {
                value120: -60,
                ..AxisScroll::default()
            },
            1,
            20,
        );
        assert_eq!(d2.wheel_notches, 1);

        // Smooth touchpad motion scaled by HiDPI (scale 2, cell_h 20 -> 10 logical px per line).
        let s1 = ptr.accumulate_vertical_scroll(
            AxisScroll {
                absolute: 6.0,
                ..AxisScroll::default()
            },
            2,
            20,
        );
        assert_eq!(s1.smooth_lines, 0);
        let s2 = ptr.accumulate_vertical_scroll(
            AxisScroll {
                absolute: 6.0,
                ..AxisScroll::default()
            },
            2,
            20,
        );
        assert_eq!(s2.smooth_lines, -1);

        // Stop resets residual accumulators cleanly.
        let _ = ptr.accumulate_vertical_scroll(
            AxisScroll {
                absolute: 4.0,
                stop: true,
                ..AxisScroll::default()
            },
            2,
            20,
        );
        let s3 = ptr.accumulate_vertical_scroll(
            AxisScroll {
                absolute: 6.0,
                ..AxisScroll::default()
            },
            2,
            20,
        );
        assert_eq!(s3.smooth_lines, 0);
    }

    #[test]
    fn double_click_tracks_abs_row_across_scroll_and_selects_one_char_word() {
        let mut term = Terminal::new(20, 3);
        let mut parser = vte::Parser::new();
        parser.advance(&mut term, b"first a line\r\nsecond b line\r\nthird c line\r\nfourth d line");

        let mut ptr = PointerState::default();
        // Click on 'c' at (col=6, screen_row=1) when display_offset=0 (abs_row=2).
        ptr.begin_selection(&mut term, 6, 1);
        assert!(ptr.end_selection(&mut term));
        assert!(term.selection.is_none());

        // Scroll up 1 line: screen_row=1 is now abs_row=1 ("second b line"), NOT abs_row=2!
        assert!(term.scroll_display(1));
        ptr.begin_selection(&mut term, 6, 1);
        // Must NOT trigger false double-click word selection.
        assert!(term.selection.is_some_and(|s| s.is_empty()));
        assert!(ptr.end_selection(&mut term));
        assert!(term.selection.is_none());

        // Now double-click the 1-char token 'b' at (col=7, screen_row=1) without scrolling between clicks.
        ptr.begin_selection(&mut term, 7, 1);
        assert!(ptr.end_selection(&mut term));
        ptr.begin_selection(&mut term, 7, 1);
        assert!(!ptr.end_selection(&mut term));
        assert_eq!(term.selected_text().as_deref(), Some("b"));
        assert!(term.is_screen_cell_selected(1, 7));
        assert!(!term.is_screen_cell_selected(1, 6));
    }

    #[test]
    fn cancel_drag_stops_motion_updates() {
        let mut term = Terminal::new(20, 4);
        let mut parser = vte::Parser::new();
        parser.advance(&mut term, b"hello world");

        let mut ptr = PointerState::default();
        ptr.begin_selection(&mut term, 0, 0);
        assert!(ptr.update_selection(&mut term, 4, 0));
        assert_eq!(term.selected_text().as_deref(), Some("hello"));

        ptr.cancel_drag();
        assert!(!ptr.update_selection(&mut term, 10, 0));
        assert!(!ptr.end_selection(&mut term));
        assert_eq!(term.selected_text().as_deref(), Some("hello"));
    }
}
