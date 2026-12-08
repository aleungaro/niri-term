pub mod boxdraw;
pub mod canvas;
pub mod font;
#[allow(unsafe_code)]
mod font_mmap;
pub mod raster;
pub mod topbar;

use crate::clipboard::GridPoint;
use crate::term::color::{
    CURSOR_COLOR, CURSOR_COLOR_DARK, DEFAULT_BG, DEFAULT_FG, Rgb, SELECTION_BG, SELECTION_FG,
};
use crate::term::{Cell, CursorShape, DirtyState, Terminal};

use canvas::Canvas;
use font::{FontRenderer, GlyphBatch, GlyphStyle};
use topbar::{
    CloseButtonState, TopbarParams, bell_accent_color, draw_topbar, topbar_height_phys,
};

/// Wayland buffer-space damage rectangle emitted by `render_frame_into`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DamageRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Frame input parameters needed to paint one Wayland buffer (full or partial dirty-row update).
pub struct FrameParams<'a> {
    pub term: &'a Terminal,
    pub topbar_label: &'a str,
    pub topbar_cwd: Option<&'a str>,
    pub has_active_command: bool,
    pub show_topbar: bool,
    pub bell_active: bool,
    pub close_button: CloseButtonState,
    pub focused: bool,
    pub scale_120: u32,
    pub padding_logical: usize,
    pub dirty: DirtyState,
    pub dirty_topbar: bool,
    pub hovered_url: Option<(GridPoint, GridPoint)>,
}

struct RowRenderContext<'a> {
    term: &'a Terminal,
    default_bg: Rgb,
    selection_bounds: Option<(GridPoint, GridPoint)>,
    hovered_url_bounds: Option<(GridPoint, GridPoint)>,
    focused: bool,
    grid_origin_x: usize,
    grid_right_x: usize,
    max_visible_cols: usize,
    cell_w: usize,
    cell_h: usize,
    stroke_px: usize,
    bold_dx: usize,
    cursor_bg: Rgb,
    cursor_text_fg: Rgb,
    cursor_visible: bool,
    visual_cursor_y: usize,
}

/// Composes the top bar, visible history/live cell backgrounds, selection, `DECSCUSR` cursor,
/// SGR attributes, wide chars, box drawing, and glyphs, populating coalesced buffer-space
/// `DamageRect`s into `out_damage` (zero heap allocation once `out_damage` has capacity).
pub fn render_frame_into(
    canvas: &mut Canvas<'_>,
    font: &mut FontRenderer,
    params: FrameParams<'_>,
    out_damage: &mut Vec<DamageRect>,
) {
    out_damage.clear();

    let scale_120 = params.scale_120.max(120);
    let stroke_px = (((scale_120 as usize) + 60) / 120).max(1);
    let padding = ((params.padding_logical as u64 * scale_120 as u64 + 60) / 120) as usize;
    let term = params.term;
    let default_bg = term.default_bg;
    let selection_bounds = term
        .selection
        .filter(|s| !s.is_empty())
        .map(|s| s.ordered());
    let topbar_h = topbar_height_phys(params.show_topbar, scale_120);
    let grid_origin_y = topbar_h + padding;
    let grid_origin_x = padding;

    let cell_w = font.cell_width;
    let cell_h = font.cell_height;
    let max_visible_cols = if grid_origin_x < canvas.width && cell_w > 0 {
        term.cols
            .min((canvas.width - grid_origin_x).div_ceil(cell_w))
    } else {
        0
    };
    let grid_right_x = grid_origin_x
        .saturating_add(max_visible_cols.saturating_mul(cell_w))
        .min(canvas.width);

    let default_cursor_bg = if default_bg.is_light() {
        CURSOR_COLOR_DARK
    } else {
        CURSOR_COLOR
    };
    let cursor_bg = term.cursor_color.unwrap_or(default_cursor_bg);
    let cursor_text_fg = if cursor_bg.is_light() {
        DEFAULT_BG
    } else {
        DEFAULT_FG
    };

    let visual_cursor_y = term.cursor_y.saturating_add(term.display_offset);
    let cursor_visible =
        term.cursor_visible && term.cursor_x < term.cols && visual_cursor_y < term.rows;

    let ctx = RowRenderContext {
        term,
        default_bg,
        selection_bounds,
        hovered_url_bounds: params.hovered_url,
        focused: params.focused,
        grid_origin_x,
        grid_right_x,
        max_visible_cols,
        cell_w,
        cell_h,
        stroke_px,
        bold_dx: stroke_px.min(2),
        cursor_bg,
        cursor_text_fg,
        cursor_visible,
        visual_cursor_y,
    };

    let bell_bar_h = (stroke_px * 2).min(canvas.height);

    if params.dirty.all {
        if params.show_topbar {
            draw_topbar(
                canvas,
                font,
                TopbarParams {
                    label: params.topbar_label,
                    cwd: params.topbar_cwd,
                    has_active_command: params.has_active_command,
                    scroll_offset: term.display_offset,
                    scale_120,
                    default_bg,
                    bell_active: params.bell_active,
                    close_button: params.close_button,
                },
            );
        }
        canvas.fill_rect(
            0,
            topbar_h,
            canvas.width,
            canvas.height.saturating_sub(topbar_h),
            default_bg,
        );

        {
            let mut batch = font.begin_frame();
            for row in 0..term.rows {
                let py = grid_origin_y + row * cell_h;
                if py >= canvas.height {
                    break;
                }
                render_row(canvas, &mut batch, &ctx, row, py);
            }
        }

        if !params.show_topbar && params.bell_active && bell_bar_h > 0 {
            canvas.fill_rect(
                0,
                0,
                canvas.width,
                bell_bar_h,
                bell_accent_color(default_bg),
            );
        }

        if canvas.width > 0 && canvas.height > 0 {
            out_damage.push(DamageRect {
                x: 0,
                y: 0,
                width: canvas.width as i32,
                height: canvas.height as i32,
            });
        }
        return;
    }

    // Partial dirty-row repaint path.
    let mut extra_dirty_row0 = false;

    if params.dirty_topbar {
        if params.show_topbar {
            draw_topbar(
                canvas,
                font,
                TopbarParams {
                    label: params.topbar_label,
                    cwd: params.topbar_cwd,
                    has_active_command: params.has_active_command,
                    scroll_offset: term.display_offset,
                    scale_120,
                    default_bg,
                    bell_active: params.bell_active,
                    close_button: params.close_button,
                },
            );
            let h = topbar_h.min(canvas.height);
            if h > 0 && canvas.width > 0 {
                out_damage.push(DamageRect {
                    x: 0,
                    y: 0,
                    width: canvas.width as i32,
                    height: h as i32,
                });
            }
        } else if bell_bar_h > 0 && canvas.width > 0 {
            if params.bell_active {
                canvas.fill_rect(
                    0,
                    0,
                    canvas.width,
                    bell_bar_h,
                    bell_accent_color(default_bg),
                );
            } else {
                canvas.fill_rect(0, 0, canvas.width, bell_bar_h, default_bg);
                if padding < bell_bar_h {
                    extra_dirty_row0 = true;
                }
            }
            out_damage.push(DamageRect {
                x: 0,
                y: 0,
                width: canvas.width as i32,
                height: bell_bar_h as i32,
            });
        }
    }

    let mut strip: Option<(usize, usize)> = None;
    {
        let mut batch = font.begin_frame();
        for row in 0..term.rows {
            let py = grid_origin_y + row * cell_h;
            if py >= canvas.height {
                break;
            }
            let is_dirty = params.dirty.is_row_dirty(row) || (row == 0 && extra_dirty_row0);
            if !is_dirty {
                if let Some((sy, ey)) = strip.take() {
                    push_strip(out_damage, canvas.width, sy, ey);
                }
                continue;
            }

            let row_end_y = (py + cell_h).min(canvas.height);
            canvas.fill_rect(0, py, canvas.width, row_end_y - py, default_bg);
            render_row(canvas, &mut batch, &ctx, row, py);

            match strip {
                Some((_, ref mut ey)) => *ey = row_end_y,
                None => strip = Some((py, row_end_y)),
            }
        }
    }

    if let Some((sy, ey)) = strip {
        push_strip(out_damage, canvas.width, sy, ey);
    }

    if !params.show_topbar
        && params.bell_active
        && bell_bar_h > 0
        && padding < bell_bar_h
        && (params.dirty.is_row_dirty(0) || extra_dirty_row0)
    {
        canvas.fill_rect(
            0,
            0,
            canvas.width,
            bell_bar_h,
            bell_accent_color(default_bg),
        );
    }
}

#[cfg(test)]
pub fn render_frame(
    canvas: &mut Canvas<'_>,
    font: &mut FontRenderer,
    params: FrameParams<'_>,
) -> Vec<DamageRect> {
    let mut damage = Vec::new();
    render_frame_into(canvas, font, params, &mut damage);
    damage
}

#[inline]
fn push_strip(damage: &mut Vec<DamageRect>, width: usize, start_y: usize, end_y: usize) {
    if end_y > start_y && width > 0 {
        damage.push(DamageRect {
            x: 0,
            y: start_y as i32,
            width: width as i32,
            height: (end_y - start_y) as i32,
        });
    }
}

/// Blends `fg` 55% toward `bg` (45% `fg` + 55% `bg`) using pure integer arithmetic.
#[inline]
const fn dim_color(fg: Rgb, bg: Rgb) -> Rgb {
    let r = ((fg.0 as u32 * 45 + bg.0 as u32 * 55 + 50) / 100) as u8;
    let g = ((fg.1 as u32 * 45 + bg.1 as u32 * 55 + 50) / 100) as u8;
    let b = ((fg.2 as u32 * 45 + bg.2 as u32 * 55 + 50) / 100) as u8;
    Rgb(r, g, b)
}

/// Resolves effective `(fg, bg)` colors for a cell, accounting for focused block cursor,
/// active selection, and SGR dim blending.
#[inline]
const fn cell_effective_colors(
    cell: Cell,
    on_focused_block: bool,
    is_selected: bool,
    cursor_fg: Rgb,
    cursor_bg: Rgb,
) -> (Rgb, Rgb) {
    let eff_bg = if on_focused_block {
        cursor_bg
    } else if is_selected {
        SELECTION_BG
    } else {
        cell.bg
    };
    let mut fg = if on_focused_block {
        cursor_fg
    } else if is_selected {
        SELECTION_FG
    } else {
        cell.fg
    };
    if cell.is_dim() && !on_focused_block {
        fg = dim_color(fg, eff_bg);
    }
    (fg, eff_bg)
}

/// Paints hovered-URL underlines in a cold post-pass so the hot per-cell glyph loop carries
/// zero branch or register-pressure overhead on frames without a hovered URL.
#[cold]
fn render_hovered_url_underline(
    canvas: &mut Canvas<'_>,
    ctx: &RowRenderContext<'_>,
    visible_cells: &[Cell],
    selected_cols: Option<(usize, usize)>,
    focused_block_cursor_on_row: bool,
    py: usize,
    url_cols: (usize, usize),
) {
    let (url_start, url_end) = url_cols;
    if url_start >= visible_cells.len() || url_start > url_end {
        return;
    }
    let end_col = url_end.min(visible_cells.len() - 1);
    let ul_y = py + ctx.cell_h.saturating_sub(ctx.stroke_px + 1);
    for (offset, cell) in visible_cells[url_start..=end_col].iter().enumerate() {
        if cell.is_wide_spacer() || cell.is_underline() || cell.is_undercurl() {
            continue;
        }
        let col = url_start + offset;
        let cell_x = ctx.grid_origin_x + col * ctx.cell_w;
        let span_w = if cell.is_wide() {
            ctx.cell_w
                .saturating_mul(2)
                .min(ctx.grid_right_x.saturating_sub(cell_x))
        } else {
            ctx.cell_w
        };
        let on_focused_block = focused_block_cursor_on_row && col == ctx.term.cursor_x;
        let is_selected = selected_cols.is_some_and(|(c0, c1)| col >= c0 && col <= c1);
        let (fg, _) = cell_effective_colors(
            *cell,
            on_focused_block,
            is_selected,
            ctx.cursor_text_fg,
            ctx.cursor_bg,
        );
        canvas.fill_rect(cell_x, ul_y, span_w, ctx.stroke_px, fg);
    }
}

/// Resolves an inclusive ordered `(start, end)` grid span into the column range covering `row`,
/// returning `None` immediately when `bounds` is `None` or `row` falls outside the span.
#[inline]
fn row_span_cols(
    bounds: Option<(GridPoint, GridPoint)>,
    term: &Terminal,
    row: usize,
) -> Option<(usize, usize)> {
    let (start, end) = bounds?;
    let abs_row = term.screen_to_abs_row(row);
    if abs_row < start.abs_row || abs_row > end.abs_row {
        return None;
    }
    let c0 = if abs_row == start.abs_row {
        start.col
    } else {
        0
    };
    let c1 = if abs_row == end.abs_row {
        end.col
    } else {
        usize::MAX
    };
    (c0 <= c1).then_some((c0, c1))
}

fn render_row(
    canvas: &mut Canvas<'_>,
    batch: &mut GlyphBatch<'_>,
    ctx: &RowRenderContext<'_>,
    row: usize,
    py: usize,
) {
    let term = ctx.term;
    let row_cells = term.visible_row(row);
    let col_limit = ctx.max_visible_cols.min(row_cells.len());
    let selected_cols = row_span_cols(ctx.selection_bounds, term, row);
    let is_col_selected =
        |col: usize| -> bool { selected_cols.is_some_and(|(c0, c1)| col >= c0 && col <= c1) };
    let row_end_col = if selected_cols.is_some() {
        ctx.max_visible_cols
    } else {
        col_limit
    };

    // Pass 1: Coalesced horizontal runs of non-default cell backgrounds & mouse selection.
    let mut run_start = 0usize;
    let mut run_bg = ctx.default_bg;
    for col in 0..row_end_col {
        let bg = if is_col_selected(col) {
            SELECTION_BG
        } else if let Some(cell) = row_cells.get(col) {
            cell.bg
        } else {
            ctx.default_bg
        };
        if bg != run_bg {
            if run_bg != ctx.default_bg {
                canvas.fill_rect(
                    ctx.grid_origin_x + run_start * ctx.cell_w,
                    py,
                    (col - run_start) * ctx.cell_w,
                    ctx.cell_h,
                    run_bg,
                );
            }
            run_start = col;
            run_bg = bg;
        }
    }
    if run_bg != ctx.default_bg {
        canvas.fill_rect(
            ctx.grid_origin_x + run_start * ctx.cell_w,
            py,
            (row_end_col - run_start) * ctx.cell_w,
            ctx.cell_h,
            run_bg,
        );
    }

    // Block cursor paints under the glyph so focused text renders crisply inverted on top.
    let cursor_on_row = ctx.cursor_visible && row == ctx.visual_cursor_y;
    let cursor_span_w = if cursor_on_row
        && row_cells
            .get(term.cursor_x)
            .is_some_and(|cell| cell.is_wide())
    {
        ctx.cell_w.saturating_mul(2)
    } else {
        ctx.cell_w
    };
    if cursor_on_row && term.cursor_shape == CursorShape::Block {
        let cx = ctx.grid_origin_x + term.cursor_x * ctx.cell_w;
        let cw = cursor_span_w.min(ctx.grid_right_x.saturating_sub(cx));
        if ctx.focused {
            canvas.fill_rect(cx, py, cw, ctx.cell_h, ctx.cursor_bg);
        } else {
            canvas.stroke_rect(cx, py, cw, ctx.cell_h, ctx.stroke_px, ctx.cursor_bg);
        }
    }

    // Pass 2: Procedural box/block/braille drawing, font glyph blitting, and SGR decorations.
    let block_cursor_on_row = cursor_on_row && term.cursor_shape == CursorShape::Block;
    let focused_block_cursor_on_row = block_cursor_on_row && ctx.focused;
    for (col, cell) in row_cells[..col_limit].iter().enumerate() {
        if cell.is_wide_spacer() {
            continue;
        }
        let has_decor = cell.is_underline() || cell.is_undercurl() || cell.is_strikethrough();
        let has_glyph = !cell.is_hidden() && cell.ch != ' ' && cell.ch != '\0';
        if !has_glyph && !has_decor {
            continue;
        }

        let cell_x = ctx.grid_origin_x + col * ctx.cell_w;
        let span_w = if cell.is_wide() {
            ctx.cell_w
                .saturating_mul(2)
                .min(ctx.grid_right_x.saturating_sub(cell_x))
        } else {
            ctx.cell_w
        };

        let on_block_cursor = block_cursor_on_row && col == term.cursor_x;
        let on_focused_block = focused_block_cursor_on_row && col == term.cursor_x;
        let is_selected = is_col_selected(col);
        let (fg, eff_bg) = cell_effective_colors(
            *cell,
            on_focused_block,
            is_selected,
            ctx.cursor_text_fg,
            ctx.cursor_bg,
        );

        if has_glyph {
            if cell.ch < '\u{2500}'
                || !boxdraw::draw_box_char(
                    canvas,
                    cell_x,
                    py,
                    span_w,
                    ctx.cell_h,
                    ctx.stroke_px,
                    cell.ch,
                    fg,
                )
            {
                let style = GlyphStyle {
                    bold: cell.is_bold(),
                    italic: cell.is_italic(),
                    bold_dx: ctx.bold_dx,
                };
                // Cell clipping guarantees uniform `eff_bg` except on an unfocused hollow block
                // cursor (which strokes a border over the cell) or a split-bg/cursor wide spacer.
                let uniform_bg = if on_block_cursor {
                    ctx.focused
                } else if cell.is_wide() && col + 1 < col_limit {
                    let spacer_selected = is_col_selected(col + 1);
                    let spacer_bg = if spacer_selected {
                        SELECTION_BG
                    } else {
                        row_cells[col + 1].bg
                    };
                    spacer_bg == eff_bg && !(block_cursor_on_row && col + 1 == term.cursor_x)
                } else {
                    true
                };
                let solid_bg = uniform_bg.then_some(eff_bg);
                batch.draw_grid_char_styled(
                    canvas,
                    cell_x,
                    py,
                    span_w,
                    ctx.cell_h,
                    cell.ch,
                    fg,
                    solid_bg,
                    style,
                );
            }
        }

        if cell.is_undercurl() {
            let wave_h = ctx.stroke_px.saturating_mul(3);
            let base_y = py + ctx.cell_h.saturating_sub(wave_h);
            canvas.draw_undercurl(cell_x, base_y, span_w, ctx.stroke_px, ctx.stroke_px, fg);
        } else if cell.is_underline() {
            let ul_y = py + ctx.cell_h.saturating_sub(ctx.stroke_px + 1);
            canvas.fill_rect(cell_x, ul_y, span_w, ctx.stroke_px, fg);
        }

        if cell.is_strikethrough() {
            let st_y = py + ctx.cell_h / 2;
            canvas.fill_rect(cell_x, st_y, span_w, ctx.stroke_px, fg);
        }
    }

    if let Some(url_cols) = row_span_cols(ctx.hovered_url_bounds, term, row) {
        render_hovered_url_underline(
            canvas,
            ctx,
            &row_cells[..col_limit],
            selected_cols,
            focused_block_cursor_on_row,
            py,
            url_cols,
        );
    }

    // Beam and Underline cursors paint after glyphs (and never invert glyph foreground color).
    if cursor_on_row {
        let cx = ctx.grid_origin_x + term.cursor_x * ctx.cell_w;
        match term.cursor_shape {
            CursorShape::Block => {}
            CursorShape::Beam => {
                let beam_w = (ctx.stroke_px * 2).min(ctx.cell_w);
                canvas.fill_rect(cx, py, beam_w, ctx.cell_h, ctx.cursor_bg);
            }
            CursorShape::Underline => {
                let ul_h = (ctx.stroke_px * 2).min(ctx.cell_h);
                let cw = cursor_span_w.min(ctx.grid_right_x.saturating_sub(cx));
                canvas.fill_rect(
                    cx,
                    py + ctx.cell_h.saturating_sub(ul_h),
                    cw,
                    ul_h,
                    ctx.cursor_bg,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::color::DEFAULT_BG;

    fn make_params<'a>(term: &'a Terminal, dirty: DirtyState) -> FrameParams<'a> {
        FrameParams {
            term,
            topbar_label: "niri-term",
            topbar_cwd: Some("~/src"),
            has_active_command: false,
            show_topbar: true,
            bell_active: false,
            close_button: CloseButtonState::Normal,
            focused: true,
            scale_120: 120,
            padding_logical: 8,
            dirty,
            dirty_topbar: false,
            hovered_url: None,
        }
    }

    fn count_color_in_rect(
        canvas: &Canvas<'_>,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        color: Rgb,
    ) -> usize {
        let target = [color.2, color.1, color.0, 0xFF];
        let mut count = 0;
        for py in y..(y + h).min(canvas.height) {
            for px in x..(x + w).min(canvas.width) {
                let idx = (py * canvas.width + px) * 4;
                if canvas.bytes[idx..idx + 4] == target {
                    count += 1;
                }
            }
        }
        count
    }

    fn count_non_bg_in_rect(
        canvas: &Canvas<'_>,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        bg: Rgb,
    ) -> usize {
        let bg_px = [bg.2, bg.1, bg.0, 0xFF];
        let mut count = 0;
        for py in y..(y + h).min(canvas.height) {
            for px in x..(x + w).min(canvas.width) {
                let idx = (py * canvas.width + px) * 4;
                if canvas.bytes[idx..idx + 4] != bg_px {
                    count += 1;
                }
            }
        }
        count
    }

    fn feed(term: &mut Terminal, bytes: &[u8]) {
        let mut parser = vte::Parser::new();
        parser.advance(term, bytes);
    }

    #[test]
    fn partial_dirty_row_repaint_updates_only_dirty_rows_and_coalesces_damage() {
        let mut font = FontRenderer::new(15.0).expect("load system font");
        let cell_h = font.cell_height;
        let width = 320;
        let height = 260;
        let mut raw = vec![0u8; width * height * 4];
        let mut canvas = Canvas::new(&mut raw, width, height);

        let mut term = Terminal::new(20, 8);
        term.cursor_visible = false;
        feed(&mut term, b"Row0\r\nRow1\r\nRow2\r\nRow3\r\nRow4\r\nRow5");

        // Full initial render
        let full_damage = render_frame(&mut canvas, &mut font, make_params(&term, DirtyState::all()));
        assert_eq!(
            full_damage,
            vec![DamageRect {
                x: 0,
                y: 0,
                width: width as i32,
                height: height as i32,
            }]
        );

        let topbar_h = topbar_height_phys(true, 120);
        let grid_y = topbar_h + 8;

        // Paint a sentinel stripe into row 0 pixels to verify partial repaint preserves untouched rows
        let sentinel = Rgb(0x12, 0x34, 0x56);
        canvas.fill_rect(10, grid_y + 2, 20, 2, sentinel);

        // Mutate rows 1, 2 (contiguous) and row 5 (disjoint)
        feed(&mut term, b"\x1b[2;1HXXXX\x1b[3;1HYYYY\x1b[6;1HZZZZ");
        let mut dirty = DirtyState::empty();
        dirty.mark_row(1);
        dirty.mark_row(2);
        dirty.mark_row(5);

        let partial = render_frame(&mut canvas, &mut font, make_params(&term, dirty));
        assert_eq!(
            partial,
            vec![
                DamageRect {
                    x: 0,
                    y: (grid_y + cell_h) as i32,
                    width: width as i32,
                    height: (2 * cell_h) as i32,
                },
                DamageRect {
                    x: 0,
                    y: (grid_y + 5 * cell_h) as i32,
                    width: width as i32,
                    height: cell_h as i32,
                },
            ]
        );

        // Sentinel in untouched row 0 must still be intact
        assert_eq!(
            count_color_in_rect(&canvas, 10, grid_y + 2, 20, 2, sentinel),
            40,
            "untouched row 0 pixels must not be overwritten during partial repaint"
        );
    }

    #[test]
    fn renders_sgr_attributes_bold_dim_italic_underline_undercurl_strike_hidden() {
        let mut font = FontRenderer::new(15.0).expect("load system font");
        let cell_w = font.cell_width;
        let cell_h = font.cell_height;
        let width = 320;
        let height = 160;
        let mut raw = vec![0u8; width * height * 4];
        let mut canvas = Canvas::new(&mut raw, width, height);

        let fg = Rgb(220, 220, 220);
        let bg = Rgb(20, 20, 20);
        let mut term = Terminal::with_config(20, 4, fg, bg, 100);
        term.cursor_visible = false;
        // Col 0: normal 'H'
        // Col 1: bold 'H'
        // Col 2: dim 'H'
        // Col 3: italic 'I'
        // Col 4: underline ' '
        // Col 5: undercurl ' '
        // Col 6: strikethrough ' '
        // Col 7: hidden 'H'
        feed(
            &mut term,
            b"H\x1b[1mH\x1b[0;2mH\x1b[0;3mI\x1b[0;4m \x1b[0;4:3m \x1b[0;9m \x1b[0;8mH\x1b[0m",
        );

        let mut params = make_params(&term, DirtyState::all());
        params.show_topbar = false;
        params.padding_logical = 0;
        let rects = render_frame(&mut canvas, &mut font, params);
        assert_eq!(rects.len(), 1);

        let normal_lit = count_non_bg_in_rect(&canvas, 0, 0, cell_w, cell_h, bg);
        let bold_lit = count_non_bg_in_rect(&canvas, cell_w, 0, cell_w, cell_h, bg);
        assert!(
            bold_lit > normal_lit,
            "faux-bold glyph should cover more pixels ({bold_lit}) than normal ({normal_lit})"
        );

        // Dim cell must never contain full-brightness `fg` pixels (max luminance is blended 45%/55%)
        let dim_full_fg = count_color_in_rect(&canvas, cell_w * 2, 0, cell_w, cell_h, fg);
        let dim_any = count_non_bg_in_rect(&canvas, cell_w * 2, 0, cell_w, cell_h, bg);
        assert_eq!(dim_full_fg, 0, "dim glyph must not paint full-brightness fg");
        assert!(dim_any > 0, "dim glyph must still be visible");

        // Italic 'I' renders non-background pixels
        assert!(count_non_bg_in_rect(&canvas, cell_w * 3, 0, cell_w, cell_h, bg) > 0);

        // Underline on space draws a solid horizontal line at cell_h - 2
        let ul_y = cell_h - 2;
        assert_eq!(
            count_color_in_rect(&canvas, cell_w * 4, ul_y, cell_w, 1, fg),
            cell_w,
            "underline should span full cell width"
        );

        // Undercurl on space draws wave pixels across bottom 3 rows
        let uc_lit = count_color_in_rect(&canvas, cell_w * 5, cell_h - 3, cell_w, 3, fg);
        assert_eq!(
            uc_lit, cell_w,
            "1px-stroke undercurl should light one pixel per column"
        );

        // Strikethrough on space draws a solid horizontal line at cell_h / 2
        assert_eq!(
            count_color_in_rect(&canvas, cell_w * 6, cell_h / 2, cell_w, 1, fg),
            cell_w,
            "strikethrough should span full cell width"
        );

        // Hidden 'H' paints zero foreground pixels
        assert_eq!(
            count_non_bg_in_rect(&canvas, cell_w * 7, 0, cell_w, cell_h, bg),
            0,
            "hidden cell must not render glyph pixels"
        );
    }

    #[test]
    fn cursor_shapes_block_beam_underline_and_non_inverted_beam_text() {
        let mut font = FontRenderer::new(15.0).expect("load system font");
        let cell_w = font.cell_width;
        let cell_h = font.cell_height;
        let width = 160;
        let height = 80;
        let mut raw = vec![0u8; width * height * 4];

        let fg = Rgb(0x20, 0xee, 0x40);
        let bg = Rgb(0x10, 0x10, 0x18);
        let custom_cursor = Rgb(0xff, 0x55, 0x00);

        let mut term = Terminal::with_config(10, 2, fg, bg, 100);
        term.set_cursor_color(Some(custom_cursor));
        feed(&mut term, b"M\x1b[1;1H"); // 'M' at (0, 0), cursor at (0, 0)

        // 1. Beam cursor: paints 2px vertical bar in custom_cursor, does NOT invert 'M' to DEFAULT_BG
        term.cursor_shape = CursorShape::Beam;
        {
            let mut canvas = Canvas::new(&mut raw, width, height);
            let mut params = make_params(&term, DirtyState::all());
            params.show_topbar = false;
            params.padding_logical = 0;
            render_frame(&mut canvas, &mut font, params);

            assert_eq!(
                count_color_in_rect(&canvas, 0, 0, 2, cell_h, custom_cursor),
                2 * cell_h,
                "beam cursor must paint 2px-wide vertical bar"
            );
            let green_pixels = count_color_in_rect(&canvas, 2, 0, cell_w - 2, cell_h, fg);
            assert!(
                green_pixels > 0,
                "text under Beam cursor must keep normal fg color (not inverted)"
            );
        }

        // 2. Underline cursor: paints 2px horizontal bar at cell bottom, does NOT invert 'M'
        term.cursor_shape = CursorShape::Underline;
        {
            let mut canvas = Canvas::new(&mut raw, width, height);
            let mut params = make_params(&term, DirtyState::all());
            params.show_topbar = false;
            params.padding_logical = 0;
            render_frame(&mut canvas, &mut font, params);

            assert_eq!(
                count_color_in_rect(&canvas, 0, cell_h - 2, cell_w, 2, custom_cursor),
                cell_w * 2,
                "underline cursor must paint 2px-tall bottom bar"
            );
            let green_pixels = count_color_in_rect(&canvas, 0, 0, cell_w, cell_h - 2, fg);
            assert!(
                green_pixels > 0,
                "text under Underline cursor must keep normal fg color"
            );
        }

        // 3. Focused Block cursor: fills cell with custom_cursor and inverts glyph fg (no original green fg)
        term.cursor_shape = CursorShape::Block;
        {
            let mut canvas = Canvas::new(&mut raw, width, height);
            let mut params = make_params(&term, DirtyState::all());
            params.show_topbar = false;
            params.padding_logical = 0;
            render_frame(&mut canvas, &mut font, params);

            assert_eq!(
                count_color_in_rect(&canvas, 0, 0, cell_w, cell_h, fg),
                0,
                "focused Block cursor must invert glyph color instead of keeping normal fg"
            );
            assert!(
                count_color_in_rect(&canvas, 0, 0, cell_w, cell_h, custom_cursor) > cell_w,
                "focused Block cursor must fill cell background with cursor color"
            );
        }
    }

    #[test]
    fn wide_char_underline_spans_two_cells_and_skips_spacer() {
        let mut font = FontRenderer::new(15.0).expect("load system font");
        let cell_w = font.cell_width;
        let cell_h = font.cell_height;
        let width = 160;
        let height = 80;
        let mut raw = vec![0u8; width * height * 4];
        let mut canvas = Canvas::new(&mut raw, width, height);

        let fg = Rgb(0xff, 0xff, 0xff);
        let bg = Rgb(0x10, 0x10, 0x18);
        let mut term = Terminal::with_config(10, 2, fg, bg, 100);
        term.cursor_visible = false;
        feed(&mut term, "\x1b[4m中\x1b[0m".as_bytes());
        assert!(term.visible_row(0)[0].is_wide());
        assert!(term.visible_row(0)[1].is_wide_spacer());

        let mut params = make_params(&term, DirtyState::all());
        params.show_topbar = false;
        params.padding_logical = 0;
        render_frame(&mut canvas, &mut font, params);

        let ul_y = cell_h - 2;
        assert_eq!(
            count_color_in_rect(&canvas, 0, ul_y, cell_w * 2, 1, fg),
            cell_w * 2,
            "underline on wide char must span both cells"
        );
    }

    #[test]
    fn no_topbar_mode_places_grid_at_padding_and_renders_bell_accent() {
        let mut font = FontRenderer::new(15.0).expect("load system font");
        let width = 200;
        let height = 100;
        let mut raw = vec![0u8; width * height * 4];
        let mut canvas = Canvas::new(&mut raw, width, height);

        let term = Terminal::new(10, 3);
        let mut params = make_params(&term, DirtyState::all());
        params.show_topbar = false;
        params.bell_active = true;
        params.padding_logical = 8;

        render_frame(&mut canvas, &mut font, params);

        let accent = bell_accent_color(DEFAULT_BG);
        assert_eq!(
            count_color_in_rect(&canvas, 0, 0, width, 2, accent),
            width * 2,
            "bell_active without topbar should paint 2px accent bar at top edge"
        );
        // Below the 2px accent bar should be terminal default_bg (no 28px topbar)
        assert_eq!(
            count_color_in_rect(&canvas, 0, 2, width, 6, DEFAULT_BG),
            width * 6,
            "show_topbar=false must not paint topbar"
        );
    }

    #[test]
    fn render_frame_into_clears_and_reuses_damage_capacity() {
        let mut font = FontRenderer::new(15.0).expect("load system font");
        let width = 200;
        let height = 100;
        let mut raw = vec![0u8; width * height * 4];
        let mut canvas = Canvas::new(&mut raw, width, height);
        let term = Terminal::new(10, 3);

        let mut damage = Vec::with_capacity(8);
        let orig_ptr = damage.as_ptr();
        let orig_cap = damage.capacity();

        render_frame_into(
            &mut canvas,
            &mut font,
            make_params(&term, DirtyState::all()),
            &mut damage,
        );
        assert_eq!(damage.len(), 1);
        assert_eq!(damage.as_ptr(), orig_ptr);
        assert_eq!(damage.capacity(), orig_cap);

        // Subsequent empty dirty state must clear stale damage rects without reallocating.
        render_frame_into(
            &mut canvas,
            &mut font,
            make_params(&term, DirtyState::empty()),
            &mut damage,
        );
        assert!(damage.is_empty());
        assert_eq!(damage.as_ptr(), orig_ptr);
        assert_eq!(damage.capacity(), orig_cap);
    }

    #[test]
    fn hoisted_selection_renders_single_and_multi_row_ranges_accurately() {
        use crate::clipboard::Selection;

        let mut font = FontRenderer::new(15.0).expect("load system font");
        let cell_w = font.cell_width;
        let cell_h = font.cell_height;
        let width = cell_w * 6;
        let height = cell_h * 4;
        let mut raw = vec![0u8; width * height * 4];
        let mut canvas = Canvas::new(&mut raw, width, height);

        let mut term = Terminal::new(6, 4);
        term.cursor_visible = false;
        // Reversed multi-row selection from (row 2, col 1) back up to (row 0, col 3):
        // Row 0: cols 3..=5 selected; Row 1: cols 0..=5 selected; Row 2: cols 0..=1 selected; Row 3: none.
        term.set_selection(Some(Selection::range(
            GridPoint { abs_row: 2, col: 1 },
            GridPoint { abs_row: 0, col: 3 },
        )));

        let mut params = make_params(&term, DirtyState::all());
        params.show_topbar = false;
        params.padding_logical = 0;
        render_frame(&mut canvas, &mut font, params);

        let cell_area = cell_w * cell_h;
        // Row 0: col 2 unselected, col 3 selected
        assert_eq!(
            count_color_in_rect(&canvas, cell_w * 2, 0, cell_w, cell_h, SELECTION_BG),
            0
        );
        assert_eq!(
            count_color_in_rect(&canvas, cell_w * 3, 0, cell_w, cell_h, SELECTION_BG),
            cell_area
        );
        // Row 1: full row selected
        assert_eq!(
            count_color_in_rect(&canvas, 0, cell_h, cell_w * 6, cell_h, SELECTION_BG),
            cell_area * 6
        );
        // Row 2: col 1 selected, col 2 unselected
        assert_eq!(
            count_color_in_rect(&canvas, cell_w, cell_h * 2, cell_w, cell_h, SELECTION_BG),
            cell_area
        );
        assert_eq!(
            count_color_in_rect(&canvas, cell_w * 2, cell_h * 2, cell_w, cell_h, SELECTION_BG),
            0
        );
        // Row 3: unselected
        assert_eq!(
            count_color_in_rect(&canvas, 0, cell_h * 3, cell_w * 6, cell_h, SELECTION_BG),
            0
        );
    }

    #[test]
    fn unfocused_hollow_block_cursor_preserves_border_under_glyph() {
        let mut font = FontRenderer::new(15.0).expect("load system font");
        let cell_w = font.cell_width;
        let cell_h = font.cell_height;
        let width = cell_w * 4;
        let height = cell_h * 2;
        let mut raw = vec![0u8; width * height * 4];
        let mut canvas = Canvas::new(&mut raw, width, height);

        let fg = Rgb(0xCD, 0xD6, 0xF4);
        let bg = Rgb(0x1E, 0x1E, 0x2E);
        let cursor = Rgb(0xFF, 0x55, 0x00);
        let mut term = Terminal::with_config(4, 2, fg, bg, 100);
        term.set_cursor_color(Some(cursor));
        term.cursor_shape = CursorShape::Block;
        feed(&mut term, b"M\x1b[1;1H");

        let mut params = make_params(&term, DirtyState::all());
        params.show_topbar = false;
        params.padding_logical = 0;
        params.focused = false;
        render_frame(&mut canvas, &mut font, params);

        // Top and bottom 1px borders of the unfocused hollow block cursor must remain intact
        // (solid-bg overwrite would have erased cursor border pixels where glyph alpha == 0).
        let top_cursor_px = count_color_in_rect(&canvas, 0, 0, cell_w, 1, cursor);
        let bottom_cursor_px = count_color_in_rect(&canvas, 0, cell_h - 1, cell_w, 1, cursor);
        assert!(
            top_cursor_px >= cell_w / 2 && bottom_cursor_px >= cell_w / 2,
            "unfocused hollow block cursor border must be preserved (top={top_cursor_px}, bottom={bottom_cursor_px})"
        );
    }

    #[test]
    fn hovered_url_paints_underline_strictly_on_target_columns_and_rows() {
        let mut font = FontRenderer::new(15.0).expect("load system font");
        let cell_w = font.cell_width;
        let cell_h = font.cell_height;
        let cols = 12;
        let rows = 4;
        let width = cell_w * cols;
        let height = cell_h * rows;

        let fg = Rgb(0xE0, 0xE8, 0xFF);
        let bg = Rgb(0x10, 0x12, 0x18);
        let mut term = Terminal::with_config(cols, rows, fg, bg, 100);
        term.cursor_visible = false;
        // Row 0: plain text, Row 1: target single-row URL span at cols 2..=7, Row 2: plain text
        feed(&mut term, b"ROW0TEXT\r\n  A.IO/X  \r\nROW2TEXT");

        // Baseline render with hovered_url = None
        let mut baseline = vec![0u8; width * height * 4];
        {
            let mut canvas = Canvas::new(&mut baseline, width, height);
            let mut params = make_params(&term, DirtyState::all());
            params.show_topbar = false;
            params.padding_logical = 0;
            render_frame(&mut canvas, &mut font, params);
        }

        // Render with hovered_url spanning row 1, cols 2..=7 (inclusive)
        let mut hovered = vec![0u8; width * height * 4];
        {
            let mut canvas = Canvas::new(&mut hovered, width, height);
            let mut params = make_params(&term, DirtyState::all());
            params.show_topbar = false;
            params.padding_logical = 0;
            params.hovered_url = Some((
                GridPoint { abs_row: 1, col: 2 },
                GridPoint { abs_row: 1, col: 7 },
            ));
            render_frame(&mut canvas, &mut font, params);

            let ul_y = cell_h + cell_h - 2;
            // Target columns 2..=7 (6 cells) must have a continuous 1px underline in fg
            assert_eq!(
                count_color_in_rect(&canvas, cell_w * 2, ul_y, cell_w * 6, 1, fg),
                cell_w * 6,
                "hovered URL span must paint continuous underline across cols 2..=7"
            );
            // Adjacent columns on the same row (cols 0..2 and 8..12) must NOT be underlined
            assert_eq!(
                count_color_in_rect(&canvas, 0, ul_y, cell_w * 2, 1, fg),
                0,
                "columns left of hovered URL must remain untouched"
            );
            assert_eq!(
                count_color_in_rect(&canvas, cell_w * 8, ul_y, cell_w * 4, 1, fg),
                0,
                "columns right of hovered URL must remain untouched"
            );
        }

        // Verify exact pixel-level isolation: ONLY the underline strip on row 1 cols 2..=7 changed
        let ul_y = cell_h + cell_h - 2;
        let x_start = cell_w * 2;
        let x_end = cell_w * 8;
        for py in 0..height {
            for px in 0..width {
                let idx = (py * width + px) * 4;
                let in_target_underline = py == ul_y && px >= x_start && px < x_end;
                if !in_target_underline {
                    assert_eq!(
                        hovered[idx..idx + 4],
                        baseline[idx..idx + 4],
                        "unexpected pixel diff outside hovered URL underline at ({px}, {py})"
                    );
                }
            }
        }
    }

    #[test]
    fn hovered_url_multi_row_and_existing_undercurl_behavior() {
        let mut font = FontRenderer::new(15.0).expect("load system font");
        let cell_w = font.cell_width;
        let cell_h = font.cell_height;
        let cols = 8;
        let rows = 4;
        let width = cell_w * cols;
        let height = cell_h * rows;

        let fg = Rgb(0xE0, 0xE8, 0xFF);
        let bg = Rgb(0x10, 0x12, 0x18);
        let mut term = Terminal::with_config(cols, rows, fg, bg, 100);
        term.cursor_visible = false;
        // Row 1 col 5 has SGR undercurl; row 1 cols 4..8 and row 2 cols 0..=2 are hovered
        feed(&mut term, b"\r\n    A\x1b[4:3m \x1b[0mBC\r\nDEF");

        let mut raw = vec![0u8; width * height * 4];
        let mut canvas = Canvas::new(&mut raw, width, height);
        let mut params = make_params(&term, DirtyState::all());
        params.show_topbar = false;
        params.padding_logical = 0;
        params.hovered_url = Some((
            GridPoint { abs_row: 1, col: 4 },
            GridPoint { abs_row: 2, col: 2 },
        ));
        render_frame(&mut canvas, &mut font, params);

        let row1_ul = cell_h + cell_h - 2;
        let row2_ul = cell_h * 2 + cell_h - 2;
        // Row 0 & Row 3 untouched
        assert_eq!(count_non_bg_in_rect(&canvas, 0, 0, width, cell_h, bg), 0);
        assert_eq!(
            count_non_bg_in_rect(&canvas, 0, cell_h * 3, width, cell_h, bg),
            0
        );
        // Row 1 cols 0..4 untouched, col 4 underlined, col 5 keeps undercurl (1px per col, not solid bar)
        assert_eq!(
            count_color_in_rect(&canvas, 0, row1_ul, cell_w * 4, 1, fg),
            0
        );
        assert_eq!(
            count_color_in_rect(&canvas, cell_w * 4, row1_ul, cell_w, 1, fg),
            cell_w
        );
        assert_eq!(
            count_color_in_rect(&canvas, cell_w * 5, cell_h + cell_h - 3, cell_w, 3, fg),
            cell_w,
            "existing undercurl cell must not be overwritten with a straight underline"
        );
        assert_eq!(
            count_color_in_rect(&canvas, cell_w * 6, row1_ul, cell_w * 2, 1, fg),
            cell_w * 2
        );
        // Row 2 cols 0..=2 underlined, cols 3..8 untouched
        assert_eq!(
            count_color_in_rect(&canvas, 0, row2_ul, cell_w * 3, 1, fg),
            cell_w * 3
        );
        assert_eq!(
            count_color_in_rect(&canvas, cell_w * 3, row2_ul, cell_w * 5, 1, fg),
            0
        );
    }

    #[test]
    fn hovered_url_post_pass_matches_selection_dim_cursor_and_wide_char() {
        use crate::clipboard::Selection;

        let mut font = FontRenderer::new(15.0).expect("load system font");
        let cell_w = font.cell_width;
        let cell_h = font.cell_height;
        let cols = 8;
        let rows = 2;
        let width = cell_w * cols;
        let height = cell_h * rows;

        let fg = Rgb(0xE0, 0xE8, 0xFF);
        let bg = Rgb(0x10, 0x12, 0x18);
        let cursor = Rgb(0xFF, 0xFF, 0xFF); // light cursor -> DEFAULT_BG cursor_text_fg
        let mut term = Terminal::with_config(cols, rows, fg, bg, 100);
        term.set_cursor_color(Some(cursor));
        term.cursor_shape = CursorShape::Block;
        // Row 0: col 0 = 'A' (selected), col 1 = dim 'B', col 2 = dim 'C' (under focused block cursor),
        // col 3..4 = wide '漢', col 5 = SGR underlined 'D'.
        feed(
            &mut term,
            "A\x1b[2mBC\x1b[0m漢\x1b[4mD\x1b[0m\x1b[1;3H".as_bytes(),
        );
        term.set_selection(Some(Selection::range(
            GridPoint { abs_row: 0, col: 0 },
            GridPoint { abs_row: 0, col: 0 },
        )));

        let mut raw = vec![0u8; width * height * 4];
        let mut canvas = Canvas::new(&mut raw, width, height);
        let mut params = make_params(&term, DirtyState::all());
        params.show_topbar = false;
        params.padding_logical = 0;
        params.focused = true;
        // Intentionally past col_limit to verify clamping
        params.hovered_url = Some((
            GridPoint { abs_row: 0, col: 0 },
            GridPoint { abs_row: 0, col: 99 },
        ));
        render_frame(&mut canvas, &mut font, params);

        let ul_y = cell_h - 2;
        // Col 0: selected -> SELECTION_FG
        assert_eq!(
            count_color_in_rect(&canvas, 0, ul_y, cell_w, 1, SELECTION_FG),
            cell_w
        );
        // Col 1: dim -> dim_color(fg, bg)
        assert_eq!(
            count_color_in_rect(&canvas, cell_w, ul_y, cell_w, 1, dim_color(fg, bg)),
            cell_w
        );
        // Col 2: focused block cursor overrides dim -> cursor_text_fg (DEFAULT_BG since cursor is light)
        assert_eq!(
            count_color_in_rect(&canvas, cell_w * 2, ul_y, cell_w, 1, DEFAULT_BG),
            cell_w
        );
        // Col 3..5: wide char spans 2 cells in fg
        assert_eq!(
            count_color_in_rect(&canvas, cell_w * 3, ul_y, cell_w * 2, 1, fg),
            cell_w * 2
        );
        // Col 5: already SGR underlined in fg
        assert_eq!(
            count_color_in_rect(&canvas, cell_w * 5, ul_y, cell_w, 1, fg),
            cell_w
        );

        // Out-of-bounds url_start must be a safe no-op without panicking
        let mut params_oob = make_params(&term, DirtyState::all());
        params_oob.show_topbar = false;
        params_oob.padding_logical = 0;
        params_oob.hovered_url = Some((
            GridPoint {
                abs_row: 0,
                col: cols + 5,
            },
            GridPoint {
                abs_row: 0,
                col: cols + 10,
            },
        ));
        render_frame(&mut canvas, &mut font, params_oob);
    }
}
