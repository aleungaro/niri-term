use crate::term::color::Rgb;

use super::canvas::Canvas;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Arm {
    None,
    Light,
    Heavy,
    Double,
}

#[derive(Clone, Copy)]
struct CellBox {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    light: usize,
    heavy: usize,
}

#[derive(Clone, Copy)]
struct Arms {
    left: Arm,
    right: Arm,
    up: Arm,
    down: Arm,
}

/// Renders Unicode Box Drawing (`U+2500..=U+257F`), Block Elements (`U+2580..=U+259F`),
/// and Braille Patterns (`U+2800..=U+28FF`) with exact integer pixel alignment.
///
/// Returns `true` if `ch` was drawn procedurally, or `false` to fall back to font glyphs.
#[inline(never)]
pub fn draw_box_char(
    canvas: &mut Canvas<'_>,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    scale: usize,
    ch: char,
    fg: Rgb,
) -> bool {
    if w == 0 || h == 0 {
        return true;
    }
    let code = ch as u32;
    match code {
        0x2500..=0x257F => draw_box_drawing(canvas, x, y, w, h, scale, code, fg),
        0x2580..=0x259F => draw_block_element(canvas, x, y, w, h, code, fg),
        0x2800..=0x28FF => {
            draw_braille(canvas, x, y, w, h, (code - 0x2800) as u8, fg);
            true
        }
        _ => false,
    }
}

fn draw_box_drawing(
    canvas: &mut Canvas<'_>,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    scale: usize,
    code: u32,
    fg: Rgb,
) -> bool {
    let light = scale.max(1);
    let heavy = (light * 2).min(w / 3).max(light + 1);
    let cx = w.saturating_sub(light) / 2;
    let cy = h.saturating_sub(light) / 2;

    // Special dashed, rounded-corner, and diagonal box characters.
    match code {
        // Horizontal dashed lines (2, 3, or 4 dashes)
        0x2504 | 0x2505 | 0x2508 | 0x2509 | 0x254C | 0x254D => {
            let is_heavy = matches!(code, 0x2505 | 0x2509 | 0x254D);
            let thick = if is_heavy { heavy } else { light };
            let dy = h.saturating_sub(thick) / 2;
            let segments = match code {
                0x254C | 0x254D => 2,
                0x2504 | 0x2505 => 3,
                _ => 4,
            };
            draw_h_dashed(canvas, x, y + dy, w, thick, segments, fg);
            return true;
        }
        // Vertical dashed lines (2, 3, or 4 dashes)
        0x2506 | 0x2507 | 0x250A | 0x250B | 0x254E | 0x254F => {
            let is_heavy = matches!(code, 0x2507 | 0x250B | 0x254F);
            let thick = if is_heavy { heavy } else { light };
            let dx = w.saturating_sub(thick) / 2;
            let segments = match code {
                0x254E | 0x254F => 2,
                0x2506 | 0x2507 => 3,
                _ => 4,
            };
            draw_v_dashed(canvas, x + dx, y, thick, h, segments, fg);
            return true;
        }
        // Rounded corners: ╭ ╮ ╰ ╯
        0x256D..=0x2570 => {
            draw_rounded_corner(canvas, x, y, w, h, light, cx, cy, code, fg);
            return true;
        }
        // Diagonals: ╱ ╲ ╳
        0x2571..=0x2573 => {
            if code == 0x2571 || code == 0x2573 {
                draw_diagonal(canvas, x, y, w, h, light, true, fg);
            }
            if code == 0x2572 || code == 0x2573 {
                draw_diagonal(canvas, x, y, w, h, light, false, fg);
            }
            return true;
        }
        _ => {}
    }

    let Some((left, right, up, down)) = box_arms(code) else {
        return false;
    };

    draw_junction(
        canvas,
        CellBox {
            x,
            y,
            w,
            h,
            light,
            heavy,
        },
        Arms {
            left,
            right,
            up,
            down,
        },
        fg,
    );
    true
}

fn draw_junction(canvas: &mut Canvas<'_>, cell: CellBox, arms: Arms, fg: Rgb) {
    let CellBox {
        x,
        y,
        w,
        h,
        light,
        heavy,
    } = cell;
    let Arms {
        left,
        right,
        up,
        down,
    } = arms;
    let cx = w.saturating_sub(light) / 2;
    let cy = h.saturating_sub(light) / 2;
    let hcx = w.saturating_sub(heavy) / 2;
    let hcy = h.saturating_sub(heavy) / 2;

    // Parallel offsets for double-line strokes (separated by `light` px gap).
    let d_step = light;
    let vx_l = cx.saturating_sub(d_step);
    let vx_r = (cx + d_step).min(w.saturating_sub(light));
    let hy_t = cy.saturating_sub(d_step);
    let hy_b = (cy + d_step).min(h.saturating_sub(light));

    let has_double_v = up == Arm::Double || down == Arm::Double;
    let has_double_h = left == Arm::Double || right == Arm::Double;
    let has_heavy_v = up == Arm::Heavy || down == Arm::Heavy;
    let has_heavy_h = left == Arm::Heavy || right == Arm::Heavy;

    let v_center_l = if has_double_v {
        vx_l
    } else if has_heavy_v {
        hcx
    } else {
        cx
    };
    let v_center_r = if has_double_v {
        vx_r + light
    } else if has_heavy_v {
        hcx + heavy
    } else {
        cx + light
    };
    let h_center_t = if has_double_h {
        hy_t
    } else if has_heavy_h {
        hcy
    } else {
        cy
    };
    let h_center_b = if has_double_h {
        hy_b + light
    } else if has_heavy_h {
        hcy + heavy
    } else {
        cy + light
    };

    // Left arm
    match left {
        Arm::None => {}
        Arm::Light => {
            let end = if right == Arm::None { v_center_r } else { cx + light };
            canvas.fill_rect(x, y + cy, end.min(w), light, fg);
        }
        Arm::Heavy => {
            let end = if right == Arm::None { v_center_r } else { hcx + heavy };
            canvas.fill_rect(x, y + hcy, end.min(w), heavy, fg);
        }
        Arm::Double => {
            let top_end = if up == Arm::Double {
                vx_l + light
            } else if right == Arm::Double {
                vx_r + light
            } else if down == Arm::Double {
                vx_r + light
            } else {
                v_center_r
            };
            let bot_end = if down == Arm::Double {
                vx_l + light
            } else if right == Arm::Double {
                vx_r + light
            } else if up == Arm::Double {
                vx_r + light
            } else {
                v_center_r
            };
            canvas.fill_rect(x, y + hy_t, top_end.min(w), light, fg);
            canvas.fill_rect(x, y + hy_b, bot_end.min(w), light, fg);
        }
    }

    // Right arm
    match right {
        Arm::None => {}
        Arm::Light => {
            let start = if left == Arm::None { v_center_l } else { cx };
            canvas.fill_rect(x + start, y + cy, w.saturating_sub(start), light, fg);
        }
        Arm::Heavy => {
            let start = if left == Arm::None { v_center_l } else { hcx };
            canvas.fill_rect(x + start, y + hcy, w.saturating_sub(start), heavy, fg);
        }
        Arm::Double => {
            let top_start = if up == Arm::Double {
                vx_r
            } else if left == Arm::Double {
                vx_l
            } else if down == Arm::Double {
                vx_l
            } else {
                v_center_l
            };
            let bot_start = if down == Arm::Double {
                vx_r
            } else if left == Arm::Double {
                vx_l
            } else if up == Arm::Double {
                vx_l
            } else {
                v_center_l
            };
            canvas.fill_rect(x + top_start, y + hy_t, w.saturating_sub(top_start), light, fg);
            canvas.fill_rect(x + bot_start, y + hy_b, w.saturating_sub(bot_start), light, fg);
        }
    }

    // Up arm
    match up {
        Arm::None => {}
        Arm::Light => {
            let end = if down == Arm::None { h_center_b } else { cy + light };
            canvas.fill_rect(x + cx, y, light, end.min(h), fg);
        }
        Arm::Heavy => {
            let end = if down == Arm::None { h_center_b } else { hcy + heavy };
            canvas.fill_rect(x + hcx, y, heavy, end.min(h), fg);
        }
        Arm::Double => {
            let left_end = if left == Arm::Double {
                hy_t + light
            } else if down == Arm::Double {
                hy_b + light
            } else if right == Arm::Double {
                hy_b + light
            } else {
                h_center_b
            };
            let right_end = if right == Arm::Double {
                hy_t + light
            } else if down == Arm::Double {
                hy_b + light
            } else if left == Arm::Double {
                hy_b + light
            } else {
                h_center_b
            };
            canvas.fill_rect(x + vx_l, y, light, left_end.min(h), fg);
            canvas.fill_rect(x + vx_r, y, light, right_end.min(h), fg);
        }
    }

    // Down arm
    match down {
        Arm::None => {}
        Arm::Light => {
            let start = if up == Arm::None { h_center_t } else { cy };
            canvas.fill_rect(x + cx, y + start, light, h.saturating_sub(start), fg);
        }
        Arm::Heavy => {
            let start = if up == Arm::None { h_center_t } else { hcy };
            canvas.fill_rect(x + hcx, y + start, heavy, h.saturating_sub(start), fg);
        }
        Arm::Double => {
            let left_start = if left == Arm::Double {
                hy_b
            } else if up == Arm::Double {
                hy_t
            } else if right == Arm::Double {
                hy_t
            } else {
                h_center_t
            };
            let right_start = if right == Arm::Double {
                hy_b
            } else if up == Arm::Double {
                hy_t
            } else if left == Arm::Double {
                hy_t
            } else {
                h_center_t
            };
            canvas.fill_rect(x + vx_l, y + left_start, light, h.saturating_sub(left_start), fg);
            canvas.fill_rect(x + vx_r, y + right_start, light, h.saturating_sub(right_start), fg);
        }
    }
}

fn draw_rounded_corner(
    canvas: &mut Canvas<'_>,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    light: usize,
    cx: usize,
    cy: usize,
    code: u32,
    fg: Rgb,
) {
    // Radius inset of `r` pixels creates a crisp rounded bevel while meeting adjacent edges flush.
    let r = (light * 2).min(cx).min(cy).max(light);
    match code {
        0x256D => {
            // ╭ (right + down)
            canvas.fill_rect(x + cx + r, y + cy, w.saturating_sub(cx + r), light, fg);
            canvas.fill_rect(x + cx, y + cy + r, light, h.saturating_sub(cy + r), fg);
            canvas.fill_rect(x + cx + r / 2, y + cy + r / 2, light, light, fg);
        }
        0x256E => {
            // ╮ (left + down)
            canvas.fill_rect(x, y + cy, (cx + light).saturating_sub(r), light, fg);
            canvas.fill_rect(x + cx, y + cy + r, light, h.saturating_sub(cy + r), fg);
            canvas.fill_rect(x + cx.saturating_sub(r / 2), y + cy + r / 2, light, light, fg);
        }
        0x256F => {
            // ╯ (left + up)
            canvas.fill_rect(x, y + cy, (cx + light).saturating_sub(r), light, fg);
            canvas.fill_rect(x + cx, y, light, (cy + light).saturating_sub(r), fg);
            canvas.fill_rect(
                x + cx.saturating_sub(r / 2),
                y + cy.saturating_sub(r / 2),
                light,
                light,
                fg,
            );
        }
        0x2570 => {
            // ╰ (right + up)
            canvas.fill_rect(x + cx + r, y + cy, w.saturating_sub(cx + r), light, fg);
            canvas.fill_rect(x + cx, y, light, (cy + light).saturating_sub(r), fg);
            canvas.fill_rect(x + cx + r / 2, y + cy.saturating_sub(r / 2), light, light, fg);
        }
        _ => {}
    }
}

fn draw_h_dashed(
    canvas: &mut Canvas<'_>,
    x: usize,
    y: usize,
    w: usize,
    thick: usize,
    segments: usize,
    fg: Rgb,
) {
    let step = (w / segments).max(2);
    let dash = (step * 2 / 3).max(1);
    for i in 0..segments {
        let sx = i * step;
        if sx < w {
            canvas.fill_rect(x + sx, y, dash.min(w - sx), thick, fg);
        }
    }
}

fn draw_v_dashed(
    canvas: &mut Canvas<'_>,
    x: usize,
    y: usize,
    thick: usize,
    h: usize,
    segments: usize,
    fg: Rgb,
) {
    let step = (h / segments).max(2);
    let dash = (step * 2 / 3).max(1);
    for i in 0..segments {
        let sy = i * step;
        if sy < h {
            canvas.fill_rect(x, y + sy, thick, dash.min(h - sy), fg);
        }
    }
}

fn draw_diagonal(
    canvas: &mut Canvas<'_>,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    thick: usize,
    bottom_left_to_top_right: bool,
    fg: Rgb,
) {
    if w == 0 || h == 0 {
        return;
    }
    let max_row = h.min(canvas.height.saturating_sub(y));
    for row in 0..max_row {
        let col = if bottom_left_to_top_right {
            ((h - 1 - row) * (w - 1)) / h.max(1)
        } else {
            (row * (w - 1)) / h.max(1)
        };
        canvas.fill_rect(x + col, y + row, thick.min(w - col), 1, fg);
    }
}

fn draw_block_element(
    canvas: &mut Canvas<'_>,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    code: u32,
    fg: Rgb,
) -> bool {
    match code {
        0x2580 => canvas.fill_rect(x, y, w, h / 2, fg), // ▀
        0x2581..=0x2587 => {
            // ▁▂▃▄▅▆▇ (lower 1/8 .. 7/8)
            let eighths = (code - 0x2580) as usize;
            let bh = ((h * eighths) + 4) / 8;
            let bh = bh.clamp(1, h);
            canvas.fill_rect(x, y + (h - bh), w, bh, fg);
        }
        0x2588 => canvas.fill_rect(x, y, w, h, fg), // █
        0x2589..=0x258F => {
            // ▉▊▋▌▍▎▏ (left 7/8 .. 1/8)
            let eighths = (0x2590 - code) as usize;
            let bw = ((w * eighths) + 4) / 8;
            let bw = bw.clamp(1, w);
            canvas.fill_rect(x, y, bw, h, fg);
        }
        0x2590 => {
            // ▐ (right half)
            let left = w / 2;
            canvas.fill_rect(x + left, y, w - left, h, fg);
        }
        0x2591 => canvas.fill_rect_alpha(x, y, w, h, fg, 64),  // ░
        0x2592 => canvas.fill_rect_alpha(x, y, w, h, fg, 128), // ▒
        0x2593 => canvas.fill_rect_alpha(x, y, w, h, fg, 192), // ▓
        0x2594 => {
            // ▔ (upper 1/8)
            let bh = (h / 8).max(1);
            canvas.fill_rect(x, y, w, bh, fg);
        }
        0x2595 => {
            // ▕ (right 1/8)
            let bw = (w / 8).max(1);
            canvas.fill_rect(x + w.saturating_sub(bw), y, bw, h, fg);
        }
        0x2596..=0x259F => {
            // Quadrants: bits [TL=1, TR=2, BL=4, BR=8]
            const MASKS: [u8; 10] = [
                0b0100, // ▖ BL
                0b1000, // ▗ BR
                0b0001, // ▘ TL
                0b1101, // ▙ TL+BL+BR
                0b1001, // ▚ TL+BR
                0b0111, // ▛ TL+TR+BL
                0b1011, // ▜ TL+TR+BR
                0b0010, // ▝ TR
                0b0110, // ▞ TR+BL
                0b1110, // ▟ TR+BL+BR
            ];
            let mask = MASKS[(code - 0x2596) as usize];
            let hw = w / 2;
            let hh = h / 2;
            if mask & 0b0001 != 0 {
                canvas.fill_rect(x, y, hw, hh, fg);
            }
            if mask & 0b0010 != 0 {
                canvas.fill_rect(x + hw, y, w - hw, hh, fg);
            }
            if mask & 0b0100 != 0 {
                canvas.fill_rect(x, y + hh, hw, h - hh, fg);
            }
            if mask & 0b1000 != 0 {
                canvas.fill_rect(x + hw, y + hh, w - hw, h - hh, fg);
            }
        }
        _ => return false,
    }
    true
}

fn draw_braille(
    canvas: &mut Canvas<'_>,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    bits: u8,
    fg: Rgb,
) {
    if bits == 0 || w < 2 || h < 4 {
        return;
    }
    const DOT_MAP: [(u8, usize, usize); 8] = [
        (0x01, 0, 0),
        (0x02, 0, 1),
        (0x04, 0, 2),
        (0x40, 0, 3),
        (0x08, 1, 0),
        (0x10, 1, 1),
        (0x20, 1, 2),
        (0x80, 1, 3),
    ];

    let col_x = [x + w / 8, x + w / 2 + w / 8];
    let dot_w = (w / 3).max(1);
    let dot_h = (h / 5).max(1);

    for (bit, col, row) in DOT_MAP {
        if bits & bit != 0 {
            let dy = (row * h) / 4 + (h / 4).saturating_sub(dot_h) / 2;
            canvas.fill_rect(col_x[col], y + dy, dot_w, dot_h, fg);
        }
    }
}

/// Maps standard box-drawing codepoints to `(left, right, up, down)` arm weights.
fn box_arms(code: u32) -> Option<(Arm, Arm, Arm, Arm)> {
    use Arm::{Double as D, Heavy as H, Light as L, None as N};
    let arms = match code {
        0x2500 => (L, L, N, N), // ─
        0x2501 => (H, H, N, N), // ━
        0x2502 => (N, N, L, L), // │
        0x2503 => (N, N, H, H), // ┃
        0x250C => (N, L, N, L), // ┌
        0x250D => (N, H, N, L), // ┍
        0x250E => (N, L, N, H), // ┎
        0x250F => (N, H, N, H), // ┏
        0x2510 => (L, N, N, L), // ┐
        0x2511 => (H, N, N, L), // ┑
        0x2512 => (L, N, N, H), // ┒
        0x2513 => (H, N, N, H), // ┓
        0x2514 => (N, L, L, N), // └
        0x2515 => (N, H, L, N), // ┕
        0x2516 => (N, L, H, N), // ┖
        0x2517 => (N, H, H, N), // ┗
        0x2518 => (L, N, L, N), // ┘
        0x2519 => (H, N, L, N), // ┙
        0x251A => (L, N, H, N), // ┚
        0x251B => (H, N, H, N), // ┛
        0x251C => (N, L, L, L), // ├
        0x251D => (N, H, L, L), // ┝
        0x251E => (N, L, H, L), // ┞
        0x251F => (N, L, L, H), // ┟
        0x2520 => (N, L, H, H), // ┠
        0x2521 => (N, H, H, L), // ┡
        0x2522 => (N, H, L, H), // ┢
        0x2523 => (N, H, H, H), // ┣
        0x2524 => (L, N, L, L), // ┤
        0x2525 => (H, N, L, L), // ┥
        0x2526 => (L, N, H, L), // ┦
        0x2527 => (L, N, L, H), // ┧
        0x2528 => (L, N, H, H), // ┨
        0x2529 => (H, N, H, L), // ┩
        0x252A => (H, N, L, H), // ┪
        0x252B => (H, N, H, H), // ┫
        0x252C => (L, L, N, L), // ┬
        0x252D => (H, L, N, L), // ┭
        0x252E => (L, H, N, L), // ┮
        0x252F => (H, H, N, L), // ┯
        0x2530 => (L, L, N, H), // ┰
        0x2531 => (H, L, N, H), // ┱
        0x2532 => (L, H, N, H), // ┲
        0x2533 => (H, H, N, H), // ┳
        0x2534 => (L, L, L, N), // ┴
        0x2535 => (H, L, L, N), // ┵
        0x2536 => (L, H, L, N), // ┶
        0x2537 => (H, H, L, N), // ┷
        0x2538 => (L, L, H, N), // ┸
        0x2539 => (H, L, H, N), // ┹
        0x253A => (L, H, H, N), // ┺
        0x253B => (H, H, H, N), // ┻
        0x253C => (L, L, L, L), // ┼
        0x253D => (H, L, L, L), // ┽
        0x253E => (L, H, L, L), // ┾
        0x253F => (H, H, L, L), // ┿
        0x2540 => (L, L, H, L), // ╀
        0x2541 => (L, L, L, H), // ╁
        0x2542 => (L, L, H, H), // ╂
        0x2543 => (H, L, H, L), // ╃
        0x2544 => (L, H, H, L), // ╄
        0x2545 => (H, L, L, H), // ╅
        0x2546 => (L, H, L, H), // ╆
        0x2547 => (H, H, H, L), // ╇
        0x2548 => (H, H, L, H), // ╈
        0x2549 => (H, L, H, H), // ╉
        0x254A => (L, H, H, H), // ╊
        0x254B => (H, H, H, H), // ╋
        0x2550 => (D, D, N, N), // ═
        0x2551 => (N, N, D, D), // ║
        0x2552 => (N, D, N, L), // ╒
        0x2553 => (N, L, N, D), // ╓
        0x2554 => (N, D, N, D), // ╔
        0x2555 => (D, N, N, L), // ╕
        0x2556 => (L, N, N, D), // ╖
        0x2557 => (D, N, N, D), // ╗
        0x2558 => (N, D, L, N), // ╘
        0x2559 => (N, L, D, N), // ╙
        0x255A => (N, D, D, N), // ╚
        0x255B => (D, N, L, N), // ╛
        0x255C => (L, N, D, N), // ╜
        0x255D => (D, N, D, N), // ╝
        0x255E => (N, D, L, L), // ╞
        0x255F => (N, L, D, D), // ╟
        0x2560 => (N, D, D, D), // ╠
        0x2561 => (D, N, L, L), // ╡
        0x2562 => (L, N, D, D), // ╢
        0x2563 => (D, N, D, D), // ╣
        0x2564 => (D, D, N, L), // ╤
        0x2565 => (L, L, N, D), // ╥
        0x2566 => (D, D, N, D), // ╦
        0x2567 => (D, D, L, N), // ╧
        0x2568 => (L, L, D, N), // ╨
        0x2569 => (D, D, D, N), // ╩
        0x256A => (D, D, L, L), // ╪
        0x256B => (L, L, D, D), // ╫
        0x256C => (D, D, D, D), // ╬
        0x2574 => (L, N, N, N), // ╴
        0x2575 => (N, N, L, N), // ╵
        0x2576 => (N, L, N, N), // ╶
        0x2577 => (N, N, N, L), // ╷
        0x2578 => (H, N, N, N), // ╸
        0x2579 => (N, N, H, N), // ╹
        0x257A => (N, H, N, N), // ╺
        0x257B => (N, N, N, H), // ╻
        0x257C => (L, H, N, N), // ╼
        0x257D => (N, N, L, H), // ╽
        0x257E => (H, L, N, N), // ╾
        0x257F => (N, N, H, L), // ╿
        _ => return None,
    };
    Some(arms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::color::DEFAULT_BG;

    #[test]
    fn adjacent_horizontal_box_cells_connect_without_gaps() {
        let mut raw = vec![0u8; 40 * 20 * 4];
        let mut canvas = Canvas::new(&mut raw, 40, 20);
        canvas.clear(DEFAULT_BG);
        let fg = Rgb(0xff, 0xff, 0xff);

        assert!(draw_box_char(&mut canvas, 0, 0, 10, 20, 1, '┌', fg));
        assert!(draw_box_char(&mut canvas, 10, 0, 10, 20, 1, '─', fg));
        assert!(draw_box_char(&mut canvas, 20, 0, 10, 20, 1, '┐', fg));

        // Centerline row `y = (20 - 1) / 2 = 9` must be continuously painted from x=4..=24.
        let fg_px = [fg.2, fg.1, fg.0, 0xFF];
        for px in 4..=24 {
            let idx = (9 * 40 + px) * 4;
            assert_eq!(&canvas.bytes[idx..idx + 4], &fg_px, "gap at x={px}");
        }
    }

    #[test]
    fn draws_block_elements_and_braille_procedurally() {
        let mut raw = vec![0u8; 20 * 20 * 4];
        let mut canvas = Canvas::new(&mut raw, 20, 20);
        canvas.clear(DEFAULT_BG);
        let fg = Rgb(0x89, 0xb4, 0xfa);

        assert!(draw_box_char(&mut canvas, 0, 0, 10, 20, 1, '█', fg));
        assert!(draw_box_char(&mut canvas, 10, 0, 10, 20, 1, '⣿', fg));
        assert!(!draw_box_char(&mut canvas, 0, 0, 10, 20, 1, 'A', fg));
    }

    #[test]
    fn diagonal_off_bottom_clamps_to_canvas_height() {
        let mut raw = vec![0u8; 20 * 20 * 4];
        let mut canvas = Canvas::new(&mut raw, 20, 20);
        canvas.clear(DEFAULT_BG);
        let fg = Rgb(0xff, 0xff, 0xff);

        // Completely below canvas with huge cell height must return immediately without iterating.
        assert!(draw_box_char(&mut canvas, 0, 25, 10, 100_000_000, 1, '╳', fg));
        let bg_px = [DEFAULT_BG.2, DEFAULT_BG.1, DEFAULT_BG.0, 0xFF];
        assert!(canvas.bytes.chunks_exact(4).all(|px| px == bg_px));

        // Partially below canvas only draws rows inside canvas bounds.
        assert!(draw_box_char(&mut canvas, 0, 15, 10, 20, 1, '╲', fg));
        let fg_px = [fg.2, fg.1, fg.0, 0xFF];
        assert!(canvas.bytes.chunks_exact(4).any(|px| px == fg_px));
    }
}
