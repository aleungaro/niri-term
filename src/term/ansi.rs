use vte::{Params, Perform};

use crate::pty::sanitize_label;

use super::color::{
    ansi_256_to_rgb, first_csi_param, parse_extended_color,
};
use super::{Cell, Pen, Terminal};

/// Caps queued terminal status replies per read batch to prevent echo-amplification DoS.
const MAX_PENDING_REPLY_BYTES: usize = 256;

impl Terminal {
    fn queue_reply(&mut self, bytes: &[u8]) {
        if self.pending_reply.len() + bytes.len() <= MAX_PENDING_REPLY_BYTES {
            self.pending_reply.extend_from_slice(bytes);
        }
    }

    fn handle_sgr(&mut self, params: &Params) {
        let mut iter = params.iter();
        let mut saw_any = false;

        while let Some(sub) = iter.next() {
            saw_any = true;
            let code = sub.first().copied().unwrap_or(0);
            match code {
                0 => self.pen = Pen::with_colors(self.default_fg, self.default_bg),
                1 => self.pen.bold = true,
                22 => self.pen.bold = false,
                7 => self.pen.inverse = true,
                27 => self.pen.inverse = false,
                30..=37 => {
                    let idx = (code - 30) as u8 + if self.pen.bold { 8 } else { 0 };
                    self.pen.fg = ansi_256_to_rgb(idx);
                }
                39 => self.pen.fg = self.default_fg,
                40..=47 => self.pen.bg = ansi_256_to_rgb((code - 40) as u8),
                49 => self.pen.bg = self.default_bg,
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
            self.pen = Pen::with_colors(self.default_fg, self.default_bg);
        }
    }

    fn handle_private_mode(&mut self, params: &Params, action: char) {
        let enable = match action {
            'h' => true,
            'l' => false,
            _ => return,
        };
        for sub in params.iter() {
            match sub.first().copied().unwrap_or(0) {
                1 => self.app_cursor_keys = enable,
                25 => self.cursor_visible = enable,
                47 | 1047 | 1049 => {
                    if enable {
                        self.enter_alt_screen();
                    } else {
                        self.leave_alt_screen();
                    }
                }
                1000 | 1002 | 1003 => self.mouse_reporting = enable,
                1006 => self.sgr_mouse = enable,
                2004 => self.bracketed_paste = enable,
                _ => {}
            }
        }
    }

    fn handle_decrqm(&mut self, params: &Params) {
        let ps = params
            .iter()
            .next()
            .and_then(|p| p.first().copied())
            .unwrap_or(0);
        let status: u8 = match ps {
            1 => if self.app_cursor_keys { 1 } else { 2 },
            25 => if self.cursor_visible { 1 } else { 2 },
            1000 | 1002 | 1003 => if self.mouse_reporting { 1 } else { 2 },
            1006 => if self.sgr_mouse { 1 } else { 2 },
            1049 => if self.is_alt_screen() { 1 } else { 2 },
            2004 => if self.bracketed_paste { 1 } else { 2 },
            _ => 0,
        };
        let reply = format!("\x1b[?{ps};{status}$y");
        self.queue_reply(reply.as_bytes());
    }
}

impl Perform for Terminal {
    fn print(&mut self, ch: char) {
        if ('\u{0300}'..='\u{036f}').contains(&ch) || ch == '\u{200d}' || ch == '\u{fe0f}' {
            return;
        }
        self.last_char = Some(ch);

        if self.wrap_next {
            self.cursor_x = 0;
            self.linefeed();
            self.wrap_next = false;
        }

        let (fg, bg) = self.effective_colors();
        let bold = self.pen.bold;
        let cx = self.cursor_x;
        let cy = self.cursor_y;
        let idx = self.phys_row_offset(cy) + cx;
        if let Some(cell) = self.cells.get_mut(idx) {
            *cell = Cell { ch, fg, bg, bold };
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
                self.wrap_next = false;
                self.cursor_x = self.cursor_x.saturating_sub(1);
            }
            b'\t' => {
                self.wrap_next = false;
                let next_tab = ((self.cursor_x / 8) + 1) * 8;
                self.cursor_x = next_tab.min(self.cols - 1);
            }
            b'\n' | 0x0b | 0x0c => {
                self.wrap_next = false;
                self.linefeed();
            }
            b'\r' => {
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
                *self = Self::with_config(
                    self.cols,
                    self.rows,
                    self.default_fg,
                    self.default_bg,
                    self.max_scrollback,
                );
            }
            _ => {}
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        if params.len() >= 2 && (params[0] == b"0" || params[0] == b"2") {
            if let Ok(title) = std::str::from_utf8(params[1]) {
                let clean = sanitize_label(title);
                if !clean.is_empty() {
                    self.osc_title = Some(clean);
                }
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
        if intermediates == b"?" {
            self.handle_private_mode(params, action);
            return;
        }
        if intermediates == b">" {
            if action == 'c'
                && params
                    .iter()
                    .next()
                    .and_then(|p| p.first().copied())
                    .unwrap_or(0)
                    == 0
            {
                self.queue_reply(b"\x1b[>0;101;0c");
            }
            return;
        }
        if intermediates == b"?$" {
            if action == 'p' {
                self.handle_decrqm(params);
            }
            return;
        }
        if !intermediates.is_empty() {
            return;
        }

        let n = first_csi_param(params, 1);
        match action {
            'b' => {
                if let Some(ch) = self.last_char {
                    let count = n.max(1).min(self.cols.saturating_mul(self.rows));
                    for _ in 0..count {
                        self.print(ch);
                    }
                }
            }
            'A' => {
                self.wrap_next = false;
                self.cursor_y = self.cursor_y.saturating_sub(n);
            }
            'B' => {
                self.wrap_next = false;
                self.cursor_y = (self.cursor_y + n).min(self.rows - 1);
            }
            'C' => {
                self.wrap_next = false;
                self.cursor_x = (self.cursor_x + n).min(self.cols - 1);
            }
            'D' => {
                self.wrap_next = false;
                self.cursor_x = self.cursor_x.saturating_sub(n);
            }
            'E' => {
                self.wrap_next = false;
                self.cursor_x = 0;
                self.cursor_y = (self.cursor_y + n).min(self.rows - 1);
            }
            'F' => {
                self.wrap_next = false;
                self.cursor_x = 0;
                self.cursor_y = self.cursor_y.saturating_sub(n);
            }
            'G' | '`' => {
                self.wrap_next = false;
                self.cursor_x = n.saturating_sub(1).min(self.cols - 1);
            }
            'd' => {
                self.wrap_next = false;
                self.cursor_y = n.saturating_sub(1).min(self.rows - 1);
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
                let mode = params.iter().next().and_then(|p| p.first().copied()).unwrap_or(0);
                let blank = self.blank_cell();
                match mode {
                    0 => {
                        self.flatten_ring();
                        let cur = self.cursor_y * self.cols + self.cursor_x;
                        self.cells[cur..].fill(blank);
                    }
                    1 => {
                        self.flatten_ring();
                        let cur = self.cursor_y * self.cols + self.cursor_x;
                        self.cells[..=cur].fill(blank);
                    }
                    2 => {
                        self.grid_top = 0;
                        self.cells.fill(blank);
                    }
                    3 => self.clear_scrollback(),
                    _ => {}
                }
            }
            'K' => {
                self.wrap_next = false;
                let mode = params.iter().next().and_then(|p| p.first().copied()).unwrap_or(0);
                let blank = self.blank_cell();
                let cx = self.cursor_x;
                let cy = self.cursor_y;
                let row = self.row_cells_mut(cy);
                match mode {
                    0 => row[cx..].fill(blank),
                    1 => row[..=cx].fill(blank),
                    2 => row.fill(blank),
                    _ => {}
                }
            }
            'X' => {
                let blank = self.blank_cell();
                let cx = self.cursor_x;
                let cy = self.cursor_y;
                let row = self.row_cells_mut(cy);
                let end = (cx + n).min(row.len());
                row[cx..end].fill(blank);
            }
            'P' => {
                let blank = self.blank_cell();
                let cx = self.cursor_x;
                let cy = self.cursor_y;
                let row = self.row_cells_mut(cy);
                let len = row.len();
                let count = n.min(len - cx);
                if cx + count < len {
                    row.copy_within((cx + count)..len, cx);
                }
                row[(len - count)..len].fill(blank);
            }
            '@' => {
                let blank = self.blank_cell();
                let cx = self.cursor_x;
                let cy = self.cursor_y;
                let row = self.row_cells_mut(cy);
                let len = row.len();
                let count = n.min(len - cx);
                if cx + count < len {
                    row.copy_within(cx..(len - count), cx + count);
                }
                row[cx..(cx + count)].fill(blank);
            }
            'L' if self.cursor_y >= self.scroll_top && self.cursor_y <= self.scroll_bottom => {
                self.scroll_down(self.cursor_y, self.scroll_bottom, n);
            }
            'M' if self.cursor_y >= self.scroll_top && self.cursor_y <= self.scroll_bottom => {
                self.scroll_up(self.cursor_y, self.scroll_bottom, n);
            }
            'S' => self.scroll_up(self.scroll_top, self.scroll_bottom, n),
            'T' => self.scroll_down(self.scroll_top, self.scroll_bottom, n),
            'r' => {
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
            'n' => match params.iter().next().and_then(|p| p.first().copied()).unwrap_or(0) {
                5 => self.queue_reply(b"\x1b[0n"),
                6 => {
                    let reply = format!("\x1b[{};{}R", self.cursor_y + 1, self.cursor_x + 1);
                    self.queue_reply(reply.as_bytes());
                }
                _ => {}
            },
            'c' => self.queue_reply(b"\x1b[?62;22c"),
            _ => {}
        }
    }
}
