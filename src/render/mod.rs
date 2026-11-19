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

    // 1. Clear full window surface to the configured terminal background color.
    canvas.clear(default_bg);

    // 2. Render flat top bar (left CWD, centered app/command, right scrollback badge).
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
    let grid_origin_y = topbar_h + padding;
    let grid_origin_x = padding;

    let cell_w = font.cell_width;
    let cell_h = font.cell_height;

    // 3. Pass 1: Non-default cell backgrounds + active mouse selection highlight.
    for row in 0..term.rows {
        let py = grid_origin_y + row * cell_h;
        if py >= canvas.height {
            break;
        }
        let row_cells = term.visible_row(row);
        let col_limit = term.cols.min(row_cells.len());

        for (col, cell) in row_cells[..col_limit].iter().enumerate() {
            let px = grid_origin_x + col * cell_w;
            if px >= canvas.width {
                break;
            }
            let bg = if has_selection && term.is_screen_cell_selected(row, col) {
                SELECTION_BG
            } else {
                cell.bg
            };
            if bg != default_bg {
                canvas.fill_rect(px, py, cell_w, cell_h, bg);
            }
        }

        if has_selection && col_limit < term.cols {
            for col in col_limit..term.cols {
                let px = grid_origin_x + col * cell_w;
                if px >= canvas.width {
                    break;
                }
                if term.is_screen_cell_selected(row, col) {
                    canvas.fill_rect(px, py, cell_w, cell_h, SELECTION_BG);
                }
            }
        }
    }

    // 4. Contrast-aware cursor block (shifted down by `display_offset` when viewing scrollback).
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

    // 5. Pass 2: Procedural pixel-exact box/block/braille drawing or font glyph blitting.
    for row in 0..term.rows {
        let cell_y = grid_origin_y + row * cell_h;
        if cell_y >= canvas.height {
            break;
        }
        let row_cells = term.visible_row(row);
        let col_limit = term.cols.min(row_cells.len());
        for (col, cell) in row_cells[..col_limit].iter().enumerate() {
            let cell_x = grid_origin_x + col * cell_w;
            if cell_x >= canvas.width {
                break;
            }
            if cell.ch == ' ' || cell.ch == '\0' {
                continue;
            }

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

            if !boxdraw::draw_box_char(canvas, cell_x, cell_y, cell_w, cell_h, scale, cell.ch, fg) {
                font.draw_grid_char(canvas, cell_x, cell_y, cell.ch, fg);
            }
        }
    }
}
