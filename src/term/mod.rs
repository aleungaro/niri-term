mod ansi;
pub mod color;
mod history;
mod parser;
#[cfg(test)]
mod tests;
pub mod unicode;

use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use crate::clipboard::Selection;
use color::{ANSI_16, DEFAULT_BG, DEFAULT_FG, Rgb};

pub use parser::BoundedVteParser;

/// Hard upper bounds on terminal grid dimensions to bound cell allocation size.
pub const MAX_COLS: usize = 1024;
pub const MAX_ROWS: usize = 512;

/// Hard upper bound on scrollback line count.
pub const MAX_SCROLLBACK_LINES: usize = 100_000;

/// Hard upper bound on total cells retained in scrollback (~96 MiB at 12 B/Cell).
pub const MAX_SCROLLBACK_CELLS: usize = 8 * 1024 * 1024;

/// Maximum distinct `OSC 8` hyperlink URLs retained per screen buffer.
pub(crate) const MAX_HYPERLINKS: usize = 512;

/// Maximum `OSC 8` hyperlink cell spans retained per screen buffer.
pub(crate) const MAX_HYPERLINK_SPANS: usize = 4096;

/// Sparse cell span carrying an `OSC 8` hyperlink ID (keeps `size_of::<Cell>() == 12`).
///
/// Uses monotonic row coordinates (`scrollback_evicted_rows + abs_row`) so scrollback eviction
/// pops expired front spans in amortized `O(1)` without rewriting surviving spans.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HyperlinkSpan {
    pub mono_row: u64,
    pub start_col: u16,
    pub end_col: u16,
    pub id: u32,
}

/// Lazily boxed `OSC 8` hyperlink store (zero `HashMap` RNG syscalls and zero heap allocations
/// until the first valid `OSC 8` hyperlink arrives).
pub(crate) struct HyperlinkStore {
    pub(crate) next_id: u32,
    pub(crate) urls_by_id: HashMap<u32, (Rc<str>, u32)>,
    pub(crate) id_by_url: HashMap<Rc<str>, u32>,
    pub(crate) spans: VecDeque<HyperlinkSpan>,
}

/// Number of `u64` words needed to store inline tab-stop bits across `MAX_COLS` columns.
pub(crate) const TAB_STOP_WORDS: usize = MAX_COLS / 64;

/// Maximum inline stack depth for Kitty keyboard protocol flags per screen buffer.
pub(crate) const KITTY_KBD_STACK_CAP: usize = 8;

/// Default tab-stop bitmask: stops at every multiple of 8 (`8, 16, 24, ...`).
pub(crate) const fn default_tab_stops() -> [u64; TAB_STOP_WORDS] {
    let mut stops = [0x0101_0101_0101_0101u64; TAB_STOP_WORDS];
    stops[0] &= !1u64;
    stops
}

/// Per-PTY-read-batch character repetition budget for `CSI b` (REP) DoS protection.
pub(crate) const DEFAULT_REP_BUDGET: usize = 65_536;

/// Per-PTY-read-batch cell operation budget for bulk grid mutations (`CSI J`,
/// `CSI K`/`X`/`P`/`@`, `ESC c`, alt-screen switches, and scrolling) to prevent CPU-amplification DoS.
pub(crate) const DEFAULT_GRID_OP_BUDGET: usize = 8 * 1024 * 1024;

#[cfg(test)]
pub const DEFAULT_MAX_SCROLLBACK: usize = 3_000;

pub const CELL_BOLD: u16 = 1 << 0;
pub const CELL_DIM: u16 = 1 << 1;
pub const CELL_ITALIC: u16 = 1 << 2;
pub const CELL_UNDERLINE: u16 = 1 << 3;
pub const CELL_UNDERCURL: u16 = 1 << 4;
pub const CELL_STRIKETHROUGH: u16 = 1 << 5;
pub const CELL_HIDDEN: u16 = 1 << 6;
pub const CELL_WIDE: u16 = 1 << 7;
pub const CELL_WIDE_SPACER: u16 = 1 << 8;
pub const CELL_WRAP: u16 = 1 << 9;
pub const CELL_DEFAULT_FG: u16 = 1 << 10;
pub const CELL_DEFAULT_BG: u16 = 1 << 11;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub fg: Rgb,
    pub bg: Rgb,
    pub flags: u16,
}

impl Cell {
    pub const fn empty(fg: Rgb, bg: Rgb) -> Self {
        Self {
            ch: ' ',
            fg,
            bg,
            flags: CELL_DEFAULT_FG | CELL_DEFAULT_BG,
        }
    }

    #[inline]
    pub const fn is_bold(self) -> bool {
        (self.flags & CELL_BOLD) != 0
    }

    #[inline]
    pub const fn is_dim(self) -> bool {
        (self.flags & CELL_DIM) != 0
    }

    #[inline]
    pub const fn is_italic(self) -> bool {
        (self.flags & CELL_ITALIC) != 0
    }

    #[inline]
    pub const fn is_underline(self) -> bool {
        (self.flags & CELL_UNDERLINE) != 0
    }

    #[inline]
    pub const fn is_undercurl(self) -> bool {
        (self.flags & CELL_UNDERCURL) != 0
    }

    #[inline]
    pub const fn is_strikethrough(self) -> bool {
        (self.flags & CELL_STRIKETHROUGH) != 0
    }

    #[inline]
    pub const fn is_hidden(self) -> bool {
        (self.flags & CELL_HIDDEN) != 0
    }

    #[inline]
    pub const fn is_wide(self) -> bool {
        (self.flags & CELL_WIDE) != 0
    }

    #[inline]
    pub const fn is_wide_spacer(self) -> bool {
        (self.flags & CELL_WIDE_SPACER) != 0
    }

    #[inline]
    pub const fn is_wrapped(self) -> bool {
        (self.flags & CELL_WRAP) != 0
    }
}

impl Default for Cell {
    fn default() -> Self {
        Self::empty(DEFAULT_FG, DEFAULT_BG)
    }
}

/// Visual terminal cursor shape controlled by config or `DECSCUSR` (`CSI Ps SP q`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CursorShape {
    #[default]
    Block,
    Beam,
    Underline,
}

/// Active xterm mouse reporting mode (`?1000`, `?1002`, `?1003`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MouseMode {
    #[default]
    None,
    Normal,
    ButtonMotion,
    AnyMotion,
}

/// Compact summary of which visible terminal rows changed since the last frame render.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct DirtyState {
    pub all: bool,
    pub rows: [u64; 4],
}

impl DirtyState {
    #[cfg(test)]
    pub const fn all() -> Self {
        Self {
            all: true,
            rows: [u64::MAX; 4],
        }
    }

    #[cfg(test)]
    pub const fn empty() -> Self {
        Self {
            all: false,
            rows: [0; 4],
        }
    }

    #[cfg(test)]
    #[inline]
    pub const fn is_empty(self) -> bool {
        !self.all && (self.rows[0] | self.rows[1] | self.rows[2] | self.rows[3]) == 0
    }

    #[inline]
    pub const fn is_row_dirty(self, row: usize) -> bool {
        if self.all || row >= 256 {
            return true;
        }
        (self.rows[row / 64] & (1u64 << (row % 64))) != 0
    }

    #[inline]
    pub fn mark_row(&mut self, row: usize) {
        if row < 256 {
            self.rows[row / 64] |= 1u64 << (row % 64);
        } else {
            self.all = true;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Charset {
    #[default]
    Ascii,
    DecSpecialGraphics,
}

const PEN_FG_DEFAULT: u8 = 1 << 0;
const PEN_BG_DEFAULT: u8 = 1 << 1;
const PEN_INVERSE: u8 = 1 << 2;
const PEN_NO_ANSI_IDX: u8 = u8::MAX;

#[derive(Clone, Copy)]
pub(crate) struct Pen {
    pub eff_cell: Cell,
    pub fg: Rgb,
    pub bg: Rgb,
    pub flags: u16,
    pub fg_ansi_idx: u8,
    pub mode_bits: u8,
}

impl Pen {
    pub const fn with_colors(fg: Rgb, bg: Rgb) -> Self {
        Self {
            eff_cell: Cell {
                ch: ' ',
                fg,
                bg,
                flags: CELL_DEFAULT_FG | CELL_DEFAULT_BG,
            },
            fg,
            bg,
            flags: 0,
            fg_ansi_idx: PEN_NO_ANSI_IDX,
            mode_bits: PEN_FG_DEFAULT | PEN_BG_DEFAULT,
        }
    }

    #[inline]
    pub const fn fg_is_default(&self) -> bool {
        (self.mode_bits & PEN_FG_DEFAULT) != 0
    }

    #[inline]
    pub const fn bg_is_default(&self) -> bool {
        (self.mode_bits & PEN_BG_DEFAULT) != 0
    }

    #[inline]
    pub const fn is_inverse(&self) -> bool {
        (self.mode_bits & PEN_INVERSE) != 0
    }

    #[inline]
    pub fn set_fg_default(&mut self, default: bool) {
        if default {
            self.mode_bits |= PEN_FG_DEFAULT;
        } else {
            self.mode_bits &= !PEN_FG_DEFAULT;
        }
    }

    #[inline]
    pub fn set_bg_default(&mut self, default: bool) {
        if default {
            self.mode_bits |= PEN_BG_DEFAULT;
        } else {
            self.mode_bits &= !PEN_BG_DEFAULT;
        }
    }

    #[inline]
    pub fn set_inverse(&mut self, inverse: bool) {
        if inverse {
            self.mode_bits |= PEN_INVERSE;
        } else {
            self.mode_bits &= !PEN_INVERSE;
        }
    }

    #[inline]
    pub fn set_fg_ansi_idx(&mut self, idx: Option<u8>) {
        self.fg_ansi_idx = idx.unwrap_or(PEN_NO_ANSI_IDX);
    }

    #[inline]
    pub fn refresh_effective(&mut self, default_fg: Rgb, default_bg: Rgb, palette: &[Rgb; 16]) {
        let fg_is_default = self.fg_is_default();
        let bg_is_default = self.bg_is_default();
        let resolved_fg = if fg_is_default {
            default_fg
        } else if self.fg_ansi_idx < 8 {
            let pal_idx = if (self.flags & CELL_BOLD) != 0 {
                (self.fg_ansi_idx + 8) as usize
            } else {
                self.fg_ansi_idx as usize
            };
            palette[pal_idx]
        } else {
            self.fg
        };
        let resolved_bg = if bg_is_default {
            default_bg
        } else {
            self.bg
        };

        let (eff_fg, eff_bg, eff_flags) = if self.is_inverse() {
            (resolved_bg, resolved_fg, self.flags)
        } else {
            let mut flags = self.flags;
            if fg_is_default {
                flags |= CELL_DEFAULT_FG;
            }
            if bg_is_default {
                flags |= CELL_DEFAULT_BG;
            }
            (resolved_fg, resolved_bg, flags)
        };
        self.eff_cell = Cell {
            ch: ' ',
            fg: eff_fg,
            bg: eff_bg,
            flags: eff_flags,
        };
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct GraphemeState {
    pub base: char,
    pub row: u16,
    pub col: u16,
    pub width: u8,
    pub zwj_pending: bool,
    pub ri_open: bool,
    pub valid: bool,
}

impl GraphemeState {
    pub const fn invalid() -> Self {
        Self {
            base: '\0',
            row: 0,
            col: 0,
            width: 0,
            zwj_pending: false,
            ri_open: false,
            valid: false,
        }
    }

    #[inline]
    pub fn invalidate(&mut self) {
        self.valid = false;
        self.zwj_pending = false;
        self.ri_open = false;
    }
}

#[derive(Clone, Copy)]
pub(crate) struct SavedCursor {
    pub x: usize,
    pub y: usize,
    pub pen: Pen,
    pub origin_mode: bool,
    pub auto_wrap: bool,
    pub wrap_next: bool,
    pub charset_g0: Charset,
    pub charset_g1: Charset,
    pub active_charset: u8,
}

struct SavedScreen {
    cells: Vec<Cell>,
    cursor_x: usize,
    cursor_y: usize,
    pen: Pen,
    origin_mode: bool,
    auto_wrap: bool,
    wrap_next: bool,
    charset_g0: Charset,
    charset_g1: Charset,
    active_charset: u8,
    scroll_top: usize,
    scroll_bottom: usize,
    saved_cursor: SavedCursor,
    kitty_kbd_stack: [u8; KITTY_KBD_STACK_CAP],
    kitty_kbd_len: u8,
    active_hyperlink: Option<u32>,
    hyperlink_store: Option<Box<HyperlinkStore>>,
}

/// Core 2D character grid, compact scrollback ring buffer, selection, and cursor state.
pub struct Terminal {
    pub cols: usize,
    pub rows: usize,
    pub default_fg: Rgb,
    pub default_bg: Rgb,
    pub palette: [Rgb; 16],
    pub cursor_color: Option<Rgb>,
    pub cursor_shape: CursorShape,
    pub default_cursor_shape: CursorShape,
    pub cells: Vec<Cell>,
    pub cursor_x: usize,
    pub cursor_y: usize,
    pub cursor_visible: bool,
    pub app_cursor_keys: bool,
    pub bracketed_paste: bool,
    pub mouse_mode: MouseMode,
    pub mouse_reporting: bool,
    pub sgr_mouse: bool,
    pub sync_update: bool,
    pub sync_update_epoch: u64,
    pub focus_reporting: bool,
    pub auto_wrap: bool,
    pub origin_mode: bool,
    pub insert_mode: bool,
    pub grapheme_clustering: bool,
    pub osc_title: Option<String>,
    pub pending_reply: Vec<u8>,
    pub pending_clipboard: Option<String>,
    pub osc52_enabled: bool,
    pub bell_rung: bool,
    pub selection: Option<Selection>,

    /// Number of lines currently scrolled back into history (`0` = live bottom view).
    pub display_offset: usize,
    pub(crate) max_scrollback: usize,
    pub(crate) scrollback: VecDeque<Box<[Cell]>>,
    pub(crate) scrollback_cells: usize,
    pub(crate) grid_top: usize,

    pub(crate) wrap_next: bool,
    pub(crate) last_char: Option<char>,
    pub(crate) rep_budget: usize,
    pub(crate) grid_op_budget: usize,
    pub(crate) clean_reset: bool,
    pub(crate) osc_title_dirty: bool,
    pub(crate) pen: Pen,
    pub(crate) charset_g0: Charset,
    pub(crate) charset_g1: Charset,
    pub(crate) active_charset: u8,
    pub(crate) saved_cursor: SavedCursor,
    pub(crate) scroll_top: usize,
    pub(crate) scroll_bottom: usize,
    pub(crate) tab_stops: [u64; TAB_STOP_WORDS],
    pub(crate) kitty_kbd_stack: [u8; KITTY_KBD_STACK_CAP],
    pub(crate) kitty_kbd_len: u8,
    pub(crate) modify_other_keys: u8,
    pub(crate) grapheme: GraphemeState,
    pub(crate) active_hyperlink: Option<u32>,
    pub(crate) scrollback_evicted_rows: u64,
    pub(crate) hyperlink_max_cell_key: u64,
    pub(crate) hyperlink_store: Option<Box<HyperlinkStore>>,
    dirty_rows: [u64; 4],
    all_dirty: bool,
    alt_screen: Option<Box<SavedScreen>>,
    alt_cells_cache: Option<Vec<Cell>>,
    alt_cache_preserved: bool,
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
        let cols = cols.clamp(2, MAX_COLS);
        let rows = rows.clamp(1, MAX_ROWS);
        let max_scrollback = max_scrollback.min(MAX_SCROLLBACK_LINES);
        let cell_count = cols.checked_mul(rows).unwrap_or(MAX_COLS * MAX_ROWS);
        let mut init_pen = Pen::with_colors(default_fg, default_bg);
        init_pen.refresh_effective(default_fg, default_bg, &ANSI_16);
        let saved_cursor = SavedCursor {
            x: 0,
            y: 0,
            pen: init_pen,
            origin_mode: false,
            auto_wrap: true,
            wrap_next: false,
            charset_g0: Charset::Ascii,
            charset_g1: Charset::Ascii,
            active_charset: 0,
        };
        Self {
            cols,
            rows,
            default_fg,
            default_bg,
            palette: ANSI_16,
            cursor_color: None,
            cursor_shape: CursorShape::Block,
            default_cursor_shape: CursorShape::Block,
            cells: vec![Cell::empty(default_fg, default_bg); cell_count],
            cursor_x: 0,
            cursor_y: 0,
            cursor_visible: true,
            app_cursor_keys: false,
            bracketed_paste: false,
            mouse_mode: MouseMode::None,
            mouse_reporting: false,
            sgr_mouse: false,
            sync_update: false,
            sync_update_epoch: 0,
            focus_reporting: false,
            auto_wrap: true,
            origin_mode: false,
            insert_mode: false,
            grapheme_clustering: true,
            osc_title: None,
            pending_reply: Vec::new(),
            pending_clipboard: None,
            osc52_enabled: false,
            bell_rung: false,
            selection: None,
            display_offset: 0,
            max_scrollback,
            scrollback: VecDeque::new(),
            scrollback_cells: 0,
            grid_top: 0,
            wrap_next: false,
            last_char: None,
            rep_budget: DEFAULT_REP_BUDGET,
            grid_op_budget: DEFAULT_GRID_OP_BUDGET,
            clean_reset: false,
            osc_title_dirty: false,
            pen: init_pen,
            charset_g0: Charset::Ascii,
            charset_g1: Charset::Ascii,
            active_charset: 0,
            saved_cursor,
            scroll_top: 0,
            scroll_bottom: rows - 1,
            tab_stops: default_tab_stops(),
            kitty_kbd_stack: [0; KITTY_KBD_STACK_CAP],
            kitty_kbd_len: 0,
            modify_other_keys: 0,
            grapheme: GraphemeState::invalid(),
            active_hyperlink: None,
            scrollback_evicted_rows: 0,
            hyperlink_max_cell_key: 0,
            hyperlink_store: None,
            dirty_rows: [0; 4],
            all_dirty: true,
            alt_screen: None,
            alt_cells_cache: None,
            alt_cache_preserved: false,
        }
    }

    /// Top of the active screen's Kitty keyboard protocol flag stack (`0` when empty).
    #[inline]
    pub fn kitty_keyboard_flags(&self) -> u8 {
        if self.kitty_kbd_len == 0 {
            0
        } else {
            let idx = ((self.kitty_kbd_len - 1) as usize).min(KITTY_KBD_STACK_CAP - 1);
            self.kitty_kbd_stack[idx]
        }
    }

    /// Current xterm `modifyOtherKeys` level (`0`, `1`, or `2`).
    #[inline]
    pub fn modify_other_keys(&self) -> u8 {
        self.modify_other_keys
    }

    #[inline]
    pub(crate) fn set_tab_stop(&mut self, col: usize) {
        if col < MAX_COLS {
            self.tab_stops[col / 64] |= 1u64 << (col % 64);
        }
    }

    #[inline]
    pub(crate) fn clear_tab_stop(&mut self, col: usize) {
        if col < MAX_COLS {
            self.tab_stops[col / 64] &= !(1u64 << (col % 64));
        }
    }

    #[inline]
    pub(crate) fn clear_all_tab_stops(&mut self) {
        self.tab_stops = [0; TAB_STOP_WORDS];
    }

    #[inline]
    pub(crate) fn next_tab_stop(&self, from: usize) -> usize {
        self.next_tab_stop_n(from, 1)
    }

    pub(crate) fn next_tab_stop_n(&self, from: usize, n: usize) -> usize {
        if n == 0 {
            return from.min(self.cols - 1);
        }
        let limit = self.cols.min(MAX_COLS);
        let start_col = from + 1;
        if start_col >= limit {
            return self.cols - 1;
        }
        let first_word = start_col / 64;
        let last_word = (limit - 1) / 64;
        let mut remaining = n;
        for word_idx in first_word..=last_word {
            let mut word = self.tab_stops[word_idx];
            if word_idx == first_word {
                word &= !0u64 << (start_col % 64);
            }
            if word_idx == last_word {
                let end_bit = (limit - 1) % 64;
                let hi_mask = if end_bit == 63 {
                    !0u64
                } else {
                    (1u64 << (end_bit + 1)) - 1
                };
                word &= hi_mask;
            }
            let ones = word.count_ones() as usize;
            if remaining > ones {
                remaining -= ones;
            } else {
                for _ in 1..remaining {
                    word &= word - 1;
                }
                return word_idx * 64 + word.trailing_zeros() as usize;
            }
        }
        self.cols - 1
    }

    pub(crate) fn prev_tab_stop_n(&self, from: usize, n: usize) -> usize {
        if n == 0 {
            return from.min(self.cols - 1);
        }
        let col = from.min(MAX_COLS);
        if col == 0 {
            return 0;
        }
        let end_col = col - 1;
        let start_word = end_col / 64;
        let mut remaining = n;
        for word_idx in (0..=start_word).rev() {
            let mut word = self.tab_stops[word_idx];
            if word_idx == start_word {
                let hi_bit = end_col % 64;
                let mask = if hi_bit == 63 {
                    !0u64
                } else {
                    (1u64 << (hi_bit + 1)) - 1
                };
                word &= mask;
            }
            let ones = word.count_ones() as usize;
            if remaining > ones {
                remaining -= ones;
            } else {
                let mut rev = word.reverse_bits();
                for _ in 1..remaining {
                    rev &= rev - 1;
                }
                return word_idx * 64 + (63 - rev.trailing_zeros() as usize);
            }
        }
        0
    }

    pub fn set_palette(&mut self, palette: [Rgb; 16]) {
        self.palette = palette;
        self.pen
            .refresh_effective(self.default_fg, self.default_bg, &self.palette);
        self.saved_cursor
            .pen
            .refresh_effective(self.default_fg, self.default_bg, &self.palette);
        if let Some(ref mut saved) = self.alt_screen {
            saved
                .pen
                .refresh_effective(self.default_fg, self.default_bg, &self.palette);
            saved
                .saved_cursor
                .pen
                .refresh_effective(self.default_fg, self.default_bg, &self.palette);
        }
        self.mark_all_dirty();
    }

    pub fn set_cursor_color(&mut self, color: Option<Rgb>) {
        self.cursor_color = color;
        self.mark_live_row_dirty(self.cursor_y);
    }

    pub fn set_default_cursor_shape(&mut self, shape: CursorShape) {
        self.default_cursor_shape = shape;
        self.cursor_shape = shape;
        self.mark_live_row_dirty(self.cursor_y);
    }

    pub fn set_osc52_enabled(&mut self, enabled: bool) {
        self.osc52_enabled = enabled;
    }

    pub fn reset_read_budget(&mut self) {
        self.rep_budget = DEFAULT_REP_BUDGET;
        self.grid_op_budget = DEFAULT_GRID_OP_BUDGET;
    }

    #[inline]
    pub fn is_read_budget_exhausted(&self) -> bool {
        self.grid_op_budget == 0
    }

    #[inline]
    pub(crate) fn consume_grid_budget(&mut self, cells: usize) -> bool {
        if self.grid_op_budget == 0 {
            return false;
        }
        self.grid_op_budget = self.grid_op_budget.saturating_sub(cells.max(1));
        true
    }

    /// Returns `Some(Some(title))` on non-empty OSC 0/2, `Some(None)` on empty OSC 0/2
    /// or `ESC c` reset, and `None` when the OSC title has not changed since the last poll.
    pub fn take_osc_title_update(&mut self) -> Option<Option<String>> {
        if self.osc_title_dirty {
            self.osc_title_dirty = false;
            Some(self.osc_title.clone())
        } else {
            None
        }
    }

    /// Resets terminal state in place for `ESC c` (RIS) without reallocating `self.cells`.
    pub(crate) fn reset_in_place(&mut self) {
        if self.clean_reset {
            return;
        }
        if !self.consume_grid_budget(self.cells.len()) {
            return;
        }
        let empty = Cell::empty(self.default_fg, self.default_bg);
        let mut init_pen = Pen::with_colors(self.default_fg, self.default_bg);
        init_pen.refresh_effective(self.default_fg, self.default_bg, &self.palette);

        self.cells.fill(empty);
        self.scrollback.clear();
        self.scrollback.shrink_to_fit();
        self.scrollback_cells = 0;
        self.alt_screen = None;
        self.alt_cells_cache = None;
        self.alt_cache_preserved = false;
        self.grid_top = 0;
        self.display_offset = 0;

        self.cursor_shape = self.default_cursor_shape;
        self.cursor_x = 0;
        self.cursor_y = 0;
        self.cursor_visible = true;
        self.app_cursor_keys = false;
        self.bracketed_paste = false;
        self.mouse_mode = MouseMode::None;
        self.mouse_reporting = false;
        self.sgr_mouse = false;
        self.sync_update = false;
        self.focus_reporting = false;
        self.auto_wrap = true;
        self.origin_mode = false;
        self.insert_mode = false;
        self.grapheme_clustering = true;
        self.osc_title = None;
        self.osc_title_dirty = true;
        self.pending_reply.clear();
        self.pending_clipboard = None;
        self.bell_rung = false;
        self.selection = None;

        self.wrap_next = false;
        self.last_char = None;
        self.pen = init_pen;
        self.charset_g0 = Charset::Ascii;
        self.charset_g1 = Charset::Ascii;
        self.active_charset = 0;
        self.saved_cursor = SavedCursor {
            x: 0,
            y: 0,
            pen: init_pen,
            origin_mode: false,
            auto_wrap: true,
            wrap_next: false,
            charset_g0: Charset::Ascii,
            charset_g1: Charset::Ascii,
            active_charset: 0,
        };
        self.scroll_top = 0;
        self.scroll_bottom = self.rows - 1;
        self.tab_stops = default_tab_stops();
        self.kitty_kbd_stack = [0; KITTY_KBD_STACK_CAP];
        self.kitty_kbd_len = 0;
        self.modify_other_keys = 0;
        self.grapheme.invalidate();
        self.active_hyperlink = None;
        self.scrollback_evicted_rows = 0;
        self.hyperlink_max_cell_key = 0;
        self.hyperlink_store = None;
        self.dirty_rows = [0; 4];
        self.clean_reset = true;
        self.mark_all_dirty();
    }

    /// Soft terminal reset (`DECSTR`, `CSI ! p`): resets modes, pen, margins, cursor
    /// attributes, tab stops, keyboard stacks, and grapheme state without clearing grid cells.
    pub(crate) fn soft_reset(&mut self) {
        self.clean_reset = false;
        let mut init_pen = Pen::with_colors(self.default_fg, self.default_bg);
        init_pen.refresh_effective(self.default_fg, self.default_bg, &self.palette);
        self.scroll_top = 0;
        self.scroll_bottom = self.rows - 1;
        self.origin_mode = false;
        self.auto_wrap = true;
        self.insert_mode = false;
        self.pen = init_pen;
        self.charset_g0 = Charset::Ascii;
        self.charset_g1 = Charset::Ascii;
        self.active_charset = 0;
        self.cursor_visible = true;
        self.cursor_shape = self.default_cursor_shape;
        self.wrap_next = false;
        self.last_char = None;
        self.saved_cursor = SavedCursor {
            x: 0,
            y: 0,
            pen: init_pen,
            origin_mode: false,
            auto_wrap: true,
            wrap_next: false,
            charset_g0: Charset::Ascii,
            charset_g1: Charset::Ascii,
            active_charset: 0,
        };
        self.tab_stops = default_tab_stops();
        self.kitty_kbd_stack = [0; KITTY_KBD_STACK_CAP];
        self.kitty_kbd_len = 0;
        self.modify_other_keys = 0;
        self.sync_update = false;
        self.grapheme_clustering = true;
        self.grapheme.invalidate();
        if let Some(old_id) = self.active_hyperlink.take() {
            self.release_inactive_hyperlink(old_id);
        }
        self.mark_live_row_dirty(self.cursor_y);
    }

    pub fn take_bell(&mut self) -> bool {
        std::mem::take(&mut self.bell_rung)
    }

    pub fn take_pending_clipboard(&mut self) -> Option<String> {
        self.pending_clipboard.take()
    }

    pub fn set_selection(&mut self, selection: Option<Selection>) {
        if self.selection == selection {
            return;
        }
        if selection.is_some() {
            self.clean_reset = false;
        }
        let old_selection = self.selection;
        self.selection = selection;

        let old_empty = old_selection.is_none_or(|s| s.is_empty());
        let new_empty = selection.is_none_or(|s| s.is_empty());
        if old_empty && new_empty {
            return;
        }

        if let Some(old) = old_selection.filter(|s| !s.is_empty()) {
            let (start, end) = old.ordered();
            self.mark_abs_row_range_dirty(start.abs_row, end.abs_row);
        }
        if let Some(new) = selection.filter(|s| !s.is_empty()) {
            let (start, end) = new.ordered();
            self.mark_abs_row_range_dirty(start.abs_row, end.abs_row);
        }
    }

    #[inline]
    fn mark_abs_row_range_dirty(&mut self, start_abs: usize, end_abs: usize) {
        let top_abs = self.screen_to_abs_row(0);
        if end_abs < top_abs {
            return;
        }
        let r0 = start_abs.saturating_sub(top_abs);
        let r1 = (end_abs - top_abs).min(self.rows.saturating_sub(1));
        for row in r0..=r1 {
            self.mark_row_dirty(row);
        }
    }

    #[inline]
    pub fn mark_row_dirty(&mut self, row: usize) {
        if self.rows > 256 || row >= 256 {
            self.all_dirty = true;
        } else if row < self.rows {
            self.dirty_rows[row / 64] |= 1u64 << (row % 64);
        }
    }

    #[inline]
    pub fn mark_all_dirty(&mut self) {
        self.all_dirty = true;
    }

    #[cfg(test)]
    #[inline]
    pub fn is_all_dirty(&self) -> bool {
        self.all_dirty
    }

    pub fn take_dirty_state(&mut self) -> DirtyState {
        let state = DirtyState {
            all: self.all_dirty,
            rows: self.dirty_rows,
        };
        self.all_dirty = false;
        self.dirty_rows = [0; 4];
        state
    }

    #[inline]
    pub(crate) fn mark_live_row_dirty(&mut self, live_row: usize) {
        let screen_row = live_row.saturating_add(self.display_offset);
        if screen_row < self.rows {
            self.mark_row_dirty(screen_row);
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

    #[cfg(test)]
    pub fn scrollback_cells(&self) -> usize {
        self.scrollback_cells
    }

    #[inline(always)]
    pub(crate) fn effective_colors(&self) -> (Rgb, Rgb, u16) {
        (
            self.pen.eff_cell.fg,
            self.pen.eff_cell.bg,
            self.pen.eff_cell.flags,
        )
    }

    #[inline]
    pub(crate) fn phys_row_offset(&self, logical_row: usize) -> usize {
        debug_assert!(self.grid_top < self.rows && logical_row < self.rows);
        let p = self.grid_top + logical_row;
        let phys = if p >= self.rows { p - self.rows } else { p };
        phys * self.cols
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
        let mut flags = CELL_DEFAULT_FG;
        if self.pen.bg_is_default() {
            flags |= CELL_DEFAULT_BG;
        }
        Cell {
            ch: ' ',
            fg: self.default_fg,
            bg: self.pen.bg,
            flags,
        }
    }

    /// Cold helper that blanks the partner cell of an overwritten wide character half.
    #[cold]
    #[inline(never)]
    pub(crate) fn clear_wide_overlap_at_cold(
        &mut self,
        live_row: usize,
        row_off: usize,
        col: usize,
        old_flags: u16,
    ) {
        let blank = self.blank_cell();
        let cleared_col = {
            let Some(row_slice) = self.cells.get_mut(row_off..row_off + self.cols) else {
                return;
            };
            if (old_flags & CELL_WIDE) != 0
                && col + 1 < row_slice.len()
                && row_slice[col + 1].is_wide_spacer()
            {
                row_slice[col + 1] = blank;
                Some(col + 1)
            } else if (old_flags & CELL_WIDE_SPACER) != 0
                && col > 0
                && row_slice[col - 1].is_wide()
            {
                row_slice[col - 1] = blank;
                Some(col - 1)
            } else {
                None
            }
        };
        if let Some(partner_col) = cleared_col {
            if self.hyperlink_max_cell_key != 0 {
                let mono_row = self.abs_to_mono_row(self.scrollback.len() + live_row);
                if self.hyperlink_max_cell_key > Self::pack_cell_key(mono_row, partner_col) {
                    self.clear_hyperlink_range_budgeted(mono_row, partner_col, partner_col);
                }
            }
        }
    }

    /// Blanks the partner cell if `(row, col)` currently holds either half of a wide character pair.
    #[inline]
    pub(crate) fn clear_wide_overlap_at(&mut self, row: usize, col: usize) {
        if row >= self.rows || col >= self.cols {
            return;
        }
        let row_off = self.phys_row_offset(row);
        if let Some(cell) = self.cells.get(row_off + col) {
            let old_flags = cell.flags;
            if (old_flags & (CELL_WIDE | CELL_WIDE_SPACER)) != 0 {
                self.clear_wide_overlap_at_cold(row, row_off, col, old_flags);
            }
        }
    }

    /// Resizes the 2D grid while preserving scrolled-off top rows into scrollback.
    pub fn resize(&mut self, new_cols: usize, new_rows: usize) {
        let new_cols = new_cols.clamp(2, MAX_COLS);
        let new_rows = new_rows.clamp(1, MAX_ROWS);
        if new_cols == self.cols && new_rows == self.rows {
            return;
        }
        let Some(cell_count) = new_cols.checked_mul(new_rows) else {
            return;
        };

        let old_cols = self.cols;
        let old_rows = self.rows;
        let empty = Cell::empty(self.default_fg, self.default_bg);
        let row_offset = if self.cursor_y >= new_rows {
            self.cursor_y + 1 - new_rows
        } else {
            0
        };

        if !self.is_alt_screen() && row_offset > 0 {
            if self.max_scrollback > 0 {
                for r in 0..row_offset.min(self.rows) {
                    self.push_grid_row_to_scrollback(r);
                }
            } else {
                self.advance_evicted_rows(row_offset.min(self.rows));
            }
        } else if self.is_alt_screen() && row_offset > 0 {
            let mono_top = self.abs_to_mono_row(self.scrollback.len());
            self.shift_hyperlinks_scroll_up(
                mono_top,
                mono_top.saturating_add(self.rows.saturating_sub(1) as u64),
                row_offset.min(self.rows),
            );
        }

        let mut new_cells = vec![empty; cell_count];
        let copy_rows = (self.rows.saturating_sub(row_offset)).min(new_rows);
        let copy_cols = self.cols.min(new_cols);

        let hist_len = self.scrollback.len();
        for r in 0..copy_rows {
            let src_row = self.row_cells(r + row_offset);
            let dst = r * new_cols;
            new_cells[dst..dst + copy_cols].copy_from_slice(&src_row[..copy_cols]);
            // Avoid leaving an orphaned wide lead cell at the clipped right edge.
            if copy_cols < old_cols && copy_cols > 0 && new_cells[dst + copy_cols - 1].is_wide() {
                new_cells[dst + copy_cols - 1] = empty;
                if self.hyperlink_max_cell_key != 0 {
                    let mono_row = self.abs_to_mono_row(hist_len + r);
                    if self.hyperlink_max_cell_key > Self::pack_cell_key(mono_row, copy_cols - 1) {
                        self.clear_hyperlink_range_mono(mono_row, copy_cols - 1, copy_cols - 1);
                    }
                }
            }
        }

        self.cells = new_cells;
        self.grid_top = 0;
        self.cols = new_cols;
        self.rows = new_rows;
        self.cursor_x = self.cursor_x.min(new_cols - 1);
        self.cursor_y = self.cursor_y.saturating_sub(row_offset).min(new_rows - 1);
        self.saved_cursor.x = self.saved_cursor.x.min(new_cols - 1);
        self.saved_cursor.y = self
            .saved_cursor
            .y
            .saturating_sub(row_offset)
            .min(new_rows - 1);
        if self.saved_cursor.x + 1 < new_cols {
            self.saved_cursor.wrap_next = false;
        }
        self.display_offset = self.display_offset.min(self.scrollback.len());
        self.selection = None;
        self.wrap_next = false;
        self.scroll_top = 0;
        self.scroll_bottom = new_rows - 1;
        self.grapheme.invalidate();
        self.alt_cells_cache = None;
        self.alt_cache_preserved = false;

        let mono_live_start = self.abs_to_mono_row(hist_len);
        if let Some(ref mut saved) = self.alt_screen {
            let mut resized = vec![empty; cell_count];
            let saved_copy_rows = old_rows.min(new_rows);
            let saved_copy_cols = old_cols.min(new_cols);
            for r in 0..saved_copy_rows {
                let src = r * old_cols;
                let dst = r * new_cols;
                if src + saved_copy_cols <= saved.cells.len() {
                    resized[dst..dst + saved_copy_cols]
                        .copy_from_slice(&saved.cells[src..src + saved_copy_cols]);
                    if saved_copy_cols < old_cols
                        && saved_copy_cols > 0
                        && resized[dst + saved_copy_cols - 1].is_wide()
                    {
                        resized[dst + saved_copy_cols - 1] = empty;
                        if let Some(ref mut store) = saved.hyperlink_store {
                            let _ = store.clear_range(
                                saved.active_hyperlink,
                                mono_live_start.saturating_add(r as u64),
                                saved_copy_cols - 1,
                                saved_copy_cols - 1,
                                None,
                            );
                        }
                    }
                }
            }
            saved.cells = resized;
            saved.cursor_x = saved.cursor_x.min(new_cols - 1);
            saved.cursor_y = saved.cursor_y.min(new_rows - 1);
            saved.wrap_next = false;
            saved.scroll_top = 0;
            saved.scroll_bottom = new_rows - 1;
            saved.saved_cursor.x = saved.saved_cursor.x.min(new_cols - 1);
            saved.saved_cursor.y = saved.saved_cursor.y.min(new_rows - 1);
            saved.saved_cursor.wrap_next = false;
            if let Some(ref mut store) = saved.hyperlink_store {
                store.clip_to_grid(saved.active_hyperlink, mono_live_start, new_cols, new_rows);
            }
        }

        if self.hyperlink_store.is_some() {
            let active = self.active_hyperlink;
            if let Some(ref mut store) = self.hyperlink_store {
                store.clip_to_grid(active, mono_live_start, new_cols, new_rows);
            }
            self.sync_hyperlink_max_cell_key();
        }

        self.clean_reset = false;
        self.mark_all_dirty();
    }

    pub(crate) fn scroll_up(&mut self, top: usize, bottom: usize, count: usize) {
        if top > bottom || bottom >= self.rows || count == 0 {
            return;
        }
        let region_rows = bottom - top + 1;
        let count = count.min(region_rows);
        let full_screen = top == 0 && bottom + 1 == self.rows;
        let hyperlink_shift_cost = if (!full_screen || self.is_alt_screen())
            && self.hyperlink_max_cell_key
                > (self.abs_to_mono_row(self.scrollback.len() + top) << 16)
        {
            self.hyperlink_spans_len()
        } else {
            0
        };
        let budget_cost = if full_screen {
            count
                .saturating_mul(self.cols)
                .saturating_add(hyperlink_shift_cost)
        } else {
            region_rows
                .saturating_mul(self.cols)
                .saturating_add(if self.grid_top != 0 {
                    self.cells.len()
                } else {
                    0
                })
                .saturating_add(hyperlink_shift_cost)
        };
        if !self.consume_grid_budget(budget_cost) {
            return;
        }
        self.clean_reset = false;
        self.grapheme.invalidate();
        let blank = self.blank_cell();

        // Fast O(1) circular ring rotation for full-screen scrolling (zero full-grid memmove).
        if full_screen {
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
                self.grid_top = if self.grid_top + 1 < self.rows {
                    self.grid_top + 1
                } else {
                    0
                };
            }
            if !self.is_alt_screen() && self.max_scrollback == 0 {
                self.advance_evicted_rows(count);
            } else if self.is_alt_screen() && self.hyperlink_max_cell_key != 0 {
                let mono_top = self.abs_to_mono_row(self.scrollback.len());
                self.shift_hyperlinks_scroll_up(
                    mono_top,
                    mono_top.saturating_add((self.rows - 1) as u64),
                    count,
                );
            }
            self.mark_all_dirty();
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
        if self.hyperlink_max_cell_key != 0 {
            let hist_len = self.scrollback.len();
            let mono_top = self.abs_to_mono_row(hist_len + top);
            let mono_bot = self.abs_to_mono_row(hist_len + bottom);
            if self.hyperlink_max_cell_key > (mono_top << 16) {
                self.shift_hyperlinks_scroll_up(mono_top, mono_bot, count);
            }
        }
        for r in top..=bottom {
            self.mark_live_row_dirty(r);
        }
    }

    pub(crate) fn scroll_down(&mut self, top: usize, bottom: usize, count: usize) {
        if top > bottom || bottom >= self.rows || count == 0 {
            return;
        }
        let region_rows = bottom - top + 1;
        let count = count.min(region_rows);
        let full_screen = top == 0 && bottom + 1 == self.rows;
        let hyperlink_shift_cost = if self.hyperlink_max_cell_key
            > (self.abs_to_mono_row(self.scrollback.len() + top) << 16)
        {
            self.hyperlink_spans_len()
        } else {
            0
        };
        let budget_cost = if full_screen {
            count
                .saturating_mul(self.cols)
                .saturating_add(hyperlink_shift_cost)
        } else {
            region_rows
                .saturating_mul(self.cols)
                .saturating_add(if self.grid_top != 0 {
                    self.cells.len()
                } else {
                    0
                })
                .saturating_add(hyperlink_shift_cost)
        };
        if !self.consume_grid_budget(budget_cost) {
            return;
        }
        self.clean_reset = false;
        self.grapheme.invalidate();
        let blank = self.blank_cell();

        if full_screen {
            for _ in 0..count {
                self.grid_top = if self.grid_top == 0 {
                    self.rows - 1
                } else {
                    self.grid_top - 1
                };
                self.row_cells_mut(0).fill(blank);
            }
            if self.hyperlink_max_cell_key != 0 {
                let mono_top = self.abs_to_mono_row(self.scrollback.len());
                if self.hyperlink_max_cell_key > (mono_top << 16) {
                    self.shift_hyperlinks_scroll_down(
                        mono_top,
                        mono_top.saturating_add((self.rows - 1) as u64),
                        count,
                    );
                }
            }
            self.mark_all_dirty();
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
        if self.hyperlink_max_cell_key != 0 {
            let hist_len = self.scrollback.len();
            let mono_top = self.abs_to_mono_row(hist_len + top);
            let mono_bot = self.abs_to_mono_row(hist_len + bottom);
            if self.hyperlink_max_cell_key > (mono_top << 16) {
                self.shift_hyperlinks_scroll_down(mono_top, mono_bot, count);
            }
        }
        for r in top..=bottom {
            self.mark_live_row_dirty(r);
        }
    }

    #[inline]
    pub(crate) fn linefeed(&mut self) {
        self.grapheme.invalidate();
        let old_y = self.cursor_y;
        if self.cursor_y == self.scroll_bottom {
            self.scroll_up(self.scroll_top, self.scroll_bottom, 1);
        } else if self.cursor_y + 1 < self.rows {
            self.cursor_y += 1;
            self.clean_reset = false;
            self.mark_live_row_dirty(old_y);
            self.mark_live_row_dirty(self.cursor_y);
        }
    }

    pub(crate) fn reverse_index(&mut self) {
        self.grapheme.invalidate();
        let old_y = self.cursor_y;
        if self.cursor_y == self.scroll_top {
            self.scroll_down(self.scroll_top, self.scroll_bottom, 1);
        } else if self.cursor_y > 0 {
            self.cursor_y -= 1;
            self.clean_reset = false;
            self.mark_live_row_dirty(old_y);
            self.mark_live_row_dirty(self.cursor_y);
        }
    }

    pub(crate) fn enter_alt_screen(&mut self, clear_alt: bool, save_and_reset_cursor: bool) {
        if self.alt_screen.is_none() {
            if !self.consume_grid_budget(self.cells.len()) {
                return;
            }
            self.clean_reset = false;
            self.flatten_ring();
            let cell_count = self
                .cols
                .checked_mul(self.rows)
                .unwrap_or(MAX_COLS * MAX_ROWS);
            let empty = Cell::empty(self.default_fg, self.default_bg);
            let alt_cells = match self.alt_cells_cache.take() {
                Some(mut cached) => {
                    if !clear_alt && self.alt_cache_preserved && cached.len() == cell_count {
                        cached
                    } else {
                        cached.clear();
                        cached.resize(cell_count, empty);
                        cached
                    }
                }
                None => vec![empty; cell_count],
            };
            self.alt_cache_preserved = false;
            let saved = std::mem::replace(&mut self.cells, alt_cells);
            let primary_saved_cursor = self.saved_cursor;
            self.alt_screen = Some(Box::new(SavedScreen {
                cells: saved,
                cursor_x: self.cursor_x,
                cursor_y: self.cursor_y,
                pen: self.pen,
                origin_mode: self.origin_mode,
                auto_wrap: self.auto_wrap,
                wrap_next: self.wrap_next,
                charset_g0: self.charset_g0,
                charset_g1: self.charset_g1,
                active_charset: self.active_charset,
                scroll_top: self.scroll_top,
                scroll_bottom: self.scroll_bottom,
                saved_cursor: primary_saved_cursor,
                kitty_kbd_stack: self.kitty_kbd_stack,
                kitty_kbd_len: self.kitty_kbd_len,
                active_hyperlink: self.active_hyperlink.take(),
                hyperlink_store: self.hyperlink_store.take(),
            }));
            self.hyperlink_max_cell_key = 0;
            self.selection = None;
            self.display_offset = 0;
            if save_and_reset_cursor {
                self.cursor_x = 0;
                self.cursor_y = 0;
                self.origin_mode = false;
            }
            self.wrap_next = false;
            self.last_char = None;
            self.scroll_top = 0;
            self.scroll_bottom = self.rows - 1;
            self.saved_cursor = SavedCursor {
                x: 0,
                y: 0,
                pen: Pen::with_colors(self.default_fg, self.default_bg),
                origin_mode: false,
                auto_wrap: true,
                wrap_next: false,
                charset_g0: Charset::Ascii,
                charset_g1: Charset::Ascii,
                active_charset: 0,
            };
            self.pen
                .refresh_effective(self.default_fg, self.default_bg, &self.palette);
            self.kitty_kbd_stack = [0; KITTY_KBD_STACK_CAP];
            self.kitty_kbd_len = 0;
            self.grapheme.invalidate();
            self.mark_all_dirty();
        }
    }

    pub(crate) fn leave_alt_screen(&mut self, clear_alt_on_leave: bool, restore_cursor: bool) {
        if let Some(saved) = self.alt_screen.take() {
            self.clean_reset = false;
            let old_alt = std::mem::replace(&mut self.cells, saved.cells);
            self.alt_cells_cache = Some(old_alt);
            self.alt_cache_preserved = !clear_alt_on_leave;
            self.grid_top = 0;
            self.selection = None;
            self.display_offset = 0;
            if restore_cursor {
                self.cursor_x = saved.cursor_x.min(self.cols - 1);
                self.cursor_y = saved.cursor_y.min(self.rows - 1);
                self.pen = saved.pen;
                self.pen
                    .refresh_effective(self.default_fg, self.default_bg, &self.palette);
                self.origin_mode = saved.origin_mode;
                self.auto_wrap = saved.auto_wrap;
                self.charset_g0 = saved.charset_g0;
                self.charset_g1 = saved.charset_g1;
                self.active_charset = saved.active_charset;
                self.wrap_next =
                    saved.wrap_next && self.cursor_x + 1 >= self.cols && self.auto_wrap;
            } else {
                self.cursor_x = self.cursor_x.min(self.cols - 1);
                self.cursor_y = self.cursor_y.min(self.rows - 1);
                self.wrap_next = false;
            }
            self.last_char = None;
            let top = saved.scroll_top.min(self.rows - 1);
            let bot = saved.scroll_bottom.min(self.rows - 1);
            if top < bot {
                self.scroll_top = top;
                self.scroll_bottom = bot;
            } else {
                self.scroll_top = 0;
                self.scroll_bottom = self.rows - 1;
            }
            self.saved_cursor = saved.saved_cursor;
            self.kitty_kbd_stack = saved.kitty_kbd_stack;
            self.kitty_kbd_len = saved.kitty_kbd_len;
            self.active_hyperlink = saved.active_hyperlink;
            self.hyperlink_store = saved.hyperlink_store;
            self.sync_hyperlink_max_cell_key();
            self.grapheme.invalidate();
            self.mark_all_dirty();
        }
    }
}
