mod ansi;
pub mod color;
mod history;
mod parser;
#[cfg(test)]
mod tests;
pub mod unicode;

use std::collections::VecDeque;

use crate::clipboard::Selection;
use color::{ANSI_16, DEFAULT_BG, DEFAULT_FG, Rgb};

pub use parser::BoundedVteParser;

/// Hard upper bounds on terminal grid dimensions to bound cell allocation size.
pub const MAX_COLS: usize = 1024;
pub const MAX_ROWS: usize = 512;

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

#[derive(Clone, Copy)]
pub(crate) struct Pen {
    pub fg: Rgb,
    pub bg: Rgb,
    pub fg_ansi_idx: Option<u8>,
    pub fg_is_default: bool,
    pub bg_is_default: bool,
    pub flags: u16,
    pub inverse: bool,
}

impl Pen {
    pub const fn with_colors(fg: Rgb, bg: Rgb) -> Self {
        Self {
            fg,
            bg,
            fg_ansi_idx: None,
            fg_is_default: true,
            bg_is_default: true,
            flags: 0,
            inverse: false,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct SavedCursor {
    pub x: usize,
    pub y: usize,
    pub pen: Pen,
    pub origin_mode: bool,
    pub auto_wrap: bool,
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
    charset_g0: Charset,
    charset_g1: Charset,
    active_charset: u8,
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
    pub focus_reporting: bool,
    pub auto_wrap: bool,
    pub origin_mode: bool,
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
    dirty_rows: [u64; 4],
    all_dirty: bool,
    alt_screen: Option<SavedScreen>,
    alt_cells_cache: Option<Vec<Cell>>,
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
        let cell_count = cols.checked_mul(rows).unwrap_or(MAX_COLS * MAX_ROWS);
        let init_pen = Pen::with_colors(default_fg, default_bg);
        let saved_cursor = SavedCursor {
            x: 0,
            y: 0,
            pen: init_pen,
            origin_mode: false,
            auto_wrap: true,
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
            focus_reporting: false,
            auto_wrap: true,
            origin_mode: false,
            osc_title: None,
            pending_reply: Vec::new(),
            pending_clipboard: None,
            osc52_enabled: true,
            bell_rung: false,
            selection: None,
            display_offset: 0,
            max_scrollback,
            scrollback: VecDeque::new(),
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
            dirty_rows: [0; 4],
            all_dirty: true,
            alt_screen: None,
            alt_cells_cache: None,
        }
    }

    pub fn set_palette(&mut self, palette: [Rgb; 16]) {
        self.palette = palette;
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
        let init_pen = Pen::with_colors(self.default_fg, self.default_bg);

        self.cells.fill(empty);
        self.scrollback.clear();
        self.scrollback.shrink_to_fit();
        if let Some(saved) = self.alt_screen.take() {
            self.alt_cells_cache = Some(saved.cells);
        }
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
            charset_g0: Charset::Ascii,
            charset_g1: Charset::Ascii,
            active_charset: 0,
        };
        self.scroll_top = 0;
        self.scroll_bottom = self.rows - 1;
        self.dirty_rows = [0; 4];
        self.clean_reset = true;
        self.mark_all_dirty();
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

    #[inline]
    pub(crate) fn effective_colors(&self) -> (Rgb, Rgb, u16) {
        let resolved_fg = match self.pen.fg_ansi_idx {
            Some(idx) if idx < 8 => {
                let pal_idx = if (self.pen.flags & CELL_BOLD) != 0 {
                    (idx + 8) as usize
                } else {
                    idx as usize
                };
                self.palette[pal_idx]
            }
            _ => self.pen.fg,
        };
        let resolved_bg = self.pen.bg;

        if self.pen.inverse {
            (resolved_bg, resolved_fg, self.pen.flags)
        } else {
            let mut flags = self.pen.flags;
            if self.pen.fg_is_default {
                flags |= CELL_DEFAULT_FG;
            }
            if self.pen.bg_is_default {
                flags |= CELL_DEFAULT_BG;
            }
            (resolved_fg, resolved_bg, flags)
        }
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
        if self.pen.bg_is_default {
            flags |= CELL_DEFAULT_BG;
        }
        Cell {
            ch: ' ',
            fg: self.default_fg,
            bg: self.pen.bg,
            flags,
        }
    }

    /// Blanks the partner cell if `(row, col)` currently holds either half of a wide character pair.
    pub(crate) fn clear_wide_overlap_at(&mut self, row: usize, col: usize) {
        if row >= self.rows || col >= self.cols {
            return;
        }
        let blank = Cell::empty(self.default_fg, self.default_bg);
        let row_slice = self.row_cells_mut(row);
        let cell = row_slice[col];
        if cell.is_wide() && col + 1 < row_slice.len() && row_slice[col + 1].is_wide_spacer() {
            row_slice[col + 1] = blank;
        } else if cell.is_wide_spacer() && col > 0 && row_slice[col - 1].is_wide() {
            row_slice[col - 1] = blank;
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
            for r in 0..row_offset.min(self.rows) {
                self.push_grid_row_to_scrollback(r);
            }
        }

        let mut new_cells = vec![empty; cell_count];
        let copy_rows = (self.rows.saturating_sub(row_offset)).min(new_rows);
        let copy_cols = self.cols.min(new_cols);

        for r in 0..copy_rows {
            let src_row = self.row_cells(r + row_offset);
            let dst = r * new_cols;
            new_cells[dst..dst + copy_cols].copy_from_slice(&src_row[..copy_cols]);
            // Avoid leaving an orphaned wide lead cell at the clipped right edge.
            if copy_cols < old_cols && copy_cols > 0 && new_cells[dst + copy_cols - 1].is_wide() {
                new_cells[dst + copy_cols - 1] = empty;
            }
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
                    }
                }
            }
            saved.cells = resized;
            saved.cursor_x = saved.cursor_x.min(new_cols - 1);
            saved.cursor_y = saved.cursor_y.min(new_rows - 1);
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
        let budget_cost = if full_screen {
            count.saturating_mul(self.cols)
        } else {
            region_rows
                .saturating_mul(self.cols)
                .saturating_add(if self.grid_top != 0 {
                    self.cells.len()
                } else {
                    0
                })
        };
        if !self.consume_grid_budget(budget_cost) {
            return;
        }
        self.clean_reset = false;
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
        let budget_cost = if full_screen {
            count.saturating_mul(self.cols)
        } else {
            region_rows
                .saturating_mul(self.cols)
                .saturating_add(if self.grid_top != 0 {
                    self.cells.len()
                } else {
                    0
                })
        };
        if !self.consume_grid_budget(budget_cost) {
            return;
        }
        self.clean_reset = false;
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
        for r in top..=bottom {
            self.mark_live_row_dirty(r);
        }
    }

    #[inline]
    pub(crate) fn linefeed(&mut self) {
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

    pub(crate) fn enter_alt_screen(&mut self) {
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
                    cached.clear();
                    cached.resize(cell_count, empty);
                    cached
                }
                None => vec![empty; cell_count],
            };
            let saved = std::mem::replace(&mut self.cells, alt_cells);
            self.alt_screen = Some(SavedScreen {
                cells: saved,
                cursor_x: self.cursor_x,
                cursor_y: self.cursor_y,
                pen: self.pen,
                origin_mode: self.origin_mode,
                auto_wrap: self.auto_wrap,
                charset_g0: self.charset_g0,
                charset_g1: self.charset_g1,
                active_charset: self.active_charset,
            });
            self.selection = None;
            self.display_offset = 0;
            self.cursor_x = 0;
            self.cursor_y = 0;
            self.origin_mode = false;
            self.wrap_next = false;
            self.last_char = None;
            self.scroll_top = 0;
            self.scroll_bottom = self.rows - 1;
            self.mark_all_dirty();
        }
    }

    pub(crate) fn leave_alt_screen(&mut self) {
        if let Some(saved) = self.alt_screen.take() {
            self.clean_reset = false;
            let old_alt = std::mem::replace(&mut self.cells, saved.cells);
            self.alt_cells_cache = Some(old_alt);
            self.grid_top = 0;
            self.selection = None;
            self.display_offset = 0;
            self.cursor_x = saved.cursor_x.min(self.cols - 1);
            self.cursor_y = saved.cursor_y.min(self.rows - 1);
            self.pen = saved.pen;
            self.origin_mode = saved.origin_mode;
            self.auto_wrap = saved.auto_wrap;
            self.charset_g0 = saved.charset_g0;
            self.charset_g1 = saved.charset_g1;
            self.active_charset = saved.active_charset;
            self.wrap_next = false;
            self.last_char = None;
            self.scroll_top = 0;
            self.scroll_bottom = self.rows - 1;
            self.mark_all_dirty();
        }
    }
}
