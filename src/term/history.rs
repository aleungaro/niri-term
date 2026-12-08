use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use crate::clipboard::{GridPoint, MAX_PASTE_BYTES, Selection, word_bounds_at};
use crate::url::{DetectedUrl, detect_url_in_line, validate_http_url};

use super::{
    CELL_STRIKETHROUGH, CELL_UNDERCURL, CELL_UNDERLINE, CELL_WIDE_SPACER, CELL_WRAP, Cell,
    HyperlinkSpan, HyperlinkStore, MAX_HYPERLINK_SPANS, MAX_HYPERLINKS, MAX_SCROLLBACK_CELLS,
    Terminal,
};

/// Maximum soft-wrapped rows traversed in each direction during plain-text/OSC 8 URL lookup.
const MAX_URL_WRAP_ROWS: usize = 16;

/// Maximum soft-wrapped rows traversed in each direction during triple-click line selection.
const MAX_LOGICAL_LINE_WRAP_ROWS: usize = 256;

/// Amortized batch eviction size when `hyperlink_spans` reaches `MAX_HYPERLINK_SPANS`.
const HYPERLINK_SPAN_EVICT_BATCH: usize = 64;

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

    #[inline]
    fn abs_row_is_wrapped(&self, abs_row: usize) -> bool {
        self.abs_row_cells(abs_row)
            .is_some_and(|cells| cells.last().is_some_and(|c| c.is_wrapped()))
    }

    /// Selects the full soft-wrapped logical line containing `screen_row` (for triple-click).
    ///
    /// Walks up/down across `CELL_WRAP` boundaries within scrollback + live grid bounds
    /// (capped to prevent pathological scans) and trims trailing blank cells on the final row.
    pub fn select_line_at(&mut self, screen_row: usize) -> bool {
        if screen_row >= self.rows {
            return false;
        }
        let abs_row = self.screen_to_abs_row(screen_row);
        let total_rows = self.scrollback.len() + self.rows;
        if abs_row >= total_rows {
            return false;
        }

        let mut first_row = abs_row;
        let mut up_steps = 0usize;
        while first_row > 0 && up_steps < MAX_LOGICAL_LINE_WRAP_ROWS {
            if self.abs_row_is_wrapped(first_row - 1) {
                first_row -= 1;
                up_steps += 1;
            } else {
                break;
            }
        }

        let mut last_row = abs_row;
        let mut down_steps = 0usize;
        while last_row + 1 < total_rows && down_steps < MAX_LOGICAL_LINE_WRAP_ROWS {
            if self.abs_row_is_wrapped(last_row) {
                last_row += 1;
                down_steps += 1;
            } else {
                break;
            }
        }

        let end_col = if let Some(cells) = self.abs_row_cells(last_row) {
            if cells.last().is_some_and(|c| c.is_wrapped()) {
                cells.len().saturating_sub(1)
            } else if let Some(last_non_blank) = cells
                .iter()
                .rposition(|c| c.ch != ' ' || c.is_wide_spacer())
            {
                last_non_blank
            } else {
                self.cols.saturating_sub(1)
            }
        } else {
            self.cols.saturating_sub(1)
        };

        self.set_selection(Some(Selection::range(
            GridPoint {
                abs_row: first_row,
                col: 0,
            },
            GridPoint {
                abs_row: last_row,
                col: end_col,
            },
        )));
        true
    }

    #[inline]
    fn spans_wrap_contiguous(&self, prev: HyperlinkSpan, next: HyperlinkSpan) -> bool {
        if prev.id != next.id {
            return false;
        }
        if prev.mono_row == next.mono_row {
            return (prev.end_col as usize) + 1 == next.start_col as usize;
        }
        if prev.mono_row.checked_add(1) == Some(next.mono_row) && next.start_col == 0 {
            let Some(prev_abs) = self.mono_to_abs_row(prev.mono_row) else {
                return false;
            };
            return self.abs_row_cells(prev_abs).is_some_and(|cells| {
                !cells.is_empty()
                    && cells.last().is_some_and(|c| c.is_wrapped())
                    && ((prev.end_col as usize) + 1 == cells.len()
                        || ((prev.end_col as usize) + 2 == cells.len()
                            && cells[cells.len() - 1].is_wide_spacer()))
            });
        }
        false
    }

    /// Detects an explicit `OSC 8` hyperlink or plain-text `http(s)://` URL at `(screen_row, col)`.
    ///
    /// Explicit `OSC 8` spans take precedence (coalescing soft-wrapped contiguous spans with the
    /// same hyperlink ID); otherwise scans up to 16 soft-wrapped rows above and below the target.
    pub fn url_at_screen_pos(&self, screen_row: usize, col: usize) -> Option<DetectedUrl> {
        if screen_row >= self.rows || col >= self.cols {
            return None;
        }
        let abs_row = self.screen_to_abs_row(screen_row);
        let target_cells = self.abs_row_cells(abs_row)?;
        if col >= target_cells.len() {
            return None;
        }

        // 1) Explicit OSC 8 hyperlink span lookup via O(log N) binary search.
        if let Some(store) = self.hyperlink_store.as_deref() {
            if !store.spans.is_empty() {
                let mono_row = self.abs_to_mono_row(abs_row);
                let idx = store.spans.partition_point(|s| {
                    s.mono_row < mono_row || (s.mono_row == mono_row && (s.end_col as usize) < col)
                });
                if let Some(&hit) = store.spans.get(idx) {
                    if hit.mono_row == mono_row
                        && (hit.start_col as usize) <= col
                        && col <= (hit.end_col as usize)
                    {
                        if let Some(url) = store.url_for_id(hit.id) {
                            let mut first_idx = idx;
                            let mut steps = 0usize;
                            while first_idx > 0 && steps < MAX_URL_WRAP_ROWS {
                                let prev = store.spans[first_idx - 1];
                                let cur = store.spans[first_idx];
                                if self.spans_wrap_contiguous(prev, cur) {
                                    first_idx -= 1;
                                    if prev.mono_row < cur.mono_row {
                                        steps += 1;
                                    }
                                } else {
                                    break;
                                }
                            }

                            let mut last_idx = idx;
                            let mut steps = 0usize;
                            while last_idx + 1 < store.spans.len() && steps < MAX_URL_WRAP_ROWS {
                                let cur = store.spans[last_idx];
                                let next = store.spans[last_idx + 1];
                                if self.spans_wrap_contiguous(cur, next) {
                                    last_idx += 1;
                                    if next.mono_row > cur.mono_row {
                                        steps += 1;
                                    }
                                } else {
                                    break;
                                }
                            }

                            let first = store.spans[first_idx];
                            let last = store.spans[last_idx];
                            if let (Some(start_abs), Some(end_abs)) = (
                                self.mono_to_abs_row(first.mono_row),
                                self.mono_to_abs_row(last.mono_row),
                            ) {
                                return Some(DetectedUrl {
                                    url: url.as_ref().to_owned(),
                                    start: GridPoint {
                                        abs_row: start_abs,
                                        col: first.start_col as usize,
                                    },
                                    end: GridPoint {
                                        abs_row: end_abs,
                                        col: last.end_col as usize,
                                    },
                                });
                            }
                        }
                    }
                }
            }
        }

        // 2) Plain-text http(s):// URL fallback: fast-reject spaces and wrap-padding spacers.
        let hovered_cell = target_cells[col];
        let is_wide_tail =
            hovered_cell.is_wide_spacer() && col > 0 && target_cells[col - 1].is_wide();
        if hovered_cell.ch == ' ' && !is_wide_tail {
            return None;
        }
        let click_col = if is_wide_tail { col - 1 } else { col };

        let total_rows = self.scrollback.len() + self.rows;
        let mut first_row = abs_row;
        let mut up_steps = 0usize;
        while first_row > 0 && up_steps < MAX_URL_WRAP_ROWS {
            if self.abs_row_is_wrapped(first_row - 1) {
                first_row -= 1;
                up_steps += 1;
            } else {
                break;
            }
        }

        let mut last_row = abs_row;
        let mut down_steps = 0usize;
        while last_row + 1 < total_rows && down_steps < MAX_URL_WRAP_ROWS {
            if self.abs_row_is_wrapped(last_row) {
                last_row += 1;
                down_steps += 1;
            } else {
                break;
            }
        }

        let mut line_chars = Vec::with_capacity((last_row - first_row + 1) * self.cols);
        let mut target_idx = None;
        for r in first_row..=last_row {
            let Some(cells) = self.abs_row_cells(r) else {
                break;
            };
            for (c, cell) in cells.iter().enumerate() {
                if cell.is_wide_spacer() {
                    continue;
                }
                if r == abs_row && c == click_col {
                    target_idx = Some(line_chars.len());
                }
                line_chars.push((cell.ch, GridPoint { abs_row: r, col: c }));
            }
        }

        let mut detected = detect_url_in_line(&line_chars, target_idx?)?;
        if let Some(end_cells) = self.abs_row_cells(detected.end.abs_row) {
            if detected.end.col + 1 < end_cells.len() && end_cells[detected.end.col].is_wide() {
                detected.end.col += 1;
            }
        }
        Some(detected)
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
        let old_hist_len = self.scrollback.len();
        self.scrollback.clear();
        self.scrollback.shrink_to_fit();
        self.scrollback_cells = 0;
        self.display_offset = 0;
        self.selection = None;
        if old_hist_len > 0 {
            self.advance_evicted_rows(old_hist_len);
            let min_mono = self.scrollback_evicted_rows;
            if let Some(ref mut saved) = self.alt_screen {
                if let Some(ref mut store) = saved.hyperlink_store {
                    let _ = store.evict_before_mono_row(min_mono, saved.active_hyperlink);
                }
            }
        }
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
        let mut evicted_rows = 0usize;
        while !self.scrollback.is_empty()
            && (self.scrollback.len() >= self.max_scrollback
                || self.scrollback_cells.saturating_add(trimmed_len) > max_cells)
        {
            if let Some(evicted) = self.scrollback.pop_front() {
                self.scrollback_cells = self.scrollback_cells.saturating_sub(evicted.len());
                self.shift_selection_after_eviction(0);
                evicted_rows += 1;
                if reused.is_none() && evicted.len() == trimmed_len {
                    reused = Some(evicted);
                }
            }
        }
        if evicted_rows > 0 {
            self.advance_evicted_rows(evicted_rows);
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

    #[inline(always)]
    pub(crate) fn abs_to_mono_row(&self, abs_row: usize) -> u64 {
        self.scrollback_evicted_rows.saturating_add(abs_row as u64)
    }

    #[inline(always)]
    pub(crate) fn mono_to_abs_row(&self, mono_row: u64) -> Option<usize> {
        mono_row
            .checked_sub(self.scrollback_evicted_rows)
            .and_then(|r| usize::try_from(r).ok())
    }

    #[inline(always)]
    pub(crate) const fn pack_cell_key(mono_row: u64, col: usize) -> u64 {
        let col_u16 = if col > u16::MAX as usize {
            u16::MAX as u64
        } else {
            col as u64
        };
        (mono_row << 16) | col_u16
    }

    #[inline(always)]
    pub(crate) const fn pack_span_max_key(span: HyperlinkSpan) -> u64 {
        (span.mono_row << 16).saturating_add((span.end_col as u64) + 1)
    }

    #[inline]
    pub(crate) fn hyperlink_spans_len(&self) -> usize {
        self.hyperlink_store
            .as_deref()
            .map_or(0, |s| s.spans.len())
    }

    #[inline]
    pub(crate) fn sync_hyperlink_max_cell_key(&mut self) {
        self.hyperlink_max_cell_key = self
            .hyperlink_store
            .as_deref()
            .and_then(|store| store.spans.back().copied())
            .map_or(0, Self::pack_span_max_key);
    }

    /// Advances the monotonic eviction watermark by `count` rows and pops expired front spans
    /// in amortized `O(1)` without scanning surviving spans.
    #[inline]
    pub(crate) fn advance_evicted_rows(&mut self, count: usize) {
        if count == 0 {
            return;
        }
        self.scrollback_evicted_rows = self.scrollback_evicted_rows.saturating_add(count as u64);
        let min_mono = self.scrollback_evicted_rows;
        let active = self.active_hyperlink;
        let evicted = match self.hyperlink_store.as_deref_mut() {
            Some(store) => store.evict_before_mono_row(min_mono, active),
            None => 0,
        };
        if evicted > 0 {
            self.grid_op_budget = self.grid_op_budget.saturating_sub(evicted);
            self.sync_hyperlink_max_cell_key();
        }
    }

    #[inline]
    pub(crate) fn release_inactive_hyperlink(&mut self, old_id: u32) {
        if let Some(store) = self.hyperlink_store.as_deref_mut() {
            store.release_if_unreferenced(old_id);
        }
    }

    /// Updates `active_hyperlink` for `OSC 8`, releasing unreferenced previous IDs in `O(1)`.
    pub(crate) fn set_active_hyperlink(&mut self, uri: Option<&str>) {
        let Some(raw) = uri else {
            if let Some(old_id) = self.active_hyperlink.take() {
                self.release_inactive_hyperlink(old_id);
            }
            return;
        };

        let Some(safe) = validate_http_url(raw) else {
            if let Some(old_id) = self.active_hyperlink.take() {
                self.release_inactive_hyperlink(old_id);
            }
            return;
        };

        if let Some(old_id) = self.active_hyperlink {
            if self
                .hyperlink_store
                .as_deref()
                .and_then(|store| store.url_for_id(old_id))
                .is_some_and(|u| u.as_ref() == safe)
            {
                return;
            }
            self.active_hyperlink = None;
            self.release_inactive_hyperlink(old_id);
        }

        self.active_hyperlink = self.intern_hyperlink_validated(safe);
    }

    /// Validates and interns an `OSC 8` HTTP(S) URI in `O(1)`, enforcing `MAX_HYPERLINKS` cleanly.
    pub(crate) fn intern_hyperlink(&mut self, uri: &str) -> Option<u32> {
        let safe = validate_http_url(uri)?;
        self.intern_hyperlink_validated(safe)
    }

    pub(crate) fn intern_hyperlink_validated(&mut self, safe: &str) -> Option<u32> {
        if let Some(store) = self.hyperlink_store.as_deref() {
            if let Some(&id) = store.id_by_url.get(safe) {
                return Some(id);
            }
        }

        while self
            .hyperlink_store
            .as_deref()
            .is_some_and(|store| store.urls_by_id.len() >= MAX_HYPERLINKS)
        {
            if self.grid_op_budget == 0 {
                return None;
            }
            let (evict_id, needs_full_scan, contiguous_front, total_spans) = {
                let Some(store) = self.hyperlink_store.as_deref() else {
                    break;
                };
                let Some(evict_id) = store
                    .spans
                    .front()
                    .map(|s| s.id)
                    .or_else(|| store.urls_by_id.keys().next().copied())
                else {
                    break;
                };
                let total_spans = store.spans.len();
                let refcount = store.urls_by_id.get(&evict_id).map_or(0, |&(_, c)| c) as usize;
                let mut contiguous_front = 0usize;
                while contiguous_front < refcount
                    && store
                        .spans
                        .get(contiguous_front)
                        .is_some_and(|s| s.id == evict_id)
                {
                    contiguous_front += 1;
                }
                (
                    evict_id,
                    contiguous_front < refcount,
                    contiguous_front,
                    total_spans,
                )
            };

            let cost = if needs_full_scan {
                total_spans.max(1)
            } else {
                contiguous_front.max(1)
            };
            if !self.consume_grid_budget(cost) {
                return None;
            }

            if let Some(store) = self.hyperlink_store.as_deref_mut() {
                if needs_full_scan {
                    store.spans.retain(|s| s.id != evict_id);
                } else {
                    while store.spans.front().is_some_and(|s| s.id == evict_id) {
                        store.spans.pop_front();
                    }
                }
                if let Some((url, _)) = store.urls_by_id.remove(&evict_id) {
                    store.id_by_url.remove(&url);
                }
            }
            if self.active_hyperlink == Some(evict_id) {
                self.active_hyperlink = None;
            }
            self.sync_hyperlink_max_cell_key();
        }

        let store = self
            .hyperlink_store
            .get_or_insert_with(|| Box::new(HyperlinkStore::new()));
        let id = loop {
            let candidate = store.next_id;
            store.next_id = store.next_id.wrapping_add(1);
            if candidate != 0 && !store.urls_by_id.contains_key(&candidate) {
                break candidate;
            }
        };
        let rc: Rc<str> = Rc::from(safe);
        store.urls_by_id.insert(id, (Rc::clone(&rc), 0));
        store.id_by_url.insert(rc, id);
        Some(id)
    }

    pub(crate) fn hyperlink_url_at_mono(&self, mono_row: u64, col: usize) -> Option<Rc<str>> {
        let store = self.hyperlink_store.as_deref()?;
        let idx = store.spans.partition_point(|s| {
            s.mono_row < mono_row || (s.mono_row == mono_row && (s.end_col as usize) < col)
        });
        store.spans.get(idx).and_then(|s| {
            if s.mono_row == mono_row
                && (s.start_col as usize) <= col
                && col <= (s.end_col as usize)
            {
                store.url_for_id(s.id).cloned()
            } else {
                None
            }
        })
    }

    /// Records or extends an `OSC 8` span covering `(mono_row, start_col..=end_col)`.
    pub(crate) fn record_hyperlink_span_mono(
        &mut self,
        mono_row: u64,
        start_col: usize,
        end_col: usize,
        id: u32,
    ) {
        if start_col > end_col {
            return;
        }
        let s0 = start_col.min(u16::MAX as usize) as u16;
        let s1 = end_col.min(u16::MAX as usize) as u16;
        let active = self.active_hyperlink;

        // O(1) append/extend fast path for left-to-right terminal output.
        if let Some(store) = self.hyperlink_store.as_deref_mut() {
            if let Some(last) = store.spans.back_mut() {
                if last.mono_row == mono_row
                    && last.id == id
                    && (last.end_col as usize) + 1 == start_col
                {
                    last.end_col = s1;
                    self.hyperlink_max_cell_key = Self::pack_span_max_key(*last);
                    return;
                }
                if last.mono_row < mono_row || (last.mono_row == mono_row && last.end_col < s0) {
                    if store.spans.len() >= MAX_HYPERLINK_SPANS {
                        if !self.consume_grid_budget(HYPERLINK_SPAN_EVICT_BATCH) {
                            if active != Some(id) {
                                if let Some(store) = self.hyperlink_store.as_deref_mut() {
                                    store.release_if_unreferenced(id);
                                }
                            }
                            return;
                        }
                        if let Some(store) = self.hyperlink_store.as_deref_mut() {
                            store.evict_spans_if_full(active, Some(id));
                        }
                    }
                    if let Some(store) = self.hyperlink_store.as_deref_mut() {
                        let span = HyperlinkSpan {
                            mono_row,
                            start_col: s0,
                            end_col: s1,
                            id,
                        };
                        store.spans.push_back(span);
                        store.increment_ref(id);
                        self.hyperlink_max_cell_key = Self::pack_span_max_key(span);
                    }
                    return;
                }
            } else {
                let span = HyperlinkSpan {
                    mono_row,
                    start_col: s0,
                    end_col: s1,
                    id,
                };
                store.spans.push_back(span);
                store.increment_ref(id);
                self.hyperlink_max_cell_key = Self::pack_span_max_key(span);
                return;
            }
        } else {
            return;
        }

        // General path: cursor moved backwards over or before existing spans.
        let spans_len = self.hyperlink_spans_len();
        if let Some(store) = self.hyperlink_store.as_deref_mut() {
            let idx = store.spans.partition_point(|s| {
                s.mono_row < mono_row || (s.mono_row == mono_row && s.end_col < s0)
            });
            if let Some(&existing) = store.spans.get(idx) {
                // Fast path 1: target range is already covered by the exact same hyperlink ID.
                if existing.mono_row == mono_row
                    && existing.start_col <= s0
                    && s1 <= existing.end_col
                    && existing.id == id
                {
                    let _ = self.consume_grid_budget(16);
                    return;
                }
                // Fast path 2: exact same span coordinates with a different ID and no neighbor merge.
                if existing.mono_row == mono_row
                    && existing.start_col == s0
                    && existing.end_col == s1
                {
                    let merge_left = idx > 0 && {
                        let left = store.spans[idx - 1];
                        left.mono_row == mono_row
                            && left.id == id
                            && (left.end_col as usize) + 1 == start_col
                    };
                    let merge_right = store.spans.get(idx + 1).is_some_and(|right| {
                        right.mono_row == mono_row
                            && right.id == id
                            && (s1 as usize) + 1 == right.start_col as usize
                    });
                    if !merge_left && !merge_right {
                        if !self.consume_grid_budget(16) {
                            if active != Some(id) {
                                if let Some(store) = self.hyperlink_store.as_deref_mut() {
                                    store.release_if_unreferenced(id);
                                }
                            }
                            return;
                        }
                        if let Some(store) = self.hyperlink_store.as_deref_mut() {
                            let old_id = existing.id;
                            store.spans[idx].id = id;
                            store.increment_ref(id);
                            store.decrement_ref(old_id, active, Some(id));
                        }
                        return;
                    }
                }
            }
        }

        // Charge grid budget before splicing/inserting in the middle of the deque.
        if !self.consume_grid_budget(spans_len.max(1)) {
            if active != Some(id) {
                if let Some(store) = self.hyperlink_store.as_deref_mut() {
                    store.release_if_unreferenced(id);
                }
            }
            return;
        }

        if let Some(store) = self.hyperlink_store.as_deref_mut() {
            // Preserve `id` during overlap removal so we never evict the very ID we are recording.
            let _ = store.clear_range(active, mono_row, start_col, end_col, Some(id));
            let idx = store
                .spans
                .partition_point(|s| (s.mono_row, s.start_col) < (mono_row, s0));

            let merge_left = idx > 0 && {
                let left = store.spans[idx - 1];
                left.mono_row == mono_row
                    && left.id == id
                    && (left.end_col as usize) + 1 == start_col
            };
            if merge_left {
                store.spans[idx - 1].end_col = s1;
                let merge_right = store.spans.get(idx).is_some_and(|right| {
                    right.mono_row == mono_row
                        && right.id == id
                        && (s1 as usize) + 1 == right.start_col as usize
                });
                if merge_right {
                    let right_end = store.spans[idx].end_col;
                    store.spans[idx - 1].end_col = right_end;
                    store.spans.remove(idx);
                    store.decrement_ref(id, active, Some(id));
                }
                self.sync_hyperlink_max_cell_key();
                return;
            }

            let merge_right = store.spans.get(idx).is_some_and(|right| {
                right.mono_row == mono_row
                    && right.id == id
                    && (s1 as usize) + 1 == right.start_col as usize
            });
            if merge_right {
                store.spans[idx].start_col = s0;
                self.sync_hyperlink_max_cell_key();
                return;
            }

            store.evict_spans_if_full(active, Some(id));
            let insert_idx = store
                .spans
                .partition_point(|s| (s.mono_row, s.start_col) < (mono_row, s0));
            store.spans.insert(
                insert_idx,
                HyperlinkSpan {
                    mono_row,
                    start_col: s0,
                    end_col: s1,
                    id,
                },
            );
            store.increment_ref(id);
        }
        self.sync_hyperlink_max_cell_key();
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn clear_hyperlink_cell_cold(&mut self, mono_row: u64, col: usize) {
        self.clear_hyperlink_range_budgeted(mono_row, col, col);
    }

    /// Budget-gated hyperlink range clear for unbudgeted per-character print paths.
    pub(crate) fn clear_hyperlink_range_budgeted(
        &mut self,
        mono_row: u64,
        col_start: usize,
        col_end: usize,
    ) {
        if self.grid_op_budget == 0 {
            return;
        }
        let active = self.active_hyperlink;
        let (mutated, work) = match self.hyperlink_store.as_deref_mut() {
            Some(store) => store.clear_range(active, mono_row, col_start, col_end, None),
            None => (false, 0),
        };
        if work > 0 {
            self.grid_op_budget = self.grid_op_budget.saturating_sub(work);
        }
        if mutated {
            self.sync_hyperlink_max_cell_key();
        }
    }

    /// Removes or splits any `OSC 8` span overlapping `(mono_row, col_start..=col_end)`.
    pub(crate) fn clear_hyperlink_range_mono(
        &mut self,
        mono_row: u64,
        col_start: usize,
        col_end: usize,
    ) {
        let active = self.active_hyperlink;
        let (mutated, work) = match self.hyperlink_store.as_deref_mut() {
            Some(store) => store.clear_range(active, mono_row, col_start, col_end, None),
            None => (false, 0),
        };
        if work > 0 {
            self.grid_op_budget = self.grid_op_budget.saturating_sub(work);
        }
        if mutated {
            self.sync_hyperlink_max_cell_key();
        }
    }

    /// Removes or splits any `OSC 8` span overlapping `(abs_row, col_start..=col_end)`.
    #[inline]
    pub(crate) fn clear_hyperlink_range(
        &mut self,
        abs_row: usize,
        col_start: usize,
        col_end: usize,
    ) {
        let mono_row = self.abs_to_mono_row(abs_row);
        self.clear_hyperlink_range_mono(mono_row, col_start, col_end);
    }

    /// Removes all `OSC 8` spans on rows `abs_start..=abs_end` via binary search + `drain`.
    pub(crate) fn clear_hyperlink_rows(&mut self, abs_start: usize, abs_end: usize) {
        if abs_start > abs_end || self.hyperlink_max_cell_key == 0 {
            return;
        }
        let mono_start = self.abs_to_mono_row(abs_start);
        if self.hyperlink_max_cell_key <= (mono_start << 16) {
            return;
        }
        let mono_end = self.abs_to_mono_row(abs_end);
        let active = self.active_hyperlink;
        let work = match self.hyperlink_store.as_deref_mut() {
            Some(store) => store.clear_rows(active, mono_start, mono_end),
            None => 0,
        };
        if work > 0 {
            self.grid_op_budget = self.grid_op_budget.saturating_sub(work);
            self.sync_hyperlink_max_cell_key();
        }
    }

    /// Updates `OSC 8` spans when rows `mono_top..=mono_bottom` scroll up by `count`.
    pub(crate) fn shift_hyperlinks_scroll_up(
        &mut self,
        mono_top: u64,
        mono_bottom: u64,
        count: usize,
    ) {
        if mono_top > mono_bottom || count == 0 || self.hyperlink_max_cell_key <= (mono_top << 16) {
            return;
        }
        let active = self.active_hyperlink;
        let mutated = match self.hyperlink_store.as_deref_mut() {
            Some(store) => store.shift_scroll_up(active, mono_top, mono_bottom, count),
            None => false,
        };
        if mutated {
            self.sync_hyperlink_max_cell_key();
        }
    }

    /// Updates `OSC 8` spans when rows `mono_top..=mono_bottom` scroll down by `count`.
    pub(crate) fn shift_hyperlinks_scroll_down(
        &mut self,
        mono_top: u64,
        mono_bottom: u64,
        count: usize,
    ) {
        if mono_top > mono_bottom || count == 0 || self.hyperlink_max_cell_key <= (mono_top << 16) {
            return;
        }
        let active = self.active_hyperlink;
        let mutated = match self.hyperlink_store.as_deref_mut() {
            Some(store) => store.shift_scroll_down(active, mono_top, mono_bottom, count),
            None => false,
        };
        if mutated {
            self.sync_hyperlink_max_cell_key();
        }
    }

    /// Shifts/splits `OSC 8` spans right on `abs_row` for `ICH` (`CSI @`) / insert mode.
    pub(crate) fn shift_hyperlinks_right_in_row(
        &mut self,
        abs_row: usize,
        col: usize,
        count: usize,
        cleared_prev_wide: bool,
        cleared_cx_spacer: bool,
        cleared_last_wide: bool,
    ) {
        if self.hyperlink_max_cell_key == 0 {
            return;
        }
        let mono_row = self.abs_to_mono_row(abs_row);
        if self.hyperlink_max_cell_key <= (mono_row << 16) {
            return;
        }
        if cleared_prev_wide && col > 0 {
            self.clear_hyperlink_range_mono(mono_row, col - 1, col - 1);
        }
        if cleared_cx_spacer {
            self.clear_hyperlink_range_mono(mono_row, col, col);
        }
        let cols = self.cols;
        let active = self.active_hyperlink;
        let work = match self.hyperlink_store.as_deref_mut() {
            Some(store) => store.shift_right_in_row(active, mono_row, col, count, cols),
            None => 0,
        };
        if work > 0 {
            self.grid_op_budget = self.grid_op_budget.saturating_sub(work);
        }
        if cleared_last_wide && cols > 0 {
            self.clear_hyperlink_range_mono(mono_row, cols - 1, cols - 1);
        }
        self.sync_hyperlink_max_cell_key();
    }

    /// Shifts/trims `OSC 8` spans left on `abs_row` for `DCH` (`CSI P`).
    pub(crate) fn shift_hyperlinks_left_in_row(
        &mut self,
        abs_row: usize,
        col: usize,
        count: usize,
        cleared_prev_wide: bool,
        cleared_next_wide: bool,
    ) {
        if self.hyperlink_max_cell_key == 0 {
            return;
        }
        let mono_row = self.abs_to_mono_row(abs_row);
        if self.hyperlink_max_cell_key <= (mono_row << 16) {
            return;
        }
        if cleared_prev_wide && col > 0 {
            self.clear_hyperlink_range_mono(mono_row, col - 1, col - 1);
        }
        if cleared_next_wide && col + count < self.cols {
            self.clear_hyperlink_range_mono(mono_row, col + count, col + count);
        }
        let active = self.active_hyperlink;
        let work = match self.hyperlink_store.as_deref_mut() {
            Some(store) => store.shift_left_in_row(active, mono_row, col, count),
            None => 0,
        };
        if work > 0 {
            self.grid_op_budget = self.grid_op_budget.saturating_sub(work);
        }
        self.sync_hyperlink_max_cell_key();
    }
}

impl HyperlinkStore {
    pub(crate) fn new() -> Self {
        Self {
            next_id: 1,
            urls_by_id: HashMap::new(),
            id_by_url: HashMap::new(),
            spans: VecDeque::new(),
        }
    }

    #[inline]
    pub(crate) fn url_for_id(&self, id: u32) -> Option<&Rc<str>> {
        self.urls_by_id.get(&id).map(|(url, _)| url)
    }

    #[inline]
    pub(crate) fn increment_ref(&mut self, id: u32) {
        if let Some((_, count)) = self.urls_by_id.get_mut(&id) {
            *count = count.saturating_add(1);
        }
    }

    #[inline]
    pub(crate) fn decrement_ref(
        &mut self,
        id: u32,
        active: Option<u32>,
        preserve_id: Option<u32>,
    ) {
        let should_remove = if let Some((_, count)) = self.urls_by_id.get_mut(&id) {
            *count = count.saturating_sub(1);
            *count == 0 && active != Some(id) && preserve_id != Some(id)
        } else {
            false
        };
        if should_remove {
            if let Some((url, _)) = self.urls_by_id.remove(&id) {
                self.id_by_url.remove(&url);
            }
        }
    }

    #[inline]
    pub(crate) fn release_if_unreferenced(&mut self, id: u32) {
        let unreferenced = self
            .urls_by_id
            .get(&id)
            .is_some_and(|(_, count)| *count == 0);
        if unreferenced {
            if let Some((url, _)) = self.urls_by_id.remove(&id) {
                self.id_by_url.remove(&url);
            }
        }
    }

    pub(crate) fn evict_before_mono_row(&mut self, min_mono_row: u64, active: Option<u32>) -> usize {
        let mut evicted = 0usize;
        while let Some(&front) = self.spans.front() {
            if front.mono_row >= min_mono_row {
                break;
            }
            self.spans.pop_front();
            self.decrement_ref(front.id, active, None);
            evicted += 1;
        }
        evicted
    }

    pub(crate) fn evict_spans_if_full(
        &mut self,
        active: Option<u32>,
        preserve_id: Option<u32>,
    ) -> usize {
        if self.spans.len() < MAX_HYPERLINK_SPANS {
            return 0;
        }
        let drop_n = HYPERLINK_SPAN_EVICT_BATCH.min(self.spans.len());
        for _ in 0..drop_n {
            if let Some(span) = self.spans.pop_front() {
                self.decrement_ref(span.id, active, preserve_id);
            }
        }
        drop_n
    }

    fn trim_excess_spans(&mut self, active: Option<u32>, preserve_id: Option<u32>) {
        while self.spans.len() > MAX_HYPERLINK_SPANS {
            if let Some(span) = self.spans.pop_front() {
                self.decrement_ref(span.id, active, preserve_id);
            } else {
                break;
            }
        }
    }

    /// Replaces `self.spans[start..end]` with `replacement` in place, minimizing deque shifts.
    fn replace_span_range(&mut self, start: usize, end: usize, replacement: &[HyperlinkSpan]) -> usize {
        let old_len = end - start;
        let new_len = replacement.len();
        let common = old_len.min(new_len);
        for i in 0..common {
            self.spans[start + i] = replacement[i];
        }
        if new_len < old_len {
            let drain_start = start + new_len;
            self.spans.drain(drain_start..end);
            self.spans.len().max(1)
        } else if new_len > old_len {
            for (k, &span) in replacement[old_len..].iter().enumerate() {
                self.spans.insert(start + old_len + k, span);
            }
            self.spans.len().max(1)
        } else {
            common
        }
    }

    /// Removes or splits any `OSC 8` span overlapping `(mono_row, col_start..=col_end)`.
    /// Returns `(mutated, budget_work)`.
    pub(crate) fn clear_range(
        &mut self,
        active: Option<u32>,
        mono_row: u64,
        col_start: usize,
        col_end: usize,
        preserve_id: Option<u32>,
    ) -> (bool, usize) {
        if col_start > col_end || self.spans.is_empty() {
            return (false, 0);
        }
        let c0 = col_start.min(u16::MAX as usize) as u16;
        let c1 = col_end.min(u16::MAX as usize) as u16;

        let first_overlap = self.spans.partition_point(|s| {
            s.mono_row < mono_row || (s.mono_row == mono_row && s.end_col < c0)
        });
        let Some(&first_span) = self.spans.get(first_overlap) else {
            return (false, 0);
        };
        if first_span.mono_row != mono_row || first_span.start_col > c1 {
            return (false, 0);
        }

        let mut overlap_end = first_overlap + 1;
        while let Some(&s) = self.spans.get(overlap_end) {
            if s.mono_row == mono_row && s.start_col <= c1 {
                overlap_end += 1;
            } else {
                break;
            }
        }

        if overlap_end - first_overlap == 1 {
            let s = first_span;
            if s.start_col >= c0 && s.end_col <= c1 {
                self.spans.remove(first_overlap);
                self.decrement_ref(s.id, active, preserve_id);
                return (true, self.spans.len().max(1));
            }
            if s.start_col < c0 && s.end_col > c1 {
                self.spans[first_overlap].end_col = c0 - 1;
                self.spans.insert(
                    first_overlap + 1,
                    HyperlinkSpan {
                        mono_row,
                        start_col: c1 + 1,
                        end_col: s.end_col,
                        id: s.id,
                    },
                );
                self.increment_ref(s.id);
                self.trim_excess_spans(active, preserve_id);
                return (true, self.spans.len().max(1));
            }
            if s.start_col < c0 {
                self.spans[first_overlap].end_col = c0 - 1;
            } else {
                self.spans[first_overlap].start_col = c1 + 1;
            }
            return (true, 1);
        }

        // Multiple overlapping spans: only the first can keep a left piece and only the last
        // can keep a right piece; every strictly inner span is fully deleted.
        let last_span = self.spans[overlap_end - 1];
        let mut kept = [first_span; 2];
        let mut kept_len = 0usize;

        if first_span.start_col < c0 {
            kept[kept_len] = HyperlinkSpan {
                mono_row,
                start_col: first_span.start_col,
                end_col: c0 - 1,
                id: first_span.id,
            };
            kept_len += 1;
        } else {
            self.decrement_ref(first_span.id, active, preserve_id);
        }

        for idx in (first_overlap + 1)..(overlap_end - 1) {
            let id = self.spans[idx].id;
            self.decrement_ref(id, active, preserve_id);
        }

        if last_span.end_col > c1 {
            kept[kept_len] = HyperlinkSpan {
                mono_row,
                start_col: c1 + 1,
                end_col: last_span.end_col,
                id: last_span.id,
            };
            kept_len += 1;
        } else {
            self.decrement_ref(last_span.id, active, preserve_id);
        }

        let work = self.replace_span_range(first_overlap, overlap_end, &kept[..kept_len]);
        (true, work)
    }

    pub(crate) fn clear_rows(&mut self, active: Option<u32>, mono_start: u64, mono_end: u64) -> usize {
        if self.spans.is_empty() || mono_start > mono_end {
            return 0;
        }
        let start_idx = self.spans.partition_point(|s| s.mono_row < mono_start);
        if start_idx >= self.spans.len() || self.spans[start_idx].mono_row > mono_end {
            return 0;
        }
        let end_idx = self.spans.partition_point(|s| s.mono_row <= mono_end);
        let work = self.spans.len().max(1);
        for idx in start_idx..end_idx {
            let id = self.spans[idx].id;
            self.decrement_ref(id, active, None);
        }
        self.spans.drain(start_idx..end_idx);
        work
    }

    pub(crate) fn shift_scroll_up(
        &mut self,
        active: Option<u32>,
        mono_top: u64,
        mono_bottom: u64,
        count: usize,
    ) -> bool {
        if self.spans.is_empty() {
            return false;
        }
        let region_start = self.spans.partition_point(|s| s.mono_row < mono_top);
        if region_start >= self.spans.len() || self.spans[region_start].mono_row > mono_bottom {
            return false;
        }
        let count_u64 = count as u64;
        let drop_end = mono_top
            .saturating_add(count_u64)
            .min(mono_bottom.saturating_add(1));

        let mut drop_idx_end = region_start;
        while let Some(&s) = self.spans.get(drop_idx_end) {
            if s.mono_row < drop_end {
                drop_idx_end += 1;
            } else {
                break;
            }
        }

        let mut i = drop_idx_end;
        while let Some(s) = self.spans.get_mut(i) {
            if s.mono_row <= mono_bottom {
                s.mono_row -= count_u64;
                i += 1;
            } else {
                break;
            }
        }

        if drop_idx_end > region_start {
            for idx in region_start..drop_idx_end {
                let id = self.spans[idx].id;
                self.decrement_ref(id, active, None);
            }
            self.spans.drain(region_start..drop_idx_end);
        }
        true
    }

    pub(crate) fn shift_scroll_down(
        &mut self,
        active: Option<u32>,
        mono_top: u64,
        mono_bottom: u64,
        count: usize,
    ) -> bool {
        if self.spans.is_empty() {
            return false;
        }
        let region_start = self.spans.partition_point(|s| s.mono_row < mono_top);
        if region_start >= self.spans.len() || self.spans[region_start].mono_row > mono_bottom {
            return false;
        }
        let count_u64 = count as u64;
        let drop_start = mono_bottom
            .saturating_add(1)
            .saturating_sub(count_u64)
            .max(mono_top);

        let mut shift_idx_end = region_start;
        while let Some(s) = self.spans.get_mut(shift_idx_end) {
            if s.mono_row < drop_start {
                s.mono_row += count_u64;
                shift_idx_end += 1;
            } else {
                break;
            }
        }

        let mut region_end = shift_idx_end;
        while let Some(&s) = self.spans.get(region_end) {
            if s.mono_row <= mono_bottom {
                region_end += 1;
            } else {
                break;
            }
        }

        if region_end > shift_idx_end {
            for idx in shift_idx_end..region_end {
                let id = self.spans[idx].id;
                self.decrement_ref(id, active, None);
            }
            self.spans.drain(shift_idx_end..region_end);
        }
        true
    }

    pub(crate) fn shift_right_in_row(
        &mut self,
        active: Option<u32>,
        mono_row: u64,
        col: usize,
        count: usize,
        cols: usize,
    ) -> usize {
        if self.spans.is_empty() {
            return 0;
        }
        let row_start = self.spans.partition_point(|s| s.mono_row < mono_row);
        if row_start >= self.spans.len() || self.spans[row_start].mono_row != mono_row {
            return 0;
        }
        let mut row_end = row_start;
        while row_end < self.spans.len() && self.spans[row_end].mono_row == mono_row {
            row_end += 1;
        }

        let max_col = cols.saturating_sub(1);
        let mut replacement = Vec::with_capacity((row_end - row_start) + 1);
        for idx in row_start..row_end {
            let s = self.spans[idx];
            let s0 = s.start_col as usize;
            let s1 = s.end_col as usize;
            if s1 < col {
                replacement.push(s);
            } else if s0 < col {
                replacement.push(HyperlinkSpan {
                    mono_row,
                    start_col: s.start_col,
                    end_col: (col - 1) as u16,
                    id: s.id,
                });
                let new_start = col.saturating_add(count);
                if new_start < cols {
                    let new_end = s1.saturating_add(count).min(max_col);
                    replacement.push(HyperlinkSpan {
                        mono_row,
                        start_col: new_start as u16,
                        end_col: new_end as u16,
                        id: s.id,
                    });
                    self.increment_ref(s.id);
                }
            } else {
                let new_start = s0.saturating_add(count);
                if new_start < cols {
                    let new_end = s1.saturating_add(count).min(max_col);
                    replacement.push(HyperlinkSpan {
                        mono_row,
                        start_col: new_start as u16,
                        end_col: new_end as u16,
                        id: s.id,
                    });
                } else {
                    self.decrement_ref(s.id, active, None);
                }
            }
        }

        let work = self.replace_span_range(row_start, row_end, &replacement);
        self.trim_excess_spans(active, None);
        work
    }

    pub(crate) fn shift_left_in_row(
        &mut self,
        active: Option<u32>,
        mono_row: u64,
        col: usize,
        count: usize,
    ) -> usize {
        if self.spans.is_empty() {
            return 0;
        }
        let row_start = self.spans.partition_point(|s| s.mono_row < mono_row);
        if row_start >= self.spans.len() || self.spans[row_start].mono_row != mono_row {
            return 0;
        }
        let mut row_end = row_start;
        while row_end < self.spans.len() && self.spans[row_end].mono_row == mono_row {
            row_end += 1;
        }

        let del_end = col.saturating_add(count);
        let mut replacement: Vec<HyperlinkSpan> = Vec::with_capacity(row_end - row_start);
        for idx in row_start..row_end {
            let s = self.spans[idx];
            let s0 = s.start_col as usize;
            let s1 = s.end_col as usize;
            let next_span = if s1 < col {
                Some(s)
            } else if s0 >= col && s1 < del_end {
                None
            } else if s0 >= del_end {
                Some(HyperlinkSpan {
                    mono_row,
                    start_col: (s0 - count) as u16,
                    end_col: (s1 - count) as u16,
                    id: s.id,
                })
            } else if s0 < col && s1 >= del_end {
                Some(HyperlinkSpan {
                    mono_row,
                    start_col: s.start_col,
                    end_col: (s1 - count) as u16,
                    id: s.id,
                })
            } else if s0 < col {
                Some(HyperlinkSpan {
                    mono_row,
                    start_col: s.start_col,
                    end_col: (col - 1) as u16,
                    id: s.id,
                })
            } else {
                Some(HyperlinkSpan {
                    mono_row,
                    start_col: col as u16,
                    end_col: (s1 - count) as u16,
                    id: s.id,
                })
            };

            match next_span {
                None => self.decrement_ref(s.id, active, None),
                Some(next) => {
                    let merged = replacement.last_mut().is_some_and(|last| {
                        if last.mono_row == next.mono_row
                            && last.id == next.id
                            && (last.end_col as usize) + 1 == next.start_col as usize
                        {
                            last.end_col = next.end_col;
                            true
                        } else {
                            false
                        }
                    });
                    if merged {
                        self.decrement_ref(next.id, active, None);
                    } else {
                        replacement.push(next);
                    }
                }
            }
        }

        self.replace_span_range(row_start, row_end, &replacement)
    }

    pub(crate) fn clip_to_grid(
        &mut self,
        active: Option<u32>,
        mono_live_start: u64,
        new_cols: usize,
        new_rows: usize,
    ) {
        if self.spans.is_empty() {
            return;
        }
        let max_mono_row = mono_live_start.saturating_add(new_rows as u64);
        while let Some(&back) = self.spans.back() {
            if back.mono_row < max_mono_row {
                break;
            }
            self.spans.pop_back();
            self.decrement_ref(back.id, active, None);
        }

        let live_start = self.spans.partition_point(|s| s.mono_row < mono_live_start);
        if live_start >= self.spans.len() {
            return;
        }
        let max_col = new_cols.saturating_sub(1) as u16;
        let mut kept: Vec<HyperlinkSpan> = Vec::with_capacity(self.spans.len() - live_start);
        let mut dropped_any = false;
        for idx in live_start..self.spans.len() {
            let mut s = self.spans[idx];
            if (s.start_col as usize) >= new_cols {
                self.decrement_ref(s.id, active, None);
                dropped_any = true;
            } else {
                if s.end_col > max_col {
                    s.end_col = max_col;
                }
                kept.push(s);
            }
        }
        if dropped_any {
            let end = self.spans.len();
            let _ = self.replace_span_range(live_start, end, &kept);
        } else {
            for (i, s) in kept.into_iter().enumerate() {
                self.spans[live_start + i] = s;
            }
        }
    }
}
