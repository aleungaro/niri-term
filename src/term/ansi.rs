use vte::{Params, Perform};

use crate::clipboard::decode_base64_bounded;
use crate::pty::sanitize_label;

use super::color::{Rgb, first_csi_param, parse_extended_color};
use super::unicode::char_width;
use super::{
    CELL_BOLD, CELL_DEFAULT_BG, CELL_DEFAULT_FG, CELL_DIM, CELL_HIDDEN, CELL_ITALIC,
    CELL_STRIKETHROUGH, CELL_UNDERCURL, CELL_UNDERLINE, CELL_WIDE, CELL_WIDE_SPACER, CELL_WRAP,
    Cell, Charset, CursorShape, MouseMode, Pen, SavedCursor, Terminal,
};

/// Caps queued terminal status replies per read batch to prevent echo-amplification DoS.
const MAX_PENDING_REPLY_BYTES: usize = 256;

/// Caps decoded `OSC 52` clipboard write payloads at 128 KiB.
const MAX_OSC52_BYTES: usize = 128 * 1024;

#[inline]
fn is_forbidden_osc52_char(ch: char) -> bool {
    match ch {
        '\n' | '\r' | '\t' => false,
        c if c.is_control() => true,
        '\u{061C}'
        | '\u{200E}'
        | '\u{200F}'
        | '\u{202A}'..='\u{202E}'
        | '\u{2066}'..='\u{2069}' => true,
        _ => false,
    }
}

fn sanitize_osc52_text(text: String) -> String {
    if !text.chars().any(is_forbidden_osc52_char) {
        return text;
    }
    text.chars()
        .filter(|&ch| !is_forbidden_osc52_char(ch))
        .collect()
}

fn map_dec_special_graphics(ch: char) -> char {
    match ch {
        '`' => '◆',
        'a' => '▒',
        'b' => '␉',
        'c' => '␌',
        'd' => '␍',
        'e' => '␊',
        'f' => '°',
        'g' => '±',
        'h' => '␤',
        'i' => '␋',
        'j' => '┘',
        'k' => '┐',
        'l' => '┌',
        'm' => '└',
        'n' => '┼',
        'o' => '⎺',
        'p' => '⎻',
        'q' => '─',
        'r' => '⎼',
        's' => '⎽',
        't' => '├',
        'u' => '┤',
        'v' => '┴',
        'w' => '┬',
        'x' => '│',
        'y' => '≤',
        'z' => '≥',
        '{' => 'π',
        '|' => '≠',
        '}' => '£',
        '~' => '·',
        _ => ch,
    }
}

fn format_osc_rgb(c: Rgb) -> String {
    format!(
        "rgb:{:02x}{:02x}/{:02x}{:02x}/{:02x}{:02x}",
        c.0, c.0, c.1, c.1, c.2, c.2
    )
}

impl Terminal {
    fn queue_reply(&mut self, bytes: &[u8]) {
        if self
            .pending_reply
            .len()
            .checked_add(bytes.len())
            .is_some_and(|total| total <= MAX_PENDING_REPLY_BYTES)
        {
            self.clean_reset = false;
            self.pending_reply.extend_from_slice(bytes);
        }
    }

    #[inline]
    fn active_charset_is_dec_graphics(&self) -> bool {
        let cs = if self.active_charset == 0 {
            self.charset_g0
        } else {
            self.charset_g1
        };
        cs == Charset::DecSpecialGraphics
    }

    fn handle_sgr(&mut self, params: &Params) {
        self.clean_reset = false;
        let mut iter = params.iter();
        let mut saw_any = false;

        while let Some(sub) = iter.next() {
            saw_any = true;
            let code = sub.first().copied().unwrap_or(0);
            match code {
                0 => self.pen = Pen::with_colors(self.default_fg, self.default_bg),
                1 => self.pen.flags |= CELL_BOLD,
                2 => self.pen.flags |= CELL_DIM,
                3 => self.pen.flags |= CELL_ITALIC,
                4 => {
                    let style = sub.get(1).copied().unwrap_or(1);
                    self.pen.flags &= !(CELL_UNDERLINE | CELL_UNDERCURL);
                    match style {
                        0 => {}
                        3 => self.pen.flags |= CELL_UNDERCURL,
                        _ => self.pen.flags |= CELL_UNDERLINE,
                    }
                }
                7 => self.pen.inverse = true,
                8 => self.pen.flags |= CELL_HIDDEN,
                9 => self.pen.flags |= CELL_STRIKETHROUGH,
                22 => self.pen.flags &= !(CELL_BOLD | CELL_DIM),
                23 => self.pen.flags &= !CELL_ITALIC,
                24 => self.pen.flags &= !(CELL_UNDERLINE | CELL_UNDERCURL),
                27 => self.pen.inverse = false,
                28 => self.pen.flags &= !CELL_HIDDEN,
                29 => self.pen.flags &= !CELL_STRIKETHROUGH,
                30..=37 => {
                    let idx = (code - 30) as u8;
                    self.pen.fg_ansi_idx = Some(idx);
                    self.pen.fg_is_default = false;
                    self.pen.fg = self.palette[idx as usize];
                }
                39 => {
                    self.pen.fg_ansi_idx = None;
                    self.pen.fg_is_default = true;
                    self.pen.fg = self.default_fg;
                }
                40..=47 => {
                    let idx = (code - 40) as usize;
                    self.pen.bg_is_default = false;
                    self.pen.bg = self.palette[idx];
                }
                49 => {
                    self.pen.bg_is_default = true;
                    self.pen.bg = self.default_bg;
                }
                90..=97 => {
                    let idx = (code - 90 + 8) as usize;
                    self.pen.fg_ansi_idx = None;
                    self.pen.fg_is_default = false;
                    self.pen.fg = self.palette[idx];
                }
                100..=107 => {
                    let idx = (code - 100 + 8) as usize;
                    self.pen.bg_is_default = false;
                    self.pen.bg = self.palette[idx];
                }
                38 | 48 => {
                    let is_fg = code == 38;
                    if let Some(color) = parse_extended_color(sub, &mut iter, &self.palette) {
                        if is_fg {
                            self.pen.fg_ansi_idx = None;
                            self.pen.fg_is_default = false;
                            self.pen.fg = color;
                        } else {
                            self.pen.bg_is_default = false;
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
                1 => {
                    self.clean_reset = false;
                    self.app_cursor_keys = enable;
                }
                6 => {
                    self.clean_reset = false;
                    let old_y = self.cursor_y;
                    self.origin_mode = enable;
                    self.cursor_x = 0;
                    self.cursor_y = if enable { self.scroll_top } else { 0 };
                    self.wrap_next = false;
                    self.mark_live_row_dirty(old_y);
                    self.mark_live_row_dirty(self.cursor_y);
                }
                7 => {
                    self.clean_reset = false;
                    self.auto_wrap = enable;
                    if !enable {
                        self.wrap_next = false;
                    }
                }
                25 => {
                    self.clean_reset = false;
                    if self.cursor_visible != enable {
                        self.cursor_visible = enable;
                        self.mark_live_row_dirty(self.cursor_y);
                    }
                }
                47 | 1047 | 1049 => {
                    if enable {
                        self.enter_alt_screen();
                    } else {
                        self.leave_alt_screen();
                    }
                }
                1000 => {
                    self.clean_reset = false;
                    if enable {
                        self.mouse_mode = MouseMode::Normal;
                    } else if self.mouse_mode == MouseMode::Normal {
                        self.mouse_mode = MouseMode::None;
                    }
                    self.mouse_reporting = self.mouse_mode != MouseMode::None;
                }
                1002 => {
                    self.clean_reset = false;
                    if enable {
                        self.mouse_mode = MouseMode::ButtonMotion;
                    } else if self.mouse_mode == MouseMode::ButtonMotion {
                        self.mouse_mode = MouseMode::None;
                    }
                    self.mouse_reporting = self.mouse_mode != MouseMode::None;
                }
                1003 => {
                    self.clean_reset = false;
                    if enable {
                        self.mouse_mode = MouseMode::AnyMotion;
                    } else if self.mouse_mode == MouseMode::AnyMotion {
                        self.mouse_mode = MouseMode::None;
                    }
                    self.mouse_reporting = self.mouse_mode != MouseMode::None;
                }
                1004 => {
                    self.clean_reset = false;
                    self.focus_reporting = enable;
                }
                1006 => {
                    self.clean_reset = false;
                    self.sgr_mouse = enable;
                }
                2004 => {
                    self.clean_reset = false;
                    self.bracketed_paste = enable;
                }
                2026 => {
                    self.clean_reset = false;
                    self.sync_update = enable;
                }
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
            6 => if self.origin_mode { 1 } else { 2 },
            7 => if self.auto_wrap { 1 } else { 2 },
            25 => if self.cursor_visible { 1 } else { 2 },
            1000 => if self.mouse_mode == MouseMode::Normal { 1 } else { 2 },
            1002 => if self.mouse_mode == MouseMode::ButtonMotion { 1 } else { 2 },
            1003 => if self.mouse_mode == MouseMode::AnyMotion { 1 } else { 2 },
            1004 => if self.focus_reporting { 1 } else { 2 },
            1006 => if self.sgr_mouse { 1 } else { 2 },
            1049 => if self.is_alt_screen() { 1 } else { 2 },
            2004 => if self.bracketed_paste { 1 } else { 2 },
            2026 => if self.sync_update { 1 } else { 2 },
            _ => 0,
        };
        let reply = format!("\x1b[?{ps};{status}$y");
        self.queue_reply(reply.as_bytes());
    }

    fn save_cursor(&mut self) {
        self.saved_cursor = SavedCursor {
            x: self.cursor_x,
            y: self.cursor_y,
            pen: self.pen,
            origin_mode: self.origin_mode,
            auto_wrap: self.auto_wrap,
            charset_g0: self.charset_g0,
            charset_g1: self.charset_g1,
            active_charset: self.active_charset,
        };
    }

    fn restore_cursor(&mut self) {
        let old_y = self.cursor_y;
        let saved = self.saved_cursor;
        self.cursor_x = saved.x.min(self.cols - 1);
        self.cursor_y = saved.y.min(self.rows - 1);
        self.pen = saved.pen;
        self.origin_mode = saved.origin_mode;
        self.auto_wrap = saved.auto_wrap;
        self.charset_g0 = saved.charset_g0;
        self.charset_g1 = saved.charset_g1;
        self.active_charset = saved.active_charset;
        self.wrap_next = false;
        self.mark_live_row_dirty(old_y);
        self.mark_live_row_dirty(self.cursor_y);
    }

    fn handle_osc_52(&mut self, params: &[&[u8]]) {
        if !self.osc52_enabled || params.len() != 3 || !matches!(params[1], b"" | b"c") {
            return;
        }
        let payload = params[2];
        // Strictly write-only: never answer `?` clipboard read queries.
        if payload == b"?" {
            return;
        }
        let Some(decoded) = decode_base64_bounded(payload, MAX_OSC52_BYTES) else {
            return;
        };
        // If truncation at `MAX_OSC52_BYTES` split a multi-byte UTF-8 sequence, accept ONLY an
        // incomplete tail (`error_len().is_none()`); reject genuinely invalid UTF-8 bytes.
        let text = match String::from_utf8(decoded) {
            Ok(s) => s,
            Err(err) => {
                let utf8_err = err.utf8_error();
                let valid_up_to = utf8_err.valid_up_to();
                let mut bytes = err.into_bytes();
                if bytes.len() == MAX_OSC52_BYTES && utf8_err.error_len().is_none() {
                    bytes.truncate(valid_up_to);
                    match String::from_utf8(bytes) {
                        Ok(s) => s,
                        Err(_) => return,
                    }
                } else {
                    return;
                }
            }
        };
        self.clean_reset = false;
        self.pending_clipboard = Some(sanitize_osc52_text(text));
    }
}

impl Perform for Terminal {
    fn print(&mut self, ch: char) {
        let ch = if self.active_charset_is_dec_graphics() {
            map_dec_special_graphics(ch)
        } else {
            ch
        };
        let width = char_width(ch);
        if width == 0 {
            return;
        }
        self.clean_reset = false;
        self.last_char = Some(ch);

        if self.wrap_next {
            if self.auto_wrap {
                let wrap_y = self.cursor_y;
                let last_col = self.cols - 1;
                let idx = self.phys_row_offset(wrap_y) + last_col;
                if let Some(cell) = self.cells.get_mut(idx) {
                    cell.flags |= CELL_WRAP;
                }
                self.mark_live_row_dirty(wrap_y);
                self.cursor_x = 0;
                self.linefeed();
            }
            self.wrap_next = false;
        }

        if width == 2 && self.cursor_x + 1 >= self.cols {
            if self.auto_wrap {
                let wrap_y = self.cursor_y;
                let last_col = self.cols - 1;
                self.clear_wide_overlap_at(wrap_y, last_col);
                let (fg, bg, base_flags) = self.effective_colors();
                let idx = self.phys_row_offset(wrap_y) + last_col;
                if let Some(cell) = self.cells.get_mut(idx) {
                    *cell = Cell {
                        ch: ' ',
                        fg,
                        bg,
                        flags: (base_flags & (CELL_DEFAULT_FG | CELL_DEFAULT_BG))
                            | CELL_WIDE_SPACER
                            | CELL_WRAP,
                    };
                }
                self.mark_live_row_dirty(wrap_y);
                self.cursor_x = 0;
                self.linefeed();
            } else {
                self.cursor_x = self.cols.saturating_sub(2);
            }
        }

        let (fg, bg, base_flags) = self.effective_colors();
        let cx = self.cursor_x;
        let cy = self.cursor_y;

        if width == 2 && cx + 1 < self.cols {
            self.clear_wide_overlap_at(cy, cx);
            self.clear_wide_overlap_at(cy, cx + 1);
            let row_off = self.phys_row_offset(cy);
            if let Some(cell) = self.cells.get_mut(row_off + cx) {
                *cell = Cell {
                    ch,
                    fg,
                    bg,
                    flags: base_flags | CELL_WIDE,
                };
            }
            if let Some(spacer) = self.cells.get_mut(row_off + cx + 1) {
                *spacer = Cell {
                    ch: ' ',
                    fg,
                    bg,
                    flags: base_flags | CELL_WIDE_SPACER,
                };
            }
            self.mark_live_row_dirty(cy);

            if self.cursor_x + 2 < self.cols {
                self.cursor_x += 2;
            } else {
                self.cursor_x = self.cols - 1;
                if self.auto_wrap {
                    self.wrap_next = true;
                }
            }
        } else {
            self.clear_wide_overlap_at(cy, cx);
            let idx = self.phys_row_offset(cy) + cx;
            if let Some(cell) = self.cells.get_mut(idx) {
                *cell = Cell {
                    ch,
                    fg,
                    bg,
                    flags: base_flags,
                };
            }
            self.mark_live_row_dirty(cy);

            if self.cursor_x + 1 < self.cols {
                self.cursor_x += 1;
            } else if self.auto_wrap {
                self.wrap_next = true;
            }
        }
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x07 => {
                self.clean_reset = false;
                self.bell_rung = true;
            }
            0x08 => {
                self.wrap_next = false;
                let old_x = self.cursor_x;
                self.cursor_x = self.cursor_x.saturating_sub(1);
                if self.cursor_x != old_x {
                    self.clean_reset = false;
                    self.mark_live_row_dirty(self.cursor_y);
                }
            }
            b'\t' => {
                self.wrap_next = false;
                let old_x = self.cursor_x;
                let next_tab = ((self.cursor_x / 8) + 1) * 8;
                self.cursor_x = next_tab.min(self.cols - 1);
                if self.cursor_x != old_x {
                    self.clean_reset = false;
                    self.mark_live_row_dirty(self.cursor_y);
                }
            }
            b'\n' | 0x0b | 0x0c => {
                self.wrap_next = false;
                self.linefeed();
            }
            b'\r' => {
                self.wrap_next = false;
                if self.cursor_x != 0 {
                    self.clean_reset = false;
                    self.cursor_x = 0;
                    self.mark_live_row_dirty(self.cursor_y);
                }
            }
            0x0E => {
                self.clean_reset = false;
                self.active_charset = 1;
            }
            0x0F => {
                self.clean_reset = false;
                self.active_charset = 0;
            }
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], ignore: bool, byte: u8) {
        if ignore {
            return;
        }
        if intermediates == b"(" {
            match byte {
                b'0' => {
                    self.clean_reset = false;
                    self.charset_g0 = Charset::DecSpecialGraphics;
                }
                b'B' => {
                    self.clean_reset = false;
                    self.charset_g0 = Charset::Ascii;
                }
                _ => {}
            }
            return;
        }
        if intermediates == b")" {
            match byte {
                b'0' => {
                    self.clean_reset = false;
                    self.charset_g1 = Charset::DecSpecialGraphics;
                }
                b'B' => {
                    self.clean_reset = false;
                    self.charset_g1 = Charset::Ascii;
                }
                _ => {}
            }
            return;
        }
        if !intermediates.is_empty() {
            return;
        }
        match byte {
            b'7' => {
                self.clean_reset = false;
                self.save_cursor();
            }
            b'8' => {
                self.clean_reset = false;
                self.restore_cursor();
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
            b'c' => self.reset_in_place(),
            _ => {}
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        let Some(&cmd) = params.first() else {
            return;
        };
        match cmd {
            b"0" | b"2" if params.len() >= 2 => {
                if let Ok(title) = std::str::from_utf8(params[1]) {
                    let clean = sanitize_label(title);
                    if clean.is_empty() {
                        self.osc_title = None;
                    } else {
                        self.osc_title = Some(clean);
                    }
                    self.osc_title_dirty = true;
                    self.clean_reset = false;
                }
            }
            b"10" if params.len() >= 2 && params[1] == b"?" => {
                let spec = format_osc_rgb(self.default_fg);
                let reply = format!("\x1b]10;{spec}\x1b\\");
                self.queue_reply(reply.as_bytes());
            }
            b"11" if params.len() >= 2 && params[1] == b"?" => {
                let spec = format_osc_rgb(self.default_bg);
                let reply = format!("\x1b]11;{spec}\x1b\\");
                self.queue_reply(reply.as_bytes());
            }
            b"4" if params.len() >= 3 => {
                for pair in params[1..].chunks_exact(2) {
                    if pair[1] != b"?" {
                        continue;
                    }
                    if let Ok(idx_str) = std::str::from_utf8(pair[0]) {
                        if let Ok(idx) = idx_str.parse::<usize>() {
                            if idx < self.palette.len() {
                                let spec = format_osc_rgb(self.palette[idx]);
                                let reply = format!("\x1b]4;{idx};{spec}\x1b\\");
                                self.queue_reply(reply.as_bytes());
                            }
                        }
                    }
                }
            }
            b"52" => self.handle_osc_52(params),
            _ => {}
        }
    }

    fn csi_dispatch(
        &mut self,
        params: &Params,
        intermediates: &[u8],
        ignore: bool,
        action: char,
    ) {
        if ignore {
            return;
        }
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
        if intermediates == b" " {
            if action == 'q' {
                let ps = params
                    .iter()
                    .next()
                    .and_then(|p| p.first().copied())
                    .unwrap_or(0);
                let next_shape = match ps {
                    0 => self.default_cursor_shape,
                    1 | 2 => CursorShape::Block,
                    3 | 4 => CursorShape::Underline,
                    5 | 6 => CursorShape::Beam,
                    _ => self.cursor_shape,
                };
                if next_shape != self.cursor_shape {
                    self.clean_reset = false;
                    self.cursor_shape = next_shape;
                    self.mark_live_row_dirty(self.cursor_y);
                }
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
                    let count = n
                        .max(1)
                        .min(self.cols.saturating_mul(2))
                        .min(self.rep_budget);
                    self.rep_budget = self.rep_budget.saturating_sub(count);
                    for _ in 0..count {
                        self.print(ch);
                    }
                }
            }
            'A' => {
                self.wrap_next = false;
                let old_y = self.cursor_y;
                let top_bound = if self.origin_mode || self.cursor_y >= self.scroll_top {
                    self.scroll_top
                } else {
                    0
                };
                self.cursor_y = self.cursor_y.saturating_sub(n).max(top_bound);
                if self.cursor_y != old_y {
                    self.clean_reset = false;
                    self.mark_live_row_dirty(old_y);
                    self.mark_live_row_dirty(self.cursor_y);
                }
            }
            'B' => {
                self.wrap_next = false;
                let old_y = self.cursor_y;
                let bot_bound = if self.origin_mode || self.cursor_y <= self.scroll_bottom {
                    self.scroll_bottom
                } else {
                    self.rows - 1
                };
                self.cursor_y = (self.cursor_y + n).min(bot_bound);
                if self.cursor_y != old_y {
                    self.clean_reset = false;
                    self.mark_live_row_dirty(old_y);
                    self.mark_live_row_dirty(self.cursor_y);
                }
            }
            'C' => {
                self.wrap_next = false;
                let old_x = self.cursor_x;
                self.cursor_x = (self.cursor_x + n).min(self.cols - 1);
                if self.cursor_x != old_x {
                    self.clean_reset = false;
                    self.mark_live_row_dirty(self.cursor_y);
                }
            }
            'D' => {
                self.wrap_next = false;
                let old_x = self.cursor_x;
                self.cursor_x = self.cursor_x.saturating_sub(n);
                if self.cursor_x != old_x {
                    self.clean_reset = false;
                    self.mark_live_row_dirty(self.cursor_y);
                }
            }
            'E' => {
                self.clean_reset = false;
                self.wrap_next = false;
                let old_y = self.cursor_y;
                let bot_bound = if self.origin_mode {
                    self.scroll_bottom
                } else {
                    self.rows - 1
                };
                self.cursor_x = 0;
                self.cursor_y = (self.cursor_y + n).min(bot_bound);
                self.mark_live_row_dirty(old_y);
                self.mark_live_row_dirty(self.cursor_y);
            }
            'F' => {
                self.clean_reset = false;
                self.wrap_next = false;
                let old_y = self.cursor_y;
                let top_bound = if self.origin_mode {
                    self.scroll_top
                } else {
                    0
                };
                self.cursor_x = 0;
                self.cursor_y = self.cursor_y.saturating_sub(n).max(top_bound);
                self.mark_live_row_dirty(old_y);
                self.mark_live_row_dirty(self.cursor_y);
            }
            'G' | '`' => {
                self.wrap_next = false;
                let old_x = self.cursor_x;
                self.cursor_x = n.saturating_sub(1).min(self.cols - 1);
                if self.cursor_x != old_x {
                    self.clean_reset = false;
                    self.mark_live_row_dirty(self.cursor_y);
                }
            }
            'd' => {
                self.wrap_next = false;
                let old_y = self.cursor_y;
                if self.origin_mode {
                    self.cursor_y = (self.scroll_top + n.saturating_sub(1)).min(self.scroll_bottom);
                } else {
                    self.cursor_y = n.saturating_sub(1).min(self.rows - 1);
                }
                if self.cursor_y != old_y {
                    self.clean_reset = false;
                    self.mark_live_row_dirty(old_y);
                    self.mark_live_row_dirty(self.cursor_y);
                }
            }
            'H' | 'f' => {
                self.wrap_next = false;
                let old_x = self.cursor_x;
                let old_y = self.cursor_y;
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
                if self.origin_mode {
                    self.cursor_y = (self.scroll_top + (row - 1)).min(self.scroll_bottom);
                } else {
                    self.cursor_y = (row - 1).min(self.rows - 1);
                }
                self.cursor_x = (col - 1).min(self.cols - 1);
                if self.cursor_x != old_x || self.cursor_y != old_y {
                    self.clean_reset = false;
                    self.mark_live_row_dirty(old_y);
                    self.mark_live_row_dirty(self.cursor_y);
                }
            }
            'J' => {
                self.wrap_next = false;
                let mode = params.iter().next().and_then(|p| p.first().copied()).unwrap_or(0);
                if !matches!(mode, 0..=3) || !self.consume_grid_budget(self.cells.len()) {
                    return;
                }
                self.clean_reset = false;
                let blank = self.blank_cell();
                match mode {
                    0 => {
                        let cy = self.cursor_y;
                        let cx = self.cursor_x;
                        self.clear_wide_overlap_at(cy, cx);
                        self.row_cells_mut(cy)[cx..].fill(blank);
                        for r in (cy + 1)..self.rows {
                            self.row_cells_mut(r).fill(blank);
                        }
                        for r in cy..self.rows {
                            self.mark_live_row_dirty(r);
                        }
                    }
                    1 => {
                        let cy = self.cursor_y;
                        let cx = self.cursor_x;
                        self.clear_wide_overlap_at(cy, cx);
                        for r in 0..cy {
                            self.row_cells_mut(r).fill(blank);
                        }
                        self.row_cells_mut(cy)[..=cx].fill(blank);
                        for r in 0..=cy {
                            self.mark_live_row_dirty(r);
                        }
                    }
                    2 => {
                        self.grid_top = 0;
                        self.cells.fill(blank);
                        self.mark_all_dirty();
                    }
                    3 => self.clear_scrollback(),
                    _ => {}
                }
            }
            'K' => {
                self.wrap_next = false;
                let mode = params.iter().next().and_then(|p| p.first().copied()).unwrap_or(0);
                let cx = self.cursor_x;
                let cy = self.cursor_y;
                let cost = match mode {
                    0 => self.cols.saturating_sub(cx),
                    1 => cx + 1,
                    2 => self.cols,
                    _ => return,
                };
                if !self.consume_grid_budget(cost) {
                    return;
                }
                self.clean_reset = false;
                let blank = self.blank_cell();
                if mode == 0 || mode == 1 {
                    self.clear_wide_overlap_at(cy, cx);
                }
                let row = self.row_cells_mut(cy);
                match mode {
                    0 => row[cx..].fill(blank),
                    1 => row[..=cx].fill(blank),
                    2 => row.fill(blank),
                    _ => {}
                }
                self.mark_live_row_dirty(cy);
            }
            'X' => {
                let cx = self.cursor_x;
                let cy = self.cursor_y;
                let end = cx.saturating_add(n).min(self.cols);
                if !self.consume_grid_budget(end.saturating_sub(cx)) {
                    return;
                }
                self.clean_reset = false;
                let blank = self.blank_cell();
                self.clear_wide_overlap_at(cy, cx);
                if end > cx {
                    self.clear_wide_overlap_at(cy, end - 1);
                }
                let row = self.row_cells_mut(cy);
                row[cx..end].fill(blank);
                self.mark_live_row_dirty(cy);
            }
            'P' => {
                let cx = self.cursor_x;
                let cy = self.cursor_y;
                if !self.consume_grid_budget(self.cols.saturating_sub(cx)) {
                    return;
                }
                self.clean_reset = false;
                let blank = self.blank_cell();
                let count = n.min(self.cols - cx);
                let row = self.row_cells_mut(cy);
                let len = row.len();
                if cx > 0 && row[cx].is_wide_spacer() && row[cx - 1].is_wide() {
                    row[cx - 1] = blank;
                }
                if cx + count < len && row[cx + count].is_wide_spacer() {
                    row[cx + count] = blank;
                }
                if cx + count < len {
                    if len >= 2 && row[len - 1].is_wide_spacer() && !row[len - 2].is_wide() {
                        row[len - 1] = blank;
                    }
                    row[len - 1].flags &= !CELL_WRAP;
                    row.copy_within((cx + count)..len, cx);
                }
                row[(len - count)..len].fill(blank);
                self.mark_live_row_dirty(cy);
            }
            '@' => {
                let cx = self.cursor_x;
                let cy = self.cursor_y;
                if !self.consume_grid_budget(self.cols.saturating_sub(cx)) {
                    return;
                }
                self.clean_reset = false;
                let blank = self.blank_cell();
                let count = n.min(self.cols - cx);
                let row = self.row_cells_mut(cy);
                let len = row.len();
                if row[cx].is_wide_spacer() {
                    if cx > 0 && row[cx - 1].is_wide() {
                        row[cx - 1] = blank;
                    }
                    row[cx] = blank;
                }
                if cx + count < len {
                    row.copy_within(cx..(len - count), cx + count);
                }
                row[cx..(cx + count)].fill(blank);
                if len > 0 && row[len - 1].is_wide() {
                    row[len - 1] = blank;
                }
                self.mark_live_row_dirty(cy);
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
                    self.clean_reset = false;
                    let old_y = self.cursor_y;
                    self.scroll_top = top_idx;
                    self.scroll_bottom = bot_idx;
                    self.cursor_x = 0;
                    self.cursor_y = if self.origin_mode { top_idx } else { 0 };
                    self.wrap_next = false;
                    self.mark_live_row_dirty(old_y);
                    self.mark_live_row_dirty(self.cursor_y);
                }
            }
            's' => {
                self.clean_reset = false;
                self.save_cursor();
            }
            'u' => {
                self.clean_reset = false;
                self.restore_cursor();
            }
            'm' => self.handle_sgr(params),
            'n' => match params.iter().next().and_then(|p| p.first().copied()).unwrap_or(0) {
                5 => self.queue_reply(b"\x1b[0n"),
                6 => {
                    let row_report = if self.origin_mode {
                        self.cursor_y.saturating_sub(self.scroll_top) + 1
                    } else {
                        self.cursor_y + 1
                    };
                    let reply = format!("\x1b[{};{}R", row_report, self.cursor_x + 1);
                    self.queue_reply(reply.as_bytes());
                }
                _ => {}
            },
            'c' if params
                .iter()
                .next()
                .and_then(|p| p.first().copied())
                .unwrap_or(0)
                == 0 =>
            {
                self.queue_reply(b"\x1b[?62;22c");
            }
            _ => {}
        }
    }
}
