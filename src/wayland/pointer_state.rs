use std::time::{Duration, Instant};

use smithay_client_toolkit::{
    reexports::{
        client::protocol::wl_pointer,
        protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{
            Shape, WpCursorShapeDeviceV1,
        },
    },
    seat::pointer::{AxisScroll, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT},
};

use crate::clipboard::{GridPoint, Selection};
use crate::input::MouseButton;
use crate::render::topbar::{CloseButtonState, close_button_rect_phys, topbar_height_phys};
use crate::term::Terminal;

use super::{MAX_SCALE_120, MIN_SCALE_120, scale_logical_to_phys_usize};

const DOUBLE_CLICK_MS: u64 = 350;
pub const WHEEL_LINES_PER_NOTCH: isize = 3;

const fn pointer_button_bit(button: u32) -> u8 {
    match button {
        BTN_LEFT => 1 << 0,
        BTN_MIDDLE => 1 << 1,
        BTN_RIGHT => 1 << 2,
        _ => 0,
    }
}

/// Computed scroll step from a Wayland pointer axis frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct ScrollDelta {
    pub wheel_notches: isize,
    pub smooth_lines: isize,
}

/// Result of starting a local mouse selection on left-button press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionBegin {
    /// Single click starting a drag selection.
    Drag,
    /// Double click selecting a contiguous word.
    Word,
    /// Triple click selecting the full logical (soft-wrapped) line.
    Line,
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
    pub close_button_hovered: bool,
    pub close_button_pressed: bool,
    pub url_click_target: Option<String>,
    topbar_pressed_mask: u8,
    tui_pressed_mask: u8,
    selecting: bool,
    click_count: u8,
    last_click: Option<(Instant, usize, usize)>,
    last_topbar_click: Option<Instant>,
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
        self.close_button_hovered = false;
        self.close_button_pressed = false;
        self.topbar_pressed_mask = 0;
        self.tui_pressed_mask = 0;
        self.url_click_target = None;
    }

    /// Returns the rendered close button state derived from hover/press flags.
    /// Dragging off the button while pressed reverts to `Normal` so the user sees release cancels.
    #[inline]
    pub fn close_button_state(&self) -> CloseButtonState {
        if self.close_button_pressed && self.close_button_hovered {
            CloseButtonState::Pressed
        } else if self.close_button_hovered && !self.close_button_pressed {
            CloseButtonState::Hovered
        } else {
            CloseButtonState::Normal
        }
    }

    /// Returns `true` when the pointer is positioned inside the rendered top bar close button.
    pub fn is_over_close_button(&self, phys_width: usize, scale_120: u32, show_topbar: bool) -> bool {
        if !show_topbar
            || !self.pos.0.is_finite()
            || !self.pos.1.is_finite()
            || self.pos.0 < 0.0
            || self.pos.1 < 0.0
        {
            return false;
        }
        let scale_clamped = scale_120.clamp(MIN_SCALE_120, MAX_SCALE_120);
        let Some((bx, by, bw, bh)) = close_button_rect_phys(phys_width, scale_clamped) else {
            return false;
        };
        let scale = f64::from(scale_clamped) / 120.0;
        let px = (self.pos.0 * scale) as usize;
        let py = (self.pos.1 * scale) as usize;
        px >= bx && px < bx.saturating_add(bw) && py >= by && py < by.saturating_add(bh)
    }

    /// Updates close button hover state from the current pointer position; returns `true` only
    /// when `close_button_state()` actually changed.
    pub fn update_close_button_hover(
        &mut self,
        phys_width: usize,
        scale_120: u32,
        show_topbar: bool,
    ) -> bool {
        let prev = self.close_button_state();
        self.close_button_hovered =
            self.pointer_inside && self.is_over_close_button(phys_width, scale_120, show_topbar);
        self.close_button_state() != prev
    }

    /// Records a left-button press on the close button; returns `true` if visual state changed.
    pub fn press_close_button(&mut self) -> bool {
        let prev = self.close_button_state();
        self.close_button_hovered = true;
        self.close_button_pressed = true;
        self.last_topbar_click = None;
        self.close_button_state() != prev
    }

    /// Completes a left-button release that started on the close button.
    /// Returns `(should_close, visual_state_changed)`.
    pub fn release_close_button(
        &mut self,
        phys_width: usize,
        scale_120: u32,
        show_topbar: bool,
    ) -> (bool, bool) {
        let prev = self.close_button_state();
        self.close_button_pressed = false;
        let over = self.is_over_close_button(phys_width, scale_120, show_topbar);
        self.close_button_hovered = self.pointer_inside && over;
        (over, self.close_button_state() != prev)
    }

    /// Clears close button hover/press flags and consumed topbar button tracking (e.g. on pointer
    /// leave); returns `true` only when `close_button_state()` actually changed.
    pub fn clear_close_button_state(&mut self) -> bool {
        let prev = self.close_button_state();
        self.close_button_hovered = false;
        self.close_button_pressed = false;
        self.topbar_pressed_mask = 0;
        self.close_button_state() != prev
    }

    /// Marks a pointer button as consumed by the top bar (or chorded during a close-button press)
    /// so its subsequent release is never leaked to TUI mouse reporting even if dragged into the grid.
    #[inline]
    pub fn mark_topbar_button_pressed(&mut self, button: u32) {
        self.topbar_pressed_mask |= pointer_button_bit(button);
    }

    /// Consumes a matching topbar-originated button release; returns `true` if the press was
    /// owned by the top bar and the release must not be forwarded to the terminal.
    #[inline]
    pub fn consume_topbar_button_release(&mut self, button: u32) -> bool {
        let bit = pointer_button_bit(button);
        if bit != 0 && (self.topbar_pressed_mask & bit) != 0 {
            self.topbar_pressed_mask &= !bit;
            true
        } else {
            false
        }
    }

    /// Marks a pointer button as pressed while TUI mouse reporting emitted `Press` to the PTY,
    /// so only paired releases are forwarded back to the terminal.
    #[inline]
    pub fn mark_tui_button_pressed(&mut self, button: u32) {
        self.tui_pressed_mask |= pointer_button_bit(button);
    }

    /// Consumes a matching TUI-owned button press; returns `true` only if `MouseEventKind::Press`
    /// was previously emitted for this button and not yet released or cancelled.
    #[inline]
    pub fn consume_tui_button_release(&mut self, button: u32) -> bool {
        let bit = pointer_button_bit(button);
        if bit != 0 && (self.tui_pressed_mask & bit) != 0 {
            self.tui_pressed_mask &= !bit;
            true
        } else {
            false
        }
    }

    /// Clears all tracked TUI-owned button presses (e.g. on pointer leave or mouse-mode exit).
    #[inline]
    pub fn clear_tui_buttons(&mut self) {
        self.tui_pressed_mask = 0;
    }

    /// Records a left-click on the top bar outside the close button and returns `true` if it
    /// completes a double-click within `DOUBLE_CLICK_MS`.
    pub fn register_topbar_click(&mut self, now: Instant) -> bool {
        if let Some(prev) = self.last_topbar_click {
            if now.saturating_duration_since(prev) <= Duration::from_millis(DOUBLE_CLICK_MS) {
                self.last_topbar_click = None;
                return true;
            }
        }
        self.last_topbar_click = Some(now);
        false
    }

    #[inline]
    pub fn clear_topbar_click(&mut self) {
        self.last_topbar_click = None;
    }

    /// Returns `true` when the pointer is currently positioned over the rendered top bar.
    pub fn is_over_topbar(&self, scale_120: u32, show_topbar: bool) -> bool {
        if !show_topbar
            || !self.pos.0.is_finite()
            || !self.pos.1.is_finite()
            || self.pos.0 < 0.0
            || self.pos.1 < 0.0
        {
            return false;
        }
        let scale_clamped = scale_120.clamp(MIN_SCALE_120, MAX_SCALE_120);
        let py = (self.pos.1 * (f64::from(scale_clamped) / 120.0)) as usize;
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

    /// Starts a drag selection, selects the word on double-click, or selects the full logical
    /// line on triple-click.
    pub fn begin_selection(
        &mut self,
        term: &mut Terminal,
        col: usize,
        screen_row: usize,
    ) -> SelectionBegin {
        self.begin_selection_at(term, col, screen_row, Instant::now())
    }

    pub(crate) fn begin_selection_at(
        &mut self,
        term: &mut Terminal,
        col: usize,
        screen_row: usize,
        now: Instant,
    ) -> SelectionBegin {
        let abs_row = term.screen_to_abs_row(screen_row);
        if let Some((prev_time, prev_col, prev_abs_row)) = self.last_click {
            if now.saturating_duration_since(prev_time) <= Duration::from_millis(DOUBLE_CLICK_MS) {
                if self.click_count == 1 && prev_col == col && prev_abs_row == abs_row {
                    self.click_count = 2;
                    term.select_word_at(screen_row, col);
                    self.selecting = false;
                    self.last_click = Some((now, col, abs_row));
                    return SelectionBegin::Word;
                }
                if self.click_count == 2 && prev_abs_row == abs_row {
                    self.click_count = 3;
                    let _ = term.select_line_at(screen_row);
                    self.selecting = false;
                    self.last_click = None;
                    return SelectionBegin::Line;
                }
            }
        }

        self.click_count = 1;
        self.last_click = Some((now, col, abs_row));
        term.set_selection(Some(Selection::new(GridPoint { abs_row, col })));
        self.selecting = true;
        SelectionBegin::Drag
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

        // Negative coords clamp grid_cell to (0, 0) but must NOT report topbar hover
        ptr.pos = (-50.0, 0.0);
        assert_eq!(
            ptr.grid_cell(scale_120, true, padding, cell_w, cell_h, 80, 24),
            (0, 0)
        );
        assert!(!ptr.is_over_topbar(scale_120, true));
        assert!(!ptr.is_over_topbar(scale_120, false));

        // Valid positive coords inside topbar detect topbar hover
        ptr.pos = (10.0, 0.0);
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
        assert_eq!(ptr.begin_selection(&mut term, 6, 1), SelectionBegin::Drag);
        assert_eq!(ptr.end_selection(&mut term), SelectionEnd::Cleared);
        assert!(term.selection.is_none());

        // Scroll up 1 line: screen_row=1 is now abs_row=1 ("second b line"), NOT abs_row=2!
        assert!(term.scroll_display(1));
        assert_eq!(ptr.begin_selection(&mut term, 6, 1), SelectionBegin::Drag);
        // Must NOT trigger false double-click word selection.
        assert!(term.selection.is_some_and(|s| s.is_empty()));
        assert_eq!(ptr.end_selection(&mut term), SelectionEnd::Cleared);
        assert!(term.selection.is_none());

        // Now double-click the 1-char token 'b' at (col=7, screen_row=1) without scrolling between clicks.
        assert_eq!(ptr.begin_selection(&mut term, 7, 1), SelectionBegin::Drag);
        assert_eq!(ptr.end_selection(&mut term), SelectionEnd::Cleared);
        assert_eq!(ptr.begin_selection(&mut term, 7, 1), SelectionBegin::Word);
        assert_eq!(ptr.end_selection(&mut term), SelectionEnd::None);
        assert_eq!(term.selected_text().as_deref(), Some("b"));
        assert!(term.is_screen_cell_selected(1, 7));
        assert!(!term.is_screen_cell_selected(1, 6));
    }

    #[test]
    fn triple_click_selects_logical_line_tolerates_jitter_and_resets_on_fourth_click() {
        let mut term = Terminal::new(10, 4);
        let mut parser = vte::Parser::new();
        // Soft-wrapped logical line across rows 0 and 1 ("abcdefghij" + "klmno"), then a separate row 2.
        parser.advance(&mut term, b"abcdefghijklmno\r\nsecond line");

        let mut ptr = PointerState::default();
        let t0 = Instant::now();

        // Click 1 -> Drag
        assert_eq!(
            ptr.begin_selection_at(&mut term, 2, 0, t0),
            SelectionBegin::Drag
        );
        assert_eq!(ptr.end_selection(&mut term), SelectionEnd::Cleared);

        // Click 2 at same cell within threshold -> Word
        assert_eq!(
            ptr.begin_selection_at(&mut term, 2, 0, t0 + Duration::from_millis(120)),
            SelectionBegin::Word
        );
        assert_eq!(ptr.end_selection(&mut term), SelectionEnd::None);

        // Click 3 on same row with horizontal jitter (col 6 instead of col 2) -> full logical Line
        assert_eq!(
            ptr.begin_selection_at(&mut term, 6, 0, t0 + Duration::from_millis(240)),
            SelectionBegin::Line
        );
        assert_eq!(ptr.end_selection(&mut term), SelectionEnd::None);
        assert_eq!(term.selected_text().as_deref(), Some("abcdefghijklmno"));

        // Click 4 immediately after triple-click resets cleanly back to Drag.
        assert_eq!(
            ptr.begin_selection_at(&mut term, 6, 0, t0 + Duration::from_millis(300)),
            SelectionBegin::Drag
        );
        assert_eq!(ptr.end_selection(&mut term), SelectionEnd::Cleared);

        // Exceeding DOUBLE_CLICK_MS between click 2 and click 3 resets to Drag instead of Line.
        assert_eq!(
            ptr.begin_selection_at(&mut term, 1, 2, t0 + Duration::from_millis(900)),
            SelectionBegin::Drag
        );
        assert_eq!(ptr.end_selection(&mut term), SelectionEnd::Cleared);
        assert_eq!(
            ptr.begin_selection_at(&mut term, 1, 2, t0 + Duration::from_millis(1000)),
            SelectionBegin::Word
        );
        assert_eq!(
            ptr.begin_selection_at(&mut term, 3, 2, t0 + Duration::from_millis(1500)),
            SelectionBegin::Drag
        );
        assert_eq!(ptr.end_selection(&mut term), SelectionEnd::Cleared);

        // Clicking a different row on click 3 does not triple-click.
        assert_eq!(
            ptr.begin_selection_at(&mut term, 1, 2, t0 + Duration::from_millis(2000)),
            SelectionBegin::Drag
        );
        assert_eq!(ptr.end_selection(&mut term), SelectionEnd::Cleared);
        assert_eq!(
            ptr.begin_selection_at(&mut term, 1, 2, t0 + Duration::from_millis(2100)),
            SelectionBegin::Word
        );
        assert_eq!(
            ptr.begin_selection_at(&mut term, 1, 0, t0 + Duration::from_millis(2200)),
            SelectionBegin::Drag
        );
        assert_eq!(ptr.end_selection(&mut term), SelectionEnd::Cleared);
    }

    #[test]
    fn cancel_drag_stops_motion_updates() {
        let mut term = Terminal::new(20, 4);
        let mut parser = vte::Parser::new();
        parser.advance(&mut term, b"hello world");

        let mut ptr = PointerState::default();
        ptr.url_click_target = Some("https://example.com".to_string());
        assert_eq!(ptr.begin_selection(&mut term, 0, 0), SelectionBegin::Drag);
        assert!(ptr.update_selection(&mut term, 4, 0));
        assert_eq!(term.selected_text().as_deref(), Some("hello"));

        ptr.cancel_drag();
        assert!(ptr.url_click_target.is_none());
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

    #[test]
    fn close_button_hit_test_matches_rect_at_fractional_hidpi_scales() {
        let mut ptr = PointerState::default();

        for (phys_w, scale_120) in [(820usize, 120u32), (1025, 150), (1230, 180), (1640, 240)] {
            let (bx, by, bw, bh) =
                close_button_rect_phys(phys_w, scale_120).expect("valid close button rect");
            let scale = f64::from(scale_120) / 120.0;

            // Inside button center -> hit
            ptr.pos = ((bx as f64 + bw as f64 * 0.5) / scale, (by as f64 + bh as f64 * 0.5) / scale);
            assert!(ptr.is_over_close_button(phys_w, scale_120, true));
            assert!(!ptr.is_over_close_button(phys_w, scale_120, false));

            // 1 physical pixel left of button -> miss
            ptr.pos = (((bx - 1) as f64 + 0.5) / scale, (bh as f64 * 0.5) / scale);
            assert!(!ptr.is_over_close_button(phys_w, scale_120, true));

            // Bottom border row (`py == bh`) -> miss
            ptr.pos = ((bx as f64 + bw as f64 * 0.5) / scale, (bh as f64 + 0.5) / scale);
            assert!(!ptr.is_over_close_button(phys_w, scale_120, true));
        }

        // Narrow surface, negative coords, and non-finite coords must never hit or panic.
        ptr.pos = (40.0, 10.0);
        assert!(!ptr.is_over_close_button(50, 120, true));
        for bad in [(-1.0, 10.0), (10.0, -1.0), (f64::NAN, 10.0), (f64::INFINITY, 10.0)] {
            ptr.pos = bad;
            assert!(!ptr.is_over_close_button(820, 120, true));
        }
    }

    #[test]
    fn close_button_state_machine_hover_press_drag_off_cancel_and_release() {
        let mut ptr = PointerState::default();
        ptr.pointer_inside = true;
        let phys_w = 820;
        let scale_120 = 120;

        // Motion outside close button keeps Normal and reports no visual change.
        ptr.pos = (100.0, 10.0);
        assert!(!ptr.update_close_button_hover(phys_w, scale_120, true));
        assert_eq!(ptr.close_button_state(), CloseButtonState::Normal);

        // Enter close button -> Hovered (dirty once, then no-op on subsequent motion inside).
        ptr.pos = (805.0, 12.0);
        assert!(ptr.update_close_button_hover(phys_w, scale_120, true));
        assert_eq!(ptr.close_button_state(), CloseButtonState::Hovered);
        assert!(!ptr.update_close_button_hover(phys_w, scale_120, true));

        // Left press -> Pressed.
        assert!(ptr.press_close_button());
        assert_eq!(ptr.close_button_state(), CloseButtonState::Pressed);

        // Drag pointer off button while pressed -> reverts visually to Normal (cancel feedback).
        ptr.pos = (400.0, 12.0);
        assert!(ptr.update_close_button_hover(phys_w, scale_120, true));
        assert_eq!(ptr.close_button_state(), CloseButtonState::Normal);

        // Release outside button -> cancels close!
        let (should_close, changed) = ptr.release_close_button(phys_w, scale_120, true);
        assert!(!should_close);
        assert!(!changed);
        assert!(!ptr.close_button_pressed);
        assert_eq!(ptr.close_button_state(), CloseButtonState::Normal);

        // Hover -> Press -> Drag off -> Drag back on -> Release inside -> triggers close!
        ptr.pos = (805.0, 12.0);
        assert!(ptr.update_close_button_hover(phys_w, scale_120, true));
        assert!(ptr.press_close_button());
        ptr.pos = (400.0, 12.0);
        assert!(ptr.update_close_button_hover(phys_w, scale_120, true));
        assert_eq!(ptr.close_button_state(), CloseButtonState::Normal);
        ptr.pos = (805.0, 12.0);
        assert!(ptr.update_close_button_hover(phys_w, scale_120, true));
        assert_eq!(ptr.close_button_state(), CloseButtonState::Pressed);
        let (should_close, _changed) = ptr.release_close_button(phys_w, scale_120, true);
        assert!(should_close);
        assert!(!ptr.close_button_pressed);

        // cancel_drag and clear_close_button_state both reset cleanly to Normal.
        assert!(ptr.press_close_button());
        assert_eq!(ptr.close_button_state(), CloseButtonState::Pressed);
        ptr.cancel_drag();
        assert_eq!(ptr.close_button_state(), CloseButtonState::Normal);
        assert!(!ptr.close_button_hovered);
        assert!(!ptr.close_button_pressed);

        assert!(ptr.update_close_button_hover(phys_w, scale_120, true));
        assert_eq!(ptr.close_button_state(), CloseButtonState::Hovered);
        assert!(ptr.clear_close_button_state());
        assert_eq!(ptr.close_button_state(), CloseButtonState::Normal);
        assert!(!ptr.clear_close_button_state());
    }

    #[test]
    fn topbar_double_click_respects_threshold_and_clear() {
        let mut ptr = PointerState::default();
        let t0 = Instant::now();

        assert!(!ptr.register_topbar_click(t0));
        assert!(ptr.register_topbar_click(t0 + Duration::from_millis(200)));
        // Third immediate click starts a new sequence instead of double-toggling.
        assert!(!ptr.register_topbar_click(t0 + Duration::from_millis(250)));

        // Exceeding DOUBLE_CLICK_MS does not trigger double-click.
        assert!(!ptr.register_topbar_click(t0 + Duration::from_millis(700)));

        // Clearing resets pending single click.
        ptr.clear_topbar_click();
        assert!(!ptr.register_topbar_click(t0 + Duration::from_millis(750)));
    }

    #[test]
    fn topbar_pressed_buttons_consume_matching_releases_and_reset_on_leave_or_cancel() {
        let mut ptr = PointerState::default();

        // Consumes single topbar press (even if released after dragging into terminal grid).
        assert!(!ptr.consume_topbar_button_release(BTN_RIGHT));
        ptr.mark_topbar_button_pressed(BTN_RIGHT);
        assert!(ptr.consume_topbar_button_release(BTN_RIGHT));
        assert!(!ptr.consume_topbar_button_release(BTN_RIGHT));

        // Handles chorded presses (e.g. BTN_LEFT + BTN_MIDDLE + BTN_RIGHT) independently.
        ptr.mark_topbar_button_pressed(BTN_LEFT);
        ptr.mark_topbar_button_pressed(BTN_MIDDLE);
        ptr.mark_topbar_button_pressed(BTN_RIGHT);
        assert!(ptr.consume_topbar_button_release(BTN_MIDDLE));
        assert!(!ptr.consume_topbar_button_release(BTN_MIDDLE));
        assert!(ptr.consume_topbar_button_release(BTN_LEFT));
        assert!(ptr.consume_topbar_button_release(BTN_RIGHT));

        // Unknown extra buttons are safely ignored.
        ptr.mark_topbar_button_pressed(0x115);
        assert!(!ptr.consume_topbar_button_release(0x115));

        // cancel_drag() and clear_close_button_state() clear tracked topbar presses cleanly.
        ptr.mark_topbar_button_pressed(BTN_RIGHT);
        ptr.cancel_drag();
        assert!(!ptr.consume_topbar_button_release(BTN_RIGHT));

        ptr.mark_topbar_button_pressed(BTN_LEFT);
        let _ = ptr.clear_close_button_state();
        assert!(!ptr.consume_topbar_button_release(BTN_LEFT));
    }

    #[test]
    fn tui_pressed_mask_prevents_unpaired_releases_after_cancel_or_non_tui_press() {
        let mut ptr = PointerState::default();

        // Non-TUI presses (e.g., Ctrl+click URL, Shift+double/triple-click, topbar click)
        // never mark tui_pressed_mask, so releases are never leaked to the PTY.
        assert!(!ptr.consume_tui_button_release(BTN_LEFT));
        assert!(!ptr.consume_tui_button_release(BTN_MIDDLE));
        assert!(!ptr.consume_tui_button_release(BTN_RIGHT));

        // Paired TUI press -> release consumes exactly once.
        ptr.mark_tui_button_pressed(BTN_LEFT);
        assert!(ptr.consume_tui_button_release(BTN_LEFT));
        assert!(!ptr.consume_tui_button_release(BTN_LEFT));

        // Independent bit tracking across chorded BTN_LEFT / BTN_MIDDLE / BTN_RIGHT presses.
        ptr.mark_tui_button_pressed(BTN_LEFT);
        ptr.mark_tui_button_pressed(BTN_MIDDLE);
        ptr.mark_tui_button_pressed(BTN_RIGHT);
        assert!(ptr.consume_tui_button_release(BTN_MIDDLE));
        assert!(!ptr.consume_tui_button_release(BTN_MIDDLE));
        assert!(ptr.consume_tui_button_release(BTN_RIGHT));
        assert!(ptr.consume_tui_button_release(BTN_LEFT));

        // Unknown extra buttons are ignored.
        ptr.mark_tui_button_pressed(0x115);
        assert!(!ptr.consume_tui_button_release(0x115));

        // cancel_drag() (e.g. KeyboardHandler::leave) clears tracked TUI presses.
        ptr.mark_tui_button_pressed(BTN_LEFT);
        ptr.mark_tui_button_pressed(BTN_RIGHT);
        ptr.cancel_drag();
        assert!(!ptr.consume_tui_button_release(BTN_LEFT));
        assert!(!ptr.consume_tui_button_release(BTN_RIGHT));

        // clear_tui_buttons() (e.g. PointerEventKind::Leave or mouse-mode exit) clears mask.
        ptr.mark_tui_button_pressed(BTN_MIDDLE);
        ptr.clear_tui_buttons();
        assert!(!ptr.consume_tui_button_release(BTN_MIDDLE));
    }

    #[test]
    fn is_over_topbar_rejects_non_finite_and_negative_coords() {
        let mut ptr = PointerState::default();
        let bad_coords = [
            (f64::NAN, 0.0),
            (0.0, f64::NAN),
            (f64::NAN, f64::NAN),
            (f64::NEG_INFINITY, 0.0),
            (0.0, f64::NEG_INFINITY),
            (f64::INFINITY, 0.0),
            (0.0, f64::INFINITY),
            (-1.0, 0.0),
            (0.0, -1.0),
            (-50.0, -10.0),
            (-0.0001, 5.0),
            (5.0, -0.0001),
        ];
        for bad in bad_coords {
            ptr.pos = bad;
            assert!(
                !ptr.is_over_topbar(120, true),
                "expected is_over_topbar to reject {bad:?} at 1.0x"
            );
            assert!(
                !ptr.is_over_topbar(240, true),
                "expected is_over_topbar to reject {bad:?} at 2.0x"
            );
        }

        // Valid coordinates inside the topbar return true when shown, false when hidden.
        ptr.pos = (0.0, 0.0);
        assert!(ptr.is_over_topbar(120, true));
        assert!(!ptr.is_over_topbar(120, false));

        ptr.pos = (100.0, (TOPBAR_HEIGHT_LOGICAL - 1) as f64);
        assert!(ptr.is_over_topbar(180, true));

        // Exact lower boundary of topbar is outside.
        ptr.pos = (100.0, TOPBAR_HEIGHT_LOGICAL as f64);
        assert!(!ptr.is_over_topbar(120, true));
    }
}
