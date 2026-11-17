mod ansi;
pub mod color;

use color::{DEFAULT_BG, DEFAULT_FG, Rgb};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
}

impl Cell {
    pub const fn empty(bg: Rgb) -> Self {
        Self {
            ch: ' ',
            fg: DEFAULT_FG,
            bg,
            bold: false,
        }
    }
}

impl Default for Cell {
    fn default() -> Self {
        Self::empty(DEFAULT_BG)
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
    pub const fn with_bg(bg: Rgb) -> Self {
        Self {
            fg: DEFAULT_FG,
            bg,
            bold: false,
            inverse: false,
        }
    }
}

/// Core 2D character grid and cursor state for the terminal screen.
pub struct Terminal {
    pub cols: usize,
    pub rows: usize,
    pub default_bg: Rgb,
    pub cells: Vec<Cell>,
    pub cursor_x: usize,
    pub cursor_y: usize,
    pub cursor_visible: bool,
    pub app_cursor_keys: bool,
    pub bracketed_paste: bool,
    pub osc_title: Option<String>,
    pub pending_reply: Vec<u8>,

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
        Self::with_bg(cols, rows, DEFAULT_BG)
    }

    pub fn with_bg(cols: usize, rows: usize, default_bg: Rgb) -> Self {
        let cols = cols.max(2);
        let rows = rows.max(1);
        let init_pen = Pen::with_bg(default_bg);
        Self {
            cols,
            rows,
            default_bg,
            cells: vec![Cell::empty(default_bg); cols * rows],
            cursor_x: 0,
            cursor_y: 0,
            cursor_visible: true,
            app_cursor_keys: false,
            bracketed_paste: false,
            osc_title: None,
            pending_reply: Vec::new(),
            wrap_next: false,
            pen: init_pen,
            saved_cursor: (0, 0, init_pen),
            scroll_top: 0,
            scroll_bottom: rows - 1,
            alt_screen: None,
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
        Cell::empty(bg)
    }

    /// Resizes the 2D grid while keeping the active cursor row visible on screen.
    pub fn resize(&mut self, new_cols: usize, new_rows: usize) {
        let new_cols = new_cols.max(2);
        let new_rows = new_rows.max(1);
        if new_cols == self.cols && new_rows == self.rows {
            return;
        }

        let empty = Cell::empty(self.default_bg);
        let mut new_cells = vec![empty; new_cols * new_rows];
        let row_offset = if self.cursor_y >= new_rows {
            self.cursor_y + 1 - new_rows
        } else {
            0
        };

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
                vec![Cell::empty(self.default_bg); self.cols * self.rows],
            );
            self.alt_screen = Some((saved, self.cursor_x, self.cursor_y, self.pen));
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
