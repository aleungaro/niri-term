mod ansi;
pub mod color;

use std::collections::VecDeque;

use crate::clipboard::{GridPoint, Selection, word_bounds_at};
use color::{DEFAULT_BG, DEFAULT_FG, Rgb};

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

/// Core 2D character grid, bounded scrollback ring buffer, selection, and cursor state.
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
    scrollback: VecDeque<Vec<Cell>>,

    pub(crate) wrap_next: bool,
    pub(crate) pen: Pen,
    pub(crate) saved_cursor: (usize, usize, Pen),
    pub(crate) scroll_top: usize,
    pub(crate) scroll_bottom: usize,
    alt_screen: Option<(Vec<Cell>, usize, usize, Pen)>,
}

impl Terminal {
    #[allow(dead_code)]
    pub fn new(cols: usize, rows: usize) -> Self {
        Self::with_config(cols, rows, DEFAULT_FG, DEFAULT_BG, DEFAULT_MAX_SCROLLBACK)
    }

    #[allow(dead_code)]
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
            wrap_next: false,
            pen: init_pen,
            saved_cursor: (0, 0, init_pen),
            scroll_top: 0,
            scroll_bottom: rows - 1,
            alt_screen: None,
        }
    }

    pub fn is_alt_screen(&self) -> bool {
        self.alt_screen.is_some()
    }

    #[allow(dead_code)]
    pub fn scrollback_len(&self) -> usize {
        self.scrollback.len()
    }

    /// Maps a 0-based visible `screen_row` (`0..rows`) to an absolute virtual buffer row index.
    pub fn screen_to_abs_row(&self, screen_row: usize) -> usize {
        let hist_len = self.scrollback.len();
        let offset = self.display_offset.min(hist_len);
        (hist_len - offset) + screen_row
    }

    pub fn abs_row_cells(&self, abs_row: usize) -> Option<&[Cell]> {
        let hist_len = self.scrollback.len();
        if abs_row < hist_len {
            self.scrollback.get(abs_row).map(Vec::as_slice)
        } else {
            let live_row = abs_row - hist_len;
            if live_row < self.rows {
                let start = live_row * self.cols;
                Some(&self.cells[start..start + self.cols])
            } else {
                None
            }
        }
    }

    /// Returns the cells to display on `screen_row` (`0..rows`), seamlessly combining
    /// scrollback history and live screen rows according to `display_offset`.
    pub fn visible_row(&self, screen_row: usize) -> &[Cell] {
        let abs_row = self.screen_to_abs_row(screen_row);
        self.abs_row_cells(abs_row).unwrap_or_else(|| {
            let last = self.rows.saturating_sub(1) * self.cols;
            &self.cells[last..last + self.cols]
        })
    }

    pub fn is_screen_cell_selected(&self, screen_row: usize, col: usize) -> bool {
        let Some(sel) = self.selection else {
            return false;
        };
        let abs_row = self.screen_to_abs_row(screen_row);
        sel.contains(abs_row, col)
    }

    /// Selects the contiguous word/path under `(screen_row, col)` (for double-click).
    pub fn select_word_at(&mut self, screen_row: usize, col: usize) {
        let abs_row = self.screen_to_abs_row(screen_row);
        let Some(cells) = self.abs_row_cells(abs_row) else {
            return;
        };
        let chars: Vec<char> = cells.iter().map(|c| c.ch).collect();
        let (left, right) = word_bounds_at(&chars, col);
        self.selection = Some(Selection {
            anchor: GridPoint { abs_row, col: left },
            end: GridPoint { abs_row, col: right },
        });
    }

    /// Extracts currently selected text across scrollback + live rows, trimming trailing spaces.
    pub fn selected_text(&self) -> Option<String> {
        let sel = self.selection?;
        if sel.is_empty() {
            return None;
        }
        let (start, end) = sel.ordered();
        let mut lines = Vec::with_capacity(end.abs_row.saturating_sub(start.abs_row) + 1);

        for abs_row in start.abs_row..=end.abs_row {
            let Some(cells) = self.abs_row_cells(abs_row) else {
                break;
            };
            if cells.is_empty() {
                lines.push(String::new());
                continue;
            }
            let c0 = if abs_row == start.abs_row { start.col } else { 0 };
            let c1 = if abs_row == end.abs_row {
                end.col.min(cells.len() - 1)
            } else {
                cells.len() - 1
            };
            if c0 <= c1 && c0 < cells.len() {
                let raw: String = cells[c0..=c1].iter().map(|c| c.ch).collect();
                lines.push(raw.trim_end_matches(' ').to_string());
            } else {
                lines.push(String::new());
            }
        }

        let joined = lines.join("\n");
        if joined.is_empty() { None } else { Some(joined) }
    }

    pub fn scroll_display(&mut self, delta_lines: isize) -> bool {
        if self.is_alt_screen() || self.scrollback.is_empty() {
            return false;
        }
        let max_off = self.scrollback.len();
        let next = if delta_lines >= 0 {
            self.display_offset.saturating_add(delta_lines as usize).min(max_off)
        } else {
            self.display_offset.saturating_sub((-delta_lines) as usize)
        };
        if next != self.display_offset {
            self.display_offset = next;
            true
        } else {
            false
        }
    }

    pub fn scroll_to_top(&mut self) -> bool {
        if self.is_alt_screen() {
            return false;
        }
        let max_off = self.scrollback.len();
        if self.display_offset != max_off {
            self.display_offset = max_off;
            true
        } else {
            false
        }
    }

    pub fn scroll_to_bottom(&mut self) -> bool {
        if self.display_offset != 0 {
            self.display_offset = 0;
            true
        } else {
            false
        }
    }

    pub fn clear_scrollback(&mut self) {
        self.scrollback.clear();
        self.display_offset = 0;
        self.selection = None;
    }

    fn push_scrollback_row(&mut self, row_slice: &[Cell]) {
        if self.max_scrollback == 0 {
            return;
        }
        if self.scrollback.len() == self.max_scrollback {
            if let Some(mut recycled) = self.scrollback.pop_front() {
                recycled.clear();
                recycled.extend_from_slice(row_slice);
                self.scrollback.push_back(recycled);
            }
            // Shift selection indices up by 1 when the oldest line is evicted.
            if let Some(ref mut sel) = self.selection {
                if sel.anchor.abs_row == 0 || sel.end.abs_row == 0 {
                    self.selection = None;
                } else {
                    sel.anchor.abs_row -= 1;
                    sel.end.abs_row -= 1;
                }
            }
        } else {
            self.scrollback.push_back(row_slice.to_vec());
        }
        if self.display_offset > 0 {
            self.display_offset = (self.display_offset + 1).min(self.scrollback.len());
        }
    }

    pub(crate) fn effective_colors(&self) -> (Rgb, Rgb) {
        if self.pen.inverse {
            (self.pen.bg, self.pen.fg)
        } else {
            (self.pen.fg, self.pen.bg)
        }
    }

    pub(crate) fn blank_cell(&self) -> Cell {
        let (_, bg) = self.effective_colors();
        Cell::empty(self.default_fg, bg)
    }

    /// Resizes the 2D grid while preserving scrolled-off top rows into scrollback.
    pub fn resize(&mut self, new_cols: usize, new_rows: usize) {
        let new_cols = new_cols.max(2);
        let new_rows = new_rows.max(1);
        if new_cols == self.cols && new_rows == self.rows {
            return;
        }

        let empty = Cell::empty(self.default_fg, self.default_bg);
        let row_offset = if self.cursor_y >= new_rows {
            self.cursor_y + 1 - new_rows
        } else {
            0
        };

        if !self.is_alt_screen() && row_offset > 0 {
            for r in 0..row_offset.min(self.rows) {
                let start = r * self.cols;
                let row_copy = self.cells[start..start + self.cols].to_vec();
                self.push_scrollback_row(&row_copy);
            }
        }

        let mut new_cells = vec![empty; new_cols * new_rows];
        let copy_rows = (self.rows.saturating_sub(row_offset)).min(new_rows);
        let copy_cols = self.cols.min(new_cols);

        for r in 0..copy_rows {
            let src = (r + row_offset) * self.cols;
            let dst = r * new_cols;
            new_cells[dst..dst + copy_cols].copy_from_slice(&self.cells[src..src + copy_cols]);
        }

        self.cells = new_cells;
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
            saved_cells.resize(new_cols * new_rows, empty);
            *sx = (*sx).min(new_cols - 1);
            *sy = (*sy).min(new_rows - 1);
        }
    }

    pub(crate) fn scroll_up(&mut self, top: usize, bottom: usize, count: usize) {
        if top > bottom || bottom >= self.rows {
            return;
        }
        let count = count.min(bottom - top + 1);
        let blank = self.blank_cell();

        if !self.is_alt_screen() && top == 0 && bottom + 1 == self.rows && self.max_scrollback > 0 {
            for r in 0..count {
                let start = r * self.cols;
                let row_copy = self.cells[start..start + self.cols].to_vec();
                self.push_scrollback_row(&row_copy);
            }
        }

        for r in top..=(bottom - count) {
            let src = (r + count) * self.cols;
            let dst = r * self.cols;
            self.cells.copy_within(src..src + self.cols, dst);
        }
        for r in (bottom + 1 - count)..=bottom {
            let dst = r * self.cols;
            self.cells[dst..dst + self.cols].fill(blank);
        }
    }

    pub(crate) fn scroll_down(&mut self, top: usize, bottom: usize, count: usize) {
        if top > bottom || bottom >= self.rows {
            return;
        }
        let count = count.min(bottom - top + 1);
        let blank = self.blank_cell();

        for r in ((top + count)..=bottom).rev() {
            let src = (r - count) * self.cols;
            let dst = r * self.cols;
            self.cells.copy_within(src..src + self.cols, dst);
        }
        for r in top..(top + count) {
            let dst = r * self.cols;
            self.cells[dst..dst + self.cols].fill(blank);
        }
    }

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
            self.scroll_top = 0;
            self.scroll_bottom = self.rows - 1;
        }
    }

    pub(crate) fn leave_alt_screen(&mut self) {
        if let Some((saved_cells, sx, sy, spen)) = self.alt_screen.take() {
            self.cells = saved_cells;
            self.selection = None;
            self.display_offset = 0;
            self.cursor_x = sx.min(self.cols - 1);
            self.cursor_y = sy.min(self.rows - 1);
            self.pen = spen;
            self.wrap_next = false;
            self.scroll_top = 0;
            self.scroll_bottom = self.rows - 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row_text(cells: &[Cell]) -> String {
        cells.iter().map(|c| c.ch).collect::<String>().trim_end().to_string()
    }

    #[test]
    fn parses_colors_cursor_and_dsr() {
        let mut term = Terminal::new(20, 5);
        let mut parser = vte::Parser::new();

        parser.advance(&mut term, b"\x1b[38;2;255;128;0mHi\x1b[6n");
        assert_eq!(term.cells[0].ch, 'H');
        assert_eq!(term.cells[0].fg, Rgb(255, 128, 0));
        assert_eq!(term.cells[1].ch, 'i');
        assert_eq!(term.cursor_x, 2);
        assert_eq!(term.cursor_y, 0);
        assert_eq!(term.pending_reply, b"\x1b[1;3R");
    }

    #[test]
    fn custom_background_persists_across_sgr_reset() {
        let custom_bg = Rgb(0x00, 0x2b, 0x36);
        let mut term = Terminal::with_bg(10, 4, custom_bg);
        let mut parser = vte::Parser::new();

        parser.advance(&mut term, b"\x1b[41mA\x1b[49mB\x1b[0mC");
        assert_ne!(term.cells[0].bg, custom_bg);
        assert_eq!(term.cells[1].bg, custom_bg);
        assert_eq!(term.cells[2].bg, custom_bg);
    }

    #[test]
    fn alt_screen_restores_primary_grid() {
        let mut term = Terminal::new(10, 4);
        let mut parser = vte::Parser::new();

        parser.advance(&mut term, b"primary\x1b[?1049h\x1b[2J\x1b[Halt\x1b[?1049l");
        let row0: String = (0..7).map(|x| term.cells[x].ch).collect();
        assert_eq!(row0, "primary");
    }

    #[test]
    fn scrollback_captures_evicts_and_navigates_history() {
        let mut term = Terminal::with_config(12, 3, DEFAULT_FG, DEFAULT_BG, 3);
        let mut parser = vte::Parser::new();

        parser.advance(&mut term, b"L1\r\nL2\r\nL3\r\nL4\r\nL5\r\nL6");
        assert_eq!(term.scrollback_len(), 3);
        assert_eq!(row_text(term.visible_row(0)), "L4");
        assert_eq!(row_text(term.visible_row(2)), "L6");

        assert!(term.scroll_display(2));
        assert_eq!(term.display_offset, 2);
        assert_eq!(row_text(term.visible_row(0)), "L2");
        assert_eq!(row_text(term.visible_row(1)), "L3");
        assert_eq!(row_text(term.visible_row(2)), "L4");

        assert!(term.scroll_to_top());
        assert_eq!(row_text(term.visible_row(0)), "L1");

        term.scroll_to_bottom();
        parser.advance(&mut term, b"\r\nL7");
        assert_eq!(term.scrollback_len(), 3);
        term.scroll_to_top();
        assert_eq!(row_text(term.visible_row(0)), "L2");

        parser.advance(&mut term, b"\x1b[3J");
        assert_eq!(term.scrollback_len(), 0);
        assert_eq!(term.display_offset, 0);
    }

    #[test]
    fn extracts_selected_text_across_lines() {
        let mut term = Terminal::new(16, 4);
        let mut parser = vte::Parser::new();
        parser.advance(&mut term, b"hello world\r\nsecond line");

        term.selection = Some(Selection {
            anchor: GridPoint { abs_row: 0, col: 6 },
            end: GridPoint { abs_row: 1, col: 5 },
        });
        assert_eq!(term.selected_text().as_deref(), Some("world\nsecond"));
    }

    #[test]
    fn resize_keeps_cursor_row_visible() {
        let mut term = Terminal::new(20, 10);
        let mut parser = vte::Parser::new();

        parser.advance(&mut term, b"\x1b[8;1Hprompt> ");
        assert_eq!(term.cursor_y, 7);

        term.resize(15, 4);
        assert_eq!(term.cursor_y, 3);
        let visible_line: String = (0..8).map(|x| term.cells[3 * 15 + x].ch).collect();
        assert_eq!(visible_line, "prompt> ");
    }

    #[test]
    fn caps_query_reply_amplification() {
        let mut term = Terminal::new(80, 24);
        let mut parser = vte::Parser::new();

        let flood = b"\x1b[6n".repeat(500);
        parser.advance(&mut term, &flood);
        assert!(term.pending_reply.len() <= 256);
    }
}
