use crate::clipboard::{GridPoint, Selection};

use super::color::{ANSI_16, DEFAULT_BG, DEFAULT_FG, Rgb};
use super::{Cell, CursorShape, MAX_COLS, MAX_ROWS, MouseMode, Terminal};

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
        assert!(term.pending_reply.len() <= 256);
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

    // OSC 52 write succeeds; `?` read query is strictly ignored (no reply, no overwrite).
    term.pending_reply.clear();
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
    term.set_osc52_enabled(false);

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
    assert!(!term.osc52_enabled);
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
    // Tall grid: cols = 8, rows = 20 -> per-sequence cap is cols * 2 = 16 (NOT cols * rows = 160).
    let mut term = Terminal::new(8, 20);
    let mut parser = vte::Parser::new();

    parser.advance(&mut term, b"X\x1b[9999b");
    // 1 initial 'X' + 16 repeated 'X's = 17 'X's -> row 0 (8), row 1 (8), row 2 ("X").
    assert_eq!(row_text(term.visible_row(0)), "XXXXXXXX");
    assert_eq!(row_text(term.visible_row(1)), "XXXXXXXX");
    assert_eq!(row_text(term.visible_row(2)), "X");
    assert_eq!(row_text(term.visible_row(3)), "");

    // Per-batch rep_budget (65_536): exhaust budget across repeated CSI b sequences.
    let mut wide_term = Terminal::new(256, 4);
    // Per-sequence cap = 256 * 2 = 512; 128 repeats = exactly 65_536 characters.
    let flood = b"A\x1b[9999b".repeat(128);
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

    // Enabled by default; both target `c` and empty target `""` are accepted.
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
