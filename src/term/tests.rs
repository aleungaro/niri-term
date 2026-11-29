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
