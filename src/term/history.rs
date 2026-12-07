use crate::clipboard::{GridPoint, MAX_PASTE_BYTES, Selection, word_bounds_at};

use super::{
    CELL_STRIKETHROUGH, CELL_UNDERCURL, CELL_UNDERLINE, CELL_WIDE_SPACER, CELL_WRAP, Cell,
    MAX_SCROLLBACK_CELLS, Terminal,
};

impl Terminal {
    /// Maps a 0-based visible `screen_row` (`0..rows`) to an absolute virtual buffer row index.
    #[inline]
    pub fn screen_to_abs_row(&self, screen_row: usize) -> usize {
        let hist_len = self.scrollback.len();
        let offset = self.display_offset.min(hist_len);
        (hist_len - offset) + screen_row
    }

    #[inline]
    pub fn abs_row_cells(&self, abs_row: usize) -> Option<&[Cell]> {
        let hist_len = self.scrollback.len();
        if abs_row < hist_len {
            self.scrollback.get(abs_row).map(|b| b.as_ref())
        } else {
            let live_row = abs_row - hist_len;
            if live_row < self.rows {
                Some(self.row_cells(live_row))
            } else {
                None
            }
        }
    }

    /// Returns the cells to display on `screen_row` (`0..rows`), seamlessly combining
    /// scrollback history and live screen rows according to `display_offset`.
    #[inline]
    pub fn visible_row(&self, screen_row: usize) -> &[Cell] {
        let abs_row = self.screen_to_abs_row(screen_row);
        self.abs_row_cells(abs_row)
            .unwrap_or_else(|| self.row_cells(self.rows.saturating_sub(1)))
    }

    #[cfg(test)]
    #[inline]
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
        if cells.is_empty() {
            return;
        }
        let mut click_col = col.min(cells.len() - 1);
        if cells[click_col].is_wide_spacer() && click_col > 0 {
            click_col -= 1;
        }
        let chars: Vec<char> = cells.iter().map(|c| c.ch).collect();
        let (left, mut right) = word_bounds_at(&chars, click_col);
        if cells[right].is_wide() && right + 1 < cells.len() {
            right += 1;
        }
        self.set_selection(Some(Selection::range(
            GridPoint { abs_row, col: left },
            GridPoint { abs_row, col: right },
        )));
    }

    /// Extracts currently selected text across scrollback + live rows, bounded by `MAX_PASTE_BYTES`.
    /// Skips wide-character spacer cells and joins soft-wrapped rows (`CELL_WRAP`) without `\n`.
    pub fn selected_text(&self) -> Option<String> {
        let sel = self.selection?;
        if sel.is_empty() {
            return None;
        }
        let (start, end) = sel.ordered();
        let mut out = String::new();
        let mut prev_row_wrapped = false;

        for abs_row in start.abs_row..=end.abs_row {
            let Some(cells) = self.abs_row_cells(abs_row) else {
                break;
            };
            if abs_row > start.abs_row && !prev_row_wrapped {
                if out.len() >= MAX_PASTE_BYTES {
                    break;
                }
                out.push('\n');
            }
            if cells.is_empty() {
                prev_row_wrapped = false;
                continue;
            }
            let c0 = if abs_row == start.abs_row { start.col } else { 0 };
            let c1 = if abs_row == end.abs_row {
                end.col.min(cells.len() - 1)
            } else {
                cells.len() - 1
            };
            let row_wrapped = cells.last().is_some_and(|c| c.is_wrapped());
            if c0 <= c1 && c0 < cells.len() {
                let raw: String = cells[c0..=c1]
                    .iter()
                    .filter(|c| !c.is_wide_spacer())
                    .map(|c| c.ch)
                    .collect();
                let keep_trailing_spaces =
                    row_wrapped && abs_row < end.abs_row && c1 == cells.len() - 1;
                let piece = if keep_trailing_spaces {
                    raw.as_str()
                } else {
                    raw.trim_end_matches(' ')
                };
                let remaining = MAX_PASTE_BYTES.saturating_sub(out.len());
                if piece.len() <= remaining {
                    out.push_str(piece);
                } else {
                    for ch in piece.chars() {
                        if out.len() + ch.len_utf8() > MAX_PASTE_BYTES {
                            break;
                        }
                        out.push(ch);
                    }
                    break;
                }
            }
            prev_row_wrapped = row_wrapped;
        }

        if out.is_empty() { None } else { Some(out) }
    }

    pub fn scroll_display(&mut self, delta_lines: isize) -> bool {
        if self.is_alt_screen() || self.scrollback.is_empty() {
            return false;
        }
        let max_off = self.scrollback.len();
        let next = if delta_lines >= 0 {
            self.display_offset.saturating_add(delta_lines as usize).min(max_off)
        } else {
            self.display_offset.saturating_sub(delta_lines.unsigned_abs())
        };
        if next != self.display_offset {
            self.display_offset = next;
            self.mark_all_dirty();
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
            self.mark_all_dirty();
            true
        } else {
            false
        }
    }

    pub fn scroll_to_bottom(&mut self) -> bool {
        if self.display_offset != 0 {
            self.display_offset = 0;
            self.mark_all_dirty();
            true
        } else {
            false
        }
    }

    pub fn clear_scrollback(&mut self) {
        self.scrollback.clear();
        self.scrollback.shrink_to_fit();
        self.scrollback_cells = 0;
        self.display_offset = 0;
        self.selection = None;
        self.mark_all_dirty();
    }

    pub(crate) fn shift_selection_after_eviction(&mut self, min_abs_row: usize) {
        if let Some(ref mut sel) = self.selection {
            if sel.anchor.abs_row <= min_abs_row || sel.end.abs_row <= min_abs_row {
                self.selection = None;
            } else {
                sel.anchor.abs_row -= 1;
                sel.end.abs_row -= 1;
            }
            self.mark_all_dirty();
        }
    }

    /// Pushes a live grid row (`0..rows`) into the compact scrollback ring buffer, trimming
    /// trailing blank cells so sparse terminal output uses minimal heap memory.
    pub(crate) fn push_grid_row_to_scrollback(&mut self, grid_row: usize) {
        self.push_grid_row_to_scrollback_with_cell_cap(grid_row, MAX_SCROLLBACK_CELLS);
    }

    pub(crate) fn push_grid_row_to_scrollback_with_cell_cap(
        &mut self,
        grid_row: usize,
        max_cells: usize,
    ) {
        if self.max_scrollback == 0 {
            return;
        }
        let default_bg = self.default_bg;
        let keep_flags =
            CELL_WRAP | CELL_WIDE_SPACER | CELL_UNDERLINE | CELL_UNDERCURL | CELL_STRIKETHROUGH;
        let row_off = self.phys_row_offset(grid_row);
        let cols = self.cols;
        let trimmed_len = self.cells[row_off..row_off + cols]
            .iter()
            .rposition(|c| c.ch != ' ' || c.bg != default_bg || (c.flags & keep_flags) != 0)
            .map_or(0, |idx| idx + 1);

        let mut reused: Option<Box<[Cell]>> = None;
        while !self.scrollback.is_empty()
            && (self.scrollback.len() >= self.max_scrollback
                || self.scrollback_cells.saturating_add(trimmed_len) > max_cells)
        {
            if let Some(evicted) = self.scrollback.pop_front() {
                self.scrollback_cells = self.scrollback_cells.saturating_sub(evicted.len());
                self.shift_selection_after_eviction(0);
                if reused.is_none() && evicted.len() == trimmed_len {
                    reused = Some(evicted);
                }
            }
        }

        let compact = if let Some(mut buf) = reused {
            buf.copy_from_slice(&self.cells[row_off..row_off + trimmed_len]);
            buf
        } else {
            Box::from(&self.cells[row_off..row_off + trimmed_len])
        };

        self.scrollback.push_back(compact);
        self.scrollback_cells = self.scrollback_cells.saturating_add(trimmed_len);

        if self.display_offset > 0 {
            self.display_offset = (self.display_offset + 1).min(self.scrollback.len());
        }
    }
}
