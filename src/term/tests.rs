use crate::clipboard::{GridPoint, Selection};

use super::color::{DEFAULT_BG, DEFAULT_FG, Rgb};
use super::{Cell, Terminal};

fn row_text(cells: &[Cell]) -> String {
    cells.iter().map(|c| c.ch).collect::<String>().trim_end().to_string()
}

#[test]
fn parses_colors_cursor_and_dsr() {
    let mut term = Terminal::new(20, 5);
    let mut parser = vte::Parser::new();

    parser.advance(&mut term, b"\x1b[38;2;255;128;0mHi\x1b[6n");
    assert_eq!(term.cells[0].ch, 'H');
    assert_eq!(term.cells[0].fg, Rgb(255, 128, 0));
    assert_eq!(term.cells[1].ch, 'i');
    assert_eq!(term.cursor_x, 2);
    assert_eq!(term.cursor_y, 0);
    assert_eq!(term.pending_reply, b"\x1b[1;3R");
}

#[test]
fn custom_background_persists_across_sgr_reset() {
    let custom_bg = Rgb(0x00, 0x2b, 0x36);
    let mut term = Terminal::with_bg(10, 4, custom_bg);
    let mut parser = vte::Parser::new();

    parser.advance(&mut term, b"\x1b[41mA\x1b[49mB\x1b[0mC");
    assert_ne!(term.cells[0].bg, custom_bg);
    assert_eq!(term.cells[1].bg, custom_bg);
    assert_eq!(term.cells[2].bg, custom_bg);
}

#[test]
fn alt_screen_restores_primary_grid() {
    let mut term = Terminal::new(10, 4);
    let mut parser = vte::Parser::new();

    parser.advance(&mut term, b"primary\x1b[?1049h\x1b[2J\x1b[Halt\x1b[?1049l");
    let row0: String = (0..7).map(|x| term.cells[x].ch).collect();
    assert_eq!(row0, "primary");
}

#[test]
fn scrollback_captures_evicts_and_navigates_history() {
    let mut term = Terminal::with_config(12, 3, DEFAULT_FG, DEFAULT_BG, 3);
    let mut parser = vte::Parser::new();

    parser.advance(&mut term, b"L1\r\nL2\r\nL3\r\nL4\r\nL5\r\nL6");
    assert_eq!(term.scrollback_len(), 3);
    assert_eq!(row_text(term.visible_row(0)), "L4");
    assert_eq!(row_text(term.visible_row(2)), "L6");

    assert!(term.scroll_display(2));
    assert_eq!(term.display_offset, 2);
    assert_eq!(row_text(term.visible_row(0)), "L2");
    assert_eq!(row_text(term.visible_row(1)), "L3");
    assert_eq!(row_text(term.visible_row(2)), "L4");

    assert!(term.scroll_to_top());
    assert_eq!(row_text(term.visible_row(0)), "L1");

    term.scroll_to_bottom();
    parser.advance(&mut term, b"\r\nL7");
    assert_eq!(term.scrollback_len(), 3);
    term.scroll_to_top();
    assert_eq!(row_text(term.visible_row(0)), "L2");

    parser.advance(&mut term, b"\x1b[3J");
    assert_eq!(term.scrollback_len(), 0);
    assert_eq!(term.display_offset, 0);
}

#[test]
fn extracts_selected_text_across_lines() {
    let mut term = Terminal::new(16, 4);
    let mut parser = vte::Parser::new();
    parser.advance(&mut term, b"hello world\r\nsecond line");

    term.selection = Some(Selection::range(
        GridPoint { abs_row: 0, col: 6 },
        GridPoint { abs_row: 1, col: 5 },
    ));
    assert_eq!(term.selected_text().as_deref(), Some("world\nsecond"));
}

#[test]
fn resize_keeps_cursor_row_visible() {
    let mut term = Terminal::new(20, 10);
    let mut parser = vte::Parser::new();

    parser.advance(&mut term, b"\x1b[8;1Hprompt> ");
    assert_eq!(term.cursor_y, 7);

    term.resize(15, 4);
    assert_eq!(term.cursor_y, 3);
    let visible_line: String = (0..8).map(|x| term.cells[3 * 15 + x].ch).collect();
    assert_eq!(visible_line, "prompt> ");
}

#[test]
fn caps_query_reply_amplification() {
    let mut term = Terminal::new(80, 24);
    let mut parser = vte::Parser::new();

    let flood = b"\x1b[6n".repeat(500);
    parser.advance(&mut term, &flood);
    assert!(term.pending_reply.len() <= 256);
}

#[test]
fn alt_screen_resize_restrides_primary_grid_and_clamps_cursor() {
    let mut term = Terminal::new(10, 4);
    let mut parser = vte::Parser::new();

    parser.advance(&mut term, b"ROW0_ABCD\r\nROW1_EFGH\r\nROW2_IJKL\r\nROW3_MNOP");
    // Place primary cursor at bottom-right (col 9, row 3)
    parser.advance(&mut term, b"\x1b[4;10H");
    assert_eq!((term.cursor_x, term.cursor_y), (9, 3));

    // Enter alt screen, resize wider then narrower & shorter, then exit alt screen.
    parser.advance(&mut term, b"\x1b[?1049hALT_CONTENT");
    term.resize(14, 6);
    term.resize(6, 3);
    parser.advance(&mut term, b"\x1b[?1049l");

    assert_eq!(term.cells.len(), 6 * 3);
    assert_eq!(row_text(term.visible_row(0)), "ROW0_A");
    assert_eq!(row_text(term.visible_row(1)), "ROW1_E");
    assert_eq!(row_text(term.visible_row(2)), "ROW2_I");
    assert_eq!(term.cursor_x, 5);
    assert_eq!(term.cursor_y, 2);
}

#[test]
fn bce_inverse_erase_uses_pen_bg_not_fg() {
    let mut term = Terminal::new(10, 3);
    let mut parser = vte::Parser::new();

    // Set distinct fg (red) and bg (blue), then enable SGR 7 inverse.
    let fg = Rgb(0x11, 0x22, 0x33);
    let bg = Rgb(0x44, 0x55, 0x66);
    parser.advance(
        &mut term,
        b"\x1b[38;2;17;34;51;48;2;68;85;102;7mAB\x1b[K\x1b[J",
    );

    // Printed cells under SGR 7 swap fg/bg.
    assert_eq!(term.visible_row(0)[0].fg, bg);
    assert_eq!(term.visible_row(0)[0].bg, fg);
    // Erased cells via CSI K / CSI J must use pen.bg (BCE), NOT pen.fg!
    assert_eq!(term.visible_row(0)[2].ch, ' ');
    assert_eq!(term.visible_row(0)[2].bg, bg);
    assert_eq!(term.visible_row(1)[0].bg, bg);
}

#[test]
fn handles_rep_da2_and_decrqm() {
    let mut term = Terminal::new(10, 3);
    let mut parser = vte::Parser::new();

    // REP with no prior char is a no-op.
    parser.advance(&mut term, b"\x1b[5b");
    assert_eq!(row_text(term.visible_row(0)), "");

    // REP repeats last printed char; default param repeats once; huge param is capped.
    parser.advance(&mut term, b"X\x1b[4bY\x1b[b");
    assert_eq!(row_text(term.visible_row(0)), "XXXXXYY");

    let mut cap_term = Terminal::new(6, 2);
    let mut cap_parser = vte::Parser::new();
    cap_parser.advance(&mut cap_term, b"Z\x1b[9999b");
    // 1 initial 'Z' + capped 6*2=12 repetitions = 13 'Z's -> 1 scrolled line + "ZZZZZZ" + "Z".
    assert_eq!(cap_term.scrollback_len(), 1);
    assert_eq!(row_text(cap_term.visible_row(0)), "ZZZZZZ");
    assert_eq!(row_text(cap_term.visible_row(1)), "Z");

    // DA2 (`CSI > c` and `CSI > 0 c`)
    parser.advance(&mut term, b"\x1b[>c");
    assert_eq!(term.pending_reply, b"\x1b[>0;101;0c");
    term.pending_reply.clear();
    parser.advance(&mut term, b"\x1b[>0c");
    assert_eq!(term.pending_reply, b"\x1b[>0;101;0c");
    term.pending_reply.clear();

    // DECRQM (`CSI ? Ps $ p`) across supported modes (reset & set) and unknown mode.
    parser.advance(
        &mut term,
        b"\x1b[?25$p\x1b[?2004$p\x1b[?2004h\x1b[?2004$p\x1b[?1h\x1b[?1$p\x1b[?1000h\x1b[?1002$p\x1b[?1006h\x1b[?1006$p\x1b[?1049h\x1b[?1049$p\x1b[?9999$p",
    );
    assert_eq!(
        String::from_utf8_lossy(&term.pending_reply),
        "\x1b[?25;1$y\x1b[?2004;2$y\x1b[?2004;1$y\x1b[?1;1$y\x1b[?1002;1$y\x1b[?1006;1$y\x1b[?1049;1$y\x1b[?9999;0$y"
    );
}

#[test]
fn csi_ops_work_correctly_with_rotated_ring_buffer() {
    let mut term = Terminal::new(10, 4);
    let mut parser = vte::Parser::new();

    // Scroll enough lines so grid_top != 0.
    parser.advance(&mut term, b"L0\r\nL1\r\nL2\r\nL3\r\nL4\r\nL5");
    assert_ne!(term.grid_top, 0);
    assert_eq!(row_text(term.visible_row(0)), "L2");
    assert_eq!(row_text(term.visible_row(1)), "L3");
    assert_eq!(row_text(term.visible_row(2)), "L4");
    assert_eq!(row_text(term.visible_row(3)), "L5");

    // CSI K (EL) on rotated row 1
    parser.advance(&mut term, b"\x1b[2;1Habcdef\x1b[2;4H\x1b[K");
    assert_eq!(row_text(term.visible_row(1)), "abc");

    // CSI @ (ICH), CSI P (DCH), CSI X (ECH) on rotated row 2
    parser.advance(&mut term, b"\x1b[3;1H123456\x1b[3;3H\x1b[2@");
    assert_eq!(row_text(term.visible_row(2)), "12  3456");
    parser.advance(&mut term, b"\x1b[3;3H\x1b[2P");
    assert_eq!(row_text(term.visible_row(2)), "123456");
    parser.advance(&mut term, b"\x1b[3;2H\x1b[3X");
    assert_eq!(row_text(term.visible_row(2)), "1   56");

    // Rotate again, then test CSI r (DECSTBM) + CSI L (IL) + CSI M (DL)
    parser.advance(&mut term, b"\x1b[4;1H\r\nL6");
    assert_ne!(term.grid_top, 0);
    parser.advance(&mut term, b"\x1b[2;3r\x1b[2;1H\x1b[1L");
    assert_eq!(row_text(term.visible_row(1)), "");
    parser.advance(&mut term, b"\x1b[2;1H\x1b[1M");
    parser.advance(&mut term, b"\x1b[r");

    // Rotate again, then test CSI 0J and CSI 1J
    parser.advance(&mut term, b"\x1b[4;1H\r\nLAST");
    assert_ne!(term.grid_top, 0);
    parser.advance(&mut term, b"\x1b[3;1H\x1b[0J");
    assert_eq!(row_text(term.visible_row(2)), "");
    assert_eq!(row_text(term.visible_row(3)), "");

    parser.advance(&mut term, b"\x1b[4;1H\r\nKEEP");
    assert_ne!(term.grid_top, 0);
    parser.advance(&mut term, b"\x1b[2;10H\x1b[1J");
    assert_eq!(row_text(term.visible_row(0)), "");
    assert_eq!(row_text(term.visible_row(1)), "");
    assert_eq!(row_text(term.visible_row(3)), "KEEP");
}

#[test]
fn scrollback_zero_shifts_and_evicts_selection_without_drift() {
    let mut term = Terminal::with_config(12, 4, DEFAULT_FG, DEFAULT_BG, 0);
    let mut parser = vte::Parser::new();

    parser.advance(&mut term, b"ROW0\r\nROW1\r\nROW2\r\nROW3");
    term.select_word_at(2, 1);
    assert_eq!(term.selected_text().as_deref(), Some("ROW2"));

    // Scroll up 1 line: ROW2 moves from row 2 -> row 1; selection must track ROW2.
    parser.advance(&mut term, b"\r\nROW4");
    assert_eq!(term.scrollback_len(), 0);
    assert_eq!(term.selected_text().as_deref(), Some("ROW2"));

    // Scroll up 1 more line: ROW2 moves to row 0; selection must still track ROW2.
    parser.advance(&mut term, b"\r\nROW5");
    assert_eq!(term.selected_text().as_deref(), Some("ROW2"));

    // Scroll up 1 more line: ROW2 scrolls off screen -> selection must be cleared.
    parser.advance(&mut term, b"\r\nROW6");
    assert!(term.selection.is_none());
    assert_eq!(term.selected_text(), None);
}

#[test]
fn one_char_word_selection_extracts_character() {
    let mut term = Terminal::new(12, 2);
    let mut parser = vte::Parser::new();
    parser.advance(&mut term, b"foo x bar");

    term.select_word_at(0, 4);
    assert_eq!(term.selected_text().as_deref(), Some("x"));
    assert!(term.is_screen_cell_selected(0, 4));
    assert!(!term.is_screen_cell_selected(0, 3));
}

#[test]
fn deterministic_vte_fuzz_and_resize_never_panics() {
    let mut term = Terminal::with_config(24, 8, DEFAULT_FG, DEFAULT_BG, 16);
    let mut parser = vte::Parser::new();

    // Deterministic xorshift64 stream mixing printable bytes, escapes, CSI params, and resizes.
    let mut state: u64 = 0x5EED_1020_CAFE_BABEu64;
    let mut next_u64 = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };

    let csi_templates: &[&[u8]] = &[
        b"\x1b[?1049h",
        b"\x1b[?1049l",
        b"\x1b[2;6r",
        b"\x1b[r",
        b"\x1b[3J",
        b"\x1b[0J",
        b"\x1b[1J",
        b"\x1b[2J",
        b"\x1b[K",
        b"\x1b[1K",
        b"\x1b[2K",
        b"\x1b[999P",
        b"\x1b[999@",
        b"\x1b[999X",
        b"\x1b[999L",
        b"\x1b[999M",
        b"\x1b[999b",
        b"\x1b[>c",
        b"\x1b[?2004$p",
        b"\x1b[38;2;1;2;3;7m",
        b"\x1b[0m",
        b"\x1bM",
        b"\x1b7",
        b"\x1b8",
        b"\x1bc",
        b"\x1b]0;fuzz-title\x07",
    ];

    let mut buf = Vec::with_capacity(64);
    for step in 0..400 {
        buf.clear();
        for _ in 0..32 {
            let r = next_u64();
            if r % 5 == 0 {
                let tpl = csi_templates[(r as usize / 5) % csi_templates.len()];
                buf.extend_from_slice(tpl);
            } else {
                buf.push((r & 0xFF) as u8);
            }
        }
        parser.advance(&mut term, &buf);

        if step % 17 == 0 {
            let cols = ((next_u64() % 40) as usize).max(1);
            let rows = ((next_u64() % 16) as usize).max(1);
            term.resize(cols, rows);
        }
        if step % 23 == 0 {
            let r = (next_u64() as usize) % term.rows;
            let c = (next_u64() as usize) % term.cols;
            term.select_word_at(r, c);
            let _ = term.selected_text();
        }
        if step % 29 == 0 {
            let delta = ((next_u64() % 11) as isize) - 5;
            let _ = term.scroll_display(delta);
        }
        assert_eq!(term.cells.len(), term.cols * term.rows);
        assert!(term.cursor_x < term.cols);
        assert!(term.cursor_y < term.rows);
        assert!(term.pending_reply.len() <= 256);
    }
}
