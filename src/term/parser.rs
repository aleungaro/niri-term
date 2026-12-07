use super::Terminal;

/// Hard upper bound on bytes accumulated inside a single OSC sequence (256 KiB).
///
/// Permits a full 128 KiB base64-encoded `OSC 52` clipboard payload (`~175 KiB`
/// plus header) while preventing unbounded heap growth in `vte::Parser`'s `osc_raw`.
pub const MAX_OSC_BYTES: usize = 256 * 1024;

/// OSC payload size above which `vte::Parser` is immediately replaced on completion
/// so its internal `osc_raw: Vec<u8>` capacity is released back to the allocator.
const SHRINK_OSC_THRESHOLD: usize = 16 * 1024;

/// Finds the earliest 7-bit OSC terminator or abort byte (`0x07`, `0x18`, `0x1A`, `0x1B`)
/// using SIMD `memchr2`. Never treats 8-bit `0x9C` (UTF-8 continuation byte) as ST.
#[inline]
fn find_osc_terminator(haystack: &[u8]) -> Option<usize> {
    match memchr::memchr2(0x1B, 0x07, haystack) {
        Some(pos) => memchr::memchr2(0x18, 0x1A, &haystack[..pos]).or(Some(pos)),
        None => memchr::memchr2(0x18, 0x1A, haystack),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Underlying `vte::Parser` is neither in `Escape` nor `OscString`.
    Ground,
    /// Underlying `vte::Parser` is in `Escape` (just saw `0x1B` or an ignored byte in `Escape`).
    Esc,
    /// Underlying `vte::Parser` is in `OscString` and has accepted `bytes` payload bytes.
    InOsc { bytes: usize },
    /// Current OSC exceeded `MAX_OSC_BYTES`; `inner` was reset to fresh `Ground` and
    /// remaining bytes are discarded until an OSC terminator or new escape sequence.
    DropOsc { esc_seen: bool },
}

/// Streaming wrapper around `vte::Parser` that hard-caps OSC memory usage and
/// frees oversized `osc_raw` heap buffers immediately after large valid OSCs.
pub struct BoundedVteParser {
    inner: vte::Parser,
    state: State,
    #[cfg(test)]
    reset_count: usize,
    #[cfg(test)]
    advance_calls: usize,
}

impl Default for BoundedVteParser {
    fn default() -> Self {
        Self::new()
    }
}

impl BoundedVteParser {
    pub fn new() -> Self {
        Self {
            inner: vte::Parser::new(),
            state: State::Ground,
            #[cfg(test)]
            reset_count: 0,
            #[cfg(test)]
            advance_calls: 0,
        }
    }

    #[inline]
    fn advance_inner(&mut self, term: &mut Terminal, bytes: &[u8]) {
        #[cfg(test)]
        {
            self.advance_calls += 1;
        }
        self.inner.advance(term, bytes);
    }

    #[inline]
    fn reset_inner(&mut self) {
        self.inner = vte::Parser::new();
        #[cfg(test)]
        {
            self.reset_count += 1;
        }
    }

    pub fn advance(&mut self, term: &mut Terminal, bytes: &[u8]) {
        let mut pos = 0;

        while pos < bytes.len() {
            match self.state {
                State::Ground => {
                    let start = pos;
                    let mut scan = pos;
                    let mut enter_esc_at = None;

                    while let Some(rel) = memchr::memchr(0x1B, &bytes[scan..]) {
                        let esc_idx = scan + rel;
                        if bytes.get(esc_idx + 1).is_some_and(|&next| {
                            matches!(next, 0x18 | 0x1A | 0x20..=0x5C | 0x5E..=0x7E)
                        }) {
                            // In `vte 0.15.0`, `ESC` followed by any of these bytes exits
                            // `Escape` immediately without entering `OscString` (`0x5D` `']'`)
                            // or staying in `Escape` (`0x1B`, C0, DEL, `>= 0x80`), so coalesce
                            // CSI/SGR-dense spans into a single `vte::Parser::advance()` call.
                            scan = esc_idx + 2;
                            continue;
                        }
                        enter_esc_at = Some(esc_idx);
                        break;
                    }

                    if let Some(esc_idx) = enter_esc_at {
                        self.advance_inner(term, &bytes[start..=esc_idx]);
                        pos = esc_idx + 1;
                        self.state = State::Esc;
                    } else {
                        self.advance_inner(term, &bytes[start..]);
                        pos = bytes.len();
                    }
                }
                State::Esc => {
                    let b = bytes[pos];
                    pos += 1;
                    self.advance_inner(term, &[b]);
                    self.state = match b {
                        b']' => State::InOsc { bytes: 0 },
                        // Matches `vte::Parser::advance_esc`: these bytes keep `vte` in `Escape`.
                        0x00..=0x17 | 0x19 | 0x1B | 0x1C..=0x1F | 0x7F..=0xFF => State::Esc,
                        _ => State::Ground,
                    };
                }
                State::InOsc { bytes: osc_bytes } => {
                    let rest = &bytes[pos..];
                    let term_pos = find_osc_terminator(rest);
                    let payload_len = term_pos.unwrap_or(rest.len());
                    let remaining_budget = MAX_OSC_BYTES.saturating_sub(osc_bytes);

                    if payload_len > remaining_budget {
                        // Budget exceeded: drop the in-flight OSC without dispatching and
                        // discard all remaining bytes until a terminator or new escape.
                        self.reset_inner();
                        pos += remaining_budget;
                        self.state = State::DropOsc { esc_seen: false };
                        continue;
                    }

                    let new_osc_bytes = osc_bytes + payload_len;
                    if let Some(rel) = term_pos {
                        let tb = rest[rel];
                        self.advance_inner(term, &rest[..=rel]);
                        pos += rel + 1;

                        if tb == 0x1B {
                            if new_osc_bytes > SHRINK_OSC_THRESHOLD {
                                self.reset_inner();
                                // Preserve `vte`'s `Escape` state so a following `\` completes ST
                                // or another introducer (`[`, `]`, ...) parses seamlessly.
                                self.advance_inner(term, &[0x1B]);
                            }
                            self.state = State::Esc;
                        } else {
                            if new_osc_bytes > SHRINK_OSC_THRESHOLD {
                                self.reset_inner();
                            }
                            self.state = State::Ground;
                        }
                    } else {
                        self.advance_inner(term, rest);
                        pos = bytes.len();
                        self.state = State::InOsc {
                            bytes: new_osc_bytes,
                        };
                    }
                }
                State::DropOsc { esc_seen: false } => {
                    let rest = &bytes[pos..];
                    if let Some(rel) = find_osc_terminator(rest) {
                        let b = rest[rel];
                        pos += rel + 1;
                        if b == 0x1B {
                            self.state = State::DropOsc { esc_seen: true };
                        } else {
                            self.state = State::Ground;
                        }
                    } else {
                        pos = bytes.len();
                    }
                }
                State::DropOsc { esc_seen: true } => {
                    let b = bytes[pos];
                    pos += 1;
                    match b {
                        // `ESC \` (ST) terminates the dropped OSC.
                        b'\\' => {
                            self.state = State::Ground;
                        }
                        // `ESC ]` starts a fresh OSC sequence.
                        b']' => {
                            self.advance_inner(term, &[0x1B, b']']);
                            self.state = State::InOsc { bytes: 0 };
                        }
                        // Consecutive `ESC` stays waiting for ST or next introducer.
                        0x1B => {
                            self.state = State::DropOsc { esc_seen: true };
                        }
                        // Bytes that keep `vte` in `Escape` after `0x1B`.
                        0x00..=0x17 | 0x19 | 0x1C..=0x1F | 0x7F..=0xFF => {
                            self.advance_inner(term, &[0x1B, b]);
                            self.state = State::Esc;
                        }
                        // Any other escape sequence (e.g. `ESC [`, `ESC c`, `ESC (`).
                        _ => {
                            self.advance_inner(term, &[0x1B, b]);
                            self.state = State::Ground;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BoundedVteParser, MAX_OSC_BYTES, SHRINK_OSC_THRESHOLD, State};
    use crate::term::color::ANSI_16;
    use crate::term::{Cell, Terminal};

    fn row_text(cells: &[Cell]) -> String {
        cells
            .iter()
            .map(|c| c.ch)
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    fn feed_chunks(parser: &mut BoundedVteParser, term: &mut Terminal, data: &[u8], chunk: usize) {
        for piece in data.chunks(chunk) {
            parser.advance(term, piece);
        }
    }

    #[test]
    fn normal_osc_title_and_osc52_split_1_byte_match_raw_vte() {
        // Includes UTF-8 smart quotes `“` (E2 80 9C) and `”` (E2 80 9D) inside OSC 0 and text.
        let stream = concat!(
            "\x1b]0;“niri-term”\x07",
            "\x1b]52;c;aGVsbG8gd29ybGQ=\x1b\\",
            "\x1b]10;?\x07",
            "ok “”╝▝"
        )
        .as_bytes();

        let mut raw_term = Terminal::new(20, 4);
        raw_term.set_osc52_enabled(true);
        let mut raw_parser = vte::Parser::new();
        raw_parser.advance(&mut raw_term, stream);

        let mut bounded_term = Terminal::new(20, 4);
        bounded_term.set_osc52_enabled(true);
        let mut bounded_parser = BoundedVteParser::new();
        feed_chunks(&mut bounded_parser, &mut bounded_term, stream, 1);

        assert_eq!(bounded_term.osc_title, raw_term.osc_title);
        assert_eq!(bounded_term.osc_title.as_deref(), Some("“niri-term”"));
        let bounded_clip = bounded_term.take_pending_clipboard();
        assert_eq!(bounded_clip, raw_term.take_pending_clipboard());
        assert_eq!(bounded_clip.as_deref(), Some("hello world"));
        assert_eq!(bounded_term.pending_reply, raw_term.pending_reply);
        assert_eq!(
            row_text(bounded_term.visible_row(0)),
            row_text(raw_term.visible_row(0))
        );
        assert_eq!(row_text(bounded_term.visible_row(0)), "ok “”╝▝");
        assert_eq!(bounded_parser.reset_count, 0);
        assert_eq!(bounded_parser.state, State::Ground);
    }

    #[test]
    fn large_valid_osc_dispatches_resets_and_resumes_cleanly() {
        // 24 KiB raw 'A' -> 32 KiB base64 (`> SHRINK_OSC_THRESHOLD`, `<= MAX_OSC_BYTES`).
        let b64 = "QUFB".repeat(8 * 1024); // 32,768 bytes -> decodes to 24,576 'A's
        assert!(b64.len() > SHRINK_OSC_THRESHOLD);
        assert!(b64.len() + 5 < MAX_OSC_BYTES);

        // 1) ST (`ESC \`) terminated, split RIGHT between `ESC` and `\`.
        let mut term = Terminal::new(20, 4);
        term.set_osc52_enabled(true);
        let mut parser = BoundedVteParser::new();
        let mut part1 = b"\x1b]52;c;".to_vec();
        part1.extend_from_slice(b64.as_bytes());
        part1.push(0x1B);

        parser.advance(&mut term, &part1);
        assert_eq!(parser.reset_count, 1);
        assert_eq!(parser.state, State::Esc);
        assert_eq!(
            term.take_pending_clipboard().as_deref(),
            Some("AAA".repeat(8 * 1024).as_str())
        );

        // Complete ST with `\` followed by normal text and CSI color.
        parser.advance(&mut term, b"\\\x1b[31mAFTER");
        assert_eq!(parser.state, State::Ground);
        assert_eq!(row_text(term.visible_row(0)), "AFTER");
        assert_eq!(term.visible_row(0)[0].fg, ANSI_16[1]);

        // 2) BEL (`0x07`) terminated large valid OSC.
        let mut bel_osc = b"\x1b]52;c;".to_vec();
        bel_osc.extend_from_slice(b64.as_bytes());
        bel_osc.push(0x07);
        bel_osc.extend_from_slice(b"!");
        parser.advance(&mut term, &bel_osc);

        assert_eq!(parser.reset_count, 2);
        assert_eq!(parser.state, State::Ground);
        assert_eq!(
            term.take_pending_clipboard().as_deref(),
            Some("AAA".repeat(8 * 1024).as_str())
        );
        assert_eq!(row_text(term.visible_row(0)), "AFTER!");
    }

    #[test]
    fn oversized_osc_does_not_dispatch_and_resumes_after_all_terminators() {
        let oversized_len = MAX_OSC_BYTES + 100_000;
        let payload = vec![b'A'; oversized_len];

        let terminators: &[(&str, &[u8])] = &[
            ("BEL", b"\x07"),
            ("ST", b"\x1b\\"),
            ("CAN", b"\x18"),
            ("SUB", b"\x1a"),
        ];

        for &(label, terminator) in terminators {
            // Test both OSC 0 (title) and OSC 52 (clipboard), streamed in 4 KiB chunks.
            let mut term = Terminal::new(20, 4);
            term.set_osc52_enabled(true);
            let mut parser = BoundedVteParser::new();

            let mut osc0 = b"\x1b]0;".to_vec();
            osc0.extend_from_slice(&payload);
            osc0.extend_from_slice(terminator);
            osc0.extend_from_slice(b"OK0");
            feed_chunks(&mut parser, &mut term, &osc0, 4096);

            assert_eq!(term.osc_title, None, "OSC 0 must not dispatch ({label})");
            assert_eq!(parser.reset_count, 1, "must reset on abort ({label})");
            assert_eq!(parser.state, State::Ground, "must return to Ground ({label})");
            assert_eq!(row_text(term.visible_row(0)), "OK0", "must resume ({label})");

            let mut osc52 = b"\x1b]52;c;".to_vec();
            osc52.extend_from_slice(&payload);
            osc52.extend_from_slice(terminator);
            osc52.extend_from_slice(b"OK52");
            // Feed in a single large slice as well to exercise fast-path abort.
            parser.advance(&mut term, &osc52);

            assert_eq!(
                term.take_pending_clipboard(),
                None,
                "OSC 52 must not dispatch ({label})"
            );
            assert_eq!(parser.reset_count, 2);
            assert_eq!(parser.state, State::Ground);
            assert_eq!(row_text(term.visible_row(0)), "OK0OK52");
        }

        // Split `ESC \` across chunk boundary after oversized OSC, plus abrupt `ESC [` and `ESC ]`.
        let mut term = Terminal::new(20, 4);
        let mut parser = BoundedVteParser::new();
        parser.advance(&mut term, b"\x1b]0;");
        parser.advance(&mut term, &payload);
        parser.advance(&mut term, b"\x1b");
        assert_eq!(parser.state, State::DropOsc { esc_seen: true });
        parser.advance(&mut term, b"\\SPLIT");
        assert_eq!(term.osc_title, None);
        assert_eq!(row_text(term.visible_row(0)), "SPLIT");

        // Abrupt CSI (`ESC [ 31 m`) terminates dropped OSC and applies color.
        parser.advance(&mut term, b"\x1b]0;");
        parser.advance(&mut term, &payload);
        parser.advance(&mut term, b"\x1b[31mR");
        assert_eq!(term.osc_title, None);
        assert_eq!(term.visible_row(0)[5].ch, 'R');
        assert_eq!(term.visible_row(0)[5].fg, ANSI_16[1]);

        // Abrupt new OSC (`ESC ] 0;good BEL`) starts cleanly after dropped OSC.
        parser.advance(&mut term, b"\x1b]0;");
        parser.advance(&mut term, &payload);
        parser.advance(&mut term, b"\x1b]0;good\x07");
        assert_eq!(term.osc_title.as_deref(), Some("good"));
    }

    #[test]
    fn exact_max_osc_bytes_boundary_dispatches_and_plus_one_drops() {
        assert_eq!(MAX_OSC_BYTES, 256 * 1024);

        // Exact `MAX_OSC_BYTES` payload: `"0;"` (2 bytes) + `(MAX_OSC_BYTES - 2)` bytes of 'x'.
        let mut term = Terminal::new(10, 2);
        term.set_osc52_enabled(true);
        let mut parser = BoundedVteParser::new();

        let mut exact_osc = Vec::with_capacity(MAX_OSC_BYTES + 3);
        exact_osc.extend_from_slice(b"\x1b]0;");
        exact_osc.resize(2 + MAX_OSC_BYTES, b'x');
        exact_osc.push(0x07);
        parser.advance(&mut term, &exact_osc);
        assert!(term.osc_title.is_some());
        assert_eq!(parser.reset_count, 1);

        // Full 128 KiB decoded OSC 52 (~175 KiB base64) fits cleanly under the 256 KiB cap.
        // 43,690 * 3 = 131,070 raw bytes -> 174,760 base64 bytes (< 256 KiB).
        let b64_128k = "QUFB".repeat(43_690);
        assert!(b64_128k.len() + 5 < MAX_OSC_BYTES);
        let mut full_osc52 = b"\x1b]52;c;".to_vec();
        full_osc52.extend_from_slice(b64_128k.as_bytes());
        full_osc52.extend_from_slice(b"\x1b\\");
        parser.advance(&mut term, &full_osc52);
        assert_eq!(
            term.take_pending_clipboard().map(|s| s.len()),
            Some(43_690 * 3)
        );
        assert_eq!(parser.reset_count, 2);

        // `MAX_OSC_BYTES + 1` must be dropped without dispatching.
        term.osc_title = None;
        let mut over_osc = Vec::with_capacity(MAX_OSC_BYTES + 4);
        over_osc.extend_from_slice(b"\x1b]0;");
        over_osc.resize(2 + MAX_OSC_BYTES + 1, b'y');
        over_osc.push(0x07);
        parser.advance(&mut term, &over_osc);
        assert_eq!(term.osc_title, None);
        assert_eq!(parser.reset_count, 3);
        assert_eq!(parser.state, State::Ground);
    }

    #[test]
    fn escaped_non_osc_sequences_and_esc_control_bypass_attempts() {
        let mut term = Terminal::new(20, 4);
        let mut parser = BoundedVteParser::new();

        // CSI SGR red + DEC Special Graphics `ESC ( 0` + `ESC ( B`, split 1 byte at a time.
        feed_chunks(&mut parser, &mut term, b"\x1b[31mA\x1b(0lqk\x1b(BB", 1);
        assert_eq!(term.visible_row(0)[0].ch, 'A');
        assert_eq!(term.visible_row(0)[0].fg, ANSI_16[1]);
        assert_eq!(row_text(term.visible_row(0)), "A┌─┐B");

        // `ESC c` (RIS) resets terminal across split boundary.
        feed_chunks(&mut parser, &mut term, b"\x1bcZ", 1);
        assert_eq!(row_text(term.visible_row(0)), "Z");

        // Double ESC (`\x1b\x1b]0;dbl\x07`) still enters InOsc properly.
        feed_chunks(&mut parser, &mut term, b"\x1b\x1b]0;dbl\x07", 1);
        assert_eq!(term.osc_title.as_deref(), Some("dbl"));

        // C0 control inside Escape (`\x1b\x00]0;<oversized>\x07`) MUST NOT bypass MAX_OSC_BYTES!
        term.osc_title = None;
        let mut bypass = b"\x1b\x00]0;".to_vec();
        bypass.resize(bypass.len() + MAX_OSC_BYTES + 100, b'B');
        bypass.push(0x07);
        bypass.extend_from_slice(b"SAFE");
        feed_chunks(&mut parser, &mut term, &bypass, 13);
        assert_eq!(term.osc_title, None);
        assert_eq!(row_text(term.visible_row(0)), "ZSAFE");
    }

    #[test]
    fn oversized_osc_utf8_0x9c_stays_discarded_until_7bit_terminator() {
        // UTF-8 sequences containing continuation byte 0x9C:
        // `“` = E2 80 9C, `Ü` = C3 9C, `М` = D0 9C.
        let utf8_with_9c = "“ÜМLEAKED_IF_TERMINATED";
        assert!(utf8_with_9c.as_bytes().contains(&0x9C));

        for &(label, terminator) in &[("BEL", b"\x07" as &[u8]), ("ST", b"\x1b\\")] {
            let mut term = Terminal::new(32, 4);
            let mut parser = BoundedVteParser::new();

            // Push past MAX_OSC_BYTES so parser enters DropOsc, then emit UTF-8 0x9C bytes
            // and trailing text before the real 7-bit terminator.
            let mut prefix = b"\x1b]0;".to_vec();
            prefix.resize(prefix.len() + MAX_OSC_BYTES + 16, b'A');
            parser.advance(&mut term, &prefix);
            assert_eq!(
                parser.state,
                State::DropOsc { esc_seen: false },
                "must be in DropOsc before 0x9C ({label})"
            );

            // Feed UTF-8 chars containing 0x9C; parser MUST stay in DropOsc and print nothing.
            feed_chunks(&mut parser, &mut term, utf8_with_9c.as_bytes(), 3);
            assert_eq!(
                parser.state,
                State::DropOsc { esc_seen: false },
                "0x9C must NOT exit DropOsc ({label})"
            );
            assert_eq!(row_text(term.visible_row(0)), "", "must not leak text ({label})");
            assert_eq!(term.osc_title, None);

            // Real 7-bit terminator exits DropOsc and resumes normal ground output.
            let mut tail = terminator.to_vec();
            tail.extend_from_slice(b"CLEAN");
            feed_chunks(&mut parser, &mut term, &tail, 1);
            assert_eq!(parser.state, State::Ground, "must resume Ground ({label})");
            assert_eq!(term.osc_title, None);
            assert_eq!(row_text(term.visible_row(0)), "CLEAN");
        }
    }

    #[test]
    fn csi_span_coalescing_matches_raw_vte_and_enforces_osc_cap() {
        // 1) Pure CSI/SGR-dense chunk with non-OSC escapes forwards in a single `vte::Parser::advance`.
        let mut csi_dense = Vec::new();
        for i in 0..40u8 {
            let ch = (b'A' + (i % 26)) as char;
            csi_dense.extend_from_slice(
                format!("\x1b[38;2;{};{};{};1m{ch}\x1b[0m", i * 5, 255 - i * 4, i * 3).as_bytes(),
            );
        }
        csi_dense.extend_from_slice(b"\x1b(0lqk\x1b(B\x1b7!\x1b8?");

        let mut raw_term = Terminal::new(60, 4);
        let mut raw_parser = vte::Parser::new();
        raw_parser.advance(&mut raw_term, &csi_dense);

        let mut bounded_term = Terminal::new(60, 4);
        let mut bounded_parser = BoundedVteParser::new();
        bounded_parser.advance(&mut bounded_term, &csi_dense);

        assert_eq!(
            bounded_parser.advance_calls, 1,
            "CSI/SGR-dense chunk must coalesce into one vte::Parser::advance call"
        );
        assert_eq!(bounded_parser.state, State::Ground);
        assert_eq!(bounded_parser.reset_count, 0);
        assert_eq!(bounded_term.cells, raw_term.cells);
        assert_eq!(
            (bounded_term.cursor_x, bounded_term.cursor_y),
            (raw_term.cursor_x, raw_term.cursor_y)
        );

        // 2) CSI-dense prefix immediately followed in the same chunk by an oversized `ESC ]` OSC
        //    and trailing CSI-colored text still triggers MAX_OSC_BYTES and matches raw vte on valid parts.
        let suffix = b"\x1b[32mAFTER";
        let mut combined = csi_dense.clone();
        combined.extend_from_slice(b"\x1b]0;");
        combined.resize(combined.len() + MAX_OSC_BYTES + 2048, b'X');
        combined.push(0x07);
        combined.extend_from_slice(suffix);

        let mut expected_term = Terminal::new(60, 4);
        let mut expected_parser = vte::Parser::new();
        expected_parser.advance(&mut expected_term, &csi_dense);
        expected_parser.advance(&mut expected_term, suffix);

        let mut test_term = Terminal::new(60, 4);
        let mut test_parser = BoundedVteParser::new();
        test_parser.advance(&mut test_term, &combined);

        assert_eq!(test_term.osc_title, None, "oversized OSC must be dropped");
        assert_eq!(test_parser.reset_count, 1);
        assert_eq!(test_parser.state, State::Ground);
        assert_eq!(test_term.cells, expected_term.cells);
        assert_eq!(
            (test_term.cursor_x, test_term.cursor_y),
            (expected_term.cursor_x, expected_term.cursor_y)
        );

        // 3) Trailing `0x1B` at chunk end, double `0x1B`, and C0/DEL/high bytes after `0x1B`
        //    must never be skipped in Ground and must still enforce MAX_OSC_BYTES.
        let mut split_term = Terminal::new(20, 2);
        let mut split_parser = BoundedVteParser::new();
        split_parser.advance(&mut split_term, b"\x1b[31mA\x1b");
        assert_eq!(split_parser.state, State::Esc);
        let mut osc_rest = b"]0;".to_vec();
        osc_rest.resize(osc_rest.len() + MAX_OSC_BYTES + 16, b'Q');
        osc_rest.extend_from_slice(b"\x07B");
        split_parser.advance(&mut split_term, &osc_rest);
        assert_eq!(split_term.osc_title, None);
        assert_eq!(split_parser.reset_count, 1);
        assert_eq!(row_text(split_term.visible_row(0)), "AB");

        for &guard_byte in &[0x1Bu8, 0x00, 0x7F, 0x80] {
            let mut t = Terminal::new(20, 2);
            let mut p = BoundedVteParser::new();
            let mut buf = b"\x1b[34mX\x1b".to_vec();
            buf.push(guard_byte);
            buf.extend_from_slice(b"]0;");
            buf.resize(buf.len() + MAX_OSC_BYTES + 16, b'Z');
            buf.extend_from_slice(b"\x07Y");
            p.advance(&mut t, &buf);
            assert_eq!(
                t.osc_title, None,
                "ESC followed by 0x{guard_byte:02X} must not bypass OSC cap"
            );
            assert_eq!(p.reset_count, 1);
            assert_eq!(p.state, State::Ground);
            assert_eq!(row_text(t.visible_row(0)), "XY");
        }
    }

    #[test]
    fn find_osc_terminator_picks_earliest_7bit_byte_and_ignores_0x9c() {
        use super::find_osc_terminator;

        assert_eq!(find_osc_terminator(b"plain text \x9c still plain"), None);
        assert_eq!(find_osc_terminator(b"abc\x07def\x1b\\"), Some(3));
        assert_eq!(find_osc_terminator(b"abc\x1b\\def\x07"), Some(3));
        // CAN (0x18) / SUB (0x1A) occurring before BEL/ESC must be returned first.
        assert_eq!(find_osc_terminator(b"ab\x18cd\x07ef"), Some(2));
        assert_eq!(find_osc_terminator(b"ab\x1acd\x1b\\"), Some(2));
        // CAN / SUB with no BEL or ESC anywhere in haystack.
        assert_eq!(find_osc_terminator(b"abcd\x18ef"), Some(4));
        assert_eq!(find_osc_terminator(b"abcd\x1aef"), Some(4));
        // 0x9C before real terminator must be ignored.
        assert_eq!(find_osc_terminator(b"\x9c\x9c\x07"), Some(2));
    }
}
