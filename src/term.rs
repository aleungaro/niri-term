use vte::{Params, Perform};

pub const DEFAULT_FG: Rgb = Rgb(0xcd, 0xd6, 0xf4);
pub const DEFAULT_BG: Rgb = Rgb(0x18, 0x18, 0x25);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const fn to_argb8888(self) -> u32 {
        0xFF00_0000 | ((self.0 as u32) << 16) | ((self.1 as u32) << 8) | (self.2 as u32)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            ch: ' ',
            fg: DEFAULT_FG,
            bg: DEFAULT_BG,
            bold: false,
        }
    }
}

#[derive(Clone, Copy)]
struct Pen {
    fg: Rgb,
    bg: Rgb,
    bold: bool,
    inverse: bool,
}

impl Default for Pen {
    fn default() -> Self {
        Self {
            fg: DEFAULT_FG,
            bg: DEFAULT_BG,
            bold: false,
            inverse: false,
        }
    }
}

/// Core 2D character grid and VT/ANSI state machine target (`vte::Perform`).
pub struct Terminal {
    pub cols: usize,
    pub rows: usize,
    pub cells: Vec<Cell>,
    pub cursor_x: usize,
    pub cursor_y: usize,
    pub cursor_visible: bool,
    pub app_cursor_keys: bool,
    pub bracketed_paste: bool,
    pub title: Option<String>,
    pub pending_reply: Vec<u8>,

    wrap_next: bool,
    pen: Pen,
    saved_cursor: (usize, usize, Pen),
    scroll_top: usize,
    scroll_bottom: usize,
    alt_screen: Option<(Vec<Cell>, usize, usize, Pen)>,
}

impl Terminal {
    pub fn new(cols: usize, rows: usize) -> Self {
        let cols = cols.max(2);
        let rows = rows.max(1);
        Self {
            cols,
            rows,
            cells: vec![Cell::default(); cols * rows],
            cursor_x: 0,
            cursor_y: 0,
            cursor_visible: true,
            app_cursor_keys: false,
            bracketed_paste: false,
            title: None,
            pending_reply: Vec::new(),
            wrap_next: false,
            pen: Pen::default(),
            saved_cursor: (0, 0, Pen::default()),
            scroll_top: 0,
            scroll_bottom: rows - 1,
            alt_screen: None,
        }
    }

    pub fn blank_cell(&self) -> Cell {
        let (_, bg) = self.effective_colors();
        Cell {
            ch: ' ',
            fg: DEFAULT_FG,
            bg,
            bold: false,
        }
    }

    fn effective_colors(&self) -> (Rgb, Rgb) {
        if self.pen.inverse {
            (self.pen.bg, self.pen.fg)
        } else {
            (self.pen.fg, self.pen.bg)
        }
    }

    /// Resizes the 2D grid while keeping the cursor row visible (important in tiling WMs like niri).
    pub fn resize(&mut self, new_cols: usize, new_rows: usize) {
        let new_cols = new_cols.max(2);
        let new_rows = new_rows.max(1);
        if new_cols == self.cols && new_rows == self.rows {
            return;
        }

        let mut new_cells = vec![Cell::default(); new_cols * new_rows];

        // If shrinking height and cursor is below new_rows, shift viewport down so prompt stays visible.
        let row_offset = if self.cursor_y >= new_rows {
            self.cursor_y + 1 - new_rows
        } else {
            0
        };

        let copy_rows = (self.rows.saturating_sub(row_offset)).min(new_rows);
        let copy_cols = self.cols.min(new_cols);

        for r in 0..copy_rows {
            let src_start = (r + row_offset) * self.cols;
            let dst_start = r * new_cols;
            new_cells[dst_start..dst_start + copy_cols]
                .copy_from_slice(&self.cells[src_start..src_start + copy_cols]);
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
            saved_cells.resize(new_cols * new_rows, Cell::default());
            *sx = (*sx).min(new_cols - 1);
            *sy = (*sy).min(new_rows - 1);
        }
    }

    fn scroll_up(&mut self, top: usize, bottom: usize, count: usize) {
        if top > bottom || bottom >= self.rows {
            return;
        }
        let region_rows = bottom - top + 1;
        let count = count.min(region_rows);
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

    fn scroll_down(&mut self, top: usize, bottom: usize, count: usize) {
        if top > bottom || bottom >= self.rows {
            return;
        }
        let region_rows = bottom - top + 1;
        let count = count.min(region_rows);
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

    fn linefeed(&mut self) {
        if self.cursor_y == self.scroll_bottom {
            self.scroll_up(self.scroll_top, self.scroll_bottom, 1);
        } else if self.cursor_y + 1 < self.rows {
            self.cursor_y += 1;
        }
    }

    fn reverse_index(&mut self) {
        if self.cursor_y == self.scroll_top {
            self.scroll_down(self.scroll_top, self.scroll_bottom, 1);
        } else if self.cursor_y > 0 {
            self.cursor_y -= 1;
        }
    }

    fn enter_alt_screen(&mut self) {
        if self.alt_screen.is_none() {
            let saved = std::mem::replace(
                &mut self.cells,
                vec![Cell::default(); self.cols * self.rows],
            );
            self.alt_screen = Some((saved, self.cursor_x, self.cursor_y, self.pen));
            self.cursor_x = 0;
            self.cursor_y = 0;
            self.wrap_next = false;
            self.scroll_top = 0;
            self.scroll_bottom = self.rows - 1;
        }
    }

    fn leave_alt_screen(&mut self) {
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

    fn handle_sgr(&mut self, params: &Params) {
        let mut iter = params.iter();
        let mut saw_any = false;

        while let Some(sub) = iter.next() {
            saw_any = true;
            let code = sub.first().copied().unwrap_or(0);
            match code {
                0 => self.pen = Pen::default(),
                1 => self.pen.bold = true,
                22 => self.pen.bold = false,
                7 => self.pen.inverse = true,
                27 => self.pen.inverse = false,
                30..=37 => {
                    let idx = (code - 30) as u8 + if self.pen.bold { 8 } else { 0 };
                    self.pen.fg = ansi_256_to_rgb(idx);
                }
                39 => self.pen.fg = DEFAULT_FG,
                40..=47 => self.pen.bg = ansi_256_to_rgb((code - 40) as u8),
                49 => self.pen.bg = DEFAULT_BG,
                90..=97 => self.pen.fg = ansi_256_to_rgb((code - 90 + 8) as u8),
                100..=107 => self.pen.bg = ansi_256_to_rgb((code - 100 + 8) as u8),
                38 | 48 => {
                    let is_fg = code == 38;
                    if let Some(color) = parse_extended_color(sub, &mut iter) {
                        if is_fg {
                            self.pen.fg = color;
                        } else {
                            self.pen.bg = color;
                        }
                    }
                }
                _ => {}
            }
        }

        if !saw_any {
            self.pen = Pen::default();
        }
    }
}

impl Perform for Terminal {
    fn print(&mut self, ch: char) {
        // Skip zero-width combining characters in this minimal fixed-grid build.
        if ('\u{0300}'..='\u{036f}').contains(&ch) || ch == '\u{200d}' || ch == '\u{fe0f}' {
            return;
        }

        if self.wrap_next {
            self.cursor_x = 0;
            self.linefeed();
            self.wrap_next = false;
        }

        let (fg, bg) = self.effective_colors();
        let idx = self.cursor_y * self.cols + self.cursor_x;
        if let Some(cell) = self.cells.get_mut(idx) {
            *cell = Cell {
                ch,
                fg,
                bg,
                bold: self.pen.bold,
            };
        }

        if self.cursor_x + 1 < self.cols {
            self.cursor_x += 1;
        } else {
            self.wrap_next = true;
        }
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x08 => {
                // Backspace (BS)
                self.wrap_next = false;
                self.cursor_x = self.cursor_x.saturating_sub(1);
            }
            b'\t' => {
                // Horizontal Tab (HT)
                self.wrap_next = false;
                let next_tab = ((self.cursor_x / 8) + 1) * 8;
                self.cursor_x = next_tab.min(self.cols - 1);
            }
            b'\n' | 0x0b | 0x0c => {
                // LF, VT, FF
                self.wrap_next = false;
                self.linefeed();
            }
            b'\r' => {
                // Carriage Return (CR)
                self.wrap_next = false;
                self.cursor_x = 0;
            }
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], _ignore: bool, byte: u8) {
        if !intermediates.is_empty() {
            return;
        }
        match byte {
            b'7' => self.saved_cursor = (self.cursor_x, self.cursor_y, self.pen),
            b'8' => {
                let (x, y, pen) = self.saved_cursor;
                self.cursor_x = x.min(self.cols - 1);
                self.cursor_y = y.min(self.rows - 1);
                self.pen = pen;
                self.wrap_next = false;
            }
            b'D' => {
                self.wrap_next = false;
                self.linefeed();
            }
            b'E' => {
                self.wrap_next = false;
                self.cursor_x = 0;
                self.linefeed();
            }
            b'M' => {
                self.wrap_next = false;
                self.reverse_index();
            }
            b'c' => {
                // Full terminal reset (RIS)
                *self = Self::new(self.cols, self.rows);
            }
            _ => {}
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        if params.len() >= 2 && (params[0] == b"0" || params[0] == b"2") {
            if let Ok(title) = std::str::from_utf8(params[1]) {
                self.title = Some(title.to_string());
            }
        }
    }

    fn csi_dispatch(
        &mut self,
        params: &Params,
        intermediates: &[u8],
        _ignore: bool,
        action: char,
    ) {
        let first_param = |default: usize| -> usize {
            params
                .iter()
                .next()
                .and_then(|p| p.first().copied())
                .map(|v| if v == 0 { default } else { v as usize })
                .unwrap_or(default)
        };

        // DEC private modes (`CSI ? ... h` / `CSI ? ... l`)
        if intermediates == b"?" {
            let enable = match action {
                'h' => true,
                'l' => false,
                _ => return,
            };
            for sub in params.iter() {
                let mode = sub.first().copied().unwrap_or(0);
                match mode {
                    1 => self.app_cursor_keys = enable,
                    25 => self.cursor_visible = enable,
                    47 | 1047 | 1049 => {
                        if enable {
                            self.enter_alt_screen();
                        } else {
                            self.leave_alt_screen();
                        }
                    }
                    2004 => self.bracketed_paste = enable,
                    _ => {}
                }
            }
            return;
        }

        if !intermediates.is_empty() {
            return;
        }

        match action {
            'A' => {
                self.wrap_next = false;
                self.cursor_y = self.cursor_y.saturating_sub(first_param(1));
            }
            'B' => {
                self.wrap_next = false;
                self.cursor_y = (self.cursor_y + first_param(1)).min(self.rows - 1);
            }
            'C' => {
                self.wrap_next = false;
                self.cursor_x = (self.cursor_x + first_param(1)).min(self.cols - 1);
            }
            'D' => {
                self.wrap_next = false;
                self.cursor_x = self.cursor_x.saturating_sub(first_param(1));
            }
            'E' => {
                self.wrap_next = false;
                self.cursor_x = 0;
                self.cursor_y = (self.cursor_y + first_param(1)).min(self.rows - 1);
            }
            'F' => {
                self.wrap_next = false;
                self.cursor_x = 0;
                self.cursor_y = self.cursor_y.saturating_sub(first_param(1));
            }
            'G' | '`' => {
                self.wrap_next = false;
                self.cursor_x = first_param(1).saturating_sub(1).min(self.cols - 1);
            }
            'd' => {
                self.wrap_next = false;
                self.cursor_y = first_param(1).saturating_sub(1).min(self.rows - 1);
            }
            'H' | 'f' => {
                self.wrap_next = false;
                let mut it = params.iter();
                let row = it
                    .next()
                    .and_then(|p| p.first().copied())
                    .map(|v| v.max(1) as usize)
                    .unwrap_or(1);
                let col = it
                    .next()
                    .and_then(|p| p.first().copied())
                    .map(|v| v.max(1) as usize)
                    .unwrap_or(1);
                self.cursor_y = (row - 1).min(self.rows - 1);
                self.cursor_x = (col - 1).min(self.cols - 1);
            }
            'J' => {
                self.wrap_next = false;
                let mode = params
                    .iter()
                    .next()
                    .and_then(|p| p.first().copied())
                    .unwrap_or(0);
                let blank = self.blank_cell();
                let cur = self.cursor_y * self.cols + self.cursor_x;
                match mode {
                    0 => self.cells[cur..].fill(blank),
                    1 => self.cells[..=cur].fill(blank),
                    2 | 3 => self.cells.fill(blank),
                    _ => {}
                }
            }
            'K' => {
                self.wrap_next = false;
                let mode = params
                    .iter()
                    .next()
                    .and_then(|p| p.first().copied())
                    .unwrap_or(0);
                let blank = self.blank_cell();
                let row_start = self.cursor_y * self.cols;
                let row_end = row_start + self.cols;
                let cur = row_start + self.cursor_x;
                match mode {
                    0 => self.cells[cur..row_end].fill(blank),
                    1 => self.cells[row_start..=cur].fill(blank),
                    2 => self.cells[row_start..row_end].fill(blank),
                    _ => {}
                }
            }
            'X' => {
                // Erase Characters (ECH)
                let count = first_param(1);
                let blank = self.blank_cell();
                let start = self.cursor_y * self.cols + self.cursor_x;
                let end = (start + count).min((self.cursor_y + 1) * self.cols);
                self.cells[start..end].fill(blank);
            }
            'P' => {
                // Delete Characters (DCH)
                let count = first_param(1);
                let blank = self.blank_cell();
                let row_start = self.cursor_y * self.cols;
                let row_end = row_start + self.cols;
                let cur = row_start + self.cursor_x;
                let n = count.min(row_end - cur);
                if cur + n < row_end {
                    self.cells.copy_within((cur + n)..row_end, cur);
                }
                self.cells[(row_end - n)..row_end].fill(blank);
            }
            '@' => {
                // Insert Blank Characters (ICH)
                let count = first_param(1);
                let blank = self.blank_cell();
                let row_start = self.cursor_y * self.cols;
                let row_end = row_start + self.cols;
                let cur = row_start + self.cursor_x;
                let n = count.min(row_end - cur);
                if cur + n < row_end {
                    self.cells.copy_within(cur..(row_end - n), cur + n);
                }
                self.cells[cur..(cur + n)].fill(blank);
            }
            'L' => {
                // Insert Lines (IL)
                if self.cursor_y >= self.scroll_top && self.cursor_y <= self.scroll_bottom {
                    self.scroll_down(self.cursor_y, self.scroll_bottom, first_param(1));
                }
            }
            'M' => {
                // Delete Lines (DL)
                if self.cursor_y >= self.scroll_top && self.cursor_y <= self.scroll_bottom {
                    self.scroll_up(self.cursor_y, self.scroll_bottom, first_param(1));
                }
            }
            'S' => self.scroll_up(self.scroll_top, self.scroll_bottom, first_param(1)),
            'T' => self.scroll_down(self.scroll_top, self.scroll_bottom, first_param(1)),
            'r' => {
                // Set Scrolling Region (DECSTBM)
                let mut it = params.iter();
                let top = it
                    .next()
                    .and_then(|p| p.first().copied())
                    .map(|v| v.max(1) as usize)
                    .unwrap_or(1);
                let bottom = it
                    .next()
                    .and_then(|p| p.first().copied())
                    .map(|v| if v == 0 { self.rows } else { v as usize })
                    .unwrap_or(self.rows);
                let top_idx = (top - 1).min(self.rows - 1);
                let bot_idx = (bottom - 1).min(self.rows - 1);
                if top_idx < bot_idx {
                    self.scroll_top = top_idx;
                    self.scroll_bottom = bot_idx;
                    self.cursor_x = 0;
                    self.cursor_y = 0;
                    self.wrap_next = false;
                }
            }
            's' => self.saved_cursor = (self.cursor_x, self.cursor_y, self.pen),
            'u' => {
                let (x, y, pen) = self.saved_cursor;
                self.cursor_x = x.min(self.cols - 1);
                self.cursor_y = y.min(self.rows - 1);
                self.pen = pen;
                self.wrap_next = false;
            }
            'm' => self.handle_sgr(params),
            'n' => {
                // Device Status Report (DSR) — zsh/Powerlevel10k queries cursor position (CSI 6 n).
                let cmd = params
                    .iter()
                    .next()
                    .and_then(|p| p.first().copied())
                    .unwrap_or(0);
                match cmd {
                    5 => self.pending_reply.extend_from_slice(b"\x1b[0n"),
                    6 => {
                        let reply = format!("\x1b[{};{}R", self.cursor_y + 1, self.cursor_x + 1);
                        self.pending_reply.extend_from_slice(reply.as_bytes());
                    }
                    _ => {}
                }
            }
            'c' => {
                // Primary Device Attributes (DA1)
                self.pending_reply.extend_from_slice(b"\x1b[?62;22c");
            }
            _ => {}
        }
    }
}

fn parse_extended_color<'a>(
    sub: &[u16],
    iter: &mut impl Iterator<Item = &'a [u16]>,
) -> Option<Rgb> {
    // Colon-separated subparameters (`38:5:N` or `38:2::R:G:B` / `38:2:R:G:B`)
    if sub.len() >= 3 {
        return match sub[1] {
            5 => Some(ansi_256_to_rgb(sub[2] as u8)),
            2 if sub.len() >= 6 => Some(Rgb(sub[3] as u8, sub[4] as u8, sub[5] as u8)),
            2 if sub.len() == 5 => Some(Rgb(sub[2] as u8, sub[3] as u8, sub[4] as u8)),
            _ => None,
        };
    }

    // Semicolon-separated parameters (`38;5;N` or `38;2;R;G;B`)
    let kind = iter.next()?.first().copied()?;
    match kind {
        5 => {
            let idx = iter.next()?.first().copied()?;
            Some(ansi_256_to_rgb(idx as u8))
        }
        2 => {
            let r = iter.next()?.first().copied()? as u8;
            let g = iter.next()?.first().copied()? as u8;
            let b = iter.next()?.first().copied()? as u8;
            Some(Rgb(r, g, b))
        }
        _ => None,
    }
}

fn ansi_256_to_rgb(idx: u8) -> Rgb {
    const ANSI_16: [Rgb; 16] = [
        Rgb(0x45, 0x47, 0x5a), // 0 Black
        Rgb(0xf3, 0x8b, 0xa8), // 1 Red
        Rgb(0xa6, 0xe3, 0xa1), // 2 Green
        Rgb(0xf9, 0xe2, 0xaf), // 3 Yellow
        Rgb(0x89, 0xb4, 0xfa), // 4 Blue
        Rgb(0xf5, 0xc2, 0xe7), // 5 Magenta
        Rgb(0x94, 0xe2, 0xd5), // 6 Cyan
        Rgb(0xba, 0xc2, 0xde), // 7 White
        Rgb(0x58, 0x5b, 0x70), // 8 Bright Black
        Rgb(0xf3, 0x8b, 0xa8), // 9 Bright Red
        Rgb(0xa6, 0xe3, 0xa1), // 10 Bright Green
        Rgb(0xf9, 0xe2, 0xaf), // 11 Bright Yellow
        Rgb(0x89, 0xb4, 0xfa), // 12 Bright Blue
        Rgb(0xf5, 0xc2, 0xe7), // 13 Bright Magenta
        Rgb(0x94, 0xe2, 0xd5), // 14 Bright Cyan
        Rgb(0xa6, 0xad, 0xc8), // 15 Bright White
    ];

    match idx {
        0..=15 => ANSI_16[idx as usize],
        16..=231 => {
            let c = idx - 16;
            let r = c / 36;
            let g = (c % 36) / 6;
            let b = c % 6;
            let conv = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Rgb(conv(r), conv(g), conv(b))
        }
        232..=255 => {
            let gray = 8 + (idx - 232) * 10;
            Rgb(gray, gray, gray)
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
}
