use vte::{Params, Perform};

use crate::clipboard::decode_base64_bounded;
use crate::pty::sanitize_label;

use super::color::{Rgb, first_csi_param, parse_extended_color};
use super::unicode::{
    char_width, is_emoji_modifier, is_regional_indicator, is_vs15_narrowing, is_vs16_widening,
    is_zwj_joinable,
};
use super::{
    CELL_BOLD, CELL_DEFAULT_BG, CELL_DEFAULT_FG, CELL_DIM, CELL_HIDDEN, CELL_ITALIC,
    CELL_STRIKETHROUGH, CELL_UNDERCURL, CELL_UNDERLINE, CELL_WIDE, CELL_WIDE_SPACER, CELL_WRAP,
    Cell, Charset, CursorShape, GraphemeState, KITTY_KBD_STACK_CAP, MouseMode, Pen, SavedCursor,
    Terminal,
};

/// Caps queued terminal status replies per read batch to prevent echo-amplification DoS.
const MAX_PENDING_REPLY_BYTES: usize = 2048;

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

/// Returns `true` when a CSI sequence has no explicit parameters (in `vte 0.15`, an
/// omitted parameter list is delivered as either empty or a single default `[0]`).
#[inline]
fn csi_has_no_explicit_params(params: &Params) -> bool {
    params.len() <= 1 && params.iter().all(|sub| sub.iter().all(|&v| v == 0))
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
                58 => {
                    // Consume underline-color sub-parameters so `2` or `0` never leak as SGR codes.
                    let _ = parse_extended_color(sub, &mut iter, &self.palette);
                }
                59 => {}
                _ => {}
            }
        }

        if !saw_any {
            self.pen = Pen::with_colors(self.default_fg, self.default_bg);
        }
        self.pen
            .refresh_effective(self.default_fg, self.default_bg, &self.palette);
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
                    self.grapheme.invalidate();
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
                47 => {
                    if enable {
                        self.enter_alt_screen(false, false);
                    } else {
                        self.leave_alt_screen(false, false);
                    }
                }
                1047 => {
                    if enable {
                        self.enter_alt_screen(true, false);
                    } else {
                        self.leave_alt_screen(true, false);
                    }
                }
                1048 => {
                    self.clean_reset = false;
                    if enable {
                        self.save_cursor();
                    } else {
                        self.restore_cursor();
                    }
                }
                1049 => {
                    if enable {
                        self.enter_alt_screen(true, true);
                    } else {
                        self.leave_alt_screen(true, true);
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
                    if enable {
                        self.sync_update_epoch = self.sync_update_epoch.wrapping_add(1);
                    }
                    self.sync_update = enable;
                }
                2027 => {
                    self.clean_reset = false;
                    self.grapheme_clustering = enable;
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
            47 | 1047 | 1049 => if self.is_alt_screen() { 1 } else { 2 },
            1000 => if self.mouse_mode == MouseMode::Normal { 1 } else { 2 },
            1002 => if self.mouse_mode == MouseMode::ButtonMotion { 1 } else { 2 },
            1003 => if self.mouse_mode == MouseMode::AnyMotion { 1 } else { 2 },
            1004 => if self.focus_reporting { 1 } else { 2 },
            1006 => if self.sgr_mouse { 1 } else { 2 },
            1048 => 2,
            2004 => if self.bracketed_paste { 1 } else { 2 },
            2026 => if self.sync_update { 1 } else { 2 },
            2027 => if self.grapheme_clustering { 1 } else { 2 },
            _ => 0,
        };
        let reply = format!("\x1b[?{ps};{status}$y");
        self.queue_reply(reply.as_bytes());
    }

    fn handle_ansi_decrqm(&mut self, params: &Params) {
        let ps = params
            .iter()
            .next()
            .and_then(|p| p.first().copied())
            .unwrap_or(0);
        let status: u8 = match ps {
            4 => if self.insert_mode { 1 } else { 2 },
            _ => 0,
        };
        let reply = format!("\x1b[{ps};{status}$y");
        self.queue_reply(reply.as_bytes());
    }

    fn handle_private_dsr(&mut self, params: &Params) {
        if params.iter().next().and_then(|p| p.first().copied()).unwrap_or(0) == 6 {
            let row_report = if self.origin_mode {
                self.cursor_y.saturating_sub(self.scroll_top) + 1
            } else {
                self.cursor_y + 1
            };
            let reply = format!("\x1b[?{};{}R", row_report, self.cursor_x + 1);
            self.queue_reply(reply.as_bytes());
        }
    }

    fn push_kitty_keyboard_flags(&mut self, flags: u8) {
        self.clean_reset = false;
        let flags = flags & 0x1F;
        if (self.kitty_kbd_len as usize) >= KITTY_KBD_STACK_CAP {
            self.kitty_kbd_stack.copy_within(1.., 0);
            self.kitty_kbd_stack[KITTY_KBD_STACK_CAP - 1] = flags;
        } else {
            self.kitty_kbd_stack[self.kitty_kbd_len as usize] = flags;
            self.kitty_kbd_len += 1;
        }
    }

    fn pop_kitty_keyboard_flags(&mut self, count: usize) {
        self.clean_reset = false;
        let drop_n = count.max(1).min(self.kitty_kbd_len as usize) as u8;
        self.kitty_kbd_len -= drop_n;
    }

    fn set_kitty_keyboard_flags(&mut self, flags: u8, mode: u16) {
        self.clean_reset = false;
        let flags = flags & 0x1F;
        if self.kitty_kbd_len == 0 {
            self.kitty_kbd_stack[0] = 0;
            self.kitty_kbd_len = 1;
        }
        let idx = ((self.kitty_kbd_len - 1) as usize).min(KITTY_KBD_STACK_CAP - 1);
        match mode {
            1 => self.kitty_kbd_stack[idx] = flags,
            2 => self.kitty_kbd_stack[idx] |= flags,
            3 => self.kitty_kbd_stack[idx] &= !flags,
            _ => {}
        }
    }

    fn query_kitty_keyboard_flags(&mut self) {
        let reply = format!("\x1b[?{}u", self.kitty_keyboard_flags());
        self.queue_reply(reply.as_bytes());
    }

    fn handle_modify_other_keys(&mut self, params: &Params) {
        if csi_has_no_explicit_params(params) {
            self.clean_reset = false;
            self.modify_other_keys = 0;
            return;
        }
        let mut it = params.iter();
        let first = it.next().and_then(|p| p.first().copied()).unwrap_or(0);
        if first == 4 {
            self.clean_reset = false;
            let val = it.next().and_then(|p| p.first().copied()).unwrap_or(0);
            self.modify_other_keys = val.min(2) as u8;
        }
    }

    fn handle_modify_other_keys_query(&mut self, params: &Params) {
        if params.iter().next().and_then(|p| p.first().copied()) == Some(4) {
            let reply = format!("\x1b[>4;{}m", self.modify_other_keys);
            self.queue_reply(reply.as_bytes());
        }
    }

    fn save_cursor(&mut self) {
        self.saved_cursor = SavedCursor {
            x: self.cursor_x,
            y: self.cursor_y,
            pen: self.pen,
            origin_mode: self.origin_mode,
            auto_wrap: self.auto_wrap,
            wrap_next: self.wrap_next,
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
        self.pen
            .refresh_effective(self.default_fg, self.default_bg, &self.palette);
        self.origin_mode = saved.origin_mode;
        self.auto_wrap = saved.auto_wrap;
        self.charset_g0 = saved.charset_g0;
        self.charset_g1 = saved.charset_g1;
        self.active_charset = saved.active_charset;
        self.wrap_next = saved.wrap_next && self.cursor_x + 1 >= self.cols && self.auto_wrap;
        self.grapheme.invalidate();
        self.mark_live_row_dirty(old_y);
        self.mark_live_row_dirty(self.cursor_y);
    }

    fn insert_blanks_at_cursor(&mut self, n: usize) {
        let cx = self.cursor_x;
        let cy = self.cursor_y;
        if !self.consume_grid_budget(self.cols.saturating_sub(cx)) {
            return;
        }
        self.clean_reset = false;
        let blank = self.blank_cell();
        let count = n.min(self.cols - cx);
        let (cleared_prev_wide, cleared_cx_spacer, cleared_last_wide) = {
            let row = self.row_cells_mut(cy);
            let len = row.len();
            let mut cleared_prev = false;
            let mut cleared_cx = false;
            if row[cx].is_wide_spacer() {
                cleared_cx = true;
                if cx > 0 && row[cx - 1].is_wide() {
                    row[cx - 1] = blank;
                    cleared_prev = true;
                }
                row[cx] = blank;
            }
            if cx + count < len {
                row.copy_within(cx..(len - count), cx + count);
            }
            row[cx..(cx + count)].fill(blank);
            let mut cleared_last = false;
            if len > 0 && row[len - 1].is_wide() {
                row[len - 1] = blank;
                cleared_last = true;
            }
            (cleared_prev, cleared_cx, cleared_last)
        };
        if self.hyperlink_max_cell_key != 0 {
            let abs_row = self.scrollback.len() + cy;
            let mono_row = self.abs_to_mono_row(abs_row);
            if self.hyperlink_max_cell_key > (mono_row << 16) {
                self.shift_hyperlinks_right_in_row(
                    abs_row,
                    cx,
                    count,
                    cleared_prev_wide,
                    cleared_cx_spacer,
                    cleared_last_wide,
                );
            }
        }
        self.mark_live_row_dirty(cy);
    }

    fn widen_last_grapheme(&mut self) {
        if !self.grapheme.valid || self.grapheme.width != 1 {
            return;
        }
        let prev_row = self.grapheme.row as usize;
        let prev_col = self.grapheme.col as usize;
        if prev_row >= self.rows || prev_col >= self.cols {
            self.grapheme.invalidate();
            return;
        }
        let lead_cell = self.row_cells(prev_row)[prev_col];
        if lead_cell.ch != self.grapheme.base {
            self.grapheme.invalidate();
            return;
        }

        let prev_abs = self.scrollback.len() + prev_row;
        let prev_mono = self.abs_to_mono_row(prev_abs);
        let existing_url = if self.hyperlink_max_cell_key > Self::pack_cell_key(prev_mono, prev_col)
        {
            self.hyperlink_url_at_mono(prev_mono, prev_col)
        } else {
            None
        };

        if prev_col + 1 < self.cols {
            self.clean_reset = false;
            if self.insert_mode && prev_col + 2 < self.cols {
                let saved_x = self.cursor_x;
                self.cursor_x = prev_col + 1;
                self.insert_blanks_at_cursor(1);
                self.cursor_x = saved_x;
            }
            self.clear_wide_overlap_at(prev_row, prev_col + 1);
            let spacer_flags = (lead_cell.flags & !(CELL_WIDE | CELL_WRAP)) | CELL_WIDE_SPACER;
            let row = self.row_cells_mut(prev_row);
            row[prev_col].flags |= CELL_WIDE;
            row[prev_col + 1] = Cell {
                ch: ' ',
                fg: lead_cell.fg,
                bg: lead_cell.bg,
                flags: spacer_flags,
            };
            if let Some(url) = existing_url {
                if self.hyperlink_max_cell_key > Self::pack_cell_key(prev_mono, prev_col) {
                    self.clear_hyperlink_range_mono(prev_mono, prev_col, prev_col + 1);
                }
                if let Some(id) = self.intern_hyperlink(&url) {
                    self.record_hyperlink_span_mono(prev_mono, prev_col, prev_col + 1, id);
                }
            } else if self.hyperlink_max_cell_key > Self::pack_cell_key(prev_mono, prev_col + 1) {
                self.clear_hyperlink_range_mono(prev_mono, prev_col + 1, prev_col + 1);
            }
            self.mark_live_row_dirty(prev_row);
            if prev_col + 2 < self.cols {
                self.cursor_x = prev_col + 2;
                self.wrap_next = false;
            } else {
                self.cursor_x = self.cols - 1;
                self.wrap_next = self.auto_wrap;
            }
            self.grapheme.width = 2;
        } else if self.auto_wrap {
            self.clean_reset = false;
            let mut wrap_blank = self.blank_cell();
            wrap_blank.flags |= CELL_WIDE_SPACER | CELL_WRAP;
            self.row_cells_mut(prev_row)[prev_col] = wrap_blank;
            if self.hyperlink_max_cell_key > Self::pack_cell_key(prev_mono, prev_col) {
                self.clear_hyperlink_range_mono(prev_mono, prev_col, prev_col);
            }
            self.mark_live_row_dirty(prev_row);

            let base = self.grapheme.base;
            self.cursor_x = 0;
            self.wrap_next = false;
            self.linefeed();

            let next_row = self.cursor_y;
            if self.insert_mode {
                self.insert_blanks_at_cursor(2);
            }
            self.clear_wide_overlap_at(next_row, 0);
            self.clear_wide_overlap_at(next_row, 1);
            let lead_flags = (lead_cell.flags & !(CELL_WIDE_SPACER | CELL_WRAP)) | CELL_WIDE;
            let spacer_flags = (lead_cell.flags & !(CELL_WIDE | CELL_WRAP)) | CELL_WIDE_SPACER;
            let row = self.row_cells_mut(next_row);
            row[0] = Cell {
                ch: lead_cell.ch,
                fg: lead_cell.fg,
                bg: lead_cell.bg,
                flags: lead_flags,
            };
            row[1] = Cell {
                ch: ' ',
                fg: lead_cell.fg,
                bg: lead_cell.bg,
                flags: spacer_flags,
            };
            let next_abs = self.scrollback.len() + next_row;
            let next_mono = self.abs_to_mono_row(next_abs);
            if let Some(url) = existing_url {
                if self.hyperlink_max_cell_key > Self::pack_cell_key(next_mono, 0) {
                    self.clear_hyperlink_range_mono(next_mono, 0, 1);
                }
                if let Some(id) = self.intern_hyperlink(&url) {
                    self.record_hyperlink_span_mono(next_mono, 0, 1, id);
                }
            } else if self.hyperlink_max_cell_key > Self::pack_cell_key(next_mono, 0) {
                self.clear_hyperlink_range_mono(next_mono, 0, 1);
            }
            self.mark_live_row_dirty(next_row);
            if self.cols > 2 {
                self.cursor_x = 2;
                self.wrap_next = false;
            } else {
                self.cursor_x = self.cols - 1;
                self.wrap_next = true;
            }
            self.grapheme = GraphemeState {
                base,
                row: next_row as u16,
                col: 0,
                width: 2,
                zwj_pending: false,
                ri_open: false,
                valid: true,
            };
        }
    }

    fn narrow_last_grapheme(&mut self) {
        if !self.grapheme.valid || self.grapheme.width != 2 {
            return;
        }
        let prev_row = self.grapheme.row as usize;
        let prev_col = self.grapheme.col as usize;
        if prev_row >= self.rows || prev_col >= self.cols {
            self.grapheme.invalidate();
            return;
        }
        if self.row_cells(prev_row)[prev_col].ch != self.grapheme.base {
            self.grapheme.invalidate();
            return;
        }
        self.clean_reset = false;
        let blank = self.blank_cell();
        let cleared_spacer = {
            let row = self.row_cells_mut(prev_row);
            row[prev_col].flags &= !CELL_WIDE;
            if prev_col + 1 < row.len() && row[prev_col + 1].is_wide_spacer() {
                row[prev_col + 1] = blank;
                true
            } else {
                false
            }
        };
        if cleared_spacer && self.hyperlink_max_cell_key != 0 {
            let prev_mono = self.abs_to_mono_row(self.scrollback.len() + prev_row);
            if self.hyperlink_max_cell_key > Self::pack_cell_key(prev_mono, prev_col + 1) {
                self.clear_hyperlink_range_mono(prev_mono, prev_col + 1, prev_col + 1);
            }
        }
        self.cursor_x = (prev_col + 1).min(self.cols - 1);
        self.wrap_next = false;
        self.grapheme.width = 1;
        self.mark_live_row_dirty(prev_row);
    }

    #[cold]
    #[inline(never)]
    fn handle_pending_wrap(&mut self) {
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

    #[inline(always)]
    fn print_ascii_fast(&mut self, ch: char) {
        self.clean_reset = false;
        self.last_char = Some(ch);

        if self.wrap_next {
            self.handle_pending_wrap();
        }

        let cx = self.cursor_x;
        let cy = self.cursor_y;
        let row_off = self.phys_row_offset(cy);
        let idx = row_off + cx;
        let (fg, bg, base_flags) = self.effective_colors();

        if let Some(cell) = self.cells.get_mut(idx) {
            let old_flags = cell.flags;
            *cell = Cell {
                ch,
                fg,
                bg,
                flags: base_flags,
            };
            if (old_flags & (CELL_WIDE | CELL_WIDE_SPACER)) != 0 {
                self.clear_wide_overlap_at_cold(cy, row_off, cx, old_flags);
            }
        }
        if self.hyperlink_max_cell_key != 0 {
            let mono_row = self.abs_to_mono_row(self.scrollback.len() + cy);
            let cell_key = Self::pack_cell_key(mono_row, cx);
            if self.hyperlink_max_cell_key > cell_key {
                self.clear_hyperlink_cell_cold(mono_row, cx);
            }
        }
        self.mark_live_row_dirty(cy);

        if cx + 1 < self.cols {
            self.cursor_x = cx + 1;
        } else if self.auto_wrap {
            self.wrap_next = true;
        }

        if matches!(ch, '0'..='9' | '#' | '*') {
            self.grapheme = GraphemeState {
                base: ch,
                row: cy as u16,
                col: cx as u16,
                width: 1,
                zwj_pending: false,
                ri_open: false,
                valid: true,
            };
        } else {
            self.grapheme.valid = false;
        }
    }

    #[inline(never)]
    fn record_hyperlink_ascii_fast(&mut self, ch: char, id: u32) {
        self.clean_reset = false;
        self.last_char = Some(ch);

        if self.wrap_next {
            self.handle_pending_wrap();
        }

        let cx = self.cursor_x;
        let cy = self.cursor_y;
        let row_off = self.phys_row_offset(cy);
        let idx = row_off + cx;
        let (fg, bg, base_flags) = self.effective_colors();

        if let Some(cell) = self.cells.get_mut(idx) {
            let old_flags = cell.flags;
            *cell = Cell {
                ch,
                fg,
                bg,
                flags: base_flags,
            };
            if (old_flags & (CELL_WIDE | CELL_WIDE_SPACER)) != 0 {
                self.clear_wide_overlap_at_cold(cy, row_off, cx, old_flags);
            }
        }

        let mono_row = self.abs_to_mono_row(self.scrollback.len() + cy);
        let cx_u16 = cx as u16;
        let extended = self
            .hyperlink_store
            .as_deref_mut()
            .and_then(|store| store.spans.back_mut())
            .is_some_and(|back| {
                if back.mono_row == mono_row
                    && back.id == id
                    && back.end_col.checked_add(1) == Some(cx_u16)
                {
                    back.end_col = cx_u16;
                    true
                } else {
                    false
                }
            });
        if extended {
            self.hyperlink_max_cell_key = (mono_row << 16).saturating_add((cx_u16 as u64) + 1);
        } else {
            self.record_hyperlink_span_mono(mono_row, cx, cx, id);
        }

        self.mark_live_row_dirty(cy);

        if cx + 1 < self.cols {
            self.cursor_x = cx + 1;
        } else if self.auto_wrap {
            self.wrap_next = true;
        }

        if matches!(ch, '0'..='9' | '#' | '*') {
            self.grapheme = GraphemeState {
                base: ch,
                row: cy as u16,
                col: cx as u16,
                width: 1,
                zwj_pending: false,
                ri_open: false,
                valid: true,
            };
        } else {
            self.grapheme.valid = false;
        }
    }

    #[cold]
    #[inline(never)]
    fn print_slow(&mut self, ch: char) {
        let ch = if self.active_charset_is_dec_graphics() {
            map_dec_special_graphics(ch)
        } else {
            ch
        };

        if self.grapheme_clustering {
            if ch == '\u{200D}' {
                if self.grapheme.valid
                    && self.grapheme.width > 0
                    && !self.grapheme.base.is_ascii()
                {
                    self.grapheme.zwj_pending = true;
                    self.grapheme.ri_open = false;
                }
                return;
            }

            if self.grapheme.valid && self.grapheme.zwj_pending {
                if ch == '\u{FE0F}'
                    || ch == '\u{FE0E}'
                    || is_emoji_modifier(ch)
                    || is_zwj_joinable(ch)
                {
                    self.grapheme.zwj_pending = false;
                    return;
                }
                self.grapheme.zwj_pending = false;
            }

            if ch == '\u{FE0F}' {
                if self.grapheme.valid
                    && self.grapheme.width == 1
                    && is_vs16_widening(self.grapheme.base)
                {
                    self.widen_last_grapheme();
                }
                return;
            }

            if ch == '\u{FE0E}' {
                if self.grapheme.valid
                    && self.grapheme.width == 2
                    && is_vs15_narrowing(self.grapheme.base)
                {
                    self.narrow_last_grapheme();
                }
                return;
            }

            if ch == '\u{20E3}' {
                if self.grapheme.valid
                    && self.grapheme.width == 1
                    && matches!(self.grapheme.base, '0'..='9' | '#' | '*')
                {
                    self.widen_last_grapheme();
                }
                return;
            }

            if is_emoji_modifier(ch) && self.grapheme.valid {
                if self.grapheme.width == 2 {
                    self.grapheme.ri_open = false;
                    return;
                }
                if self.grapheme.width == 1 && is_vs16_widening(self.grapheme.base) {
                    self.widen_last_grapheme();
                    return;
                }
            }

            if is_regional_indicator(ch) {
                if self.grapheme.valid && self.grapheme.ri_open {
                    self.grapheme.ri_open = false;
                    return;
                }
                self.print_with_width(ch, 2, true);
                return;
            }
        }

        let width = char_width(ch);
        if width == 0 {
            self.grapheme.ri_open = false;
            return;
        }
        self.print_with_width(ch, width, false);
    }

    fn print_with_width(&mut self, ch: char, width: usize, ri_open: bool) {
        self.clean_reset = false;
        self.last_char = Some(ch);

        if self.wrap_next {
            self.handle_pending_wrap();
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
                if self.hyperlink_max_cell_key != 0 {
                    let wrap_mono = self.abs_to_mono_row(self.scrollback.len() + wrap_y);
                    if self.hyperlink_max_cell_key > Self::pack_cell_key(wrap_mono, last_col) {
                        self.clear_hyperlink_range_budgeted(wrap_mono, last_col, last_col);
                    }
                }
                self.mark_live_row_dirty(wrap_y);
                self.cursor_x = 0;
                self.linefeed();
            } else {
                self.cursor_x = self.cols.saturating_sub(2);
            }
        }

        if self.insert_mode {
            self.insert_blanks_at_cursor(width);
        }

        let (fg, bg, base_flags) = self.effective_colors();
        let cx = self.cursor_x;
        let cy = self.cursor_y;
        let actual_width: u8;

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
            actual_width = 2;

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
            actual_width = 1;

            if self.cursor_x + 1 < self.cols {
                self.cursor_x += 1;
            } else if self.auto_wrap {
                self.wrap_next = true;
            }
        }

        let span_end = cx + (actual_width as usize) - 1;
        if let Some(id) = self.active_hyperlink {
            let mono_row = self.abs_to_mono_row(self.scrollback.len() + cy);
            self.record_hyperlink_span_mono(mono_row, cx, span_end, id);
        } else if self.hyperlink_max_cell_key != 0 {
            let mono_row = self.abs_to_mono_row(self.scrollback.len() + cy);
            if self.hyperlink_max_cell_key > Self::pack_cell_key(mono_row, cx) {
                self.clear_hyperlink_range_budgeted(mono_row, cx, span_end);
            }
        }

        self.grapheme = GraphemeState {
            base: ch,
            row: cy as u16,
            col: cx as u16,
            width: actual_width,
            zwj_pending: false,
            ri_open,
            valid: true,
        };
    }

    fn handle_osc_8(&mut self, params: &[&[u8]]) {
        self.clean_reset = false;
        if params.len() < 3 {
            self.set_active_hyperlink(None);
            return;
        }

        if params.len() == 3 {
            let uri_bytes = params[2];
            if uri_bytes.is_empty() {
                self.set_active_hyperlink(None);
                return;
            }
            match std::str::from_utf8(uri_bytes) {
                Ok(uri) => self.set_active_hyperlink(Some(uri)),
                Err(_) => self.set_active_hyperlink(None),
            }
            return;
        }

        // Rejoin URI parts when the URI itself contains `;` delimiters.
        let mut total_len = params.len() - 3;
        for part in &params[2..] {
            total_len = total_len.saturating_add(part.len());
            if total_len > crate::url::MAX_URL_BYTES {
                self.set_active_hyperlink(None);
                return;
            }
        }
        let mut joined = String::with_capacity(total_len);
        for (idx, part) in params[2..].iter().enumerate() {
            if idx > 0 {
                joined.push(';');
            }
            let Ok(seg) = std::str::from_utf8(part) else {
                self.set_active_hyperlink(None);
                return;
            };
            joined.push_str(seg);
        }
        self.set_active_hyperlink(Some(&joined));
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
    #[inline(always)]
    fn print(&mut self, ch: char) {
        let cp = ch as u32;
        if (0x20..=0x7E).contains(&cp)
            && !self.insert_mode
            && !self.active_charset_is_dec_graphics()
            && !self.grapheme.zwj_pending
        {
            if let Some(id) = self.active_hyperlink {
                self.record_hyperlink_ascii_fast(ch, id);
            } else {
                self.print_ascii_fast(ch);
            }
            return;
        }
        self.print_slow(ch);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x07 => {
                self.clean_reset = false;
                self.bell_rung = true;
            }
            0x08 => {
                self.wrap_next = false;
                self.grapheme.invalidate();
                let old_x = self.cursor_x;
                self.cursor_x = self.cursor_x.saturating_sub(1);
                if self.cursor_x != old_x {
                    self.clean_reset = false;
                    self.mark_live_row_dirty(self.cursor_y);
                }
            }
            b'\t' => {
                self.wrap_next = false;
                self.grapheme.invalidate();
                let old_x = self.cursor_x;
                self.cursor_x = self.next_tab_stop(self.cursor_x);
                if self.cursor_x != old_x {
                    self.clean_reset = false;
                    self.mark_live_row_dirty(self.cursor_y);
                }
            }
            b'\n' | 0x0b | 0x0c => {
                self.wrap_next = false;
                self.grapheme.invalidate();
                self.linefeed();
            }
            b'\r' => {
                self.wrap_next = false;
                self.grapheme.invalidate();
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
                self.grapheme.invalidate();
                self.linefeed();
            }
            b'E' => {
                self.wrap_next = false;
                self.grapheme.invalidate();
                self.cursor_x = 0;
                self.linefeed();
            }
            b'H' => {
                self.clean_reset = false;
                self.set_tab_stop(self.cursor_x);
            }
            b'M' => {
                self.wrap_next = false;
                self.grapheme.invalidate();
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
            b"8" => self.handle_osc_8(params),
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
            match action {
                'h' | 'l' => self.handle_private_mode(params, action),
                'n' => self.handle_private_dsr(params),
                'u' if csi_has_no_explicit_params(params) => self.query_kitty_keyboard_flags(),
                'm' => self.handle_modify_other_keys_query(params),
                _ => {}
            }
            return;
        }
        if intermediates == b">" {
            let first = params
                .iter()
                .next()
                .and_then(|p| p.first().copied())
                .unwrap_or(0);
            match action {
                'c' if first == 0 => {
                    self.queue_reply(b"\x1b[>0;101;0c");
                }
                'q' if first == 0 => {
                    let reply = format!("\x1bP>|niri-term {}\x1b\\", env!("CARGO_PKG_VERSION"));
                    self.queue_reply(reply.as_bytes());
                }
                'u' => {
                    self.push_kitty_keyboard_flags(first as u8);
                }
                'm' => {
                    self.handle_modify_other_keys(params);
                }
                _ => {}
            }
            return;
        }
        if intermediates == b"<" {
            if action == 'u' {
                self.pop_kitty_keyboard_flags(first_csi_param(params, 1));
            }
            return;
        }
        if intermediates == b"=" {
            if action == 'u' {
                let mut it = params.iter();
                let flags = it
                    .next()
                    .and_then(|p| p.first().copied())
                    .unwrap_or(0) as u8;
                let mode = it
                    .next()
                    .and_then(|p| p.first().copied())
                    .map(|v| if v == 0 { 1 } else { v })
                    .unwrap_or(1);
                self.set_kitty_keyboard_flags(flags, mode);
            }
            return;
        }
        if intermediates == b"?$" {
            if action == 'p' {
                self.handle_decrqm(params);
            }
            return;
        }
        if intermediates == b"$" {
            if action == 'p' {
                self.handle_ansi_decrqm(params);
            }
            return;
        }
        if intermediates == b"!" {
            if action == 'p' {
                self.soft_reset();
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
                    let max_rep = self.cols.saturating_mul(self.rows).max(4096);
                    let count = n.max(1).min(max_rep).min(self.rep_budget);
                    if count > 0 && self.consume_grid_budget(count) {
                        self.rep_budget = self.rep_budget.saturating_sub(count);
                        for _ in 0..count {
                            self.print(ch);
                        }
                    }
                }
            }
            'A' => {
                self.wrap_next = false;
                self.grapheme.invalidate();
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
            'B' | 'e' => {
                self.wrap_next = false;
                self.grapheme.invalidate();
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
            'C' | 'a' => {
                self.wrap_next = false;
                self.grapheme.invalidate();
                let old_x = self.cursor_x;
                self.cursor_x = (self.cursor_x + n).min(self.cols - 1);
                if self.cursor_x != old_x {
                    self.clean_reset = false;
                    self.mark_live_row_dirty(self.cursor_y);
                }
            }
            'D' => {
                self.wrap_next = false;
                self.grapheme.invalidate();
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
                self.grapheme.invalidate();
                let old_y = self.cursor_y;
                let bot_bound = if self.origin_mode
                    || (self.cursor_y >= self.scroll_top && self.cursor_y <= self.scroll_bottom)
                {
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
                self.grapheme.invalidate();
                let old_y = self.cursor_y;
                let top_bound = if self.origin_mode
                    || (self.cursor_y >= self.scroll_top && self.cursor_y <= self.scroll_bottom)
                {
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
                self.grapheme.invalidate();
                let old_x = self.cursor_x;
                self.cursor_x = n.saturating_sub(1).min(self.cols - 1);
                if self.cursor_x != old_x {
                    self.clean_reset = false;
                    self.mark_live_row_dirty(self.cursor_y);
                }
            }
            'I' => {
                self.wrap_next = false;
                self.grapheme.invalidate();
                if !self.consume_grid_budget(1) {
                    return;
                }
                let old_x = self.cursor_x;
                self.cursor_x = self.next_tab_stop_n(self.cursor_x, n);
                if self.cursor_x != old_x {
                    self.clean_reset = false;
                    self.mark_live_row_dirty(self.cursor_y);
                }
            }
            'Z' => {
                self.wrap_next = false;
                self.grapheme.invalidate();
                if !self.consume_grid_budget(1) {
                    return;
                }
                let old_x = self.cursor_x;
                self.cursor_x = self.prev_tab_stop_n(self.cursor_x, n);
                if self.cursor_x != old_x {
                    self.clean_reset = false;
                    self.mark_live_row_dirty(self.cursor_y);
                }
            }
            'd' => {
                self.wrap_next = false;
                self.grapheme.invalidate();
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
            'g' => {
                let mode = params
                    .iter()
                    .next()
                    .and_then(|p| p.first().copied())
                    .unwrap_or(0);
                match mode {
                    0 => {
                        self.clean_reset = false;
                        self.clear_tab_stop(self.cursor_x);
                    }
                    3 => {
                        self.clean_reset = false;
                        self.clear_all_tab_stops();
                    }
                    _ => {}
                }
            }
            'h' | 'l' => {
                let enable = action == 'h';
                for sub in params.iter() {
                    if sub.first().copied().unwrap_or(0) == 4 {
                        self.clean_reset = false;
                        self.insert_mode = enable;
                    }
                }
            }
            'H' | 'f' => {
                self.wrap_next = false;
                self.grapheme.invalidate();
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
                self.grapheme.invalidate();
                let mode = params.iter().next().and_then(|p| p.first().copied()).unwrap_or(0);
                if !matches!(mode, 0..=3) || !self.consume_grid_budget(self.cells.len()) {
                    return;
                }
                self.clean_reset = false;
                let blank = self.blank_cell();
                let hist_len = self.scrollback.len();
                match mode {
                    0 => {
                        let cy = self.cursor_y;
                        let cx = self.cursor_x;
                        if cy == 0 && cx == 0 {
                            self.grid_top = 0;
                            self.cells.fill(blank);
                            self.clear_hyperlink_rows(hist_len, hist_len + self.rows - 1);
                            self.mark_all_dirty();
                        } else {
                            self.clear_wide_overlap_at(cy, cx);
                            self.row_cells_mut(cy)[cx..].fill(blank);
                            for r in (cy + 1)..self.rows {
                                self.row_cells_mut(r).fill(blank);
                            }
                            if self.hyperlink_max_cell_key != 0 {
                                let mono_row = self.abs_to_mono_row(hist_len + cy);
                                if self.hyperlink_max_cell_key > Self::pack_cell_key(mono_row, cx) {
                                    self.clear_hyperlink_range_mono(mono_row, cx, self.cols - 1);
                                    if cy + 1 < self.rows {
                                        self.clear_hyperlink_rows(
                                            hist_len + cy + 1,
                                            hist_len + self.rows - 1,
                                        );
                                    }
                                }
                            }
                            for r in cy..self.rows {
                                self.mark_live_row_dirty(r);
                            }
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
                        if self.hyperlink_max_cell_key != 0 {
                            let mono_start = self.abs_to_mono_row(hist_len);
                            if self.hyperlink_max_cell_key > (mono_start << 16) {
                                if cy > 0 {
                                    self.clear_hyperlink_rows(hist_len, hist_len + cy - 1);
                                }
                                self.clear_hyperlink_range(hist_len + cy, 0, cx);
                            }
                        }
                        for r in 0..=cy {
                            self.mark_live_row_dirty(r);
                        }
                    }
                    2 => {
                        self.grid_top = 0;
                        self.cells.fill(blank);
                        self.clear_hyperlink_rows(hist_len, hist_len + self.rows - 1);
                        self.mark_all_dirty();
                    }
                    3 => self.clear_scrollback(),
                    _ => {}
                }
            }
            'K' => {
                self.wrap_next = false;
                self.grapheme.invalidate();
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
                if self.hyperlink_max_cell_key != 0 {
                    let abs_row = self.scrollback.len() + cy;
                    let mono_row = self.abs_to_mono_row(abs_row);
                    if self.hyperlink_max_cell_key > (mono_row << 16) {
                        match mode {
                            0 => self.clear_hyperlink_range_mono(mono_row, cx, self.cols - 1),
                            1 => self.clear_hyperlink_range_mono(mono_row, 0, cx),
                            2 => self.clear_hyperlink_rows(abs_row, abs_row),
                            _ => {}
                        }
                    }
                }
                self.mark_live_row_dirty(cy);
            }
            'X' => {
                self.wrap_next = false;
                self.grapheme.invalidate();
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
                if end > cx && self.hyperlink_max_cell_key != 0 {
                    let mono_row = self.abs_to_mono_row(self.scrollback.len() + cy);
                    if self.hyperlink_max_cell_key > Self::pack_cell_key(mono_row, cx) {
                        self.clear_hyperlink_range_mono(mono_row, cx, end - 1);
                    }
                }
                self.mark_live_row_dirty(cy);
            }
            'P' => {
                self.wrap_next = false;
                self.grapheme.invalidate();
                let cx = self.cursor_x;
                let cy = self.cursor_y;
                if !self.consume_grid_budget(self.cols.saturating_sub(cx)) {
                    return;
                }
                self.clean_reset = false;
                let blank = self.blank_cell();
                let count = n.min(self.cols - cx);
                let (cleared_prev_wide, cleared_next_wide) = {
                    let row = self.row_cells_mut(cy);
                    let len = row.len();
                    let mut cleared_prev = false;
                    if cx > 0 && row[cx].is_wide_spacer() && row[cx - 1].is_wide() {
                        row[cx - 1] = blank;
                        cleared_prev = true;
                    }
                    let mut cleared_next = false;
                    if cx + count < len && row[cx + count].is_wide_spacer() {
                        row[cx + count] = blank;
                        cleared_next = true;
                    }
                    if cx + count < len {
                        if len >= 2 && row[len - 1].is_wide_spacer() && !row[len - 2].is_wide() {
                            row[len - 1] = blank;
                        }
                        row[len - 1].flags &= !CELL_WRAP;
                        row.copy_within((cx + count)..len, cx);
                    }
                    row[(len - count)..len].fill(blank);
                    (cleared_prev, cleared_next)
                };
                if self.hyperlink_max_cell_key != 0 {
                    let abs_row = self.scrollback.len() + cy;
                    let mono_row = self.abs_to_mono_row(abs_row);
                    if self.hyperlink_max_cell_key > (mono_row << 16) {
                        self.shift_hyperlinks_left_in_row(
                            abs_row,
                            cx,
                            count,
                            cleared_prev_wide,
                            cleared_next_wide,
                        );
                    }
                }
                self.mark_live_row_dirty(cy);
            }
            '@' => {
                self.wrap_next = false;
                self.grapheme.invalidate();
                self.insert_blanks_at_cursor(n);
            }
            'L' if self.cursor_y >= self.scroll_top && self.cursor_y <= self.scroll_bottom => {
                self.cursor_x = 0;
                self.wrap_next = false;
                self.grapheme.invalidate();
                self.scroll_down(self.cursor_y, self.scroll_bottom, n);
            }
            'M' if self.cursor_y >= self.scroll_top && self.cursor_y <= self.scroll_bottom => {
                self.cursor_x = 0;
                self.wrap_next = false;
                self.grapheme.invalidate();
                self.scroll_up(self.cursor_y, self.scroll_bottom, n);
            }
            'S' => {
                self.wrap_next = false;
                self.grapheme.invalidate();
                self.scroll_up(self.scroll_top, self.scroll_bottom, n);
            }
            'T' => {
                self.wrap_next = false;
                self.grapheme.invalidate();
                self.scroll_down(self.scroll_top, self.scroll_bottom, n);
            }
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
                    self.grapheme.invalidate();
                    self.mark_live_row_dirty(old_y);
                    self.mark_live_row_dirty(self.cursor_y);
                }
            }
            's' if csi_has_no_explicit_params(params) => {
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
            't' => {
                if params
                    .iter()
                    .next()
                    .and_then(|p| p.first().copied())
                    .unwrap_or(0)
                    == 18
                {
                    let reply = format!("\x1b[8;{};{}t", self.rows, self.cols);
                    self.queue_reply(reply.as_bytes());
                }
            }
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
