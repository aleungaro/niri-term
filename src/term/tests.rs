use crate::clipboard::{GridPoint, Selection};

use super::color::{ANSI_16, DEFAULT_BG, DEFAULT_FG, Rgb};
use super::{
    Cell, CursorShape, GraphemeState, MAX_COLS, MAX_ROWS, MAX_SCROLLBACK_CELLS,
    MAX_SCROLLBACK_LINES, MouseMode, Terminal,
};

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
    assert!(term.pending_reply.len() <= 2048);
    assert!(term.pending_reply.len() > 256);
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
    // 1 initial 'Z' + capped max(6*2, 4096) = 4097 'Z's (4097 % 6 == 5) -> "ZZZZZZ" + "ZZZZZ".
    assert_eq!(row_text(cap_term.visible_row(0)), "ZZZZZZ");
    assert_eq!(row_text(cap_term.visible_row(1)), "ZZZZZ");
    assert_eq!(cap_term.rep_budget, super::DEFAULT_REP_BUDGET - 4096);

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
        b"\x1b[?25$p\x1b[?2004$p\x1b[?2004h\x1b[?2004$p\x1b[?1h\x1b[?1$p\x1b[?1000h\x1b[?1000$p\x1b[?1002$p\x1b[?1006h\x1b[?1006$p\x1b[?1049h\x1b[?1049$p\x1b[?9999$p",
    );
    assert_eq!(
        String::from_utf8_lossy(&term.pending_reply),
        "\x1b[?25;1$y\x1b[?2004;2$y\x1b[?2004;1$y\x1b[?1;1$y\x1b[?1000;1$y\x1b[?1002;2$y\x1b[?1006;1$y\x1b[?1049;1$y\x1b[?9999;0$y"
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
        assert!(term.pending_reply.len() <= 2048);
    }
}

#[test]
fn cell_is_exact_12_bytes_and_ansi16_brights_are_distinct() {
    assert_eq!(size_of::<Cell>(), 12);
    for i in 0..8 {
        assert_ne!(
            ANSI_16[i],
            ANSI_16[i + 8],
            "ANSI_16[{i}] and bright ANSI_16[{}] must be distinct",
            i + 8
        );
    }
}

#[test]
fn sgr_flags_bold_bright_ordering_and_custom_palette() {
    let mut term = Terminal::new(20, 4);
    let mut custom = ANSI_16;
    custom[1] = Rgb(0xAA, 0x11, 0x22);
    custom[9] = Rgb(0xFF, 0x33, 0x44);
    custom[4] = Rgb(0x10, 0x20, 0xAA);
    custom[12] = Rgb(0x30, 0x60, 0xFF);
    term.set_palette(custom);

    let mut parser = vte::Parser::new();
    // 1;31 and 31;1 must produce identical bold + bright red fg.
    parser.advance(
        &mut term,
        b"\x1b[1;31mA\x1b[0m\x1b[31;1mB\x1b[22mC\x1b[2;3;4;8;9mD\x1b[4:3mE\x1b[4:0;23;28;29mF\x1b[38;5;4;48;5;12mG",
    );

    let row = term.visible_row(0);
    assert_eq!(row[0].ch, 'A');
    assert_eq!(row[0].fg, custom[9]);
    assert!(row[0].is_bold());

    assert_eq!(row[1].ch, 'B');
    assert_eq!(row[1].fg, custom[9]);
    assert!(row[1].is_bold());

    // 22 clears bold and dim -> returns to normal ANSI 1
    assert_eq!(row[2].ch, 'C');
    assert_eq!(row[2].fg, custom[1]);
    assert!(!row[2].is_bold());
    assert!(!row[2].is_dim());

    // 2;3;4;8;9 -> dim, italic, underline, hidden, strikethrough
    assert_eq!(row[3].ch, 'D');
    assert!(row[3].is_dim());
    assert!(row[3].is_italic());
    assert!(row[3].is_underline());
    assert!(!row[3].is_undercurl());
    assert!(row[3].is_hidden());
    assert!(row[3].is_strikethrough());

    // 4:3 -> undercurl replaces underline
    assert_eq!(row[4].ch, 'E');
    assert!(row[4].is_undercurl());
    assert!(!row[4].is_underline());

    // 4:0;23;28;29 clears undercurl, italic, hidden, strikethrough
    assert_eq!(row[5].ch, 'F');
    assert!(!row[5].is_undercurl());
    assert!(!row[5].is_underline());
    assert!(!row[5].is_italic());
    assert!(!row[5].is_hidden());
    assert!(!row[5].is_strikethrough());

    // 38;5;4 and 48;5;12 use custom palette
    assert_eq!(row[6].ch, 'G');
    assert_eq!(row[6].fg, custom[4]);
    assert_eq!(row[6].bg, custom[12]);
}

#[test]
fn unicode_wide_combining_wrap_overwrite_and_selection() {
    let mut term = Terminal::new(5, 4);
    let mut parser = vte::Parser::new();

    // Combining accent is zero-width and does not advance cursor.
    parser.advance(&mut term, "e\u{0301}ab".as_bytes());
    assert_eq!(term.cursor_x, 3);
    assert_eq!(term.visible_row(0)[0].ch, 'e');
    assert_eq!(term.visible_row(0)[1].ch, 'a');
    assert_eq!(term.visible_row(0)[2].ch, 'b');

    // Wide char at col 4 (last column) forces soft wrap to row 1.
    parser.advance(&mut term, "c中!".as_bytes());
    assert!(term.visible_row(0)[4].is_wrapped());
    assert!(term.visible_row(0)[4].is_wide_spacer());
    assert_eq!(term.visible_row(1)[0].ch, '中');
    assert!(term.visible_row(1)[0].is_wide());
    assert!(term.visible_row(1)[1].is_wide_spacer());
    assert_eq!(term.visible_row(1)[2].ch, '!');

    // Selecting across wrapped rows 0..=1 omits `\n` and skips spacers.
    term.set_selection(Some(Selection::range(
        GridPoint { abs_row: 0, col: 0 },
        GridPoint { abs_row: 1, col: 2 },
    )));
    assert_eq!(term.selected_text().as_deref(), Some("eabc中!"));

    // Overwriting right spacer of wide char blanks lead cell (no orphan wide).
    parser.advance(&mut term, b"\x1b[2;2HX");
    assert_eq!(term.visible_row(1)[0].ch, ' ');
    assert!(!term.visible_row(1)[0].is_wide());
    assert_eq!(term.visible_row(1)[1].ch, 'X');
    assert!(!term.visible_row(1)[1].is_wide_spacer());

    // Write wide char again, then overwrite left lead -> blanks spacer.
    parser.advance(&mut term, "\x1b[2;1H漢\x1b[2;1HY".as_bytes());
    assert_eq!(term.visible_row(1)[0].ch, 'Y');
    assert!(!term.visible_row(1)[0].is_wide());
    assert_eq!(term.visible_row(1)[1].ch, ' ');
    assert!(!term.visible_row(1)[1].is_wide_spacer());
}

#[test]
fn soft_wrap_vs_hard_newline_copy() {
    let mut term = Terminal::new(6, 4);
    let mut parser = vte::Parser::new();

    // Soft-wrapped URL across rows 0 and 1, then hard newline to row 2.
    parser.advance(&mut term, b"abcdefghij\r\nnext");
    assert!(term.visible_row(0)[5].is_wrapped());
    assert!(!term.visible_row(1)[5].is_wrapped());

    term.set_selection(Some(Selection::range(
        GridPoint { abs_row: 0, col: 0 },
        GridPoint { abs_row: 2, col: 3 },
    )));
    assert_eq!(term.selected_text().as_deref(), Some("abcdefghij\nnext"));
}

#[test]
fn decscusr_mouse_modes_dec_modes_and_decrqm() {
    let mut term = Terminal::new(10, 6);
    let mut parser = vte::Parser::new();

    // Default cursor shape & DECSCUSR
    term.set_default_cursor_shape(CursorShape::Beam);
    assert_eq!(term.cursor_shape, CursorShape::Beam);
    parser.advance(&mut term, b"\x1b[2 q");
    assert_eq!(term.cursor_shape, CursorShape::Block);
    parser.advance(&mut term, b"\x1b[4 q");
    assert_eq!(term.cursor_shape, CursorShape::Underline);
    parser.advance(&mut term, b"\x1b[5 q");
    assert_eq!(term.cursor_shape, CursorShape::Beam);
    parser.advance(&mut term, b"\x1b[1 q\x1b[0 q");
    assert_eq!(term.cursor_shape, CursorShape::Beam);

    // Distinct mouse modes (?1000, ?1002, ?1003) & synced mouse_reporting
    parser.advance(&mut term, b"\x1b[?1000h");
    assert_eq!(term.mouse_mode, MouseMode::Normal);
    assert!(term.mouse_reporting);
    parser.advance(&mut term, b"\x1b[?1002h");
    assert_eq!(term.mouse_mode, MouseMode::ButtonMotion);
    assert!(term.mouse_reporting);
    parser.advance(&mut term, b"\x1b[?1003h");
    assert_eq!(term.mouse_mode, MouseMode::AnyMotion);
    assert!(term.mouse_reporting);
    parser.advance(&mut term, b"\x1b[?1003l");
    assert_eq!(term.mouse_mode, MouseMode::None);
    assert!(!term.mouse_reporting);

    // ?2026 sync update, ?1004 focus reporting, ?7 DECAWM, ?6 DECOM + DECRQM
    parser.advance(&mut term, b"\x1b[?2026h\x1b[?1004h\x1b[?7l");
    assert!(term.sync_update);
    assert!(term.focus_reporting);
    assert!(!term.auto_wrap);

    // With DECAWM off, printing past last column overwrites last column without wrapping.
    parser.advance(&mut term, b"\x1b[1;1H1234567890XYZ");
    assert_eq!(term.cursor_y, 0);
    assert_eq!(term.cursor_x, 9);
    assert_eq!(term.visible_row(0)[9].ch, 'Z');

    // DECOM (?6) constrains CUP & DSR 6 to scroll region [2..5] (1-based)
    parser.advance(&mut term, b"\x1b[2;5r\x1b[?6h");
    assert!(term.origin_mode);
    assert_eq!((term.cursor_x, term.cursor_y), (0, 1));
    parser.advance(&mut term, b"\x1b[99;1H");
    assert_eq!(term.cursor_y, 4); // clamped to scroll_bottom (row index 4)
    term.pending_reply.clear();
    parser.advance(&mut term, b"\x1b[6n");
    assert_eq!(term.pending_reply, b"\x1b[4;1R");

    // DECRQM for ?6, ?7, ?1004, ?2026
    term.pending_reply.clear();
    parser.advance(
        &mut term,
        b"\x1b[?6$p\x1b[?7$p\x1b[?1004$p\x1b[?2026$p\x1b[?2026l\x1b[?2026$p",
    );
    assert_eq!(
        String::from_utf8_lossy(&term.pending_reply),
        "\x1b[?6;1$y\x1b[?7;2$y\x1b[?1004;1$y\x1b[?2026;1$y\x1b[?2026;2$y"
    );
}

#[test]
fn osc_color_queries_osc52_write_only_bel_and_dec_special_graphics() {
    let fg = Rgb(0x12, 0x34, 0x56);
    let bg = Rgb(0xaa, 0xbb, 0xcc);
    let mut term = Terminal::with_config(20, 4, fg, bg, 10);
    let mut custom = ANSI_16;
    custom[2] = Rgb(0x01, 0x23, 0x45);
    term.set_palette(custom);
    let mut parser = vte::Parser::new();

    // OSC 10, 11, 4 queries
    parser.advance(
        &mut term,
        b"\x1b]10;?\x07\x1b]11;?\x1b\\\x1b]4;2;?\x1b\\",
    );
    assert_eq!(
        String::from_utf8_lossy(&term.pending_reply),
        "\x1b]10;rgb:1212/3434/5656\x1b\\\x1b]11;rgb:aaaa/bbbb/cccc\x1b\\\x1b]4;2;rgb:0101/2323/4545\x1b\\"
    );

    // OSC 52 is disabled by default; opt-in enables write-only clipboard, `?` query is ignored.
    term.pending_reply.clear();
    assert!(!term.osc52_enabled);
    parser.advance(&mut term, b"\x1b]52;c;aGVsbG8gd29ybGQ=\x1b\\");
    assert_eq!(term.take_pending_clipboard(), None);

    term.set_osc52_enabled(true);
    parser.advance(&mut term, b"\x1b]52;c;aGVsbG8gd29ybGQ=\x1b\\");
    assert_eq!(term.take_pending_clipboard().as_deref(), Some("hello world"));
    assert_eq!(term.take_pending_clipboard(), None);

    parser.advance(&mut term, b"\x1b]52;c;?\x1b\\");
    assert!(term.pending_reply.is_empty());
    assert_eq!(term.pending_clipboard, None);

    // Invalid base64 is ignored
    parser.advance(&mut term, b"\x1b]52;c;***invalid***\x1b\\");
    assert_eq!(term.pending_clipboard, None);

    // BEL (0x07)
    assert!(!term.take_bell());
    parser.advance(&mut term, b"\x07");
    assert!(term.bell_rung);
    assert!(term.take_bell());
    assert!(!term.take_bell());

    // DEC Special Graphics via G0 (`ESC ( 0` / `ESC ( B`) and G1 (`ESC ) 0` + SO/SI)
    parser.advance(&mut term, b"\x1b(0lqqk\x1b(BA\x1b)0\x0exmjn\x0fB");
    assert_eq!(row_text(term.visible_row(0)), "┌──┐A│└┘┼B");
}

#[test]
fn dirty_row_tracking_marks_exact_rows_and_falls_back_above_256() {
    let mut term = Terminal::new(10, 6);
    let mut parser = vte::Parser::new();

    // Fresh terminal starts all-dirty.
    assert!(term.is_all_dirty());
    let init = term.take_dirty_state();
    assert!(init.all);
    assert!(term.take_dirty_state().is_empty());

    // Printing on row 0 marks only row 0 dirty.
    parser.advance(&mut term, b"hi");
    let d1 = term.take_dirty_state();
    assert!(!d1.all);
    assert!(d1.is_row_dirty(0));
    assert!(!d1.is_row_dirty(1));
    assert!(!d1.is_row_dirty(2));

    // Moving cursor from row 0 to row 3 marks rows 0 and 3 dirty.
    parser.advance(&mut term, b"\x1b[4;1H");
    let d2 = term.take_dirty_state();
    assert!(!d2.all);
    assert!(d2.is_row_dirty(0));
    assert!(!d2.is_row_dirty(1));
    assert!(d2.is_row_dirty(3));

    // Full-screen clear marks all dirty.
    parser.advance(&mut term, b"\x1b[2J");
    let d3 = term.take_dirty_state();
    assert!(d3.all);

    // >256 rows falls back to `all = true`.
    let mut tall = Terminal::new(10, 260);
    let _ = tall.take_dirty_state();
    tall.mark_row_dirty(5);
    assert!(tall.take_dirty_state().all);
}

#[test]
fn grid_dimensions_clamp_safely_in_with_config_and_resize() {
    let huge = Terminal::with_config(100_000, 100_000, DEFAULT_FG, DEFAULT_BG, 10);
    assert_eq!(huge.cols, MAX_COLS);
    assert_eq!(huge.rows, MAX_ROWS);
    assert_eq!(huge.cells.len(), MAX_COLS * MAX_ROWS);

    let tiny = Terminal::with_config(0, 0, DEFAULT_FG, DEFAULT_BG, 10);
    assert_eq!(tiny.cols, 2);
    assert_eq!(tiny.rows, 1);
    assert_eq!(tiny.cells.len(), 2);

    let mut term = Terminal::new(80, 24);
    term.resize(100_000, 100_000);
    assert_eq!(term.cols, MAX_COLS);
    assert_eq!(term.rows, MAX_ROWS);
    assert_eq!(term.cells.len(), MAX_COLS * MAX_ROWS);

    term.resize(usize::MAX, usize::MAX);
    assert_eq!(term.cols, MAX_COLS);
    assert_eq!(term.rows, MAX_ROWS);
    assert_eq!(term.cells.len(), MAX_COLS * MAX_ROWS);

    term.resize(0, 0);
    assert_eq!(term.cols, 2);
    assert_eq!(term.rows, 1);
    assert_eq!(term.cells.len(), 2);
}

fn encode_base64_test(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0F) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn assert_wide_invariants(row: &[Cell]) {
    for (i, cell) in row.iter().enumerate() {
        if cell.is_wide() {
            assert!(
                i + 1 < row.len() && row[i + 1].is_wide_spacer(),
                "orphaned wide lead cell at col {i}: {row:?}"
            );
        }
        if cell.is_wide_spacer() && !cell.is_wrapped() {
            assert!(
                i > 0 && row[i - 1].is_wide(),
                "orphaned wide spacer cell at col {i}: {row:?}"
            );
        }
    }
}

#[test]
fn esc_c_ris_resets_in_place_without_reallocating_cells() {
    let fg = Rgb(0x11, 0x22, 0x33);
    let bg = Rgb(0x44, 0x55, 0x66);
    let mut custom_palette = ANSI_16;
    custom_palette[1] = Rgb(0xAA, 0xBB, 0xCC);
    let cursor_rgb = Some(Rgb(0xFE, 0xDC, 0xBA));

    let mut term = Terminal::with_config(12, 4, fg, bg, 16);
    term.set_palette(custom_palette);
    term.set_cursor_color(cursor_rgb);
    term.set_default_cursor_shape(CursorShape::Beam);
    term.set_osc52_enabled(true);

    let mut parser = vte::Parser::new();
    // Mutate grid, scrollback, ring offset, modes, title, reply, bell, selection, charset, margins.
    parser.advance(
        &mut term,
        b"L1\r\nL2\r\nL3\r\nL4\r\nL5\x1b[2;3r\x1b[?1h\x1b[?1000h\x1b[?1004h\x1b[?1006h\x1b[?2004h\x1b[?2026h\x1b[?7l\x1b[?25l\x1b[4 q\x1b(0\x1b7\x1b]0;dirty-title\x07\x1b[6n\x07X\x1b[4b",
    );
    term.pending_clipboard = Some("stale".to_string());
    term.set_selection(Some(Selection::range(
        GridPoint { abs_row: 0, col: 0 },
        GridPoint { abs_row: 0, col: 1 },
    )));
    let _ = term.scroll_display(1);
    let _ = term.take_dirty_state();
    assert!(!term.is_all_dirty());
    assert_ne!(term.scrollback_len(), 0);
    let budget_before_ris = term.rep_budget;
    assert!(budget_before_ris < super::DEFAULT_REP_BUDGET);

    let ptr_before = term.cells.as_ptr();
    let cap_before = term.cells.capacity();

    // Perform ESC c (RIS).
    parser.advance(&mut term, b"\x1bc");

    // Zero reallocation!
    assert_eq!(term.cells.as_ptr(), ptr_before);
    assert_eq!(term.cells.capacity(), cap_before);

    // Preserved configuration & policy fields:
    assert_eq!(term.cols, 12);
    assert_eq!(term.rows, 4);
    assert_eq!(term.default_fg, fg);
    assert_eq!(term.default_bg, bg);
    assert_eq!(term.palette, custom_palette);
    assert_eq!(term.cursor_color, cursor_rgb);
    assert_eq!(term.default_cursor_shape, CursorShape::Beam);
    assert_eq!(term.cursor_shape, CursorShape::Beam);
    assert_eq!(term.max_scrollback, 16);
    assert!(term.osc52_enabled);
    // RIS must NOT reset rep_budget (prevents bypassing per-batch REP DoS budget).
    assert_eq!(term.rep_budget, budget_before_ris);

    // Reset session & grid state:
    assert_eq!(term.scrollback_len(), 0);
    assert!(!term.is_alt_screen());
    assert_eq!(term.grid_top, 0);
    assert_eq!(term.display_offset, 0);
    assert_eq!((term.cursor_x, term.cursor_y), (0, 0));
    assert!(term.cursor_visible);
    assert!(!term.app_cursor_keys);
    assert!(!term.bracketed_paste);
    assert_eq!(term.mouse_mode, MouseMode::None);
    assert!(!term.mouse_reporting);
    assert!(!term.sgr_mouse);
    assert!(!term.sync_update);
    assert!(!term.focus_reporting);
    assert!(term.auto_wrap);
    assert!(!term.origin_mode);
    assert_eq!(term.osc_title, None);
    assert!(term.pending_reply.is_empty());
    assert_eq!(term.pending_clipboard, None);
    assert!(!term.bell_rung);
    assert_eq!(term.selection, None);
    assert_eq!(term.last_char, None);
    assert!(term.is_all_dirty());
    assert!(term.cells.iter().all(|c| *c == Cell::empty(fg, bg)));

    // Charset reset to ASCII (so 'q' prints 'q', not '─') and REP has no last_char.
    parser.advance(&mut term, b"\x1b[3bq");
    assert_eq!(row_text(term.visible_row(0)), "q");

    // ESC c inside alt screen also leaves alt screen without reallocating active cells buffer.
    parser.advance(&mut term, b"\x1b[?1049hALT");
    assert!(term.is_alt_screen());
    let alt_ptr = term.cells.as_ptr();
    parser.advance(&mut term, b"\x1bc");
    assert!(!term.is_alt_screen());
    assert_eq!(term.cells.as_ptr(), alt_ptr);
    assert_eq!(row_text(term.visible_row(0)), "");
}

#[test]
fn csi_b_rep_enforces_per_sequence_and_per_batch_budget() {
    // Small grid: cols = 8, rows = 20 -> per-sequence cap is max(cols * rows, 4096) = 4096.
    let mut term = Terminal::new(8, 20);
    let mut parser = vte::Parser::new();

    let budget_before = term.grid_op_budget;
    parser.advance(&mut term, b"X\x1b[9999b");
    // 1 initial 'X' + 4096 repeated 'X's -> rep_budget decremented by 4096, grid_op_budget charged.
    assert_eq!(term.rep_budget, super::DEFAULT_REP_BUDGET - 4096);
    assert!(term.grid_op_budget < budget_before);
    assert_eq!(row_text(term.visible_row(0)), "XXXXXXXX");
    assert_eq!(row_text(term.visible_row(19)), "X");

    // Large grid: 100 x 60 = 6000 > 4096 -> single REP can fill the entire grid.
    let mut big = Terminal::new(100, 60);
    parser.advance(&mut big, b"A\x1b[5999b");
    assert_eq!(big.rep_budget, super::DEFAULT_REP_BUDGET - 5999);
    assert_eq!(row_text(big.visible_row(59)).len(), 100);

    // Per-batch rep_budget (65_536): 16 repeats of 4096 = exactly 65_536 characters.
    let mut wide_term = Terminal::new(256, 4);
    let flood = b"A\x1b[9999b".repeat(16);
    parser.advance(&mut wide_term, &flood);
    assert_eq!(wide_term.rep_budget, 0);

    // With budget exhausted, CSI b prints 0 additional repetitions.
    parser.advance(&mut wide_term, b"\x1b[2J\x1b[HB\x1b[5b");
    assert_eq!(row_text(wide_term.visible_row(0)), "B");

    // After reset_read_budget(), CSI b works again.
    wide_term.reset_read_budget();
    assert_eq!(wide_term.rep_budget, super::DEFAULT_REP_BUDGET);
    parser.advance(&mut wide_term, b"\x1b[2J\x1b[HC\x1b[3b");
    assert_eq!(row_text(wide_term.visible_row(0)), "CCCC");
}

#[test]
fn osc52_hardening_toggle_target_utf8_sanitization_and_strict_base64() {
    let mut term = Terminal::new(20, 4);
    let mut parser = vte::Parser::new();

    // Disabled by default: OSC 52 writes are rejected until explicitly enabled.
    assert!(!term.osc52_enabled);
    parser.advance(&mut term, b"\x1b]52;c;aGVsbG8=\x1b\\");
    assert_eq!(term.take_pending_clipboard(), None);
    parser.advance(&mut term, b"\x1b]52;;aGk=\x1b\\");
    assert_eq!(term.take_pending_clipboard(), None);

    // Once opted in, both target `c` and empty target `""` are accepted.
    term.set_osc52_enabled(true);
    assert!(term.osc52_enabled);
    parser.advance(&mut term, b"\x1b]52;;aGk=\x1b\\");
    assert_eq!(term.take_pending_clipboard().as_deref(), Some("hi"));

    // Toggle off blocks OSC 52 completely.
    term.set_osc52_enabled(false);
    parser.advance(&mut term, b"\x1b]52;c;aGVsbG8=\x1b\\");
    assert_eq!(term.take_pending_clipboard(), None);
    term.set_osc52_enabled(true);

    // Reject non-`c`/non-empty targets (`p`, `s`, `0`) and wrong param count (`params.len() != 3`).
    parser.advance(&mut term, b"\x1b]52;p;aGVsbG8=\x1b\\");
    assert_eq!(term.take_pending_clipboard(), None);
    parser.advance(&mut term, b"\x1b]52;s;aGVsbG8=\x1b\\");
    assert_eq!(term.take_pending_clipboard(), None);
    parser.advance(&mut term, b"\x1b]52;c\x1b\\");
    assert_eq!(term.take_pending_clipboard(), None);
    parser.advance(&mut term, b"\x1b]52;c;aGVsbG8=;extra\x1b\\");
    assert_eq!(term.take_pending_clipboard(), None);

    // Strict Base64 rejections via OSC 52: bare `=`, `====`, `YQ=`, `YQ===`, non-zero pad bits.
    for bad in [b"=" as &[u8], b"====", b"YQ=", b"YQ===", b"YR==", b"aGl="] {
        let mut seq = b"\x1b]52;c;".to_vec();
        seq.extend_from_slice(bad);
        seq.extend_from_slice(b"\x1b\\");
        parser.advance(&mut term, &seq);
        assert_eq!(
            term.take_pending_clipboard(),
            None,
            "strict base64 must reject {:?}",
            String::from_utf8_lossy(bad)
        );
    }

    // Reject invalid UTF-8 byte `0xFF` (`b"/w=="`) and incomplete UTF-8 below cap (`[0xE2, 0x80]`).
    parser.advance(&mut term, b"\x1b]52;c;/w==\x1b\\");
    assert_eq!(term.take_pending_clipboard(), None);
    let incomplete_small = encode_base64_test(&[0xE2, 0x80]);
    parser.advance(&mut term, format!("\x1b]52;c;{incomplete_small}\x1b\\").as_bytes());
    assert_eq!(term.take_pending_clipboard(), None);

    // At the 128 KiB cap: invalid `0xFF` in the final byte MUST be rejected (`error_len().is_some()`).
    let mut bad_tail = vec![b'a'; 128 * 1024 - 1];
    bad_tail.push(0xFF);
    let bad_tail_b64 = encode_base64_test(&bad_tail);
    parser.advance(&mut term, format!("\x1b]52;c;{bad_tail_b64}\x1b\\").as_bytes());
    assert_eq!(term.take_pending_clipboard(), None);

    // At the 128 KiB cap: a valid multi-byte UTF-8 char (`€`, 3 bytes) split across the cap
    // (`error_len().is_none()`) is trimmed cleanly to the valid prefix.
    let mut split_utf8 = vec![b'a'; 128 * 1024 - 1];
    split_utf8.extend_from_slice("€".as_bytes());
    let split_utf8_b64 = encode_base64_test(&split_utf8);
    parser.advance(&mut term, format!("\x1b]52;c;{split_utf8_b64}\x1b\\").as_bytes());
    let truncated = term.take_pending_clipboard();
    assert_eq!(truncated.as_ref().map(|s| s.len()), Some(128 * 1024 - 1));
    assert!(truncated.as_deref().is_some_and(|s| s.bytes().all(|b| b == b'a')));

    // Control, NUL, ESC, C1, DEL, and Unicode Bidi overrides are stripped; `\n`, `\r`, `\t` kept.
    let dirty = concat!(
        "safe\0text\x1b[31mred\x07\x7f\u{009B}201~",
        "\u{061C}\u{200E}\u{200F}\u{202A}\u{202E}\u{2066}\u{2069}",
        "ok\tline1\r\nline2"
    );
    let dirty_b64 = encode_base64_test(dirty.as_bytes());
    parser.advance(&mut term, format!("\x1b]52;c;{dirty_b64}\x1b\\").as_bytes());
    assert_eq!(
        term.take_pending_clipboard().as_deref(),
        Some("safetext[31mred201~ok\tline1\r\nline2")
    );
}

#[test]
fn adjacent_vt_guards_da1_and_wide_char_dch_ich() {
    let mut term = Terminal::new(8, 4);
    let mut parser = vte::Parser::new();

    // DA1 requires Ps == 0 or omitted; non-zero Ps is ignored.
    parser.advance(&mut term, b"\x1b[1c\x1b[99c");
    assert!(term.pending_reply.is_empty());
    parser.advance(&mut term, b"\x1b[c");
    assert_eq!(term.pending_reply, b"\x1b[?62;22c");
    term.pending_reply.clear();
    parser.advance(&mut term, b"\x1b[0c");
    assert_eq!(term.pending_reply, b"\x1b[?62;22c");

    // CSI P (DCH): deleting across a wide char boundary must leave zero orphan leads or spacers.
    // Row 0: [中(0), S(1), a(2), 漢(3), S(4), b(5), ' '(6), ' '(7)]
    parser.advance(&mut term, "中a漢b".as_bytes());
    assert_wide_invariants(term.visible_row(0));

    // Delete 2 chars at col 2 (`a` and lead `漢`): col 4 (`S`) shifts into col 2 and MUST be blanked.
    parser.advance(&mut term, b"\x1b[1;3H\x1b[2P");
    assert_wide_invariants(term.visible_row(0));
    assert_eq!(term.visible_row(0)[0].ch, '中');
    assert!(term.visible_row(0)[1].is_wide_spacer());
    assert_eq!(term.visible_row(0)[2].ch, ' ');
    assert!(!term.visible_row(0)[2].is_wide_spacer());
    assert_eq!(term.visible_row(0)[3].ch, 'b');

    // Delete 1 char at col 1 (spacer of `中`): lead `中` at col 0 MUST be blanked.
    parser.advance(&mut term, b"\x1b[1;2H\x1b[1P");
    assert_wide_invariants(term.visible_row(0));
    assert_eq!(term.visible_row(0)[0].ch, ' ');
    assert!(!term.visible_row(0)[0].is_wide());

    // Delete 1 char at col 0 (lead of `語`): spacer at col 1 MUST be blanked before shifting.
    parser.advance(&mut term, "\x1b[2;1H語z\x1b[2;1H\x1b[1P".as_bytes());
    assert_wide_invariants(term.visible_row(1));
    assert_eq!(term.visible_row(1)[0].ch, ' ');
    assert!(!term.visible_row(1)[0].is_wide_spacer());
    assert_eq!(term.visible_row(1)[1].ch, 'z');

    // CSI @ (ICH): inserting at wide lead shifts the wide char intact; inserting at spacer blanks both.
    let mut ich_term = Terminal::new(6, 2);
    parser.advance(&mut ich_term, "中ab".as_bytes());
    // Insert 1 at col 0 (wide lead): `中` + spacer shift intact to cols 1..=2.
    parser.advance(&mut ich_term, b"\x1b[1;1H\x1b[1@");
    assert_wide_invariants(ich_term.visible_row(0));
    assert_eq!(ich_term.visible_row(0)[0].ch, ' ');
    assert_eq!(ich_term.visible_row(0)[1].ch, '中');
    assert!(ich_term.visible_row(0)[1].is_wide());
    assert!(ich_term.visible_row(0)[2].is_wide_spacer());
    assert_eq!(ich_term.visible_row(0)[3].ch, 'a');
    assert_eq!(ich_term.visible_row(0)[4].ch, 'b');

    // Insert 1 at col 2 (spacer of `中`): blanks both col 1 (`中`) and col 2 (`S`).
    parser.advance(&mut ich_term, b"\x1b[1;3H\x1b[1@");
    assert_wide_invariants(ich_term.visible_row(0));
    assert_eq!(ich_term.visible_row(0)[1].ch, ' ');
    assert!(!ich_term.visible_row(0)[1].is_wide());
    assert_eq!(ich_term.visible_row(0)[2].ch, ' ');
    assert!(!ich_term.visible_row(0)[2].is_wide_spacer());
    assert_eq!(ich_term.visible_row(0)[3].ch, ' ');
    assert!(!ich_term.visible_row(0)[3].is_wide_spacer());
    assert_eq!(ich_term.visible_row(0)[4].ch, 'a');

    // Insert pushing a wide char half off the right edge blanks the trailing lead cell.
    parser.advance(&mut ich_term, "\x1b[2;1H漢cd\x1b[2;1H\x1b[5@".as_bytes());
    assert_wide_invariants(ich_term.visible_row(1));
    assert_eq!(ich_term.visible_row(1)[5].ch, ' ');
    assert!(!ich_term.visible_row(1)[5].is_wide());
}

#[test]
fn grid_op_budget_exhaustion_refill_clean_ris_and_alt_cache_reuse() {
    // 1) Clean ESC c short-circuit: back-to-back RIS is O(1) and spends zero extra budget.
    let mut term = Terminal::new(64, 16); // 1024 cells
    let mut parser = vte::Parser::new();

    parser.advance(&mut term, b"dirty");
    let budget_before_ris = term.grid_op_budget;
    assert_eq!(budget_before_ris, super::DEFAULT_GRID_OP_BUDGET);
    assert!(!term.is_read_budget_exhausted());

    parser.advance(&mut term, b"\x1bc");
    let budget_after_first_ris = term.grid_op_budget;
    assert_eq!(budget_after_first_ris, budget_before_ris - term.cells.len());
    assert_eq!(term.take_osc_title_update(), Some(None));

    // 1000 back-to-back RIS sequences must spend 0 additional grid_op_budget and not re-dirty title.
    let ris_burst = b"\x1bc".repeat(1000);
    parser.advance(&mut term, &ris_burst);
    assert_eq!(term.grid_op_budget, budget_after_first_ris);
    assert_eq!(term.take_osc_title_update(), None);

    // Any grid mutation clears clean_reset so the next RIS executes and charges cells.len().
    parser.advance(&mut term, b"A\x1bc");
    assert_eq!(
        term.grid_op_budget,
        budget_after_first_ris - term.cells.len()
    );
    assert_eq!(row_text(term.visible_row(0)), "");

    // 2) alt_cells_cache pointer reuse across ?1049h / ?1049l cycles.
    parser.advance(&mut term, b"PRIMARY");
    parser.advance(&mut term, b"\x1b[?1049hALT1");
    assert!(term.is_alt_screen());
    let alt_ptr_1 = term.cells.as_ptr();
    parser.advance(&mut term, b"\x1b[?1049l");
    assert!(!term.is_alt_screen());
    assert_eq!(row_text(term.visible_row(0)), "PRIMARY");

    parser.advance(&mut term, b"\x1b[?1049h");
    assert!(term.is_alt_screen());
    assert_eq!(term.cells.as_ptr(), alt_ptr_1);
    // Reused alt buffer must be freshly cleared.
    assert_eq!(row_text(term.visible_row(0)), "");
    parser.advance(&mut term, b"\x1b[?1049l");

    // 3) grid_op_budget exhaustion & refill across bulk ops (CSI 2J, scroll, alt screen, ESC c).
    // 1024 * 512 = 524_288 cells per full-grid op; 8_388_608 / 524_288 = 16 ops exhaust budget.
    let mut big = Terminal::new(MAX_COLS, MAX_ROWS);
    parser.advance(&mut big, b"KEEP");
    let erase_burst = b"\x1b[2J".repeat(16);
    parser.advance(&mut big, &erase_burst);
    assert!(big.is_read_budget_exhausted());
    assert_eq!(big.grid_op_budget, 0);

    // While exhausted, bulk ops (CSI 2J, CSI S, ?1049h, ESC c) are skipped without mutating grid.
    parser.advance(&mut big, b"\x1b[HSTAY");
    parser.advance(&mut big, b"\x1b[2J\x1b[5S\x1b[5T\x1b[?1049h\x1bc");
    assert!(!big.is_alt_screen());
    assert_eq!(row_text(big.visible_row(0)), "STAY");

    // reset_read_budget() refills both grid_op_budget and rep_budget.
    big.rep_budget = 0;
    big.reset_read_budget();
    assert!(!big.is_read_budget_exhausted());
    assert_eq!(big.grid_op_budget, super::DEFAULT_GRID_OP_BUDGET);
    assert_eq!(big.rep_budget, super::DEFAULT_REP_BUDGET);

    // Bulk ops resume working after refill.
    parser.advance(&mut big, b"\x1b[2J");
    assert_eq!(row_text(big.visible_row(0)), "");
}

#[test]
fn dch_and_ich_preserve_cols_minus_2_and_strip_wrap_on_right_margin_wrap_spacer() {
    let mut parser = vte::Parser::new();

    // Case 1: CSI P (DCH) at cols - 1 on right-margin wrap-spacer must NOT blank cols - 2 ('d').
    let mut term = Terminal::new(5, 3);
    parser.advance(&mut term, "abcd中".as_bytes());
    assert!(term.visible_row(0)[4].is_wide_spacer());
    assert!(term.visible_row(0)[4].is_wrapped());
    assert_eq!(term.visible_row(0)[3].ch, 'd');

    parser.advance(&mut term, b"\x1b[1;5H\x1b[1P");
    assert_wide_invariants(term.visible_row(0));
    assert_eq!(row_text(term.visible_row(0)), "abcd");
    assert_eq!(term.visible_row(0)[3].ch, 'd');
    assert!(!term.visible_row(0)[4].is_wide_spacer());

    // Case 2: CSI @ (ICH) at cols - 1 on right-margin wrap-spacer must NOT blank cols - 2 ('d').
    let mut term = Terminal::new(5, 3);
    parser.advance(&mut term, "abcd中".as_bytes());
    assert!(term.visible_row(0)[4].is_wide_spacer());
    parser.advance(&mut term, b"\x1b[1;5H\x1b[1@");
    assert_wide_invariants(term.visible_row(0));
    assert_eq!(row_text(term.visible_row(0)), "abcd");
    assert_eq!(term.visible_row(0)[3].ch, 'd');
    assert!(!term.visible_row(0)[4].is_wide_spacer());

    // Case 3: CSI P (DCH) in interior of row with right-margin wrap-spacer must NOT shift
    // wrap-spacer or CELL_WRAP inward.
    let mut term = Terminal::new(5, 3);
    parser.advance(&mut term, "abcd中".as_bytes());
    parser.advance(&mut term, b"\x1b[1;2H\x1b[1P");
    assert_wide_invariants(term.visible_row(0));
    assert_eq!(row_text(term.visible_row(0)), "acd");
    for (col, cell) in term.visible_row(0).iter().enumerate() {
        assert!(!cell.is_wrapped(), "unexpected CELL_WRAP at col {col}");
        assert!(!cell.is_wide_spacer(), "unexpected orphan spacer at col {col}");
    }

    // Case 4: CSI P (DCH) on regular soft-wrapped row must strip CELL_WRAP before shifting left.
    let mut term = Terminal::new(5, 3);
    parser.advance(&mut term, b"abcdeF");
    assert!(term.visible_row(0)[4].is_wrapped());
    parser.advance(&mut term, b"\x1b[1;2H\x1b[1P");
    assert_eq!(row_text(term.visible_row(0)), "acde");
    for (col, cell) in term.visible_row(0).iter().enumerate() {
        assert!(
            !cell.is_wrapped(),
            "CELL_WRAP must not shift inward to col {col}"
        );
    }
}

#[test]
fn scroll_display_isize_min_does_not_overflow_and_osc_title_updates_propagate_resets() {
    // L1: scroll_display(isize::MIN) must not panic in debug mode and must clamp to 0.
    let mut term = Terminal::with_config(12, 3, DEFAULT_FG, DEFAULT_BG, 10);
    let mut parser = vte::Parser::new();
    parser.advance(&mut term, b"L1\r\nL2\r\nL3\r\nL4\r\nL5");
    assert!(term.scroll_display(2));
    assert_eq!(term.display_offset, 2);
    assert!(term.scroll_display(isize::MIN));
    assert_eq!(term.display_offset, 0);
    assert!(!term.scroll_display(isize::MIN));

    // L3: take_osc_title_update distinguishes unchanged (None), set (Some(Some(_))),
    // and cleared via empty OSC 0/2 or ESC c (Some(None)).
    let mut title_term = Terminal::new(20, 4);
    assert_eq!(title_term.take_osc_title_update(), None);

    parser.advance(&mut title_term, b"\x1b]0;shell\x07");
    assert_eq!(
        title_term.take_osc_title_update(),
        Some(Some("shell".to_string()))
    );
    assert_eq!(title_term.take_osc_title_update(), None);

    // Empty OSC 0 clears title and reports Some(None).
    parser.advance(&mut title_term, b"\x1b]0;\x07");
    assert_eq!(title_term.osc_title, None);
    assert_eq!(title_term.take_osc_title_update(), Some(None));
    assert_eq!(title_term.take_osc_title_update(), None);

    // Set via OSC 2, then clear via whitespace-only OSC 2.
    parser.advance(&mut title_term, b"\x1b]2;editor\x1b\\");
    assert_eq!(
        title_term.take_osc_title_update(),
        Some(Some("editor".to_string()))
    );
    parser.advance(&mut title_term, b"\x1b]2;   \x1b\\");
    assert_eq!(title_term.osc_title, None);
    assert_eq!(title_term.take_osc_title_update(), Some(None));
    assert_eq!(title_term.take_osc_title_update(), None);

    // Set via OSC 0, then reset via ESC c -> reports Some(None).
    parser.advance(&mut title_term, b"\x1b]0;before-ris\x07");
    assert_eq!(
        title_term.take_osc_title_update(),
        Some(Some("before-ris".to_string()))
    );
    parser.advance(&mut title_term, b"\x1bc");
    assert_eq!(title_term.osc_title, None);
    assert_eq!(title_term.take_osc_title_update(), Some(None));
    assert_eq!(title_term.take_osc_title_update(), None);
}

#[test]
fn partial_region_scroll_charges_full_region_and_ring_flatten_budget() {
    let mut parser = vte::Parser::new();

    // Small grid for exact accounting checks (20x10 = 200 cells).
    let mut term = Terminal::new(20, 10);

    // 1) Full-screen scroll_up / scroll_down still charges count * cols.
    let before = term.grid_op_budget;
    parser.advance(&mut term, b"\x1b[2S");
    assert_eq!(before - term.grid_op_budget, 2 * 20);
    assert_ne!(term.grid_top, 0);

    let before = term.grid_op_budget;
    parser.advance(&mut term, b"\x1b[1T");
    assert_eq!(before - term.grid_op_budget, 20);
    assert_ne!(term.grid_top, 0);

    // 2) Partial-region scroll_up with rotated ring (grid_top != 0) charges region_rows * cols + cells.len().
    // Region rows 2..=9 (8 rows) -> 8 * 20 + 200 = 360.
    parser.advance(&mut term, b"\x1b[2;9r");
    let before = term.grid_op_budget;
    parser.advance(&mut term, b"\x1b[1S");
    assert_eq!(before - term.grid_op_budget, 8 * 20 + 200);
    assert_eq!(term.grid_top, 0);

    // Next partial-region scroll_up (grid_top == 0) charges region_rows * cols (8 * 20 = 160).
    let before = term.grid_op_budget;
    parser.advance(&mut term, b"\x1b[1S");
    assert_eq!(before - term.grid_op_budget, 8 * 20);

    // Partial-region scroll_down with grid_top == 0 charges region_rows * cols (160).
    let before = term.grid_op_budget;
    parser.advance(&mut term, b"\x1b[1T");
    assert_eq!(before - term.grid_op_budget, 8 * 20);

    // Rotate ring again, then partial-region scroll_down (grid_top != 0) charges region_rows * cols + cells.len().
    parser.advance(&mut term, b"\x1b[r\x1b[1S");
    assert_ne!(term.grid_top, 0);
    parser.advance(&mut term, b"\x1b[2;9r");
    let before = term.grid_op_budget;
    parser.advance(&mut term, b"\x1b[1T");
    assert_eq!(before - term.grid_op_budget, 8 * 20 + 200);
    assert_eq!(term.grid_top, 0);

    // 3) DoS regression: on MAX_COLS x MAX_ROWS (1024x512) with partial scroll region 1..511,
    // 17 newlines exhaust DEFAULT_GRID_OP_BUDGET (17 * 511 * 1024 > 8 Mi) and halt scrolling.
    let mut big = Terminal::new(MAX_COLS, MAX_ROWS);
    parser.advance(&mut big, b"\x1b[1;511r\x1b[511;1H");
    let newlines = vec![b'\n'; 17];
    parser.advance(&mut big, &newlines);
    assert!(big.is_read_budget_exhausted());
    assert_eq!(big.grid_op_budget, 0);

    // Further partial-region scroll_up/scroll_down is skipped while budget is exhausted.
    parser.advance(&mut big, b"\x1b[1;1HKEEP_TOP\x1b[511;1H");
    parser.advance(&mut big, b"\n\x1b[1S\x1b[1T");
    assert_eq!(row_text(big.visible_row(0)), "KEEP_TOP");
}

#[test]
fn row_bulk_ops_k_x_p_at_consume_grid_budget_and_stop_when_exhausted() {
    let mut term = Terminal::new(100, 4);
    let mut parser = vte::Parser::new();

    // Place cursor at col 20 (1-based col 21).
    parser.advance(&mut term, b"\x1b[1;21H");
    assert_eq!(term.cursor_x, 20);

    // CSI 0K charges cols - cx = 80.
    let before = term.grid_op_budget;
    parser.advance(&mut term, b"\x1b[0K");
    assert_eq!(before - term.grid_op_budget, 80);

    // CSI 1K charges cx + 1 = 21.
    let before = term.grid_op_budget;
    parser.advance(&mut term, b"\x1b[1K");
    assert_eq!(before - term.grid_op_budget, 21);

    // CSI 2K charges cols = 100.
    let before = term.grid_op_budget;
    parser.advance(&mut term, b"\x1b[2K");
    assert_eq!(before - term.grid_op_budget, 100);

    // Unknown CSI K mode charges 0.
    let before = term.grid_op_budget;
    parser.advance(&mut term, b"\x1b[9K");
    assert_eq!(before - term.grid_op_budget, 0);

    // CSI 15X charges end - cx = 15; CSI 999X clamps to cols - cx = 80.
    let before = term.grid_op_budget;
    parser.advance(&mut term, b"\x1b[15X");
    assert_eq!(before - term.grid_op_budget, 15);
    let before = term.grid_op_budget;
    parser.advance(&mut term, b"\x1b[999X");
    assert_eq!(before - term.grid_op_budget, 80);

    // CSI P and CSI @ charge cols - cx = 80.
    let before = term.grid_op_budget;
    parser.advance(&mut term, b"\x1b[1P");
    assert_eq!(before - term.grid_op_budget, 80);
    let before = term.grid_op_budget;
    parser.advance(&mut term, b"\x1b[1@");
    assert_eq!(before - term.grid_op_budget, 80);

    // Exhaust budget on MAX_COLS grid with repeated CSI P at col 0 (8192 * 1024 == 8 Mi).
    let mut wide = Terminal::new(MAX_COLS, 2);
    let burst = b"\x1b[P".repeat(super::DEFAULT_GRID_OP_BUDGET / MAX_COLS);
    parser.advance(&mut wide, &burst);
    assert!(wide.is_read_budget_exhausted());
    assert_eq!(wide.grid_op_budget, 0);

    // With budget exhausted, CSI K, CSI X, CSI P, CSI @ must not mutate the row.
    parser.advance(&mut wide, b"\x1b[1;1HABCDEF");
    parser.advance(&mut wide, b"\x1b[1;2H\x1b[0K\x1b[1K\x1b[2K\x1b[3X\x1b[2P\x1b[2@");
    assert_eq!(row_text(wide.visible_row(0)), "ABCDEF");
}

#[test]
fn scoped_selection_dirtying_skips_plain_click_and_dirties_only_affected_rows() {
    let mut term = Terminal::with_config(16, 6, DEFAULT_FG, DEFAULT_BG, 16);
    let mut parser = vte::Parser::new();
    parser.advance(
        &mut term,
        b"hist0\r\nhist1\r\nrow0 alpha\r\nrow1 beta\r\nrow2 gamma\r\nrow3 delta\r\nrow4 eps\r\nrow5 zeta",
    );
    assert_eq!(term.scrollback_len(), 2);
    let _ = term.take_dirty_state();

    // 1) Plain click: None -> Some(empty) -> None must not dirty any row.
    let click_pt = GridPoint {
        abs_row: term.screen_to_abs_row(2),
        col: 3,
    };
    term.set_selection(Some(Selection::new(click_pt)));
    assert!(term.take_dirty_state().is_empty());

    term.set_selection(None);
    assert!(term.take_dirty_state().is_empty());

    // 2) Dragging across 1 row (screen row 2) marks ONLY row 2 dirty (not `all`).
    let r2_abs = term.screen_to_abs_row(2);
    term.set_selection(Some(Selection::range(
        GridPoint { abs_row: r2_abs, col: 0 },
        GridPoint { abs_row: r2_abs, col: 4 },
    )));
    let d1 = term.take_dirty_state();
    assert!(!d1.all);
    for r in 0..term.rows {
        assert_eq!(d1.is_row_dirty(r), r == 2, "unexpected dirty bit for row {r}");
    }

    // 3) Extending drag on the same row still marks ONLY row 2 dirty.
    term.set_selection(Some(Selection::range(
        GridPoint { abs_row: r2_abs, col: 0 },
        GridPoint { abs_row: r2_abs, col: 9 },
    )));
    let d2 = term.take_dirty_state();
    assert!(!d2.all);
    for r in 0..term.rows {
        assert_eq!(d2.is_row_dirty(r), r == 2, "unexpected dirty bit for row {r}");
    }

    // 4) Extending down to row 3 marks ONLY rows 2 and 3 dirty; shrinking back marks rows 2 and 3.
    let r3_abs = term.screen_to_abs_row(3);
    term.set_selection(Some(Selection::range(
        GridPoint { abs_row: r2_abs, col: 0 },
        GridPoint { abs_row: r3_abs, col: 3 },
    )));
    let d3 = term.take_dirty_state();
    assert!(!d3.all);
    for r in 0..term.rows {
        assert_eq!(
            d3.is_row_dirty(r),
            r == 2 || r == 3,
            "unexpected dirty bit for row {r}"
        );
    }

    term.set_selection(Some(Selection::range(
        GridPoint { abs_row: r2_abs, col: 0 },
        GridPoint { abs_row: r2_abs, col: 3 },
    )));
    let d4 = term.take_dirty_state();
    assert!(!d4.all);
    for r in 0..term.rows {
        assert_eq!(
            d4.is_row_dirty(r),
            r == 2 || r == 3,
            "unexpected dirty bit for row {r}"
        );
    }

    // 5) Clearing selection marks ONLY previously selected row 2 dirty.
    term.set_selection(None);
    let d5 = term.take_dirty_state();
    assert!(!d5.all);
    for r in 0..term.rows {
        assert_eq!(d5.is_row_dirty(r), r == 2, "unexpected dirty bit for row {r}");
    }

    // 6) select_word_at marks ONLY the affected row(s), not `all`.
    term.select_word_at(4, 5);
    let d6 = term.take_dirty_state();
    assert!(!d6.all);
    for r in 0..term.rows {
        assert_eq!(d6.is_row_dirty(r), r == 4, "unexpected dirty bit for row {r}");
    }

    // Switching word selection from row 4 to row 1 dirties ONLY rows 1 and 4.
    term.select_word_at(1, 5);
    let d7 = term.take_dirty_state();
    assert!(!d7.all);
    for r in 0..term.rows {
        assert_eq!(
            d7.is_row_dirty(r),
            r == 1 || r == 4,
            "unexpected dirty bit for row {r}"
        );
    }

    // 7) Setting and clearing a selection that is completely off-screen (in scrollback) dirties
    //    only the previously visible row when switching off-screen, and zero rows when clearing.
    term.set_selection(Some(Selection::range(
        GridPoint { abs_row: 0, col: 0 },
        GridPoint { abs_row: 0, col: 4 },
    )));
    let d8 = term.take_dirty_state();
    assert!(!d8.all);
    for r in 0..term.rows {
        assert_eq!(d8.is_row_dirty(r), r == 1, "unexpected dirty bit for row {r}");
    }
    term.set_selection(None);
    assert!(term.take_dirty_state().is_empty());
}

#[test]
fn csi_j_erases_in_place_without_flattening_rotated_ring_and_shrinks_scrollback() {
    let mut term = Terminal::with_config(10, 5, DEFAULT_FG, DEFAULT_BG, 64);
    let mut parser = vte::Parser::new();

    // Populate scrollback and rotate ring buffer so grid_top != 0.
    for i in 0..20 {
        parser.advance(&mut term, format!("LINE{i:02}\r\n").as_bytes());
    }
    assert!(term.scrollback.len() >= 15);
    assert!(term.scrollback.capacity() >= term.scrollback.len());
    assert_ne!(term.grid_top, 0);

    // Write distinct content on all 5 visible rows (including wide chars at erase cursor positions).
    parser.advance(
        &mut term,
        "\x1b[1;1H0000000000\x1b[2;1Hab中efg\x1b[3;1H2222222222\x1b[4;1H3333333333\x1b[5;1H4444444444\x1b[2;4H"
            .as_bytes(),
    );
    let grid_top_before = term.grid_top;
    assert_ne!(grid_top_before, 0);
    let _ = term.take_dirty_state();

    // CSI 0 J from row 1, col 3 (spacer of `中`) with BCE bg color:
    // must keep grid_top unchanged, preserve row 0 & cols 0..2 of row 1, clear wide lead at col 2,
    // fill row 1[3..] and rows 2..5 with BCE bg, and dirty only rows 1..5.
    let bce_bg = Rgb(0x12, 0x34, 0x56);
    parser.advance(&mut term, b"\x1b[48;2;18;52;86m\x1b[0J");
    assert_eq!(term.grid_top, grid_top_before);
    assert_eq!(row_text(term.visible_row(0)), "0000000000");
    assert_eq!(row_text(term.visible_row(1)), "ab");
    assert_eq!(term.visible_row(1)[2].ch, ' ');
    assert!(!term.visible_row(1)[2].is_wide());
    assert_eq!(term.visible_row(1)[3].bg, bce_bg);
    for r in 2..5 {
        assert_eq!(row_text(term.visible_row(r)), "");
        assert!(term.visible_row(r).iter().all(|c| c.bg == bce_bg));
    }
    let d0 = term.take_dirty_state();
    assert!(!d0.all);
    assert!(!d0.is_row_dirty(0));
    for r in 1..5 {
        assert!(d0.is_row_dirty(r));
    }

    // Refill rows while preserving rotated grid_top, position cursor at row 2, col 2 (lead of `漢`),
    // clear dirty state, then test CSI 1 J.
    parser.advance(
        &mut term,
        "\x1b[0m\x1b[1;1HAAAAAAAAAA\x1b[2;1HBBBBBBBBBB\x1b[3;1Hcd漢xyz\x1b[4;1HDDDDDDDDDD\x1b[5;1HEEEEEEEEEE\x1b[3;3H"
            .as_bytes(),
    );
    assert_eq!(term.grid_top, grid_top_before);
    let _ = term.take_dirty_state();

    let bce_bg2 = Rgb(0x65, 0x43, 0x21);
    parser.advance(&mut term, b"\x1b[48;2;101;67;33m\x1b[1J");
    assert_eq!(term.grid_top, grid_top_before);
    for r in 0..2 {
        assert_eq!(row_text(term.visible_row(r)), "");
        assert!(term.visible_row(r).iter().all(|c| c.bg == bce_bg2));
    }
    // Row 2: cols 0..=2 erased with bce_bg2, col 3 (former spacer of `漢`) blanked, cols 4..7 remain "xyz".
    for col in 0..=2 {
        assert_eq!(term.visible_row(2)[col].ch, ' ');
        assert_eq!(term.visible_row(2)[col].bg, bce_bg2);
    }
    assert_eq!(term.visible_row(2)[3].ch, ' ');
    assert!(!term.visible_row(2)[3].is_wide_spacer());
    assert_eq!(term.visible_row(2)[4].ch, 'x');
    assert_eq!(term.visible_row(2)[5].ch, 'y');
    assert_eq!(term.visible_row(2)[6].ch, 'z');
    assert_eq!(row_text(term.visible_row(3)), "DDDDDDDDDD");
    assert_eq!(row_text(term.visible_row(4)), "EEEEEEEEEE");
    let d1 = term.take_dirty_state();
    assert!(!d1.all);
    for r in 0..=2 {
        assert!(d1.is_row_dirty(r));
    }
    assert!(!d1.is_row_dirty(3));
    assert!(!d1.is_row_dirty(4));

    // CSI 3 J clears scrollback AND shrinks deque capacity to 0.
    assert!(term.scrollback.capacity() > 0);
    parser.advance(&mut term, b"\x1b[3J");
    assert_eq!(term.scrollback.len(), 0);
    assert_eq!(term.scrollback.capacity(), 0);

    // Repopulate scrollback and verify ESC c (reset_in_place) also shrinks deque capacity to 0.
    for i in 0..20 {
        parser.advance(&mut term, format!("MORE{i:02}\r\n").as_bytes());
    }
    assert!(term.scrollback.capacity() > 0);
    parser.advance(&mut term, b"\x1bc");
    assert_eq!(term.scrollback.len(), 0);
    assert_eq!(term.scrollback.capacity(), 0);
}

#[test]
fn grapheme_cluster_vs16_vs15_zwj_modifiers_flags_keycaps_and_mode_2027() {
    let mut parser = vte::Parser::new();

    // 1) VS16 widens text-default emojis (⚠️, ⚙️, 🛠️, ❤️) from 1 -> 2 cols cleanly.
    let mut term = Terminal::new(20, 4);
    assert!(term.grapheme_clustering);
    parser.advance(&mut term, "\u{26A0}\u{FE0F}A\u{1F6E0}\u{FE0F}B\u{2764}\u{FE0F}C".as_bytes());
    assert_eq!(term.cursor_x, 9);
    let r0 = term.visible_row(0);
    assert_wide_invariants(r0);
    assert_eq!(r0[0].ch, '\u{26A0}');
    assert!(r0[0].is_wide());
    assert!(r0[1].is_wide_spacer());
    assert_eq!(r0[2].ch, 'A');
    assert_eq!(r0[3].ch, '\u{1F6E0}');
    assert!(r0[3].is_wide());
    assert!(r0[4].is_wide_spacer());
    assert_eq!(r0[5].ch, 'B');
    assert_eq!(r0[6].ch, '\u{2764}');
    assert!(r0[6].is_wide());
    assert!(r0[7].is_wide_spacer());
    assert_eq!(r0[8].ch, 'C');

    // VS16 widening overlapping an existing wide char clears its partner (no orphan spacer).
    parser.advance(&mut term, "\x1b[2;1Ha中z\x1b[2;1H\u{26A0}\u{FE0F}".as_bytes());
    let r1 = term.visible_row(1);
    assert_wide_invariants(r1);
    assert_eq!(r1[0].ch, '\u{26A0}');
    assert!(r1[0].is_wide());
    assert!(r1[1].is_wide_spacer());
    assert_eq!(r1[2].ch, ' ');
    assert!(!r1[2].is_wide_spacer());
    assert_eq!(r1[3].ch, 'z');

    // 2) VS16 widening at last column (`cols - 1`) wraps cleanly to col 0 of next row.
    let mut wrap_term = Terminal::new(5, 3);
    parser.advance(&mut wrap_term, "abcd\u{26A0}\u{FE0F}X".as_bytes());
    assert_wide_invariants(wrap_term.visible_row(0));
    assert_wide_invariants(wrap_term.visible_row(1));
    assert_eq!(wrap_term.visible_row(0)[3].ch, 'd');
    assert_eq!(wrap_term.visible_row(0)[4].ch, ' ');
    assert!(wrap_term.visible_row(0)[4].is_wrapped());
    assert_eq!(wrap_term.visible_row(1)[0].ch, '\u{26A0}');
    assert!(wrap_term.visible_row(1)[0].is_wide());
    assert!(wrap_term.visible_row(1)[1].is_wide_spacer());
    assert_eq!(wrap_term.visible_row(1)[2].ch, 'X');
    assert_eq!((wrap_term.cursor_x, wrap_term.cursor_y), (3, 1));

    // VS16 widening at cols - 1 on a 2-col terminal sets wrap_next = true.
    let mut tiny_term = Terminal::new(2, 3);
    parser.advance(&mut tiny_term, "a\u{26A0}\u{FE0F}b".as_bytes());
    assert_wide_invariants(tiny_term.visible_row(0));
    assert_wide_invariants(tiny_term.visible_row(1));
    assert_wide_invariants(tiny_term.visible_row(2));
    assert_eq!(tiny_term.visible_row(0)[0].ch, 'a');
    assert_eq!(tiny_term.visible_row(1)[0].ch, '\u{26A0}');
    assert!(tiny_term.visible_row(1)[0].is_wide());
    assert!(tiny_term.visible_row(1)[1].is_wide_spacer());
    assert!(tiny_term.visible_row(1)[1].is_wrapped());
    assert_eq!(tiny_term.visible_row(2)[0].ch, 'b');

    // 3) VS15 narrows width-2 emoji back to width 1 and pulls cursor_x left by 1.
    let mut vs15_term = Terminal::new(10, 2);
    parser.advance(&mut vs15_term, "\u{231A}\u{FE0E}X".as_bytes());
    assert_wide_invariants(vs15_term.visible_row(0));
    assert_eq!(vs15_term.visible_row(0)[0].ch, '\u{231A}');
    assert!(!vs15_term.visible_row(0)[0].is_wide());
    assert_eq!(vs15_term.visible_row(0)[1].ch, 'X');
    assert_eq!(vs15_term.cursor_x, 2);

    // 4) ZWJ emoji clusters stay 2 cols (`👨‍💻`, `👨‍👩‍👧‍👦`, `🏳️‍🌈`, `❤️‍🔥`, `🏃‍♀️`, `👩🏽‍💻`),
    //    while ZWJ followed by plain ASCII prints ASCII normally.
    let mut zwj_term = Terminal::new(24, 3);
    parser.advance(&mut zwj_term, "👨‍💻!".as_bytes());
    assert_eq!(zwj_term.cursor_x, 3);
    assert_eq!(zwj_term.visible_row(0)[2].ch, '!');

    parser.advance(&mut zwj_term, "👨‍👩‍👧‍👦?".as_bytes());
    assert_eq!(zwj_term.cursor_x, 6);
    assert_eq!(zwj_term.visible_row(0)[5].ch, '?');

    parser.advance(&mut zwj_term, "🏳️‍🌈+".as_bytes());
    assert_eq!(zwj_term.cursor_x, 9);
    assert_eq!(zwj_term.visible_row(0)[8].ch, '+');

    parser.advance(&mut zwj_term, "❤️‍🔥-".as_bytes());
    assert_eq!(zwj_term.cursor_x, 12);
    assert_eq!(zwj_term.visible_row(0)[11].ch, '-');

    parser.advance(&mut zwj_term, "🏃‍♀️*".as_bytes());
    assert_eq!(zwj_term.cursor_x, 15);
    assert_eq!(zwj_term.visible_row(0)[14].ch, '*');

    parser.advance(&mut zwj_term, "👩🏽‍💻=".as_bytes());
    assert_eq!(zwj_term.cursor_x, 18);
    assert_eq!(zwj_term.visible_row(0)[17].ch, '=');

    parser.advance(&mut zwj_term, "\x1b[2;1H👨\u{200D}Z".as_bytes());
    assert_eq!(zwj_term.cursor_x, 3);
    assert_eq!(zwj_term.visible_row(1)[2].ch, 'Z');

    // 5) Skin-tone modifiers (`👍🏽` = 2 cols, `⛹🏽` = 2 cols).
    let mut mod_term = Terminal::new(16, 2);
    parser.advance(&mut mod_term, "👍🏽a⛹🏽b".as_bytes());
    assert_wide_invariants(mod_term.visible_row(0));
    assert_eq!(mod_term.cursor_x, 6);
    assert_eq!(mod_term.visible_row(0)[2].ch, 'a');
    assert_eq!(mod_term.visible_row(0)[3].ch, '⛹');
    assert!(mod_term.visible_row(0)[3].is_wide());
    assert_eq!(mod_term.visible_row(0)[5].ch, 'b');

    // 6) Regional indicators (`🇺🇸` = 2 cols, `🇺🇸🇬🇧` = 4 cols, wraps as 2-col unit at cols - 1).
    let mut ri_term = Terminal::new(5, 3);
    parser.advance(&mut ri_term, "🇺🇸!".as_bytes());
    assert_wide_invariants(ri_term.visible_row(0));
    assert_eq!(ri_term.cursor_x, 3);
    assert_eq!(ri_term.visible_row(0)[2].ch, '!');

    // At col 4 (cols - 1), `🇬🇧` wraps as a 2-col unit to row 1 cols 0..=1.
    parser.advance(&mut ri_term, "x🇬🇧y".as_bytes());
    assert_wide_invariants(ri_term.visible_row(0));
    assert_wide_invariants(ri_term.visible_row(1));
    assert_eq!(ri_term.visible_row(0)[3].ch, 'x');
    assert!(ri_term.visible_row(0)[4].is_wrapped());
    assert_eq!(ri_term.visible_row(1)[0].ch, '🇬');
    assert!(ri_term.visible_row(1)[0].is_wide());
    assert!(ri_term.visible_row(1)[1].is_wide_spacer());
    assert_eq!(ri_term.visible_row(1)[2].ch, 'y');

    // 7) Keycaps (`1️⃣` with VS16 and `#⃣` without VS16 both widen to 2 cols).
    let mut keycap_term = Terminal::new(12, 2);
    parser.advance(&mut keycap_term, "1\u{FE0F}\u{20E3}a#\u{20E3}b".as_bytes());
    assert_wide_invariants(keycap_term.visible_row(0));
    assert_eq!(keycap_term.cursor_x, 6);
    assert_eq!(keycap_term.visible_row(0)[0].ch, '1');
    assert!(keycap_term.visible_row(0)[0].is_wide());
    assert_eq!(keycap_term.visible_row(0)[2].ch, 'a');
    assert_eq!(keycap_term.visible_row(0)[3].ch, '#');
    assert!(keycap_term.visible_row(0)[3].is_wide());
    assert_eq!(keycap_term.visible_row(0)[5].ch, 'b');

    // 8) Cursor move invalidates grapheme state so stray VS16 does not widen unrelated cell.
    let mut inv_term = Terminal::new(10, 2);
    parser.advance(&mut inv_term, "\u{26A0}\x1b[1;2H\u{FE0F}Z".as_bytes());
    assert!(!inv_term.visible_row(0)[0].is_wide());
    assert_eq!(inv_term.visible_row(0)[1].ch, 'Z');

    // 9) Mode ?2027 toggle & DECRQM ?2027.
    let mut m_term = Terminal::new(10, 2);
    parser.advance(&mut m_term, b"\x1b[?2027$p\x1b[?2027l\x1b[?2027$p");
    assert!(!m_term.grapheme_clustering);
    assert_eq!(
        String::from_utf8_lossy(&m_term.pending_reply),
        "\x1b[?2027;1$y\x1b[?2027;2$y"
    );
    // With ?2027l, VS16 does not retroactively widen.
    parser.advance(&mut m_term, "\u{26A0}\u{FE0F}A".as_bytes());
    assert_eq!(m_term.cursor_x, 2);
    assert!(!m_term.visible_row(0)[0].is_wide());
    assert_eq!(m_term.visible_row(0)[1].ch, 'A');
    parser.advance(&mut m_term, b"\x1b[?2027h");
    assert!(m_term.grapheme_clustering);
}

#[test]
fn tab_stops_ht_cht_cbt_hts_and_tbc() {
    let mut term = Terminal::new(30, 3);
    let mut parser = vte::Parser::new();

    // Default 8-col stops via HT (`\t`), CHT (`CSI I`), CBT (`CSI Z`).
    parser.advance(&mut term, b"\t");
    assert_eq!(term.cursor_x, 8);
    parser.advance(&mut term, b"\x1b[2I");
    assert_eq!(term.cursor_x, 24);
    parser.advance(&mut term, b"\t");
    assert_eq!(term.cursor_x, 29); // clamped to cols - 1
    parser.advance(&mut term, b"\x1b[2Z");
    assert_eq!(term.cursor_x, 16);
    parser.advance(&mut term, b"\x1b[5Z");
    assert_eq!(term.cursor_x, 0); // clamped to 0

    // TBC 3 (`CSI 3 g`) clears all stops; HTS (`ESC H`) sets custom stops at cols 4 and 11.
    parser.advance(&mut term, b"\x1b[3g\t");
    assert_eq!(term.cursor_x, 29);
    parser.advance(&mut term, b"\x1b[Z");
    assert_eq!(term.cursor_x, 0);

    parser.advance(&mut term, b"\x1b[1;5H\x1bH\x1b[1;12H\x1bH\x1b[1;1H");
    parser.advance(&mut term, b"\t");
    assert_eq!(term.cursor_x, 4);
    parser.advance(&mut term, b"\t");
    assert_eq!(term.cursor_x, 11);
    parser.advance(&mut term, b"\x1b[Z");
    assert_eq!(term.cursor_x, 4);

    // TBC 0 (`CSI 0 g`) clears stop at current col (4); next HT jumps straight to col 11.
    parser.advance(&mut term, b"\x1b[0g\x1b[1;1H\t");
    assert_eq!(term.cursor_x, 11);

    // Tab stops work beyond 512 columns up to MAX_COLS (1024).
    let mut wide = Terminal::new(600, 2);
    parser.advance(&mut wide, b"\x1b[1;515H\t");
    assert_eq!(wide.cursor_x, 520);
    parser.advance(&mut wide, b"\x1b[Z");
    assert_eq!(wide.cursor_x, 512);
}

#[test]
fn vt_cursor_movement_il_dl_wrap_next_and_saved_cursor_guards() {
    let mut term = Terminal::new(6, 5);
    let mut parser = vte::Parser::new();

    // IL (`CSI L`) and DL (`CSI M`) inside scroll region reset cursor_x = 0 and clear wrap_next.
    parser.advance(&mut term, b"\x1b[2;4r\x1b[2;1Habcdef");
    assert!(term.wrap_next);
    assert_eq!((term.cursor_x, term.cursor_y), (5, 1));
    parser.advance(&mut term, b"\x1b[1L");
    assert_eq!(term.cursor_x, 0);
    assert!(!term.wrap_next);

    parser.advance(&mut term, b"\x1b[2;1H123456");
    assert!(term.wrap_next);
    parser.advance(&mut term, b"\x1b[1M");
    assert_eq!(term.cursor_x, 0);
    assert!(!term.wrap_next);

    // HPR (`CSI a`) and VPR (`CSI e`) move right/down and clear wrap_next.
    parser.advance(&mut term, b"\x1b[r\x1b[1;1Habcdef");
    assert!(term.wrap_next);
    parser.advance(&mut term, b"\x1b[1a");
    assert!(!term.wrap_next);
    assert_eq!(term.cursor_x, 5);
    parser.advance(&mut term, b"\x1b[1;1H\x1b[2a\x1b[3e");
    assert_eq!((term.cursor_x, term.cursor_y), (2, 3));

    // CNL (`CSI E`) and CPL (`CSI F`) clamp to scroll region when inside region (even with DECOM off).
    parser.advance(&mut term, b"\x1b[2;4r\x1b[3;4H");
    assert!(!term.origin_mode);
    parser.advance(&mut term, b"\x1b[10E");
    assert_eq!((term.cursor_x, term.cursor_y), (0, 3)); // clamped to scroll_bottom (row 3)
    parser.advance(&mut term, b"\x1b[10F");
    assert_eq!((term.cursor_x, term.cursor_y), (0, 1)); // clamped to scroll_top (row 1)

    // Outside scroll region with DECOM off, CNL/CPL move to full-screen bounds.
    parser.advance(&mut term, b"\x1b[5;3H\x1b[10F");
    assert_eq!((term.cursor_x, term.cursor_y), (0, 0));

    // wrap_next cleared by ICH (@), DCH (P), ECH (X), SU (S), SD (T), CHT (I), CBT (Z).
    parser.advance(&mut term, b"\x1b[r");
    for seq in [
        b"\x1b[1@" as &[u8],
        b"\x1b[1P",
        b"\x1b[1X",
        b"\x1b[1S",
        b"\x1b[1T",
        b"\x1b[1I",
        b"\x1b[1Z",
    ] {
        parser.advance(&mut term, b"\x1b[1;1Habcdef");
        assert!(term.wrap_next, "setup should set wrap_next before {seq:?}");
        parser.advance(&mut term, seq);
        assert!(!term.wrap_next, "sequence {seq:?} must clear wrap_next");
    }

    // SavedCursor (`ESC 7`/`8`, `CSI s`/`u`) preserves wrap_next; DECSLRM (`CSI 2;5 s`) must NOT clobber it.
    parser.advance(&mut term, b"\x1b[1;1Habcdef");
    assert!(term.wrap_next);
    parser.advance(&mut term, b"\x1b7"); // save with wrap_next = true at (5, 0)
    parser.advance(&mut term, b"\x1b[3;2H\x1b[2;5s"); // DECSLRM must not overwrite saved_cursor!
    assert!(!term.wrap_next);
    parser.advance(&mut term, b"\x1b8");
    assert_eq!((term.cursor_x, term.cursor_y), (5, 0));
    assert!(term.wrap_next);
    // Printing next char wraps to row 1 col 0!
    parser.advance(&mut term, b"W");
    assert_eq!(term.visible_row(1)[0].ch, 'W');

    // Empty-param `CSI s` / `CSI u` also saves and restores wrap_next.
    parser.advance(&mut term, b"\x1b[2;1H123456\x1b[s\x1b[1;1H\x1b[u");
    assert_eq!((term.cursor_x, term.cursor_y), (5, 1));
    assert!(term.wrap_next);
}

#[test]
fn insert_mode_irm_wide_chars_and_ansi_decrqm() {
    let mut term = Terminal::new(8, 2);
    let mut parser = vte::Parser::new();

    // ANSI DECRQM for mode 4 (IRM): reset initially, then set, unknown mode returns 0.
    parser.advance(&mut term, b"\x1b[4$p\x1b[4h\x1b[4$p\x1b[99$p");
    assert!(term.insert_mode);
    assert_eq!(
        String::from_utf8_lossy(&term.pending_reply),
        "\x1b[4;2$y\x1b[4;1$y\x1b[99;0$y"
    );

    // Insert ASCII in the middle of existing text.
    parser.advance(&mut term, b"\x1b[4lABCD\x1b[1;3H\x1b[4hXY");
    assert_eq!(row_text(term.visible_row(0)), "ABXYCD");

    // Insert wide char in IRM shifts existing cells right by 2 and maintains wide invariants.
    parser.advance(&mut term, "\x1b[2;1H\x1b[4labcd漢\x1b[2;2H\x1b[4h中".as_bytes());
    assert_wide_invariants(term.visible_row(1));
    assert_eq!(term.visible_row(1)[0].ch, 'a');
    assert_eq!(term.visible_row(1)[1].ch, '中');
    assert!(term.visible_row(1)[1].is_wide());
    assert!(term.visible_row(1)[2].is_wide_spacer());
    assert_eq!(term.visible_row(1)[3].ch, 'b');
    assert_eq!(term.visible_row(1)[4].ch, 'c');
    assert_eq!(term.visible_row(1)[5].ch, 'd');
    assert_eq!(term.visible_row(1)[6].ch, '漢');
    assert!(term.visible_row(1)[7].is_wide_spacer());

    // Disable IRM returns to overwrite mode.
    parser.advance(&mut term, b"\x1b[4l\x1b[1;1HZ");
    assert!(!term.insert_mode);
    assert_eq!(row_text(term.visible_row(0)), "ZBXYCD");
}

#[test]
fn decstr_soft_reset_preserves_screen_and_resets_state() {
    let mut term = Terminal::new(20, 6);
    term.set_default_cursor_shape(CursorShape::Beam);
    let mut parser = vte::Parser::new();

    // Populate screen and dirty all soft-resettable state.
    parser.advance(
        &mut term,
        b"KEEP_ME\x1b[2;5r\x1b[?6h\x1b[?7l\x1b[4h\x1b[31;1m\x1b[?25l\x1b[4 q\x1b[3g\x1b[>3u\x1b[>4;2m\x1b[?2026h\x1b[?2027l\x1b[2;4H\x1b7",
    );
    assert_eq!(term.kitty_keyboard_flags(), 3);
    assert_eq!(term.modify_other_keys(), 2);
    assert!(term.sync_update);
    assert!(term.insert_mode);
    assert!(!term.auto_wrap);
    assert!(term.origin_mode);
    assert!(!term.cursor_visible);
    assert_eq!(term.cursor_shape, CursorShape::Underline);

    // Send DECSTR (`CSI ! p`).
    parser.advance(&mut term, b"\x1b[!p");

    // Screen content is preserved!
    assert_eq!(row_text(term.visible_row(0)), "KEEP_ME");
    // Cursor position is preserved!
    assert_eq!((term.cursor_x, term.cursor_y), (3, 2));
    // All soft-resettable modes, margins, pen, tab stops, keyboard stacks, sync, grapheme reset:
    assert_eq!((term.scroll_top, term.scroll_bottom), (0, 5));
    assert!(!term.origin_mode);
    assert!(term.auto_wrap);
    assert!(!term.insert_mode);
    assert!(term.cursor_visible);
    assert_eq!(term.cursor_shape, CursorShape::Beam);
    assert!(!term.wrap_next);
    assert_eq!(term.kitty_keyboard_flags(), 0);
    assert_eq!(term.modify_other_keys(), 0);
    assert!(!term.sync_update);
    assert!(term.grapheme_clustering);
    // Saved cursor was reset to (0, 0).
    parser.advance(&mut term, b"\x1b8");
    assert_eq!((term.cursor_x, term.cursor_y), (0, 0));
    // Pen was reset to default colors & no bold.
    parser.advance(&mut term, b"\x1b[2;1HN");
    assert_eq!(term.visible_row(1)[0].fg, DEFAULT_FG);
    assert!(!term.visible_row(1)[0].is_bold());
    // Tab stops restored to default 8-col spacing.
    parser.advance(&mut term, b"\x1b[1;1H\t");
    assert_eq!(term.cursor_x, 8);
}

#[test]
fn alt_screen_modes_47_1047_1048_1049_isolation() {
    let mut term = Terminal::new(10, 5);
    let mut parser = vte::Parser::new();

    // 1) ?1048h/l standalone save/restore cursor (including wrap_next).
    parser.advance(&mut term, b"\x1b[2;1H0123456789\x1b[?1048h\x1b[4;4H\x1b[?1048l");
    assert_eq!((term.cursor_x, term.cursor_y), (9, 1));
    assert!(term.wrap_next);

    // 2) ?47h/l switches buffer without clobbering saved_cursor and preserves alt content.
    parser.advance(&mut term, b"\x1b[1;1HMAIN\x1b[3;3H\x1b7"); // save primary cursor at (2, 2)
    parser.advance(&mut term, b"\x1b[?47h\x1b[1;1HALT47\x1b[4;4H\x1b7\x1b[?47l");
    assert_eq!(row_text(term.visible_row(0)), "MAIN");
    // Primary saved_cursor (2, 2) was NOT clobbered by alt's ESC 7!
    parser.advance(&mut term, b"\x1b8");
    assert_eq!((term.cursor_x, term.cursor_y), (2, 2));
    // Re-entering ?47h preserves "ALT47".
    parser.advance(&mut term, b"\x1b[?47h");
    assert_eq!(row_text(term.visible_row(0)), "ALT47");
    parser.advance(&mut term, b"\x1b[?47l");

    // 3) ?1048h + ?1047h + alt ESC 7 + ?1047l + ?1048l clears alt on leave and restores primary cursor.
    parser.advance(&mut term, b"\x1b[2;6H\x1b[?1048h\x1b[?1047h\x1b[1;1HALT1047\x1b[5;5H\x1b7\x1b[?1047l\x1b[?1048l");
    assert_eq!((term.cursor_x, term.cursor_y), (5, 1));
    // Next ?47h sees cleared alt buffer because ?1047l cleared it on leave.
    parser.advance(&mut term, b"\x1b[?47h");
    assert_eq!(row_text(term.visible_row(0)), "");
    parser.advance(&mut term, b"\x1b[?47l");

    // 4) ?1049h/l saves/restores wrap_next, scroll_top/bottom, saved_cursor, and per-screen kitty_kbd stack.
    parser.advance(&mut term, b"\x1b[2;4r\x1b[3;2H\x1b7\x1b[>1u\x1b[2;1H0123456789");
    assert!(term.wrap_next);
    assert_eq!(term.kitty_keyboard_flags(), 1);
    assert_eq!((term.scroll_top, term.scroll_bottom), (1, 3));

    parser.advance(&mut term, b"\x1b[?1049h");
    assert!(term.is_alt_screen());
    assert_eq!(term.kitty_keyboard_flags(), 0); // separate stack for alt screen!
    assert_eq!((term.scroll_top, term.scroll_bottom), (0, 4));
    // Mutate alt's kitty stack, margins, and saved_cursor.
    parser.advance(&mut term, b"\x1b[>5u\x1b[1;3r\x1b[4;8H\x1b7");
    assert_eq!(term.kitty_keyboard_flags(), 5);

    // DECRQM for ?47, ?1047, ?1048, ?1049 while in alt screen.
    term.pending_reply.clear();
    parser.advance(&mut term, b"\x1b[?47$p\x1b[?1047$p\x1b[?1048$p\x1b[?1049$p");
    assert_eq!(
        String::from_utf8_lossy(&term.pending_reply),
        "\x1b[?47;1$y\x1b[?1047;1$y\x1b[?1048;2$y\x1b[?1049;1$y"
    );

    parser.advance(&mut term, b"\x1b[?1049l");
    assert!(!term.is_alt_screen());
    assert_eq!((term.cursor_x, term.cursor_y), (9, 1));
    assert!(term.wrap_next);
    assert_eq!((term.scroll_top, term.scroll_bottom), (1, 3));
    assert_eq!(term.kitty_keyboard_flags(), 1);
    // Primary's ESC 7 slot (1, 2) was never clobbered by alt screen!
    parser.advance(&mut term, b"\x1b8");
    assert_eq!((term.cursor_x, term.cursor_y), (1, 2));
}

#[test]
fn queries_kitty_keyboard_modify_other_keys_sync_epoch_and_sgr58() {
    let mut term = Terminal::new(80, 24);
    let mut parser = vte::Parser::new();

    // 1) CSI 18 t -> `\x1b[8;{rows};{cols}t`
    parser.advance(&mut term, b"\x1b[18t");
    assert_eq!(term.pending_reply, b"\x1b[8;24;80t");
    term.pending_reply.clear();

    // 2) CSI ? 6 n (DECXCPR) normal & with origin_mode
    parser.advance(&mut term, b"\x1b[5;10H\x1b[?6n");
    assert_eq!(term.pending_reply, b"\x1b[?5;10R");
    term.pending_reply.clear();
    parser.advance(&mut term, b"\x1b[3;10r\x1b[?6h\x1b[2;4H\x1b[?6n\x1b[?6l\x1b[r");
    assert_eq!(term.pending_reply, b"\x1b[?2;4R");
    term.pending_reply.clear();

    // 3) CSI > q / CSI > 0 q (XTVERSION)
    let expected_xtv = format!("\x1bP>|niri-term {}\x1b\\", env!("CARGO_PKG_VERSION"));
    parser.advance(&mut term, b"\x1b[>q");
    assert_eq!(String::from_utf8_lossy(&term.pending_reply), expected_xtv);
    term.pending_reply.clear();
    parser.advance(&mut term, b"\x1b[>0q");
    assert_eq!(String::from_utf8_lossy(&term.pending_reply), expected_xtv);
    term.pending_reply.clear();

    // 4) Kitty keyboard protocol push/pop/set/query + 8-slot overflow eviction.
    parser.advance(&mut term, b"\x1b[?u");
    assert_eq!(term.pending_reply, b"\x1b[?0u");
    term.pending_reply.clear();

    parser.advance(&mut term, b"\x1b[>1u\x1b[>5u\x1b[?u");
    assert_eq!(term.kitty_keyboard_flags(), 5);
    assert_eq!(term.pending_reply, b"\x1b[?5u");
    term.pending_reply.clear();

    // Mode 2 (OR), mode 3 (clear), mode 1 (replace).
    parser.advance(&mut term, b"\x1b[=2;2u\x1b[?u");
    assert_eq!(term.kitty_keyboard_flags(), 7);
    assert_eq!(term.pending_reply, b"\x1b[?7u");
    term.pending_reply.clear();

    parser.advance(&mut term, b"\x1b[=4;3u\x1b[?u");
    assert_eq!(term.kitty_keyboard_flags(), 3);
    assert_eq!(term.pending_reply, b"\x1b[?3u");
    term.pending_reply.clear();

    parser.advance(&mut term, b"\x1b[=9;1u\x1b[<1u\x1b[?u");
    assert_eq!(term.kitty_keyboard_flags(), 1);
    assert_eq!(term.pending_reply, b"\x1b[?1u");
    term.pending_reply.clear();

    // Push 10 entries onto 8-slot stack -> oldest evicted, top 8 preserved.
    parser.advance(&mut term, b"\x1b[<99u");
    assert_eq!(term.kitty_keyboard_flags(), 0);
    for i in 1..=10u8 {
        parser.advance(&mut term, format!("\x1b[>{i}u").as_bytes());
    }
    assert_eq!(term.kitty_keyboard_flags(), 10);
    parser.advance(&mut term, b"\x1b[<7u");
    assert_eq!(term.kitty_keyboard_flags(), 3); // entries 1 & 2 evicted
    parser.advance(&mut term, b"\x1b[<1u");
    assert_eq!(term.kitty_keyboard_flags(), 0);

    // 5) modifyOtherKeys (`CSI > 4 ; m`, `CSI > 4 m`, `CSI ? 4 m`).
    parser.advance(&mut term, b"\x1b[?4m\x1b[>4;1m\x1b[?4m\x1b[>4;2m\x1b[?4m\x1b[>4m\x1b[?4m");
    assert_eq!(term.modify_other_keys(), 0);
    assert_eq!(
        String::from_utf8_lossy(&term.pending_reply),
        "\x1b[>4;0m\x1b[>4;1m\x1b[>4;2m\x1b[>4;0m"
    );
    term.pending_reply.clear();

    // 6) sync_update_epoch increments on every CSI ? 2026 h (including back-to-back ?2026l?2026h).
    assert_eq!(term.sync_update_epoch, 0);
    parser.advance(&mut term, b"\x1b[?2026h");
    assert!(term.sync_update);
    assert_eq!(term.sync_update_epoch, 1);
    parser.advance(&mut term, b"\x1b[?2026l\x1b[?2026h");
    assert!(term.sync_update);
    assert_eq!(term.sync_update_epoch, 2);
    parser.advance(&mut term, b"\x1b[?2026l");
    assert!(!term.sync_update);
    assert_eq!(term.sync_update_epoch, 2);

    // 7) SGR 58;2;R;G;B / 58;5;N / 58:2::R:G:B / 59 consume sub-params without leaking dim or reset.
    parser.advance(
        &mut term,
        b"\x1b[1;1H\x1b[31;58;2;0;255;0;4mA\x1b[58;5;0;3mB\x1b[58:2::255:0:0;59mC",
    );
    let r0 = term.visible_row(0);
    assert_eq!(r0[0].ch, 'A');
    assert_eq!(r0[0].fg, ANSI_16[1]);
    assert!(r0[0].is_underline());
    assert!(!r0[0].is_dim(), "58;2 must not leak `2` into CELL_DIM");

    assert_eq!(r0[1].ch, 'B');
    assert_eq!(r0[1].fg, ANSI_16[1], "58;5;0 must not leak `0` into SGR reset");
    assert!(r0[1].is_italic());
    assert!(r0[1].is_underline());

    assert_eq!(r0[2].ch, 'C');
    assert_eq!(r0[2].fg, ANSI_16[1]);
    assert!(!r0[2].is_dim());

    // 8) Batched startup probes (OSC 4/10/11 + DECRQM + CSI 6 n + DA1 + XTVERSION + CSI 18 t) all fit.
    term.pending_reply.clear();
    let mut probes = Vec::new();
    for i in 0..16 {
        probes.extend_from_slice(format!("\x1b]4;{i};?\x1b\\").as_bytes());
    }
    probes.extend_from_slice(
        b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b[?2026$p\x1b[?2027$p\x1b[6n\x1b[c\x1b[>q\x1b[18t",
    );
    parser.advance(&mut term, &probes);
    let reply = String::from_utf8_lossy(&term.pending_reply);
    assert!(reply.len() > 256 && reply.len() <= 2048);
    assert!(reply.ends_with("\x1b[8;24;80t"));
}

#[test]
fn resize_saved_cursor_bce_wide_overlap_and_scrollback_wide_spacer() {
    let mut parser = vte::Parser::new();

    // 1) Resize adjusts saved_cursor.y by row_offset when shrinking pushes rows into scrollback.
    let mut term = Terminal::new(20, 10);
    parser.advance(&mut term, b"\x1b[7;5H\x1b7\x1b[9;1Hprompt>");
    // saved_cursor.y = 6, cursor_y = 8. Shrinking to 4 rows pushes row_offset = 8 + 1 - 4 = 5 rows.
    term.resize(20, 4);
    assert_eq!(term.cursor_y, 3);
    parser.advance(&mut term, b"\x1b8");
    assert_eq!((term.cursor_x, term.cursor_y), (4, 1)); // 6 - 5 = 1!

    // 2) clear_wide_overlap_at uses BCE (blank_cell) instead of default_bg.
    let mut bce_term = Terminal::new(10, 2);
    let bce_bg = Rgb(0x22, 0x44, 0x66);
    parser.advance(
        &mut bce_term,
        "中\x1b[1;2H\x1b[48;2;34;68;102mX".as_bytes(),
    );
    assert_eq!(bce_term.visible_row(0)[0].ch, ' ');
    assert_eq!(bce_term.visible_row(0)[0].bg, bce_bg);
    assert!(!bce_term.visible_row(0)[0].is_wide());
    assert_eq!(bce_term.visible_row(0)[1].ch, 'X');

    // 3) Scrollback preserves trailing CELL_WIDE_SPACER so trailing wide chars are never orphaned.
    let mut sb_term = Terminal::with_config(10, 2, DEFAULT_FG, DEFAULT_BG, 10);
    parser.advance(&mut sb_term, "ab中\r\nL1\r\nL2".as_bytes());
    assert_eq!(sb_term.scrollback_len(), 1);
    let hist_row = sb_term.abs_row_cells(0).expect("scrollback row 0");
    assert_eq!(hist_row.len(), 4);
    assert_wide_invariants(hist_row);
    assert_eq!(hist_row[2].ch, '中');
    assert!(hist_row[2].is_wide());
    assert!(hist_row[3].is_wide_spacer());
}

#[test]
fn cell_and_grapheme_state_sizes_and_osc52_default_off() {
    assert_eq!(size_of::<Cell>(), 12);
    assert!(size_of::<GraphemeState>() <= 12);

    let mut term = Terminal::with_config(80, 24, DEFAULT_FG, DEFAULT_BG, 100);
    let mut parser = vte::Parser::new();
    assert!(!term.osc52_enabled);
    parser.advance(&mut term, b"\x1b]52;c;aGVsbG8=\x07");
    assert_eq!(term.take_pending_clipboard(), None);

    term.set_osc52_enabled(true);
    parser.advance(&mut term, b"\x1b]52;c;aGVsbG8=\x07");
    assert_eq!(term.take_pending_clipboard().as_deref(), Some("hello"));
}

#[test]
fn scrollback_cell_cap_line_clamp_tracking_and_eviction_reuse() {
    assert_eq!(MAX_SCROLLBACK_LINES, 100_000);
    assert_eq!(MAX_SCROLLBACK_CELLS, 8 * 1024 * 1024);

    // 1) max_scrollback is clamped to MAX_SCROLLBACK_LINES in with_config.
    let clamped = Terminal::with_config(80, 24, DEFAULT_FG, DEFAULT_BG, 999_999);
    assert_eq!(clamped.max_scrollback, MAX_SCROLLBACK_LINES);
    assert_eq!(clamped.scrollback_cells(), 0);

    // 2) Exact scrollback_cells tracking across pushes, line-cap eviction, reuse, CSI 3 J, and ESC c.
    let mut term = Terminal::with_config(10, 2, DEFAULT_FG, DEFAULT_BG, 3);
    let mut parser = vte::Parser::new();

    // Push 3 lines of exact trimmed length 4: "AAA0", "AAA1", "AAA2".
    parser.advance(&mut term, b"AAA0\r\nAAA1\r\nAAA2\r\nLIVE\r\nNOW");
    assert_eq!(term.scrollback_len(), 3);
    assert_eq!(term.scrollback_cells(), 12);

    // Capture raw slice pointer of oldest scrollback row (length 4).
    let front_ptr_before = term.abs_row_cells(0).expect("row 0").as_ptr();
    // Scroll one more 4-cell line ("LIVE") into scrollback: must evict row 0 and reuse its Box<[Cell]>!
    parser.advance(&mut term, b"\r\nNEXT");
    assert_eq!(term.scrollback_len(), 3);
    assert_eq!(term.scrollback_cells(), 12);
    let back_row = term.abs_row_cells(2).expect("row 2");
    assert_eq!(row_text(back_row), "LIVE");
    assert_eq!(
        back_row.as_ptr(),
        front_ptr_before,
        "same-width eviction must reuse Box<[Cell]> allocation in place"
    );

    // CSI 3 J clears scrollback and resets scrollback_cells to 0.
    parser.advance(&mut term, b"\x1b[3J");
    assert_eq!(term.scrollback_len(), 0);
    assert_eq!(term.scrollback_cells(), 0);

    // ESC c (RIS) also resets scrollback_cells to 0.
    parser.advance(&mut term, b"12345\r\n67890\r\nX");
    assert!(term.scrollback_cells() > 0);
    parser.advance(&mut term, b"\x1bc");
    assert_eq!(term.scrollback_len(), 0);
    assert_eq!(term.scrollback_cells(), 0);

    // 3) Hard cell-cap eviction: pushing a wider row evicts multiple older rows to stay <= cap.
    let mut cap_term = Terminal::with_config(20, 2, DEFAULT_FG, DEFAULT_BG, 100);
    // Push 3 rows of width 4 (12 cells total) under cell cap = 12.
    for tag in ["AAAA", "BBBB", "CCCC"] {
        parser.advance(&mut cap_term, b"\x1b[1;1H\x1b[2K");
        parser.advance(&mut cap_term, tag.as_bytes());
        cap_term.push_grid_row_to_scrollback_with_cell_cap(0, 12);
    }
    assert_eq!(cap_term.scrollback_len(), 3);
    assert_eq!(cap_term.scrollback_cells(), 12);

    // Anchor selection on abs_row 2 ("CCCC") and display_offset = 1.
    cap_term.set_selection(Some(Selection::range(
        GridPoint { abs_row: 2, col: 0 },
        GridPoint { abs_row: 2, col: 3 },
    )));
    assert!(cap_term.scroll_display(1));
    assert_eq!(cap_term.display_offset, 1);

    // Push a width-8 row under cap = 12 -> must evict TWO 4-cell rows ("AAAA", "BBBB") so 4 + 8 = 12!
    parser.advance(&mut cap_term, b"\x1b[1;1H\x1b[2KDDDDDDDD");
    cap_term.push_grid_row_to_scrollback_with_cell_cap(0, 12);
    assert_eq!(cap_term.scrollback_len(), 2);
    assert_eq!(cap_term.scrollback_cells(), 12);
    assert_eq!(row_text(cap_term.abs_row_cells(0).expect("r0")), "CCCC");
    assert_eq!(row_text(cap_term.abs_row_cells(1).expect("r1")), "DDDDDDDD");
    // Selection shifted down by 2 evictions (abs_row 2 -> 0) and still reads "CCCC".
    assert_eq!(cap_term.selected_text().as_deref(), Some("CCCC"));
    assert_eq!(cap_term.display_offset, 2);
}

#[test]
fn cht_cbt_word_wise_tab_stepping_and_grid_budget() {
    let mut term = Terminal::new(MAX_COLS, 2);
    let mut parser = vte::Parser::new();

    // Helper: iterative reference implementation matching single-step semantics.
    let ref_next = |t: &Terminal, from: usize, n: usize| -> usize {
        if n == 0 {
            return from.min(t.cols - 1);
        }
        let mut x = from;
        for _ in 0..n.min(t.cols) {
            let mut found = t.cols - 1;
            for c in (x + 1)..t.cols {
                if (t.tab_stops[c / 64] & (1u64 << (c % 64))) != 0 {
                    found = c;
                    break;
                }
            }
            x = found;
            if x + 1 >= t.cols {
                break;
            }
        }
        x
    };
    let ref_prev = |t: &Terminal, from: usize, n: usize| -> usize {
        if n == 0 {
            return from.min(t.cols - 1);
        }
        let mut x = from;
        for _ in 0..n.min(t.cols) {
            let mut found = 0;
            for c in (0..x).rev() {
                if (t.tab_stops[c / 64] & (1u64 << (c % 64))) != 0 {
                    found = c;
                    break;
                }
            }
            x = found;
            if x == 0 {
                break;
            }
        }
        x
    };

    // Test 1: default 8-col stops across word boundaries and huge n.
    for &from in &[0, 1, 7, 8, 63, 64, 65, 511, 512, 1016, 1022, 1023] {
        for &n in &[0, 1, 2, 7, 8, 9, 63, 64, 65, 127, 128, 1024, 999_999] {
            assert_eq!(
                term.next_tab_stop_n(from, n),
                ref_next(&term, from, n),
                "default next_tab_stop_n(from={from}, n={n})"
            );
            assert_eq!(
                term.prev_tab_stop_n(from, n),
                ref_prev(&term, from, n),
                "default prev_tab_stop_n(from={from}, n={n})"
            );
        }
    }

    // Test 2: worst-case dense tab stops (all 1024 bits set).
    term.tab_stops = [u64::MAX; super::TAB_STOP_WORDS];
    for &from in &[0, 1, 62, 63, 64, 127, 128, 511, 512, 960, 1022, 1023] {
        for &n in &[1, 2, 63, 64, 65, 500, 1023, 1024, 65535] {
            assert_eq!(
                term.next_tab_stop_n(from, n),
                ref_next(&term, from, n),
                "dense next_tab_stop_n(from={from}, n={n})"
            );
            assert_eq!(
                term.prev_tab_stop_n(from, n),
                ref_prev(&term, from, n),
                "dense prev_tab_stop_n(from={from}, n={n})"
            );
        }
    }

    // Test 3: non-multiple-of-64 column width with stops set past `cols - 1`.
    let mut narrow = Terminal::new(70, 2);
    narrow.tab_stops = [u64::MAX; super::TAB_STOP_WORDS];
    assert_eq!(narrow.next_tab_stop_n(0, 69), 69);
    assert_eq!(narrow.next_tab_stop_n(0, 70), 69);
    assert_eq!(narrow.next_tab_stop_n(68, 5), 69);
    assert_eq!(narrow.prev_tab_stop_n(69, 69), 0);
    assert_eq!(narrow.prev_tab_stop_n(69, 100), 0);

    // Test 4: CSI I and CSI Z charge grid_op_budget and stop when exhausted.
    let before = term.grid_op_budget;
    parser.advance(&mut term, b"\x1b[1;1H\x1b[500I\x1b[200Z");
    assert_eq!(term.cursor_x, 300);
    assert_eq!(before - term.grid_op_budget, 2);

    term.grid_op_budget = 0;
    parser.advance(&mut term, b"\x1b[10I\x1b[10Z");
    assert_eq!(term.cursor_x, 300, "exhausted budget must skip CHT/CBT");
}

#[test]
fn pen_cached_effective_colors_palette_and_print_fast_path_wide_overlap() {
    let mut term = Terminal::new(12, 3);
    let mut parser = vte::Parser::new();

    // 1) Bold-bright ANSI color, palette mutation, inverse, save/restore, alt screen, DECSTR.
    parser.advance(&mut term, b"\x1b[31;1mA\x1b7");
    assert_eq!(term.visible_row(0)[0].fg, ANSI_16[9]);
    assert!(term.visible_row(0)[0].is_bold());

    let mut custom = ANSI_16;
    custom[9] = Rgb(0xDE, 0xAD, 0xBE);
    custom[1] = Rgb(0x11, 0x22, 0x33);
    term.set_palette(custom);
    // Cached eff_fg must immediately reflect the updated palette!
    parser.advance(&mut term, b"B");
    assert_eq!(term.visible_row(0)[1].fg, Rgb(0xDE, 0xAD, 0xBE));

    // Unbold updates cached eff_fg from bright palette[9] to normal palette[1].
    parser.advance(&mut term, b"\x1b[22mC");
    assert_eq!(term.visible_row(0)[2].fg, Rgb(0x11, 0x22, 0x33));

    // Inverse swaps eff_fg and eff_bg.
    parser.advance(&mut term, b"\x1b[7mD");
    assert_eq!(term.visible_row(0)[3].fg, DEFAULT_BG);
    assert_eq!(term.visible_row(0)[3].bg, Rgb(0x11, 0x22, 0x33));

    // Restore cursor (`ESC 8`) refreshes saved pen against the updated custom palette.
    parser.advance(&mut term, b"\x1b8E");
    assert_eq!(term.visible_row(0)[1].ch, 'E');
    assert_eq!(term.visible_row(0)[1].fg, Rgb(0xDE, 0xAD, 0xBE));

    // Alt-screen save/restore preserves cached pen colors cleanly.
    parser.advance(&mut term, b"\x1b[?1049h\x1b[32mX\x1b[?1049lF");
    assert_eq!(term.visible_row(0)[2].ch, 'F');
    assert_eq!(term.visible_row(0)[2].fg, Rgb(0xDE, 0xAD, 0xBE));

    // 2) print_ascii_fast overwriting lead & spacer halves of wide chars clears partner with BCE.
    let bce_bg = Rgb(0x10, 0x20, 0x30);
    parser.advance(&mut term, "\x1b[2;1H\x1b[0m中漢".as_bytes());
    assert_wide_invariants(term.visible_row(1));
    // Overwrite lead cell (col 0) of '中' with ASCII 'x' using BCE bg -> col 1 must be blanked with BCE bg.
    parser.advance(&mut term, b"\x1b[2;1H\x1b[48;2;16;32;48mx");
    assert_wide_invariants(term.visible_row(1));
    assert_eq!(term.visible_row(1)[0].ch, 'x');
    assert_eq!(term.visible_row(1)[0].bg, bce_bg);
    assert_eq!(term.visible_row(1)[1].ch, ' ');
    assert_eq!(term.visible_row(1)[1].bg, bce_bg);
    assert!(!term.visible_row(1)[1].is_wide_spacer());

    // Overwrite spacer cell (col 3) of '漢' with ASCII 'y' -> col 2 must be blanked with BCE bg.
    parser.advance(&mut term, b"\x1b[2;4Hy");
    assert_wide_invariants(term.visible_row(1));
    assert_eq!(term.visible_row(1)[2].ch, ' ');
    assert_eq!(term.visible_row(1)[2].bg, bce_bg);
    assert!(!term.visible_row(1)[2].is_wide());
    assert_eq!(term.visible_row(1)[3].ch, 'y');

    // 3) ASCII after pending ZWJ routes through print_slow, clears zwj_pending, and prints cleanly.
    parser.advance(&mut term, "\x1b[3;1H\x1b[0m\u{1F468}\u{200D}Z".as_bytes());
    assert!(!term.grapheme.zwj_pending);
    assert_eq!(term.visible_row(2)[0].ch, '\u{1F468}');
    assert!(term.visible_row(2)[0].is_wide());
    assert_eq!(term.visible_row(2)[2].ch, 'Z');
}

#[test]
fn csi_0j_home_fast_path_and_alt_cells_cache_cleanup() {
    let mut term = Terminal::new(10, 4);
    let mut parser = vte::Parser::new();

    // Rotate grid_top via scrolling, then run CSI H + CSI 0 J with BCE bg.
    parser.advance(&mut term, b"L0\r\nL1\r\nL2\r\nL3\r\nL4\r\nL5");
    assert_ne!(term.grid_top, 0);
    let _ = term.take_dirty_state();
    let bce_bg = Rgb(0x33, 0x44, 0x55);
    let budget_before = term.grid_op_budget;

    parser.advance(&mut term, b"\x1b[48;2;51;68;85m\x1b[H\x1b[0J");
    assert_eq!(term.grid_top, 0, "CSI 0 J at (0,0) must flatten grid_top");
    assert!(term.is_all_dirty(), "CSI 0 J at (0,0) must mark all dirty");
    assert_eq!(budget_before - term.grid_op_budget, term.cells.len());
    assert!(
        term.cells
            .iter()
            .all(|c| c.ch == ' ' && c.bg == bce_bg && !c.is_wide() && !c.is_wide_spacer())
    );

    // Enter & leave alt screen so alt_cells_cache is populated, then resize -> cache released.
    parser.advance(&mut term, b"\x1b[?1049hALT\x1b[?1049l");
    assert!(term.alt_cells_cache.is_some());
    term.resize(12, 5);
    assert!(
        term.alt_cells_cache.is_none(),
        "resize must release dead alt_cells_cache capacity"
    );

    // Enter & leave alt screen again, then RIS (`ESC c`) -> cache released.
    parser.advance(&mut term, b"\x1b[?1049hALT\x1b[?1049l");
    assert!(term.alt_cells_cache.is_some());
    parser.advance(&mut term, b"\x1bc");
    assert!(
        term.alt_cells_cache.is_none(),
        "RIS must release alt_cells_cache capacity"
    );
}

#[test]
fn cell_size_is_12_bytes_and_hyperlinks_do_not_allocate_until_osc8() {
    assert_eq!(size_of::<Cell>(), 12);
    assert!(
        size_of::<Terminal>() <= 680,
        "boxed HyperlinkStore, SavedScreen & packed Pen should keep Terminal <= 680 B (was {})",
        size_of::<Terminal>()
    );

    let mut term = Terminal::new(80, 24);
    let mut parser = vte::Parser::new();
    parser.advance(&mut term, b"plain ASCII fast path output 1234567890\r\n");

    assert!(term.hyperlink_store.is_none());
    assert_eq!(term.hyperlink_max_cell_key, 0);
    assert!(term.active_hyperlink.is_none());
}

#[test]
fn osc8_hyperlinks_parse_coalesce_wrap_and_reject_unsafe_schemes() {
    let mut term = Terminal::new(12, 5);
    let mut parser = vte::Parser::new();

    // Basic OSC 8 with params + ST terminator and URI containing `;`.
    parser.advance(
        &mut term,
        b"go \x1b]8;id=doc1;https://example.com/a;b=1\x1b\\docs\x1b]8;;\x1b\\ ok",
    );
    assert_eq!(term.url_at_screen_pos(0, 0), None);
    assert_eq!(term.url_at_screen_pos(0, 2), None);
    let hit = term.url_at_screen_pos(0, 4).unwrap();
    assert_eq!(hit.url, "https://example.com/a;b=1");
    assert_eq!(hit.start, GridPoint { abs_row: 0, col: 3 });
    assert_eq!(hit.end, GridPoint { abs_row: 0, col: 6 });
    assert_eq!(term.url_at_screen_pos(0, 7), None);

    // Unsafe schemes must be rejected and must not leave an active link.
    parser.advance(
        &mut term,
        b"\r\n\x1b]8;;file:///etc/passwd\x07bad\x1b]8;;javascript:alert(1)\x07bad2",
    );
    assert!(term.active_hyperlink.is_none());
    assert_eq!(term.url_at_screen_pos(1, 0), None);
    assert_eq!(term.url_at_screen_pos(1, 4), None);

    // Soft-wrapped OSC 8 link across two rows coalesces into one start..=end range.
    parser.advance(
        &mut term,
        b"\r\n12345678\x1b]8;;https://rust-lang.org/learn\x07WRAPPEDLINK\x1b]8;;\x07!",
    );
    let from_top = term.url_at_screen_pos(2, 9).unwrap();
    let from_bot = term.url_at_screen_pos(3, 3).unwrap();
    assert_eq!(from_top, from_bot);
    assert_eq!(from_top.url, "https://rust-lang.org/learn");
    assert_eq!(from_top.start, GridPoint { abs_row: 2, col: 8 });
    assert_eq!(from_top.end, GridPoint { abs_row: 3, col: 6 });
    assert_eq!(term.url_at_screen_pos(3, 7), None);

    // Wide CJK glyphs inside OSC 8 cover both lead and spacer columns.
    parser.advance(
        &mut term,
        "\r\n\x1b]8;;https://example.jp\x07中文\x1b]8;;\x07".as_bytes(),
    );
    for col in 0..4 {
        let wide_hit = term.url_at_screen_pos(4, col).unwrap();
        assert_eq!(wide_hit.url, "https://example.jp");
        assert_eq!(wide_hit.start, GridPoint { abs_row: 4, col: 0 });
        assert_eq!(wide_hit.end, GridPoint { abs_row: 4, col: 3 });
    }
}

#[test]
fn osc8_hyperlinks_handle_alt_screen_scrollback_eviction_and_resets() {
    let mut term = Terminal::with_config(20, 3, DEFAULT_FG, DEFAULT_BG, 2);
    let mut parser = vte::Parser::new();

    parser.advance(&mut term, b"\x1b]8;;https://primary.example\x07PRIM\x1b]8;;\x07");
    assert_eq!(
        term.url_at_screen_pos(0, 1).map(|d| d.url),
        Some("https://primary.example".to_string())
    );

    // Alt-screen isolation: primary link is hidden, alt link works and doesn't leak back.
    parser.advance(
        &mut term,
        b"\x1b[?1049h\x1b]8;;https://alt.example\x07ALTLINK\x1b]8;;\x07",
    );
    assert_eq!(
        term.url_at_screen_pos(0, 2).map(|d| d.url),
        Some("https://alt.example".to_string())
    );
    parser.advance(&mut term, b"\x1b[?1049l");
    assert_eq!(
        term.url_at_screen_pos(0, 2).map(|d| d.url),
        Some("https://primary.example".to_string())
    );
    assert_eq!(term.url_at_screen_pos(0, 5), None);

    // Push primary link into scrollback (rows=3, max_scrollback=2).
    parser.advance(
        &mut term,
        b"\r\nL1\r\nL2\r\n\x1b]8;;https://live.example\x07LIVE\x1b]8;;\x07",
    );
    assert_eq!(term.scrollback_len(), 1);
    assert!(term.scroll_to_top());
    assert_eq!(
        term.url_at_screen_pos(0, 0).map(|d| d.url),
        Some("https://primary.example".to_string())
    );
    term.scroll_to_bottom();

    // Scroll 2 more lines so row 0 (`primary.example`) is evicted from scrollback!
    parser.advance(&mut term, b"\r\nL4\r\nL5");
    assert_eq!(term.scrollback_len(), 2);
    assert!(
        !term
            .hyperlink_store
            .as_deref()
            .is_some_and(|s| s.id_by_url.contains_key("https://primary.example"))
    );
    assert!(term.scroll_to_top());
    // Scrollback holds [L1, L2], and `live.example` sits at screen_row 2 (live row 0).
    assert_eq!(row_text(term.visible_row(2)), "LIVE");
    assert_eq!(
        term.url_at_screen_pos(2, 0).map(|d| d.url),
        Some("https://live.example".to_string())
    );
    term.scroll_to_bottom();

    // CSI 3 J clears scrollback and shifts remaining live spans cleanly.
    parser.advance(
        &mut term,
        b"\r\n\x1b]8;;https://stay.example\x07STAY\x1b]8;;\x07",
    );
    parser.advance(&mut term, b"\x1b[3J");
    assert_eq!(term.scrollback_len(), 0);
    assert_eq!(
        term.url_at_screen_pos(2, 1).map(|d| d.url),
        Some("https://stay.example".to_string())
    );

    // DECSTR closes an open active_hyperlink without wiping already-printed spans.
    parser.advance(&mut term, b"\x1b]8;;https://open.example\x07\x1b[!pPLAIN");
    assert!(term.active_hyperlink.is_none());
    assert!(
        !term
            .hyperlink_store
            .as_deref()
            .is_some_and(|s| s.id_by_url.contains_key("https://open.example"))
    );
    assert_eq!(term.url_at_screen_pos(2, 5), None);
    assert_eq!(
        term.url_at_screen_pos(2, 1).map(|d| d.url),
        Some("https://stay.example".to_string())
    );

    // CSI 2 J clears live spans.
    parser.advance(&mut term, b"\x1b[2J");
    assert_eq!(term.hyperlink_spans_len(), 0);
    assert_eq!(term.hyperlink_max_cell_key, 0);

    // RIS clears everything and releases the boxed store.
    parser.advance(&mut term, b"\x1b[H\x1b]8;;https://ris.example\x07RIS\x1b]8;;\x07\x1bc");
    assert!(term.hyperlink_store.is_none());
    assert_eq!(term.hyperlink_max_cell_key, 0);
    assert!(term.active_hyperlink.is_none());
}

#[test]
fn osc8_spans_split_shift_and_prune_on_overwrite_erase_dch_ich_il_dl_and_caps() {
    let mut term = Terminal::new(12, 4);
    let mut parser = vte::Parser::new();

    // Overwriting middle of a span with plain ASCII splits it into two spans.
    parser.advance(&mut term, b"\x1b]8;;https://split.example\x07ABCDEFGH\x1b]8;;\x07");
    parser.advance(&mut term, b"\x1b[1;4Hxx");
    let left = term.url_at_screen_pos(0, 1).unwrap();
    assert_eq!(left.start, GridPoint { abs_row: 0, col: 0 });
    assert_eq!(left.end, GridPoint { abs_row: 0, col: 2 });
    assert_eq!(term.url_at_screen_pos(0, 3), None);
    assert_eq!(term.url_at_screen_pos(0, 4), None);
    let right = term.url_at_screen_pos(0, 6).unwrap();
    assert_eq!(right.start, GridPoint { abs_row: 0, col: 5 });
    assert_eq!(right.end, GridPoint { abs_row: 0, col: 7 });

    // ICH (`CSI 2 @`) at col 1 shifts spans right and clips at cols.
    parser.advance(&mut term, b"\x1b[1;2H\x1b[2@");
    assert_eq!(term.url_at_screen_pos(0, 0).unwrap().end.col, 0);
    assert_eq!(term.url_at_screen_pos(0, 1), None);
    assert_eq!(term.url_at_screen_pos(0, 2), None);
    let shifted_mid = term.url_at_screen_pos(0, 3).unwrap();
    assert_eq!(shifted_mid.start.col, 3);
    assert_eq!(shifted_mid.end.col, 4);
    let shifted_right = term.url_at_screen_pos(0, 8).unwrap();
    assert_eq!(shifted_right.start.col, 7);
    assert_eq!(shifted_right.end.col, 9);

    // DCH (`CSI 2 P`) at col 1 removes blanks and rejoins adjacent same-ID spans!
    parser.advance(&mut term, b"\x1b[1;2H\x1b[2P");
    let rejoined = term.url_at_screen_pos(0, 1).unwrap();
    assert_eq!(rejoined.start.col, 0);
    assert_eq!(rejoined.end.col, 2);

    // ECH (`CSI 2 X`) and EL (`CSI 0 K`).
    parser.advance(&mut term, b"\x1b[1;1H\x1b[2X");
    assert_eq!(term.url_at_screen_pos(0, 0), None);
    assert_eq!(term.url_at_screen_pos(0, 1), None);
    assert!(term.url_at_screen_pos(0, 2).is_some());
    parser.advance(&mut term, b"\x1b[1;6H\x1b[0K");
    assert_eq!(term.url_at_screen_pos(0, 6), None);

    // IL (`CSI 1 L`) shifts row 0 down to row 1; DL (`CSI 1 M`) shifts row 1 back to row 0.
    parser.advance(&mut term, b"\x1b[1;1H\x1b[1L");
    assert_eq!(term.url_at_screen_pos(0, 2), None);
    assert!(term.url_at_screen_pos(1, 2).is_some());
    parser.advance(&mut term, b"\x1b[1;1H\x1b[1M");
    assert!(term.url_at_screen_pos(0, 2).is_some());

    // Bounded capacity caps under flood (MAX_HYPERLINKS=512, MAX_HYPERLINK_SPANS=4096).
    let mut big = Terminal::new(80, 10);
    for i in 0..600usize {
        let seq = format!("\x1b]8;;https://example.com/{i}\x07x\x1b]8;;\x07 ");
        parser.advance(&mut big, seq.as_bytes());
    }
    let store = big.hyperlink_store.as_deref().unwrap();
    assert!(store.urls_by_id.len() <= super::MAX_HYPERLINKS);
    assert_eq!(store.urls_by_id.len(), store.id_by_url.len());
    assert!(store.spans.len() <= super::MAX_HYPERLINK_SPANS);
}

#[test]
fn detects_plain_text_urls_across_soft_wrapped_scrollback_and_live_rows() {
    let mut term = Terminal::with_config(16, 3, DEFAULT_FG, DEFAULT_BG, 10);
    let mut parser = vte::Parser::new();

    // Soft-wrapped URL spans 3 rows, then scrolls top row into scrollback.
    parser.advance(
        &mut term,
        b"See (https://en.wikipedia.org/wiki/Rust_(programming_language)).\r\nnext",
    );
    assert!(term.scrollback_len() >= 1);

    // Hovering on live row 0 (part of the wrapped URL) resolves the full URL across scrollback!
    let hit = term.url_at_screen_pos(0, 4).unwrap();
    assert_eq!(
        hit.url,
        "https://en.wikipedia.org/wiki/Rust_(programming_language)"
    );
    assert_eq!(hit.start, GridPoint { abs_row: 0, col: 5 });
    assert_eq!(hit.end.abs_row, 3);

    // Hovering on non-URL text returns None.
    assert_eq!(term.url_at_screen_pos(2, 1), None);
}

#[test]
fn triple_click_select_line_at_selects_full_logical_wrapped_line_and_trims_blanks() {
    let mut term = Terminal::with_config(10, 4, DEFAULT_FG, DEFAULT_BG, 10);
    let mut parser = vte::Parser::new();

    // Row 0..=1: soft-wrapped logical line "0123456789abcdef" (16 chars across 2 rows of width 10).
    // Row 2: single line "hi 你好" (with wide chars + trailing blanks).
    // Row 3: all blank.
    parser.advance(&mut term, "0123456789abcdef\r\nhi 你好\r\n".as_bytes());
    let _ = term.take_dirty_state();

    // Triple-clicking either row 0 or row 1 selects the full wrapped logical line without `\n`.
    assert!(term.select_line_at(1));
    assert_eq!(term.selected_text().as_deref(), Some("0123456789abcdef"));
    let dirty = term.take_dirty_state();
    assert!(!dirty.all);
    assert!(dirty.is_row_dirty(0));
    assert!(dirty.is_row_dirty(1));
    assert!(!dirty.is_row_dirty(2));

    // Triple-clicking row 2 selects through the trailing wide char's spacer and trims trailing blanks.
    assert!(term.select_line_at(2));
    assert_eq!(term.selected_text().as_deref(), Some("hi 你好"));
    let sel = term.selection.unwrap();
    assert_eq!(sel.anchor, GridPoint { abs_row: 2, col: 0 });
    assert_eq!(sel.end, GridPoint { abs_row: 2, col: 6 });

    // Triple-clicking a blank row selects full row width and selected_text() yields None.
    assert!(term.select_line_at(3));
    assert_eq!(term.selected_text(), None);
    let blank_sel = term.selection.unwrap();
    assert_eq!(blank_sel.anchor, GridPoint { abs_row: 3, col: 0 });
    assert_eq!(blank_sel.end, GridPoint { abs_row: 3, col: 9 });

    // Out-of-bounds row returns false.
    assert!(!term.select_line_at(4));
}

#[test]
fn osc8_and_url_edge_cases_widen_ich_wide_spacer_wrap_pad_and_resize_orphan() {
    let mut parser = vte::Parser::new();

    // 1a) widen_last_grapheme same-row after OSC 8 closed (even when earlier spans follow):
    // must re-intern URL rather than dangling an evicted ID.
    let mut term = Terminal::new(10, 3);
    parser.advance(
        &mut term,
        "\x1b[2;1H\x1b]8;;https://later.example\x07L\x1b]8;;\x07\x1b[1;1H\x1b]8;;https://heart.example\x07\u{2764}\x1b]8;;\x07\u{FE0F}".as_bytes(),
    );
    let hit0 = term.url_at_screen_pos(0, 0).unwrap();
    let hit1 = term.url_at_screen_pos(0, 1).unwrap();
    assert_eq!(hit0.url, "https://heart.example");
    assert_eq!(hit0, hit1);
    assert_eq!(hit0.start, GridPoint { abs_row: 0, col: 0 });
    assert_eq!(hit0.end, GridPoint { abs_row: 0, col: 1 });

    // 1b) widen_last_grapheme auto-wrap at last column after OSC 8 closed:
    // clears old last_col and re-interns URL on wrapped next_row cols 0..=1.
    let mut wrap_term = Terminal::new(4, 3);
    parser.advance(
        &mut wrap_term,
        "abc\x1b]8;;https://wrapheart.example\x07\u{2764}\x1b]8;;\x07\u{FE0F}".as_bytes(),
    );
    assert_eq!(wrap_term.url_at_screen_pos(0, 3), None);
    let wrapped_hit = wrap_term.url_at_screen_pos(1, 0).unwrap();
    assert_eq!(wrapped_hit.url, "https://wrapheart.example");
    assert_eq!(wrapped_hit.start, GridPoint { abs_row: 1, col: 0 });
    assert_eq!(wrapped_hit.end, GridPoint { abs_row: 1, col: 1 });
    assert_eq!(wrap_term.url_at_screen_pos(1, 1), Some(wrapped_hit));

    // 2) ICH (`CSI 2 @`) at a wide spacer cell inside an OSC 8 span clears BOTH the blanked
    // lead (col 0) and the blanked spacer shifted to col 1+2=3, while shifting col 2 ('A') to 4.
    let mut ich_term = Terminal::new(8, 2);
    parser.advance(
        &mut ich_term,
        "\x1b]8;;https://ich.example\x07中A\x1b]8;;\x07".as_bytes(),
    );
    parser.advance(&mut ich_term, b"\x1b[1;2H\x1b[2@");
    assert_eq!(ich_term.url_at_screen_pos(0, 0), None);
    assert_eq!(ich_term.url_at_screen_pos(0, 1), None);
    assert_eq!(ich_term.url_at_screen_pos(0, 2), None);
    assert_eq!(ich_term.url_at_screen_pos(0, 3), None);
    let shifted_a = ich_term.url_at_screen_pos(0, 4).unwrap();
    assert_eq!(shifted_a.url, "https://ich.example");
    assert_eq!(shifted_a.start, GridPoint { abs_row: 0, col: 4 });
    assert_eq!(shifted_a.end, GridPoint { abs_row: 0, col: 4 });

    // 3) Hovering a wrap-padding `CELL_WIDE_SPACER | CELL_WRAP` cell at the right margin
    // right after a plain-text URL must return None (never spuriously map to col - 1).
    let mut pad_term = Terminal::new(12, 3);
    // "http://a.b/" is 11 cols (0..=10); next wide char '中' in path forces wrap-padding spacer at col 11.
    parser.advance(&mut pad_term, "http://a.b/中".as_bytes());
    assert!(pad_term.visible_row(0)[11].is_wide_spacer());
    assert!(pad_term.visible_row(0)[11].is_wrapped());
    assert!(!pad_term.visible_row(0)[10].is_wide());
    assert_eq!(
        pad_term.url_at_screen_pos(0, 10).map(|d| d.url),
        Some("http://a.b/中".to_string())
    );
    assert_eq!(pad_term.url_at_screen_pos(0, 11), None);

    // 4) Narrowing resize that orphans a wide lead cell inside an OSC 8 span clears that
    // blanked cell's hyperlink on both live screen and saved primary screen (while on alt screen).
    let mut resize_term = Terminal::new(6, 2);
    parser.advance(
        &mut resize_term,
        "\x1b]8;;https://resize.example\x07ab中\x1b]8;;\x07".as_bytes(),
    );
    // Enter alt screen and write another wide char at cols 2..=3 on alt screen too.
    parser.advance(
        &mut resize_term,
        "\x1b[?1049h\x1b]8;;https://altresize.example\x07xy漢\x1b]8;;\x07".as_bytes(),
    );
    // Resize cols 6 -> 3: col 2 held wide lead ('漢' on alt, '中' on saved primary) -> blanked!
    resize_term.resize(3, 2);
    assert_eq!(resize_term.visible_row(0)[2].ch, ' ');
    assert_eq!(resize_term.url_at_screen_pos(0, 2), None);
    assert_eq!(
        resize_term.url_at_screen_pos(0, 1).map(|d| d.url),
        Some("https://altresize.example".to_string())
    );
    // Leave alt screen and check saved primary screen too.
    parser.advance(&mut resize_term, b"\x1b[?1049l");
    assert_eq!(resize_term.visible_row(0)[2].ch, ' ');
    assert_eq!(resize_term.url_at_screen_pos(0, 2), None);
    assert_eq!(
        resize_term.url_at_screen_pos(0, 1).map(|d| d.url),
        Some("https://resize.example".to_string())
    );
}

fn assert_hyperlink_store_invariants(term: &Terminal) {
    let Some(store) = term.hyperlink_store.as_deref() else {
        assert_eq!(term.hyperlink_max_cell_key, 0);
        assert!(term.active_hyperlink.is_none());
        return;
    };
    assert_eq!(
        store.urls_by_id.len(),
        store.id_by_url.len(),
        "urls_by_id and id_by_url must stay in 1:1 bijection"
    );
    let mut counts: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
    let mut prev: Option<super::HyperlinkSpan> = None;
    for &span in &store.spans {
        assert!(
            span.mono_row >= term.scrollback_evicted_rows,
            "span mono_row {} below evicted watermark {}",
            span.mono_row,
            term.scrollback_evicted_rows
        );
        assert!(span.start_col <= span.end_col);
        assert!(
            store.urls_by_id.contains_key(&span.id),
            "dangling hyperlink span id {}",
            span.id
        );
        if let Some(p) = prev {
            assert!(
                p.mono_row < span.mono_row
                    || (p.mono_row == span.mono_row && p.end_col < span.start_col),
                "spans must stay strictly sorted and non-overlapping: {p:?} before {span:?}"
            );
        }
        prev = Some(span);
        *counts.entry(span.id).or_insert(0) += 1;
    }
    for (&id, (url, refcount)) in &store.urls_by_id {
        assert_eq!(store.id_by_url.get(url.as_ref()), Some(&id));
        let actual = counts.get(&id).copied().unwrap_or(0);
        assert_eq!(
            *refcount, actual,
            "refcount mismatch for id={id} url={url:?}"
        );
        assert!(
            actual > 0 || term.active_hyperlink == Some(id),
            "unreferenced inactive url leaked: id={id} url={url:?}"
        );
    }
    let expected_key = store
        .spans
        .back()
        .copied()
        .map_or(0, Terminal::pack_span_max_key);
    assert_eq!(term.hyperlink_max_cell_key, expected_key);
}

#[test]
fn osc8_overwrite_storm_is_bounded_by_grid_op_budget() {
    use std::time::Instant;

    let mut term = Terminal::new(80, 128);
    let mut parser = super::BoundedVteParser::new();

    // Populate `MAX_HYPERLINK_SPANS` spans across rows (row 0 col 0 + 4095 later spans).
    parser.advance(&mut term, b"\x1b]8;;https://a.example\x07ab\x1b]8;;\x07");
    for r in 1..128usize {
        parser.advance(&mut term, format!("\x1b[{};1H", r + 1).as_bytes());
        for c in 0..33usize {
            if term.hyperlink_spans_len() >= super::MAX_HYPERLINK_SPANS {
                break;
            }
            let _ = c;
            parser.advance(&mut term, b"\x1b]8;;https://fill.example\x07x\x1b]8;;\x07 ");
        }
    }
    assert_eq!(term.hyperlink_spans_len(), super::MAX_HYPERLINK_SPANS);
    assert_hyperlink_store_invariants(&term);

    // 1) Same-ID `\ra` overwrite storm on row 0 col 0: fast O(log N) in-place path + budgeted.
    term.reset_read_budget();
    let budget_before = term.grid_op_budget;
    parser.advance(&mut term, b"\x1b[1;1H\x1b]8;;https://a.example\x07");
    let storm = b"\ra".repeat(20_000);
    let t0 = Instant::now();
    parser.advance(&mut term, &storm);
    assert!(
        t0.elapsed().as_millis() < 250,
        "same-ID \\ra storm took {:?}",
        t0.elapsed()
    );
    assert!(
        term.grid_op_budget < budget_before,
        "\\ra overwrite storm must consume grid_op_budget"
    );
    assert_hyperlink_store_invariants(&term);

    // 2) Middle-of-deque split/merge overwrite storm (row 64, middle of 4096 spans)
    //    exhausts `grid_op_budget` cleanly without quadratic CPU blowup.
    let mid_row = 64usize;
    parser.advance(
        &mut term,
        format!("\x1b[{};1H\x1b]8;;https://mid.example\x07abc\x1b]8;;\x07", mid_row + 1).as_bytes(),
    );
    term.reset_read_budget();
    let mut split_storm = Vec::new();
    let mid_pair = format!(
        "\x1b[{r};2H\x1b]8;;\x07x\x1b[{r};2H\x1b]8;;https://mid.example\x07b",
        r = mid_row + 1
    );
    for _ in 0..2_500 {
        split_storm.extend_from_slice(mid_pair.as_bytes());
    }
    let t1 = Instant::now();
    parser.advance(&mut term, &split_storm);
    assert!(
        t1.elapsed().as_millis() < 250,
        "splice overwrite storm took {:?}",
        t1.elapsed()
    );
    assert!(
        term.is_read_budget_exhausted(),
        "sustained splice overwrite storm must exhaust grid_op_budget"
    );
    assert_hyperlink_store_invariants(&term);

    // 3) Evicting a front hyperlink with `k` contiguous front spans charges at least `k`,
    //    and exhausted budget rejects new unique-URL evictions without scanning.
    let mut cap_term = Terminal::new(80, 32);
    for _ in 0..20 {
        parser.advance(&mut cap_term, b"\x1b]8;;https://front.example\x07x\x1b]8;;\x07 ");
    }
    for i in 1..super::MAX_HYPERLINKS {
        let seq = format!("\x1b]8;;https://u{i}.example\x07x\x1b]8;;\x07 ");
        parser.advance(&mut cap_term, seq.as_bytes());
    }
    assert_eq!(
        cap_term.hyperlink_store.as_deref().unwrap().urls_by_id.len(),
        super::MAX_HYPERLINKS
    );
    cap_term.grid_op_budget = 0;
    assert_eq!(cap_term.intern_hyperlink("https://overflow.example"), None);
    assert!(
        cap_term
            .hyperlink_store
            .as_deref()
            .unwrap()
            .id_by_url
            .contains_key("https://front.example")
    );

    cap_term.reset_read_budget();
    let before = cap_term.grid_op_budget;
    parser.advance(
        &mut cap_term,
        b"\x1b]8;;https://overflow.example\x07x\x1b]8;;\x07",
    );
    assert!(
        before - cap_term.grid_op_budget >= 20,
        "evicting 20 contiguous front spans must charge >= 20 budget (charged {})",
        before - cap_term.grid_op_budget
    );
    assert_hyperlink_store_invariants(&cap_term);
}

#[test]
fn osc8_refcounted_eviction_and_widen_last_grapheme_at_full_span_cap() {
    let mut term = Terminal::new(80, 128);
    let mut parser = vte::Parser::new();

    // Fill hyperlink store to exact MAX_HYPERLINK_SPANS with distinct URLs + filler spans.
    let mut idx = 0usize;
    'fill: for r in 0..127usize {
        parser.advance(&mut term, format!("\x1b[{};1H", r + 1).as_bytes());
        for _ in 0..35usize {
            if term.hyperlink_spans_len() >= super::MAX_HYPERLINK_SPANS - 1 {
                break 'fill;
            }
            let seq = format!("\x1b]8;;https://ex.test/{}\x07x\x1b]8;;\x07 ", idx % 400);
            parser.advance(&mut term, seq.as_bytes());
            idx += 1;
        }
    }
    assert_eq!(term.hyperlink_spans_len(), super::MAX_HYPERLINK_SPANS - 1);

    // Add one last span so spans.len() == MAX_HYPERLINK_SPANS, then close OSC 8 and send VS16
    // (`\u{FE0F}`) to trigger `widen_last_grapheme` at full `MAX_HYPERLINK_SPANS` ([LOW-6]).
    parser.advance(
        &mut term,
        "\x1b[128;1H\x1b]8;;https://heart-full.example\x07\u{2764}\x1b]8;;\x07".as_bytes(),
    );
    assert_eq!(term.hyperlink_spans_len(), super::MAX_HYPERLINK_SPANS);
    // Also place an adjacent span at col 1 that gets split/preserved so span count stays at cap.
    parser.advance(&mut term, "\u{FE0F}".as_bytes());

    let hit0 = term.url_at_screen_pos(127, 0).unwrap();
    let hit1 = term.url_at_screen_pos(127, 1).unwrap();
    assert_eq!(hit0.url, "https://heart-full.example");
    assert_eq!(hit0, hit1);
    assert_eq!(hit0.start, GridPoint { abs_row: 127, col: 0 });
    assert_eq!(hit0.end, GridPoint { abs_row: 127, col: 1 });
    assert_hyperlink_store_invariants(&term);
}

#[test]
fn osc8_monotonic_scrollback_eviction_preserves_lookups_and_reclaims_urls() {
    let mut term = Terminal::with_config(40, 4, DEFAULT_FG, DEFAULT_BG, 5);
    let mut parser = vte::Parser::new();

    // Emit 25 lines with links; max_scrollback=5 + rows=4 => 16 rows evicted monotonically.
    for i in 0..25usize {
        if i > 0 {
            parser.advance(&mut term, b"\r\n");
        }
        let seq = format!("\x1b]8;;https://line.test/{i}\x07L{i:02}\x1b]8;;\x07 tail");
        parser.advance(&mut term, seq.as_bytes());
    }

    assert_eq!(term.scrollback_len(), 5);
    assert_eq!(term.scrollback_evicted_rows, 16);
    assert_hyperlink_store_invariants(&term);

    // Evicted URLs (0..16) must be reclaimed in O(1); surviving URLs (16..25) must remain.
    let store = term.hyperlink_store.as_deref().unwrap();
    assert_eq!(store.urls_by_id.len(), 9);
    for old in 0..16usize {
        assert!(!store.id_by_url.contains_key(format!("https://line.test/{old}").as_str()));
    }

    // Live rows (screen_row 0..4) correspond to lines 21, 22, 23, 24 (abs_row 5..9).
    for r in 0..4usize {
        let hit = term.url_at_screen_pos(r, 1).unwrap();
        assert_eq!(hit.url, format!("https://line.test/{}", 21 + r));
        assert_eq!(hit.start, GridPoint { abs_row: 5 + r, col: 0 });
        assert_eq!(hit.end, GridPoint { abs_row: 5 + r, col: 2 });
        // Trailing plain ASCII after the link must not be linked.
        assert_eq!(term.url_at_screen_pos(r, 5), None);
    }

    // Scroll to top of scrollback: screen_row 0..4 shows lines 16, 17, 18, 19 (abs_row 0..4).
    assert!(term.scroll_to_top());
    for r in 0..4usize {
        let hit = term.url_at_screen_pos(r, 0).unwrap();
        assert_eq!(hit.url, format!("https://line.test/{}", 16 + r));
        assert_eq!(hit.start, GridPoint { abs_row: r, col: 0 });
        assert_eq!(hit.end, GridPoint { abs_row: r, col: 2 });
    }
    term.scroll_to_bottom();

    // Enter alt screen, run `CSI 3 J` (clear scrollback), leave alt screen:
    // primary scrollback links (16..21) evicted, primary live links (21..25) still at abs_row 0..4!
    parser.advance(&mut term, b"\x1b[?1049h\x1b[3J\x1b[?1049l");
    assert_eq!(term.scrollback_len(), 0);
    assert_eq!(term.scrollback_evicted_rows, 21);
    assert_hyperlink_store_invariants(&term);
    for r in 0..4usize {
        let hit = term.url_at_screen_pos(r, 1).unwrap();
        assert_eq!(hit.url, format!("https://line.test/{}", 21 + r));
        assert_eq!(hit.start, GridPoint { abs_row: r, col: 0 });
        assert_eq!(hit.end, GridPoint { abs_row: r, col: 2 });
    }
}

#[test]
fn osc8_wide_overlap_rep_and_grapheme_respect_grid_op_budget() {
    use std::time::Instant;

    let mut term = Terminal::new(160, 128);
    let mut parser = super::BoundedVteParser::new();

    // 1) Fill 2,048 front spans on rows 0..32 (64 single-cell spans per row).
    for r in 0..32usize {
        term.reset_read_budget();
        parser.advance(&mut term, format!("\x1b[{};1H", r + 1).as_bytes());
        for _ in 0..64usize {
            parser.advance(&mut term, b"\x1b]8;;https://front.example\x07x\x1b]8;;\x07 ");
        }
    }
    assert_eq!(term.hyperlink_spans_len(), 2048);

    // 2) Fill rows 32..96 with full-row wide chars covered by midpoint OSC 8 spans (64 spans).
    for r in 32..96usize {
        term.reset_read_budget();
        parser.advance(
            &mut term,
            format!("\x1b[{};1H\x1b]8;;https://wide.example\x07中\x1b[79b\x1b]8;;\x07", r + 1)
                .as_bytes(),
        );
    }
    assert_eq!(term.hyperlink_spans_len(), 2048 + 64);

    // 3) Fill trailing spans on rows 96..128 to hit exact MAX_HYPERLINK_SPANS (4096).
    'fill_tail: for r in 96..128usize {
        term.reset_read_budget();
        parser.advance(&mut term, format!("\x1b[{};1H", r + 1).as_bytes());
        for _ in 0..70usize {
            if term.hyperlink_spans_len() >= super::MAX_HYPERLINK_SPANS {
                break 'fill_tail;
            }
            parser.advance(&mut term, b"\x1b]8;;https://tail.example\x07y\x1b]8;;\x07 ");
        }
    }
    assert_eq!(term.hyperlink_spans_len(), super::MAX_HYPERLINK_SPANS);
    assert_hyperlink_store_invariants(&term);

    // Attack: move to row 32 col 0 and emit `'a'` + `CSI 65535 b` (9 bytes).
    // Once midpoint wide-char splits exhaust `grid_op_budget`, `CSI b` must break immediately
    // and `clear_wide_overlap_at_cold` must not perform unbudgeted midpoint splits.
    term.reset_read_budget();
    parser.advance(&mut term, b"\x1b[33;1H");
    let t0 = Instant::now();
    parser.advance(&mut term, b"a\x1b[65535b");
    assert!(
        t0.elapsed().as_millis() < 250,
        "wide-overlap REP storm took {:?}",
        t0.elapsed()
    );
    assert!(
        term.is_read_budget_exhausted(),
        "midpoint wide-overlap splits must exhaust grid_op_budget"
    );
    assert!(
        term.cursor_y < 60,
        "CSI b must break immediately when grid_op_budget hits 0 (cursor_y={})",
        term.cursor_y
    );
    // Later untouched wide rows still hold intact wide chars and hyperlinks.
    assert_eq!(term.visible_row(90)[0].ch, '中');
    assert_eq!(
        term.url_at_screen_pos(90, 0).map(|d| d.url),
        Some("https://wide.example".to_string())
    );
    assert_hyperlink_store_invariants(&term);

    // With grid_op_budget == 0, overwriting a wide char must not split its hyperlink span.
    let spans_before = term.hyperlink_store.as_deref().unwrap().spans.clone();
    parser.advance(&mut term, b"\x1b[91;1Ha");
    assert_eq!(
        term.hyperlink_store.as_deref().unwrap().spans,
        spans_before,
        "clear_wide_overlap_at_cold must bail out when grid_op_budget == 0"
    );

    // With grid_op_budget == 0, `widen_last_grapheme` and `narrow_last_grapheme` must bail out
    // of hyperlink clears without splitting/mutating spans.
    let mut gterm = Terminal::new(12, 3);
    let mut gparser = vte::Parser::new();

    // Case A: widen_last_grapheme (VS16) on an existing midpoint span with budget == 0.
    gparser.advance(
        &mut gterm,
        "\x1b[1;1H\x1b]8;;https://g.example\x07abcde\x1b]8;;\x07".as_bytes(),
    );
    gparser.advance(&mut gterm, "\x1b[1;2H\u{2764}".as_bytes());
    let spans_before_widen = gterm.hyperlink_store.as_deref().unwrap().spans.clone();
    gterm.grid_op_budget = 0;
    gparser.advance(&mut gterm, "\u{FE0F}".as_bytes());
    assert_eq!(
        gterm.hyperlink_store.as_deref().unwrap().spans,
        spans_before_widen,
        "widen_last_grapheme must not mutate hyperlink spans when grid_op_budget == 0"
    );
    assert_hyperlink_store_invariants(&gterm);

    // Case B: widen_last_grapheme wrap-to-next-row path at last column with budget == 0.
    gterm.reset_read_budget();
    gparser.advance(
        &mut gterm,
        "\x1b[2;10H\x1b]8;;https://wrap.example\x07xyz\x1b]8;;\x07\x1b[3;1H\x1b]8;;https://next.example\x07abcd\x1b]8;;\x07"
            .as_bytes(),
    );
    gparser.advance(&mut gterm, "\x1b[2;12H\u{2764}".as_bytes());
    let spans_before_wrap_widen = gterm.hyperlink_store.as_deref().unwrap().spans.clone();
    gterm.grid_op_budget = 0;
    gparser.advance(&mut gterm, "\u{FE0F}".as_bytes());
    assert_eq!(
        gterm.hyperlink_store.as_deref().unwrap().spans,
        spans_before_wrap_widen,
        "widen_last_grapheme wrap path must not mutate hyperlink spans when grid_op_budget == 0"
    );
    assert_hyperlink_store_invariants(&gterm);

    // Case C: narrow_last_grapheme (VS15) on a wide grapheme inside a span with budget == 0.
    gterm.reset_read_budget();
    gparser.advance(
        &mut gterm,
        "\x1b[1;1H\x1b]8;;https://narrow.example\x07\u{2764}\u{FE0F}xy\x1b]8;;\x07".as_bytes(),
    );
    // Reset grapheme state to the wide heart at (0, 0) by reprinting it inside the link, then close link.
    gparser.advance(
        &mut gterm,
        "\x1b[1;1H\x1b]8;;https://narrow.example\x07\u{2764}\u{FE0F}\x1b]8;;\x07".as_bytes(),
    );
    let spans_before_narrow = gterm.hyperlink_store.as_deref().unwrap().spans.clone();
    gterm.grid_op_budget = 0;
    gparser.advance(&mut gterm, "\u{FE0E}".as_bytes());
    assert_eq!(
        gterm.hyperlink_store.as_deref().unwrap().spans,
        spans_before_narrow,
        "narrow_last_grapheme must not mutate hyperlink spans when grid_op_budget == 0"
    );
    assert_hyperlink_store_invariants(&gterm);
}
