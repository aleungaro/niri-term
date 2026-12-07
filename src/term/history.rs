use std::collections::{HashMap, HashSet};

use crate::clipboard::{GridPoint, MAX_PASTE_BYTES, Selection, word_bounds_at};
use crate::url::{DetectedUrl, detect_url_in_line, validate_http_url};

use super::{
    CELL_STRIKETHROUGH, CELL_UNDERCURL, CELL_UNDERLINE, CELL_WIDE_SPACER, CELL_WRAP, Cell,
    HyperlinkSpan, MAX_HYPERLINK_SPANS, MAX_HYPERLINKS, MAX_SCROLLBACK_CELLS, Terminal,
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
        if prev.abs_row == next.abs_row {
            return (prev.end_col as usize) + 1 == next.start_col as usize;
        }
        if prev.abs_row + 1 == next.abs_row && next.start_col == 0 {
            return self.abs_row_cells(prev.abs_row).is_some_and(|cells| {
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
        if !self.hyperlink_spans.is_empty() {
            let idx = self.hyperlink_spans.partition_point(|s| {
                s.abs_row < abs_row || (s.abs_row == abs_row && (s.end_col as usize) < col)
            });
            if let Some(&hit) = self.hyperlink_spans.get(idx) {
                if hit.abs_row == abs_row
                    && (hit.start_col as usize) <= col
                    && col <= (hit.end_col as usize)
                {
                    if let Some(url) = self.hyperlinks.get(&hit.id) {
                        let mut first_idx = idx;
                        let mut steps = 0usize;
                        while first_idx > 0 && steps < MAX_URL_WRAP_ROWS {
                            let prev = self.hyperlink_spans[first_idx - 1];
                            let cur = self.hyperlink_spans[first_idx];
                            if self.spans_wrap_contiguous(prev, cur) {
                                first_idx -= 1;
                                if prev.abs_row < cur.abs_row {
                                    steps += 1;
                                }
                            } else {
                                break;
                            }
                        }

                        let mut last_idx = idx;
                        let mut steps = 0usize;
                        while last_idx + 1 < self.hyperlink_spans.len() && steps < MAX_URL_WRAP_ROWS
                        {
                            let cur = self.hyperlink_spans[last_idx];
                            let next = self.hyperlink_spans[last_idx + 1];
                            if self.spans_wrap_contiguous(cur, next) {
                                last_idx += 1;
                                if next.abs_row > cur.abs_row {
                                    steps += 1;
                                }
                            } else {
                                break;
                            }
                        }

                        let first = self.hyperlink_spans[first_idx];
                        let last = self.hyperlink_spans[last_idx];
                        return Some(DetectedUrl {
                            url: url.clone(),
                            start: GridPoint {
                                abs_row: first.abs_row,
                                col: first.start_col as usize,
                            },
                            end: GridPoint {
                                abs_row: last.abs_row,
                                col: last.end_col as usize,
                            },
                        });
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
            if !self.hyperlink_spans.is_empty() {
                self.shift_hyperlinks_after_eviction(0, old_hist_len);
            }
            if let Some(ref mut saved) = self.alt_screen {
                if !saved.hyperlink_spans.is_empty() {
                    let before = saved.hyperlink_spans.len();
                    saved.hyperlink_spans.retain_mut(|s| {
                        if s.abs_row < old_hist_len {
                            false
                        } else {
                            s.abs_row -= old_hist_len;
                            true
                        }
                    });
                    if saved.hyperlink_spans.len() != before {
                        Self::prune_unreferenced_hyperlinks_in(
                            &saved.hyperlink_spans,
                            &mut saved.hyperlinks,
                            saved.active_hyperlink,
                        );
                    }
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
        if evicted_rows > 0 && !self.hyperlink_spans.is_empty() {
            self.shift_hyperlinks_after_eviction(0, evicted_rows);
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

    #[inline]
    pub(crate) fn sync_hyperlink_max_row(&mut self) {
        self.hyperlink_max_row_plus_one = self
            .hyperlink_spans
            .last()
            .map_or(0, |s| s.abs_row.saturating_add(1));
    }

    pub(crate) fn prune_unreferenced_hyperlinks_in(
        spans: &[HyperlinkSpan],
        hyperlinks: &mut HashMap<u32, String>,
        active: Option<u32>,
    ) {
        if hyperlinks.is_empty() {
            return;
        }
        if spans.is_empty() {
            if let Some(active_id) = active {
                hyperlinks.retain(|&id, _| id == active_id);
            } else {
                hyperlinks.clear();
            }
            return;
        }
        let mut referenced: HashSet<u32> = HashSet::with_capacity(hyperlinks.len());
        if let Some(active_id) = active {
            referenced.insert(active_id);
        }
        for span in spans {
            referenced.insert(span.id);
        }
        hyperlinks.retain(|id, _| referenced.contains(id));
    }

    pub(crate) fn prune_unreferenced_hyperlinks(&mut self) {
        Self::prune_unreferenced_hyperlinks_in(
            &self.hyperlink_spans,
            &mut self.hyperlinks,
            self.active_hyperlink,
        );
    }

    /// Validates and interns an `OSC 8` HTTP(S) URI, enforcing `MAX_HYPERLINKS` cleanly.
    pub(crate) fn intern_hyperlink(&mut self, uri: &str) -> Option<u32> {
        let safe = validate_http_url(uri)?;

        if let Some(id) = self.active_hyperlink {
            if self.hyperlinks.get(&id).is_some_and(|u| u == safe) {
                return Some(id);
            }
        }
        if let Some((&id, _)) = self.hyperlinks.iter().find(|(_, u)| u.as_str() == safe) {
            return Some(id);
        }

        if self.hyperlinks.len() >= MAX_HYPERLINKS {
            self.prune_unreferenced_hyperlinks();
            while self.hyperlinks.len() >= MAX_HYPERLINKS {
                let Some(evict_id) = self
                    .hyperlink_spans
                    .first()
                    .map(|s| s.id)
                    .or_else(|| self.hyperlinks.keys().next().copied())
                else {
                    break;
                };
                self.hyperlinks.remove(&evict_id);
                self.hyperlink_spans.retain(|s| s.id != evict_id);
                if self.active_hyperlink == Some(evict_id) {
                    self.active_hyperlink = None;
                }
            }
            self.sync_hyperlink_max_row();
        }

        let id = loop {
            let candidate = self.next_hyperlink_id;
            self.next_hyperlink_id = self.next_hyperlink_id.wrapping_add(1);
            if candidate != 0 && !self.hyperlinks.contains_key(&candidate) {
                break candidate;
            }
        };
        self.hyperlinks.insert(id, safe.to_owned());
        Some(id)
    }

    pub(crate) fn hyperlink_id_at(&self, abs_row: usize, col: usize) -> Option<u32> {
        let idx = self.hyperlink_spans.partition_point(|s| {
            s.abs_row < abs_row || (s.abs_row == abs_row && (s.end_col as usize) < col)
        });
        self.hyperlink_spans.get(idx).and_then(|s| {
            if s.abs_row == abs_row
                && (s.start_col as usize) <= col
                && col <= (s.end_col as usize)
            {
                Some(s.id)
            } else {
                None
            }
        })
    }

    fn evict_hyperlink_spans_if_full(&mut self) {
        if self.hyperlink_spans.len() >= MAX_HYPERLINK_SPANS {
            let drop_n = HYPERLINK_SPAN_EVICT_BATCH.min(self.hyperlink_spans.len());
            self.hyperlink_spans.drain(..drop_n);
            self.prune_unreferenced_hyperlinks();
            self.sync_hyperlink_max_row();
        }
    }

    /// Records or extends an `OSC 8` span covering `(abs_row, start_col..=end_col)`.
    pub(crate) fn record_hyperlink_span(
        &mut self,
        abs_row: usize,
        start_col: usize,
        end_col: usize,
        id: u32,
    ) {
        if start_col > end_col {
            return;
        }
        let s0 = start_col.min(u16::MAX as usize) as u16;
        let s1 = end_col.min(u16::MAX as usize) as u16;

        // O(1) append/extend fast path for left-to-right terminal output.
        if let Some(last) = self.hyperlink_spans.last_mut() {
            if last.abs_row == abs_row
                && last.id == id
                && (last.end_col as usize) + 1 == start_col
            {
                last.end_col = s1;
                return;
            }
            if last.abs_row < abs_row || (last.abs_row == abs_row && last.end_col < s0) {
                self.evict_hyperlink_spans_if_full();
                self.hyperlink_spans.push(HyperlinkSpan {
                    abs_row,
                    start_col: s0,
                    end_col: s1,
                    id,
                });
                self.hyperlink_max_row_plus_one = abs_row.saturating_add(1);
                return;
            }
        } else {
            self.hyperlink_spans.push(HyperlinkSpan {
                abs_row,
                start_col: s0,
                end_col: s1,
                id,
            });
            self.hyperlink_max_row_plus_one = abs_row.saturating_add(1);
            return;
        }

        // General path: cursor moved backwards over existing spans.
        // Preserve `id` during overlap removal so we never prune the very ID we are recording.
        Self::clear_hyperlink_range_in(
            &mut self.hyperlink_spans,
            &mut self.hyperlinks,
            self.active_hyperlink,
            abs_row,
            start_col,
            end_col,
            Some(id),
        );
        self.sync_hyperlink_max_row();
        let idx = self
            .hyperlink_spans
            .partition_point(|s| (s.abs_row, s.start_col) < (abs_row, s0));

        let merge_left = idx > 0 && {
            let left = self.hyperlink_spans[idx - 1];
            left.abs_row == abs_row
                && left.id == id
                && (left.end_col as usize) + 1 == start_col
        };
        if merge_left {
            self.hyperlink_spans[idx - 1].end_col = s1;
            let merge_right = self.hyperlink_spans.get(idx).is_some_and(|right| {
                right.abs_row == abs_row
                    && right.id == id
                    && (s1 as usize) + 1 == right.start_col as usize
            });
            if merge_right {
                let right_end = self.hyperlink_spans[idx].end_col;
                self.hyperlink_spans[idx - 1].end_col = right_end;
                self.hyperlink_spans.remove(idx);
            }
            self.sync_hyperlink_max_row();
            return;
        }

        let merge_right = self.hyperlink_spans.get(idx).is_some_and(|right| {
            right.abs_row == abs_row
                && right.id == id
                && (s1 as usize) + 1 == right.start_col as usize
        });
        if merge_right {
            self.hyperlink_spans[idx].start_col = s0;
            self.sync_hyperlink_max_row();
            return;
        }

        self.evict_hyperlink_spans_if_full();
        let insert_idx = self
            .hyperlink_spans
            .partition_point(|s| (s.abs_row, s.start_col) < (abs_row, s0));
        self.hyperlink_spans.insert(
            insert_idx,
            HyperlinkSpan {
                abs_row,
                start_col: s0,
                end_col: s1,
                id,
            },
        );
        self.sync_hyperlink_max_row();
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn clear_hyperlink_cell_cold(&mut self, abs_row: usize, col: usize) {
        self.clear_hyperlink_range(abs_row, col, col);
    }

    /// Removes or splits any `OSC 8` span overlapping `(abs_row, col_start..=col_end)` in `spans`.
    pub(crate) fn clear_hyperlink_range_in(
        spans: &mut Vec<HyperlinkSpan>,
        hyperlinks: &mut HashMap<u32, String>,
        active: Option<u32>,
        abs_row: usize,
        col_start: usize,
        col_end: usize,
        preserve_id: Option<u32>,
    ) -> bool {
        if col_start > col_end || spans.is_empty() {
            return false;
        }
        let row_start = spans.partition_point(|s| s.abs_row < abs_row);
        if row_start >= spans.len() || spans[row_start].abs_row != abs_row {
            return false;
        }
        let mut row_end = row_start;
        while row_end < spans.len() && spans[row_end].abs_row == abs_row {
            row_end += 1;
        }

        let c0 = col_start.min(u16::MAX as usize) as u16;
        let c1 = col_end.min(u16::MAX as usize) as u16;
        let any_overlap = spans[row_start..row_end]
            .iter()
            .any(|s| s.start_col <= c1 && s.end_col >= c0);
        if !any_overlap {
            return false;
        }

        let mut replacement = Vec::with_capacity((row_end - row_start) + 1);
        let mut removed_any = false;
        for &s in &spans[row_start..row_end] {
            if s.end_col < c0 || s.start_col > c1 {
                replacement.push(s);
            } else if s.start_col >= c0 && s.end_col <= c1 {
                removed_any = true;
            } else if s.start_col < c0 && s.end_col > c1 {
                replacement.push(HyperlinkSpan {
                    abs_row,
                    start_col: s.start_col,
                    end_col: c0 - 1,
                    id: s.id,
                });
                replacement.push(HyperlinkSpan {
                    abs_row,
                    start_col: c1 + 1,
                    end_col: s.end_col,
                    id: s.id,
                });
            } else if s.start_col < c0 {
                replacement.push(HyperlinkSpan {
                    abs_row,
                    start_col: s.start_col,
                    end_col: c0 - 1,
                    id: s.id,
                });
            } else {
                replacement.push(HyperlinkSpan {
                    abs_row,
                    start_col: c1 + 1,
                    end_col: s.end_col,
                    id: s.id,
                });
            }
        }

        spans.splice(row_start..row_end, replacement);
        if spans.len() > MAX_HYPERLINK_SPANS {
            let excess = spans.len() - MAX_HYPERLINK_SPANS;
            spans.drain(..excess);
            removed_any = true;
        }
        if removed_any {
            if let Some(keep_id) = preserve_id {
                if hyperlinks.is_empty() {
                    return true;
                }
                let mut referenced: HashSet<u32> = HashSet::with_capacity(hyperlinks.len());
                referenced.insert(keep_id);
                if let Some(active_id) = active {
                    referenced.insert(active_id);
                }
                for span in spans.iter() {
                    referenced.insert(span.id);
                }
                hyperlinks.retain(|id, _| referenced.contains(id));
            } else {
                Self::prune_unreferenced_hyperlinks_in(spans, hyperlinks, active);
            }
        }
        true
    }

    /// Removes or splits any `OSC 8` span overlapping `(abs_row, col_start..=col_end)`.
    pub(crate) fn clear_hyperlink_range(
        &mut self,
        abs_row: usize,
        col_start: usize,
        col_end: usize,
    ) {
        if Self::clear_hyperlink_range_in(
            &mut self.hyperlink_spans,
            &mut self.hyperlinks,
            self.active_hyperlink,
            abs_row,
            col_start,
            col_end,
            None,
        ) {
            self.sync_hyperlink_max_row();
        }
    }

    /// Removes all `OSC 8` spans on rows `abs_start..=abs_end`.
    pub(crate) fn clear_hyperlink_rows(&mut self, abs_start: usize, abs_end: usize) {
        if abs_start > abs_end || self.hyperlink_spans.is_empty() {
            return;
        }
        let before = self.hyperlink_spans.len();
        self.hyperlink_spans
            .retain(|s| s.abs_row < abs_start || s.abs_row > abs_end);
        if self.hyperlink_spans.len() != before {
            self.prune_unreferenced_hyperlinks();
            self.sync_hyperlink_max_row();
        }
    }

    /// Drops `count` evicted rows starting at `min_abs_row` and shifts subsequent spans up.
    pub(crate) fn shift_hyperlinks_after_eviction(&mut self, min_abs_row: usize, count: usize) {
        if count == 0 || self.hyperlink_spans.is_empty() {
            return;
        }
        let cutoff = min_abs_row.saturating_add(count);
        let before = self.hyperlink_spans.len();
        self.hyperlink_spans.retain_mut(|s| {
            if s.abs_row < min_abs_row {
                true
            } else if s.abs_row < cutoff {
                false
            } else {
                s.abs_row -= count;
                true
            }
        });
        if self.hyperlink_spans.len() != before {
            self.prune_unreferenced_hyperlinks();
        }
        self.sync_hyperlink_max_row();
    }

    /// Updates `OSC 8` spans when rows `abs_top..=abs_bottom` scroll up by `count`.
    pub(crate) fn shift_hyperlinks_scroll_up(
        &mut self,
        abs_top: usize,
        abs_bottom: usize,
        count: usize,
    ) {
        if abs_top > abs_bottom || count == 0 || self.hyperlink_spans.is_empty() {
            return;
        }
        let drop_end = abs_top.saturating_add(count).min(abs_bottom + 1);
        let before = self.hyperlink_spans.len();
        self.hyperlink_spans.retain_mut(|s| {
            if s.abs_row < abs_top || s.abs_row > abs_bottom {
                true
            } else if s.abs_row < drop_end {
                false
            } else {
                s.abs_row -= count;
                true
            }
        });
        if self.hyperlink_spans.len() != before {
            self.prune_unreferenced_hyperlinks();
        }
        self.sync_hyperlink_max_row();
    }

    /// Updates `OSC 8` spans when rows `abs_top..=abs_bottom` scroll down by `count`.
    pub(crate) fn shift_hyperlinks_scroll_down(
        &mut self,
        abs_top: usize,
        abs_bottom: usize,
        count: usize,
    ) {
        if abs_top > abs_bottom || count == 0 || self.hyperlink_spans.is_empty() {
            return;
        }
        let drop_start = (abs_bottom + 1).saturating_sub(count).max(abs_top);
        let before = self.hyperlink_spans.len();
        self.hyperlink_spans.retain_mut(|s| {
            if s.abs_row < abs_top || s.abs_row > abs_bottom {
                true
            } else if s.abs_row >= drop_start {
                false
            } else {
                s.abs_row += count;
                true
            }
        });
        if self.hyperlink_spans.len() != before {
            self.prune_unreferenced_hyperlinks();
        }
        self.sync_hyperlink_max_row();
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
        if self.hyperlink_spans.is_empty() {
            return;
        }
        if cleared_prev_wide && col > 0 {
            self.clear_hyperlink_range(abs_row, col - 1, col - 1);
        }
        if cleared_cx_spacer {
            self.clear_hyperlink_range(abs_row, col, col);
        }
        let row_start = self.hyperlink_spans.partition_point(|s| s.abs_row < abs_row);
        if row_start >= self.hyperlink_spans.len()
            || self.hyperlink_spans[row_start].abs_row != abs_row
        {
            return;
        }
        let mut row_end = row_start;
        while row_end < self.hyperlink_spans.len()
            && self.hyperlink_spans[row_end].abs_row == abs_row
        {
            row_end += 1;
        }

        let cols = self.cols;
        let max_col = cols.saturating_sub(1);
        let mut replacement = Vec::with_capacity((row_end - row_start) + 1);
        let mut removed_any = false;
        for &s in &self.hyperlink_spans[row_start..row_end] {
            let s0 = s.start_col as usize;
            let s1 = s.end_col as usize;
            if s1 < col {
                replacement.push(s);
            } else if s0 < col {
                replacement.push(HyperlinkSpan {
                    abs_row,
                    start_col: s.start_col,
                    end_col: (col - 1) as u16,
                    id: s.id,
                });
                let new_start = col.saturating_add(count);
                if new_start < cols {
                    let new_end = s1.saturating_add(count).min(max_col);
                    replacement.push(HyperlinkSpan {
                        abs_row,
                        start_col: new_start as u16,
                        end_col: new_end as u16,
                        id: s.id,
                    });
                }
            } else {
                let new_start = s0.saturating_add(count);
                if new_start < cols {
                    let new_end = s1.saturating_add(count).min(max_col);
                    replacement.push(HyperlinkSpan {
                        abs_row,
                        start_col: new_start as u16,
                        end_col: new_end as u16,
                        id: s.id,
                    });
                } else {
                    removed_any = true;
                }
            }
        }

        self.hyperlink_spans.splice(row_start..row_end, replacement);
        if self.hyperlink_spans.len() > MAX_HYPERLINK_SPANS {
            let excess = self.hyperlink_spans.len() - MAX_HYPERLINK_SPANS;
            self.hyperlink_spans.drain(..excess);
            removed_any = true;
        }
        if cleared_last_wide && cols > 0 {
            self.clear_hyperlink_range(abs_row, cols - 1, cols - 1);
        }
        if removed_any {
            self.prune_unreferenced_hyperlinks();
        }
        self.sync_hyperlink_max_row();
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
        if self.hyperlink_spans.is_empty() {
            return;
        }
        if cleared_prev_wide && col > 0 {
            self.clear_hyperlink_range(abs_row, col - 1, col - 1);
        }
        if cleared_next_wide && col + count < self.cols {
            self.clear_hyperlink_range(abs_row, col + count, col + count);
        }
        let row_start = self.hyperlink_spans.partition_point(|s| s.abs_row < abs_row);
        if row_start >= self.hyperlink_spans.len()
            || self.hyperlink_spans[row_start].abs_row != abs_row
        {
            return;
        }
        let mut row_end = row_start;
        while row_end < self.hyperlink_spans.len()
            && self.hyperlink_spans[row_end].abs_row == abs_row
        {
            row_end += 1;
        }

        let del_end = col.saturating_add(count);
        let mut replacement: Vec<HyperlinkSpan> = Vec::with_capacity(row_end - row_start);
        let mut removed_any = false;
        let push_merged = |out: &mut Vec<HyperlinkSpan>, next: HyperlinkSpan| {
            if let Some(last) = out.last_mut() {
                if last.abs_row == next.abs_row
                    && last.id == next.id
                    && (last.end_col as usize) + 1 == next.start_col as usize
                {
                    last.end_col = next.end_col;
                    return;
                }
            }
            out.push(next);
        };

        for &s in &self.hyperlink_spans[row_start..row_end] {
            let s0 = s.start_col as usize;
            let s1 = s.end_col as usize;
            if s1 < col {
                push_merged(&mut replacement, s);
            } else if s0 >= col && s1 < del_end {
                removed_any = true;
            } else if s0 >= del_end {
                push_merged(
                    &mut replacement,
                    HyperlinkSpan {
                        abs_row,
                        start_col: (s0 - count) as u16,
                        end_col: (s1 - count) as u16,
                        id: s.id,
                    },
                );
            } else if s0 < col && s1 >= del_end {
                push_merged(
                    &mut replacement,
                    HyperlinkSpan {
                        abs_row,
                        start_col: s.start_col,
                        end_col: (s1 - count) as u16,
                        id: s.id,
                    },
                );
            } else if s0 < col {
                push_merged(
                    &mut replacement,
                    HyperlinkSpan {
                        abs_row,
                        start_col: s.start_col,
                        end_col: (col - 1) as u16,
                        id: s.id,
                    },
                );
            } else {
                push_merged(
                    &mut replacement,
                    HyperlinkSpan {
                        abs_row,
                        start_col: col as u16,
                        end_col: (s1 - count) as u16,
                        id: s.id,
                    },
                );
            }
        }

        self.hyperlink_spans.splice(row_start..row_end, replacement);
        if removed_any {
            self.prune_unreferenced_hyperlinks();
        }
        self.sync_hyperlink_max_row();
    }

    pub(crate) fn clip_hyperlink_spans_to_grid(
        spans: &mut Vec<HyperlinkSpan>,
        hyperlinks: &mut HashMap<u32, String>,
        active: Option<u32>,
        hist_len: usize,
        new_cols: usize,
        new_rows: usize,
    ) {
        if spans.is_empty() {
            return;
        }
        let max_abs_row = hist_len.saturating_add(new_rows);
        let max_col = new_cols.saturating_sub(1) as u16;
        let before = spans.len();
        spans.retain_mut(|s| {
            if s.abs_row >= max_abs_row {
                return false;
            }
            if s.abs_row >= hist_len {
                if (s.start_col as usize) >= new_cols {
                    return false;
                }
                if s.end_col > max_col {
                    s.end_col = max_col;
                }
            }
            true
        });
        if spans.len() != before {
            Self::prune_unreferenced_hyperlinks_in(spans, hyperlinks, active);
        }
    }
}
