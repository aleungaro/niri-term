pub mod boxdraw;
pub mod canvas;
pub mod font;
#[allow(unsafe_code)]
mod font_mmap;
pub mod raster;
pub mod topbar;

use crate::term::Terminal;
use crate::term::color::{
    CURSOR_COLOR, CURSOR_COLOR_DARK, DEFAULT_BG, DEFAULT_FG, SELECTION_BG, SELECTION_FG,
};

use canvas::Canvas;
use font::FontRenderer;
use topbar::{TopbarParams, draw_topbar};

/// Frame input parameters needed to paint one complete Wayland buffer.
pub struct FrameParams<'a> {
    pub term: &'a Terminal,
    pub topbar_label: &'a str,
    pub topbar_cwd: Option<&'a str>,
    pub has_active_command: bool,
    pub focused: bool,
    pub scale: usize,
    pub padding_logical: usize,
}

/// Composes the top bar, visible history/live cell backgrounds, selection, cursor, and glyphs.
pub fn render_frame(canvas: &mut Canvas<'_>, font: &mut FontRenderer, params: FrameParams<'_>) {
    let scale = params.scale.max(1);
    let padding = params.padding_logical * scale;
    let term = params.term;
    let default_bg = term.default_bg;
    let has_selection = term.selection.is_some_and(|s| !s.is_empty());

    // 1. Render flat top bar (paints full `0..topbar_h`), then clear terminal area below.
    let topbar_h = draw_topbar(
        canvas,
        font,
        TopbarParams {
            label: params.topbar_label,
            cwd: params.topbar_cwd,
            has_active_command: params.has_active_command,
            scroll_offset: term.display_offset,
            scale,
        },
    );
    canvas.fill_rect(
        0,
        topbar_h,
        canvas.width,
        canvas.height.saturating_sub(topbar_h),
        default_bg,
    );
    let grid_origin_y = topbar_h + padding;
    let grid_origin_x = padding;

    let cell_w = font.cell_width;
    let cell_h = font.cell_height;

    // 2. Pass 1: Coalesced horizontal runs of non-default cell backgrounds & mouse selection.
    let max_visible_cols = if grid_origin_x < canvas.width && cell_w > 0 {
        term.cols
            .min((canvas.width - grid_origin_x).div_ceil(cell_w))
    } else {
        0
    };
    for row in 0..term.rows {
        let py = grid_origin_y + row * cell_h;
        if py >= canvas.height {
            break;
        }
        let row_cells = term.visible_row(row);
        let col_limit = max_visible_cols.min(row_cells.len());
        let row_end_col = if has_selection {
            max_visible_cols
        } else {
            col_limit
        };

        let mut run_start = 0usize;
        let mut run_bg = default_bg;
        for col in 0..row_end_col {
            let bg = if has_selection && term.is_screen_cell_selected(row, col) {
                SELECTION_BG
            } else if let Some(cell) = row_cells.get(col) {
                cell.bg
            } else {
                default_bg
            };
            if bg != run_bg {
                if run_bg != default_bg {
                    canvas.fill_rect(
                        grid_origin_x + run_start * cell_w,
                        py,
                        (col - run_start) * cell_w,
                        cell_h,
                        run_bg,
                    );
                }
                run_start = col;
                run_bg = bg;
            }
        }
        if run_bg != default_bg {
            canvas.fill_rect(
                grid_origin_x + run_start * cell_w,
                py,
                (row_end_col - run_start) * cell_w,
                cell_h,
                run_bg,
            );
        }
    }

    // 3. Contrast-aware cursor block (shifted down by `display_offset` when viewing scrollback).
    let (cursor_bg, cursor_text_fg) = if default_bg.is_light() {
        (CURSOR_COLOR_DARK, DEFAULT_FG)
    } else {
        (CURSOR_COLOR, DEFAULT_BG)
    };

    let visual_cursor_y = term.cursor_y.saturating_add(term.display_offset);
    let cursor_visible =
        term.cursor_visible && term.cursor_x < term.cols && visual_cursor_y < term.rows;
    if cursor_visible {
        let cx = grid_origin_x + term.cursor_x * cell_w;
        let cy = grid_origin_y + visual_cursor_y * cell_h;
        if params.focused {
            canvas.fill_rect(cx, cy, cell_w, cell_h, cursor_bg);
        } else {
            canvas.stroke_rect(cx, cy, cell_w, cell_h, cursor_bg);
        }
    }

    // 4. Pass 2: Procedural pixel-exact box/block/braille drawing or font glyph blitting.
    for row in 0..term.rows {
        let cell_y = grid_origin_y + row * cell_h;
        if cell_y >= canvas.height {
            break;
        }
        let row_cells = term.visible_row(row);
        let col_limit = max_visible_cols.min(row_cells.len());
        for (col, cell) in row_cells[..col_limit].iter().enumerate() {
            if cell.ch == ' ' || cell.ch == '\0' {
                continue;
            }
            let cell_x = grid_origin_x + col * cell_w;

            let fg = if cursor_visible
                && params.focused
                && row == visual_cursor_y
                && col == term.cursor_x
            {
                cursor_text_fg
            } else if has_selection && term.is_screen_cell_selected(row, col) {
                SELECTION_FG
            } else {
                cell.fg
            };

            if cell.ch < '\u{2500}'
                || !boxdraw::draw_box_char(canvas, cell_x, cell_y, cell_w, cell_h, scale, cell.ch, fg)
            {
                font.draw_grid_char(canvas, cell_x, cell_y, cell.ch, fg);
            }
        }
    }
}
