use std::time::{Duration, Instant};

use smithay_client_toolkit::{
    reexports::{
        client::protocol::wl_pointer,
        protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{
            Shape, WpCursorShapeDeviceV1,
        },
    },
    seat::pointer::AxisScroll,
};

use crate::clipboard::{GridPoint, Selection};
use crate::input::MouseButton;
use crate::render::topbar::topbar_height_phys;
use crate::term::Terminal;

use super::{MAX_SCALE_120, MIN_SCALE_120, scale_logical_to_phys_usize};

const DOUBLE_CLICK_MS: u64 = 350;
pub const WHEEL_LINES_PER_NOTCH: isize = 3;

/// Computed scroll step from a Wayland pointer axis frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct ScrollDelta {
    pub wheel_notches: isize,
    pub smooth_lines: isize,
}

/// Result of ending a local mouse drag selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionEnd {
    /// No local drag selection was active.
    None,
    /// Selection was a single click (empty) and was cleared.
    Cleared,
    /// Selection completed with non-empty text ready for primary selection.
    Completed,
}

/// Encapsulates Wayland pointer handle, cursor shape device, selection drag, TUI mouse state,
/// and scroll accumulators.
#[derive(Default)]
pub struct PointerState {
    pub pointer: Option<wl_pointer::WlPointer>,
    pub cursor_shape_device: Option<WpCursorShapeDeviceV1>,
    pub pointer_inside: bool,
    pub enter_serial: Option<u32>,
    pub current_shape: Option<Shape>,
    pub pos: (f64, f64),
    pub pressed_mouse_button: Option<MouseButton>,
    pub last_reported_cell: Option<(usize, usize)>,
    selecting: bool,
    last_click: Option<(Instant, usize, usize)>,
    scroll_px_accum: f64,
    scroll_v120_accum: i32,
}

impl Drop for PointerState {
    fn drop(&mut self) {
        if let Some(dev) = self.cursor_shape_device.take() {
            dev.destroy();
        }
    }
}

impl PointerState {
    #[inline]
    pub fn is_selecting(&self) -> bool {
        self.selecting
    }

    pub fn cancel_drag(&mut self) {
        self.selecting = false;
        self.pressed_mouse_button = None;
        self.last_reported_cell = None;
    }

    /// Returns `true` when the pointer is currently positioned over the rendered top bar.
    pub fn is_over_topbar(&self, scale_120: u32, show_topbar: bool) -> bool {
        if !show_topbar {
            return false;
        }
        let scale_clamped = scale_120.clamp(MIN_SCALE_120, MAX_SCALE_120);
        let py = (self.pos.1 * (f64::from(scale_clamped) / 120.0)).max(0.0) as usize;
        py < topbar_height_phys(true, scale_clamped)
    }

    pub fn grid_cell(
        &self,
        scale_120: u32,
        show_topbar: bool,
        padding_logical: usize,
        cell_width: usize,
        cell_height: usize,
        cols: usize,
        rows: usize,
    ) -> (usize, usize) {
        let scale_clamped = scale_120.clamp(MIN_SCALE_120, MAX_SCALE_120);
        let scale = f64::from(scale_clamped) / 120.0;
        let px = (self.pos.0 * scale).max(0.0) as usize;
        let py = (self.pos.1 * scale).max(0.0) as usize;

        let pad_phys = scale_logical_to_phys_usize(padding_logical, scale_clamped);
        let topbar_h = topbar_height_phys(show_topbar, scale_clamped);
        let origin_x = pad_phys;
        let origin_y = topbar_h + pad_phys;

        let col = (px.saturating_sub(origin_x) / cell_width.max(1)).min(cols.saturating_sub(1));
        let row = (py.saturating_sub(origin_y) / cell_height.max(1)).min(rows.saturating_sub(1));
        (col, row)
    }

    /// Starts a drag selection or selects the word on double-click.
    /// Returns `true` if a double-click word selection completed immediately.
    pub fn begin_selection(&mut self, term: &mut Terminal, col: usize, screen_row: usize) -> bool {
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
                return true;
            }
        }

        self.last_click = Some((now, col, abs_row));
        term.set_selection(Some(Selection::new(GridPoint { abs_row, col })));
        self.selecting = true;
        false
    }

    pub fn update_selection(&self, term: &mut Terminal, col: usize, screen_row: usize) -> bool {
        if !self.selecting {
            return false;
        }
        let abs_row = term.screen_to_abs_row(screen_row);
        if let Some(mut sel) = term.selection {
            let next_end = GridPoint { abs_row, col };
            if sel.end != next_end {
                sel.end = next_end;
                sel.active = true;
                term.set_selection(Some(sel));
                return true;
            }
        }
        false
    }

    pub fn end_selection(&mut self, term: &mut Terminal) -> SelectionEnd {
        if !self.selecting {
            return SelectionEnd::None;
        }
        self.selecting = false;
        if term.selection.is_some_and(|s| s.is_empty()) {
            term.set_selection(None);
            return SelectionEnd::Cleared;
        }
        if term.selection.is_some() {
            SelectionEnd::Completed
        } else {
            SelectionEnd::None
        }
    }

    /// Accumulates discrete (`value120`/`discrete`) or smooth touchpad (`absolute`) vertical motion.
    pub fn accumulate_vertical_scroll(
        &mut self,
        vertical: AxisScroll,
        scale_120: u32,
        cell_height: usize,
    ) -> ScrollDelta {
        const MAX_SCROLL_LINES_PER_EVENT: isize = 10_000;
        let mut out = ScrollDelta::default();

        if vertical.value120 != 0 {
            self.scroll_px_accum = 0.0;
            self.scroll_v120_accum = self.scroll_v120_accum.saturating_add(vertical.value120);
            let ticks = self.scroll_v120_accum / 120;
            self.scroll_v120_accum %= 120;
            out.wheel_notches = (ticks as isize).saturating_neg();
        } else if vertical.discrete != 0 {
            self.scroll_px_accum = 0.0;
            out.wheel_notches = (vertical.discrete as isize).saturating_neg();
        } else if vertical.absolute.is_finite() && vertical.absolute.abs() > f64::EPSILON {
            if !self.scroll_px_accum.is_finite() {
                self.scroll_px_accum = 0.0;
            }
            let scale = f64::from(scale_120.clamp(MIN_SCALE_120, MAX_SCALE_120)) / 120.0;
            let cell_h = (cell_height.max(8)) as f64;
            let max_lines_f = MAX_SCROLL_LINES_PER_EVENT as f64;
            let max_px = max_lines_f * cell_h;
            let next_px = (self.scroll_px_accum + vertical.absolute * scale).clamp(-max_px, max_px);
            if next_px.is_finite() {
                self.scroll_px_accum = next_px;
                let rows = (self.scroll_px_accum / cell_h)
                    .trunc()
                    .clamp(-max_lines_f, max_lines_f) as isize;
                self.scroll_px_accum -= (rows as f64) * cell_h;
                if !self.scroll_px_accum.is_finite() {
                    self.scroll_px_accum = 0.0;
                }
                out.smooth_lines = rows.saturating_neg();
            } else {
                self.scroll_px_accum = 0.0;
            }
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
    use crate::render::topbar::TOPBAR_HEIGHT_LOGICAL;

    #[test]
    fn grid_cell_accounts_for_hidpi_fractional_scale_topbar_and_clamping() {
        let mut ptr = PointerState::default();
        // Scale 2.0x (240), padding 10 -> origin_x = 20, origin_y = (TOPBAR_HEIGHT_LOGICAL + 10) * 2
        let padding = 10usize;
        let scale_120 = 240u32;
        let scale = 2usize;
        let cell_w = 16usize;
        let cell_h = 32usize;
        let logical_x = (padding * scale + 3 * cell_w + 4) as f64 / (scale as f64);
        let logical_y =
            ((TOPBAR_HEIGHT_LOGICAL + padding) * scale + 2 * cell_h + 8) as f64 / (scale as f64);
        ptr.pos = (logical_x, logical_y);
        assert_eq!(
            ptr.grid_cell(scale_120, true, padding, cell_w, cell_h, 80, 24),
            (3, 2)
        );
        assert!(!ptr.is_over_topbar(scale_120, true));

        // Negative / above topbar clamps to (0, 0) and detects topbar hover
        ptr.pos = (-50.0, 0.0);
        assert_eq!(
            ptr.grid_cell(scale_120, true, padding, cell_w, cell_h, 80, 24),
            (0, 0)
        );
        assert!(ptr.is_over_topbar(scale_120, true));
        assert!(!ptr.is_over_topbar(scale_120, false));

        // Beyond grid bounds clamps to (cols - 1, rows - 1)
        ptr.pos = (9999.0, 9999.0);
        assert_eq!(
            ptr.grid_cell(scale_120, true, padding, cell_w, cell_h, 80, 24),
            (79, 23)
        );

        // Fractional 1.5x (180) with topbar disabled (`--no-topbar`):
        // pad_phys = (8 * 180 + 60) / 120 = 12, topbar_h = 0.
        let frac_scale = 180u32;
        let pad = 8usize;
        let cw = 12usize;
        let ch = 24usize;
        // Cell (col=4, row=3) -> phys_x = 12 + 4*12 + 2 = 62 -> logical = 62 / 1.5
        // phys_y = 12 + 3*24 + 5 = 89 -> logical = 89 / 1.5
        ptr.pos = (62.0 / 1.5, 89.0 / 1.5);
        assert_eq!(ptr.grid_cell(frac_scale, false, pad, cw, ch, 80, 24), (4, 3));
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
            120,
            20,
        );
        assert_eq!(d1.wheel_notches, 0);
        let d2 = ptr.accumulate_vertical_scroll(
            AxisScroll {
                value120: -60,
                ..AxisScroll::default()
            },
            120,
            20,
        );
        assert_eq!(d2.wheel_notches, 1);

        // Smooth touchpad motion scaled by HiDPI (scale 2.0x = 240, cell_h 20 -> 10 logical px per line).
        let s1 = ptr.accumulate_vertical_scroll(
            AxisScroll {
                absolute: 6.0,
                ..AxisScroll::default()
            },
            240,
            20,
        );
        assert_eq!(s1.smooth_lines, 0);
        let s2 = ptr.accumulate_vertical_scroll(
            AxisScroll {
                absolute: 6.0,
                ..AxisScroll::default()
            },
            240,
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
            240,
            20,
        );
        let s3 = ptr.accumulate_vertical_scroll(
            AxisScroll {
                absolute: 6.0,
                ..AxisScroll::default()
            },
            240,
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
        assert!(!ptr.begin_selection(&mut term, 6, 1));
        assert_eq!(ptr.end_selection(&mut term), SelectionEnd::Cleared);
        assert!(term.selection.is_none());

        // Scroll up 1 line: screen_row=1 is now abs_row=1 ("second b line"), NOT abs_row=2!
        assert!(term.scroll_display(1));
        assert!(!ptr.begin_selection(&mut term, 6, 1));
        // Must NOT trigger false double-click word selection.
        assert!(term.selection.is_some_and(|s| s.is_empty()));
        assert_eq!(ptr.end_selection(&mut term), SelectionEnd::Cleared);
        assert!(term.selection.is_none());

        // Now double-click the 1-char token 'b' at (col=7, screen_row=1) without scrolling between clicks.
        assert!(!ptr.begin_selection(&mut term, 7, 1));
        assert_eq!(ptr.end_selection(&mut term), SelectionEnd::Cleared);
        assert!(ptr.begin_selection(&mut term, 7, 1));
        assert_eq!(ptr.end_selection(&mut term), SelectionEnd::None);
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
        assert!(!ptr.begin_selection(&mut term, 0, 0));
        assert!(ptr.update_selection(&mut term, 4, 0));
        assert_eq!(term.selected_text().as_deref(), Some("hello"));

        ptr.cancel_drag();
        assert!(!ptr.update_selection(&mut term, 10, 0));
        assert_eq!(ptr.end_selection(&mut term), SelectionEnd::None);
        assert_eq!(term.selected_text().as_deref(), Some("hello"));
    }

    #[test]
    fn vertical_scroll_handles_extreme_value120_and_non_finite_smooth_inputs() {
        let mut ptr = PointerState::default();

        // Seed non-zero residual then add i32::MAX / i32::MIN without overflowing.
        let _ = ptr.accumulate_vertical_scroll(
            AxisScroll {
                value120: 60,
                ..AxisScroll::default()
            },
            120,
            20,
        );
        let d_max = ptr.accumulate_vertical_scroll(
            AxisScroll {
                value120: i32::MAX,
                ..AxisScroll::default()
            },
            120,
            20,
        );
        assert!(d_max.wheel_notches < 0);

        let _ = ptr.accumulate_vertical_scroll(
            AxisScroll {
                value120: -60,
                ..AxisScroll::default()
            },
            120,
            20,
        );
        let d_min = ptr.accumulate_vertical_scroll(
            AxisScroll {
                value120: i32::MIN,
                ..AxisScroll::default()
            },
            120,
            20,
        );
        assert!(d_min.wheel_notches > 0);

        // Extreme discrete i32::MIN must not overflow negation.
        let d_disc = ptr.accumulate_vertical_scroll(
            AxisScroll {
                discrete: i32::MIN,
                ..AxisScroll::default()
            },
            120,
            20,
        );
        assert!(d_disc.wheel_notches > 0);

        // Non-finite and huge smooth scroll values must not panic or poison subsequent valid scrolls.
        for bad in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN, -1e30, 1e30, f64::MAX] {
            let d = ptr.accumulate_vertical_scroll(
                AxisScroll {
                    absolute: bad,
                    ..AxisScroll::default()
                },
                240,
                20,
            );
            if !bad.is_finite() {
                assert_eq!(d.smooth_lines, 0);
            }
            assert!(ptr.scroll_px_accum.is_finite());
        }

        // Subsequent normal smooth scroll still works cleanly without requiring `stop`.
        let valid = ptr.accumulate_vertical_scroll(
            AxisScroll {
                absolute: 20.0,
                ..AxisScroll::default()
            },
            120,
            20,
        );
        assert_eq!(valid.smooth_lines, -1);
    }
}
