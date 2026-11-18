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

    term.selection = Some(Selection {
        anchor: GridPoint { abs_row: 0, col: 6 },
        end: GridPoint { abs_row: 1, col: 5 },
    });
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
