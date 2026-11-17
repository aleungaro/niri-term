pub mod canvas;
pub mod font;
pub mod topbar;

use crate::term::Terminal;
use crate::term::color::{CURSOR_COLOR, DEFAULT_BG};

use canvas::Canvas;
use font::FontRenderer;
use topbar::draw_topbar;

/// Frame input parameters needed to paint one complete Wayland buffer.
pub struct FrameParams<'a> {
    pub term: &'a Terminal,
    pub topbar_label: &'a str,
    pub has_active_command: bool,
    pub focused: bool,
    pub scale: usize,
    pub padding_logical: usize,
}

/// Composes the top bar, terminal cell backgrounds, cursor, and foreground glyphs onto `canvas`.
pub fn render_frame(canvas: &mut Canvas<'_>, font: &mut FontRenderer, params: FrameParams<'_>) {
    let scale = params.scale.max(1);
    let padding = params.padding_logical * scale;

    // 1. Clear full window surface to terminal background.
    canvas.clear(DEFAULT_BG);

    // 2. Render flat top bar and obtain vertical offset for the terminal grid.
    let topbar_h = draw_topbar(
        canvas,
        font,
        scale,
        params.topbar_label,
        params.has_active_command,
    );
    let grid_origin_y = topbar_h + padding;
    let grid_origin_x = padding;

    let term = params.term;
    let cell_w = font.cell_width;
    let cell_h = font.cell_height;

    // 3. Pass 1: Non-default cell background rectangles.
    for row in 0..term.rows {
        let py = grid_origin_y + row * cell_h;
        if py >= canvas.height {
            break;
        }
        for col in 0..term.cols {
            let px = grid_origin_x + col * cell_w;
            if px >= canvas.width {
                break;
            }
            let cell = term.cells[row * term.cols + col];
            if cell.bg != DEFAULT_BG {
                canvas.fill_rect(px, py, cell_w, cell_h, cell.bg);
            }
        }
    }

    // 4. Cursor block (solid when focused, hollow outline when unfocused).
    let cursor_visible =
        term.cursor_visible && term.cursor_x < term.cols && term.cursor_y < term.rows;
    if cursor_visible {
        let cx = grid_origin_x + term.cursor_x * cell_w;
        let cy = grid_origin_y + term.cursor_y * cell_h;
        if params.focused {
            canvas.fill_rect(cx, cy, cell_w, cell_h, CURSOR_COLOR);
        } else {
            canvas.stroke_rect(cx, cy, cell_w, cell_h, CURSOR_COLOR);
        }
    }

    // 5. Pass 2: Foreground character glyphs.
    for row in 0..term.rows {
        let cell_y = grid_origin_y + row * cell_h;
        if cell_y >= canvas.height {
            break;
        }
        for col in 0..term.cols {
            let cell_x = grid_origin_x + col * cell_w;
            if cell_x >= canvas.width {
                break;
            }
            let cell = term.cells[row * term.cols + col];
            if cell.ch == ' ' || cell.ch == '\0' {
                continue;
            }

            let fg = if cursor_visible
                && params.focused
                && row == term.cursor_y
                && col == term.cursor_x
            {
                DEFAULT_BG
            } else {
                cell.fg
            };

            font.draw_grid_char(canvas, cell_x, cell_y, cell.ch, fg);
        }
    }
}
