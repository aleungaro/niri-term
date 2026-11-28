mod ansi;
pub mod color;
mod history;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;

use crate::clipboard::Selection;
use color::{DEFAULT_BG, DEFAULT_FG, Rgb};

#[cfg(test)]
pub const DEFAULT_MAX_SCROLLBACK: usize = 3_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
}

impl Cell {
    pub const fn empty(fg: Rgb, bg: Rgb) -> Self {
        Self {
            ch: ' ',
            fg,
            bg,
            bold: false,
        }
    }
}

impl Default for Cell {
    fn default() -> Self {
        Self::empty(DEFAULT_FG, DEFAULT_BG)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Pen {
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
    pub inverse: bool,
}

impl Pen {
    pub const fn with_colors(fg: Rgb, bg: Rgb) -> Self {
        Self {
            fg,
            bg,
            bold: false,
            inverse: false,
        }
    }
}

/// Core 2D character grid, compact scrollback ring buffer, selection, and cursor state.
pub struct Terminal {
    pub cols: usize,
    pub rows: usize,
    pub default_fg: Rgb,
    pub default_bg: Rgb,
    pub cells: Vec<Cell>,
    pub cursor_x: usize,
    pub cursor_y: usize,
    pub cursor_visible: bool,
    pub app_cursor_keys: bool,
    pub bracketed_paste: bool,
    pub mouse_reporting: bool,
    pub sgr_mouse: bool,
    pub osc_title: Option<String>,
    pub pending_reply: Vec<u8>,
    pub selection: Option<Selection>,

    /// Number of lines currently scrolled back into history (`0` = live bottom view).
    pub display_offset: usize,
    pub(crate) max_scrollback: usize,
    pub(crate) scrollback: VecDeque<Box<[Cell]>>,
    pub(crate) grid_top: usize,

    pub(crate) wrap_next: bool,
    pub(crate) last_char: Option<char>,
    pub(crate) pen: Pen,
    pub(crate) saved_cursor: (usize, usize, Pen),
    pub(crate) scroll_top: usize,
    pub(crate) scroll_bottom: usize,
    alt_screen: Option<(Vec<Cell>, usize, usize, Pen)>,
}

impl Terminal {
    #[cfg(test)]
    pub fn new(cols: usize, rows: usize) -> Self {
        Self::with_config(cols, rows, DEFAULT_FG, DEFAULT_BG, DEFAULT_MAX_SCROLLBACK)
    }

    #[cfg(test)]
    pub fn with_bg(cols: usize, rows: usize, default_bg: Rgb) -> Self {
        Self::with_config(cols, rows, DEFAULT_FG, default_bg, DEFAULT_MAX_SCROLLBACK)
    }

    pub fn with_config(
        cols: usize,
        rows: usize,
        default_fg: Rgb,
        default_bg: Rgb,
        max_scrollback: usize,
    ) -> Self {
        let cols = cols.max(2);
        let rows = rows.max(1);
        let init_pen = Pen::with_colors(default_fg, default_bg);
        Self {
            cols,
            rows,
            default_fg,
            default_bg,
            cells: vec![Cell::empty(default_fg, default_bg); cols * rows],
            cursor_x: 0,
            cursor_y: 0,
            cursor_visible: true,
            app_cursor_keys: false,
            bracketed_paste: false,
            mouse_reporting: false,
            sgr_mouse: false,
            osc_title: None,
            pending_reply: Vec::new(),
            selection: None,
            display_offset: 0,
            max_scrollback,
            scrollback: VecDeque::new(),
            grid_top: 0,
            wrap_next: false,
            last_char: None,
            pen: init_pen,
            saved_cursor: (0, 0, init_pen),
            scroll_top: 0,
            scroll_bottom: rows - 1,
            alt_screen: None,
        }
    }

    #[inline]
    pub fn is_alt_screen(&self) -> bool {
        self.alt_screen.is_some()
    }

    #[cfg(test)]
    pub fn scrollback_len(&self) -> usize {
        self.scrollback.len()
    }

    #[inline]
    pub(crate) fn effective_colors(&self) -> (Rgb, Rgb) {
        if self.pen.inverse {
            (self.pen.bg, self.pen.fg)
        } else {
            (self.pen.fg, self.pen.bg)
        }
    }

    #[inline]
    pub(crate) fn phys_row_offset(&self, logical_row: usize) -> usize {
        ((self.grid_top + logical_row) % self.rows) * self.cols
    }

    #[inline]
    pub(crate) fn row_cells(&self, logical_row: usize) -> &[Cell] {
        let start = self.phys_row_offset(logical_row);
        &self.cells[start..start + self.cols]
    }

    #[inline]
    pub(crate) fn row_cells_mut(&mut self, logical_row: usize) -> &mut [Cell] {
        let cols = self.cols;
        let start = self.phys_row_offset(logical_row);
        &mut self.cells[start..start + cols]
    }

    pub(crate) fn flatten_ring(&mut self) {
        if self.grid_top != 0 {
            self.cells.rotate_left(self.grid_top * self.cols);
            self.grid_top = 0;
        }
    }

    #[inline]
    pub(crate) fn blank_cell(&self) -> Cell {
        Cell::empty(self.default_fg, self.pen.bg)
    }

    /// Resizes the 2D grid while preserving scrolled-off top rows into scrollback.
    pub fn resize(&mut self, new_cols: usize, new_rows: usize) {
        let new_cols = new_cols.max(2);
        let new_rows = new_rows.max(1);
        if new_cols == self.cols && new_rows == self.rows {
            return;
        }

        let old_cols = self.cols;
        let old_rows = self.rows;
        let empty = Cell::empty(self.default_fg, self.default_bg);
        let row_offset = if self.cursor_y >= new_rows {
            self.cursor_y + 1 - new_rows
        } else {
            0
        };

        if !self.is_alt_screen() && row_offset > 0 {
            for r in 0..row_offset.min(self.rows) {
                self.push_grid_row_to_scrollback(r);
            }
        }

        let mut new_cells = vec![empty; new_cols * new_rows];
        let copy_rows = (self.rows.saturating_sub(row_offset)).min(new_rows);
        let copy_cols = self.cols.min(new_cols);

        for r in 0..copy_rows {
            let src_row = self.row_cells(r + row_offset);
            let dst = r * new_cols;
            new_cells[dst..dst + copy_cols].copy_from_slice(&src_row[..copy_cols]);
        }

        self.cells = new_cells;
        self.grid_top = 0;
        self.cols = new_cols;
        self.rows = new_rows;
        self.cursor_x = self.cursor_x.min(new_cols - 1);
        self.cursor_y = self.cursor_y.saturating_sub(row_offset).min(new_rows - 1);
        self.display_offset = self.display_offset.min(self.scrollback.len());
        self.selection = None;
        self.wrap_next = false;
        self.scroll_top = 0;
        self.scroll_bottom = new_rows - 1;

        if let Some((ref mut saved_cells, ref mut sx, ref mut sy, _)) = self.alt_screen {
            let mut resized = vec![empty; new_cols * new_rows];
            let saved_copy_rows = old_rows.min(new_rows);
            let saved_copy_cols = old_cols.min(new_cols);
            for r in 0..saved_copy_rows {
                let src = r * old_cols;
                let dst = r * new_cols;
                if src + saved_copy_cols <= saved_cells.len() {
                    resized[dst..dst + saved_copy_cols]
                        .copy_from_slice(&saved_cells[src..src + saved_copy_cols]);
                }
            }
            *saved_cells = resized;
            *sx = (*sx).min(new_cols - 1);
            *sy = (*sy).min(new_rows - 1);
        }
    }

    pub(crate) fn scroll_up(&mut self, top: usize, bottom: usize, count: usize) {
        if top > bottom || bottom >= self.rows {
            return;
        }
        let region_rows = bottom - top + 1;
        let count = count.min(region_rows);
        let blank = self.blank_cell();

        // Fast O(1) circular ring rotation for full-screen scrolling (zero full-grid memmove).
        if top == 0 && bottom + 1 == self.rows {
            for _ in 0..count {
                if !self.is_alt_screen() {
                    if self.max_scrollback > 0 {
                        self.push_grid_row_to_scrollback(0);
                    } else {
                        self.shift_selection_after_eviction(0);
                    }
                } else {
                    let hist_len = self.scrollback.len();
                    self.shift_selection_after_eviction(hist_len);
                }
                self.row_cells_mut(0).fill(blank);
                self.grid_top = (self.grid_top + 1) % self.rows;
            }
            return;
        }

        self.flatten_ring();
        if count < region_rows {
            let src_start = (top + count) * self.cols;
            let src_end = (bottom + 1) * self.cols;
            self.cells.copy_within(src_start..src_end, top * self.cols);
        }
        let clear_start = (bottom + 1 - count) * self.cols;
        let clear_end = (bottom + 1) * self.cols;
        self.cells[clear_start..clear_end].fill(blank);
    }

    pub(crate) fn scroll_down(&mut self, top: usize, bottom: usize, count: usize) {
        if top > bottom || bottom >= self.rows {
            return;
        }
        let region_rows = bottom - top + 1;
        let count = count.min(region_rows);
        let blank = self.blank_cell();

        if top == 0 && bottom + 1 == self.rows {
            for _ in 0..count {
                self.grid_top = (self.grid_top + self.rows - 1) % self.rows;
                self.row_cells_mut(0).fill(blank);
            }
            return;
        }

        self.flatten_ring();
        if count < region_rows {
            let src_start = top * self.cols;
            let src_end = (bottom + 1 - count) * self.cols;
            self.cells
                .copy_within(src_start..src_end, (top + count) * self.cols);
        }
        let clear_start = top * self.cols;
        let clear_end = (top + count) * self.cols;
        self.cells[clear_start..clear_end].fill(blank);
    }

    #[inline]
    pub(crate) fn linefeed(&mut self) {
        if self.cursor_y == self.scroll_bottom {
            self.scroll_up(self.scroll_top, self.scroll_bottom, 1);
        } else if self.cursor_y + 1 < self.rows {
            self.cursor_y += 1;
        }
    }

    pub(crate) fn reverse_index(&mut self) {
        if self.cursor_y == self.scroll_top {
            self.scroll_down(self.scroll_top, self.scroll_bottom, 1);
        } else if self.cursor_y > 0 {
            self.cursor_y -= 1;
        }
    }

    pub(crate) fn enter_alt_screen(&mut self) {
        if self.alt_screen.is_none() {
            self.flatten_ring();
            let saved = std::mem::replace(
                &mut self.cells,
                vec![Cell::empty(self.default_fg, self.default_bg); self.cols * self.rows],
            );
            self.alt_screen = Some((saved, self.cursor_x, self.cursor_y, self.pen));
            self.selection = None;
            self.display_offset = 0;
            self.cursor_x = 0;
            self.cursor_y = 0;
            self.wrap_next = false;
            self.last_char = None;
            self.scroll_top = 0;
            self.scroll_bottom = self.rows - 1;
        }
    }

    pub(crate) fn leave_alt_screen(&mut self) {
        if let Some((saved_cells, sx, sy, spen)) = self.alt_screen.take() {
            self.cells = saved_cells;
            self.grid_top = 0;
            self.selection = None;
            self.display_offset = 0;
            self.cursor_x = sx.min(self.cols - 1);
            self.cursor_y = sy.min(self.rows - 1);
            self.pen = spen;
            self.wrap_next = false;
            self.last_char = None;
            self.scroll_top = 0;
            self.scroll_bottom = self.rows - 1;
        }
    }
}
