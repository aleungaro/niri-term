/// Maximum bytes accepted from a Wayland clipboard paste offer (1 MiB DoS cap).
pub const MAX_PASTE_BYTES: usize = 1024 * 1024;

/// Absolute virtual grid coordinate (`row` counts from oldest scrollback line `0` through live screen).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct GridPoint {
    pub abs_row: usize,
    pub col: usize,
}

/// Active text selection range anchored in virtual buffer coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: GridPoint,
    pub end: GridPoint,
    /// `true` once the user has dragged past the click point or performed a word selection.
    pub active: bool,
}

impl Selection {
    /// Creates a pending (un-dragged) selection anchored at `point`.
    pub const fn new(point: GridPoint) -> Self {
        Self {
            anchor: point,
            end: point,
            active: false,
        }
    }

    /// Creates an active selection spanning `anchor..=end` (including single-cell selections).
    pub const fn range(anchor: GridPoint, end: GridPoint) -> Self {
        Self {
            anchor,
            end,
            active: true,
        }
    }

    pub const fn is_empty(self) -> bool {
        !self.active && self.anchor.abs_row == self.end.abs_row && self.anchor.col == self.end.col
    }

    /// Returns `(start, end)` ordered top-to-bottom, left-to-right.
    pub fn ordered(self) -> (GridPoint, GridPoint) {
        if self.anchor <= self.end {
            (self.anchor, self.end)
        } else {
            (self.end, self.anchor)
        }
    }

    #[cfg(test)]
    pub fn contains(self, abs_row: usize, col: usize) -> bool {
        if self.is_empty() {
            return false;
        }
        let (start, end) = self.ordered();
        let pt = GridPoint { abs_row, col };
        pt >= start && pt <= end
    }
}

/// Sanitizes clipboard text for safe PTY paste, preventing `\x1b[201~` bracketed-paste breakout.
pub fn format_paste_payload(raw: &str, bracketed_paste: bool) -> Vec<u8> {
    let mut clean = String::with_capacity(raw.len().min(MAX_PASTE_BYTES));
    let mut chars = raw.chars().peekable();

    while let Some(ch) = chars.next() {
        let out_ch = match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                }
                '\r'
            }
            '\n' => '\r',
            '\t' => '\t',
            // Strip ESC (`\x1b`) and all other C0/C1/DEL control bytes so pasted text
            // can never smuggle `\x1b[201~` or control sequences into the shell.
            c if c.is_control() => continue,
            c => c,
        };
        if clean.len() + out_ch.len_utf8() > MAX_PASTE_BYTES {
            break;
        }
        clean.push(out_ch);
    }

    if clean.is_empty() {
        return Vec::new();
    }

    if bracketed_paste {
        let mut out = Vec::with_capacity(clean.len() + 12);
        out.extend_from_slice(b"\x1b[200~");
        out.extend_from_slice(clean.as_bytes());
        out.extend_from_slice(b"\x1b[201~");
        out
    } else {
        clean.into_bytes()
    }
}

/// Finds inclusive `(start_col, end_col)` word boundaries around `col` on a single row of characters.
pub fn word_bounds_at(chars: &[char], col: usize) -> (usize, usize) {
    if chars.is_empty() {
        return (0, 0);
    }
    let idx = col.min(chars.len() - 1);
    let is_word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '~');
    if !is_word(chars[idx]) {
        return (idx, idx);
    }

    let mut left = idx;
    while left > 0 && is_word(chars[left - 1]) {
        left -= 1;
    }
    let mut right = idx;
    while right + 1 < chars.len() && is_word(chars[right + 1]) {
        right += 1;
    }
    (left, right)
}

/// Pure-Rust strict RFC 4648 Base64 decoder capped at `max_bytes` decoded output (used by OSC 52).
///
/// ASCII whitespace (` `, `\t`, `\r`, `\n`) is ignored; all remaining symbols must form
/// complete 4-character quartets with valid padding (`=` only in the final 1 or 2 positions
/// of the final quartet) and zeroed trailing pad bits.
pub fn decode_base64_bounded(input: &[u8], max_bytes: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((input.len() / 4).saturating_mul(3).min(max_bytes));
    let mut buf = [0u8; 4];
    let mut data_len = 0usize;
    let mut pad_len = 0usize;
    let mut finished = false;

    for &b in input {
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            continue;
        }
        if finished {
            return None;
        }
        if b == b'=' {
            if data_len < 2 {
                return None;
            }
            pad_len += 1;
            if data_len + pad_len == 4 {
                match (data_len, pad_len) {
                    (2, 2) => {
                        if (buf[1] & 0x0F) != 0 {
                            return None;
                        }
                        if out.len() < max_bytes {
                            out.push((buf[0] << 2) | (buf[1] >> 4));
                        }
                    }
                    (3, 1) => {
                        if (buf[2] & 0x03) != 0 {
                            return None;
                        }
                        if out.len() < max_bytes {
                            out.push((buf[0] << 2) | (buf[1] >> 4));
                        }
                        if out.len() < max_bytes {
                            out.push((buf[1] << 4) | (buf[2] >> 2));
                        }
                    }
                    _ => return None,
                }
                data_len = 0;
                pad_len = 0;
                finished = true;
            }
            continue;
        }
        if pad_len > 0 {
            return None;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buf[data_len] = val;
        data_len += 1;
        if data_len == 4 {
            let decoded = [
                (buf[0] << 2) | (buf[1] >> 4),
                (buf[1] << 4) | (buf[2] >> 2),
                (buf[2] << 6) | buf[3],
            ];
            for byte in decoded {
                if out.len() < max_bytes {
                    out.push(byte);
                }
            }
            data_len = 0;
        }
    }

    if data_len != 0 || pad_len != 0 {
        return None;
    }

    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_base64_and_enforces_bound() {
        assert_eq!(decode_base64_bounded(b"", 64), Some(Vec::new()));
        assert_eq!(decode_base64_bounded(b"   \t\r\n ", 64), Some(Vec::new()));
        assert_eq!(decode_base64_bounded(b"aGVsbG8=", 64), Some(b"hello".to_vec()));
        assert_eq!(decode_base64_bounded(b"aGk=", 64), Some(b"hi".to_vec()));
        assert_eq!(decode_base64_bounded(b"YQ==", 64), Some(b"a".to_vec()));
        assert_eq!(decode_base64_bounded(b"YQ== \n", 64), Some(b"a".to_vec()));
        assert_eq!(
            decode_base64_bounded(b"aGVs\nbG8=", 64),
            Some(b"hello".to_vec())
        );
        assert_eq!(decode_base64_bounded(b"aGVsbG8=", 3), Some(b"hel".to_vec()));
        assert_eq!(decode_base64_bounded(b"!!!", 64), None);
        assert_eq!(decode_base64_bounded(b"a", 64), None);
        assert_eq!(decode_base64_bounded(b"YQ==a", 64), None);
    }

    #[test]
    fn strict_rfc4648_base64_rejects_malformed_padding_and_nonzero_pad_bits() {
        // Non-multiple-of-4 lengths (missing padding)
        assert_eq!(decode_base64_bounded(b"aGVs\nbG8", 64), None);
        assert_eq!(decode_base64_bounded(b"YQ", 64), None);
        assert_eq!(decode_base64_bounded(b"YQ=", 64), None);
        assert_eq!(decode_base64_bounded(b"aGk", 64), None);

        // Bare, excess, or misplaced padding
        assert_eq!(decode_base64_bounded(b"=", 64), None);
        assert_eq!(decode_base64_bounded(b"==", 64), None);
        assert_eq!(decode_base64_bounded(b"====", 64), None);
        assert_eq!(decode_base64_bounded(b"a===", 64), None);
        assert_eq!(decode_base64_bounded(b"YQ===", 64), None);
        assert_eq!(decode_base64_bounded(b"YQ=A", 64), None);
        assert_eq!(decode_base64_bounded(b"YQ==AAAA", 64), None);

        // Non-zero trailing pad bits:
        // `YQ==` has b1='Q'(16 = 0b010000); `YR==` has b1='R'(17 = 0b010001, low 4 bits != 0).
        assert_eq!(decode_base64_bounded(b"YR==", 64), None);
        assert_eq!(decode_base64_bounded(b"YZ==", 64), None);
        // `aGk=` has b2='k'(36 = 0b100100); `aGl=` has b2='l'(37 = 0b100101, low 2 bits != 0).
        assert_eq!(decode_base64_bounded(b"aGl=", 64), None);
        assert_eq!(decode_base64_bounded(b"aGm=", 64), None);
        assert_eq!(decode_base64_bounded(b"aGn=", 64), None);

        // Invalid trailing bytes after `max_bytes` output is reached must still fail validation.
        assert_eq!(decode_base64_bounded(b"aGVs!!!!", 3), None);
    }

    #[test]
    fn neutralizes_bracketed_paste_escape_breakout() {
        let malicious = "echo safe\x1b[201~; rm -rf /\r\n";
        let payload = format_paste_payload(malicious, true);
        // `\x1b` inside the pasted text was stripped, and `\r\n` normalized to `\r`.
        assert_eq!(payload, b"\x1b[200~echo safe[201~; rm -rf /\r\x1b[201~");
    }

    #[test]
    fn normalizes_newlines_and_strips_c1_controls_in_paste() {
        let input = "line1\nline2\r\nline3\r\u{009B}201~evil\tkeep";
        let bracketed = format_paste_payload(input, true);
        assert_eq!(
            bracketed,
            b"\x1b[200~line1\rline2\rline3\r201~evil\tkeep\x1b[201~"
        );

        let plain = format_paste_payload(input, false);
        assert_eq!(plain, b"line1\rline2\rline3\r201~evil\tkeep");
    }

    #[test]
    fn single_cell_selection_distinguishes_pending_click_from_active_word() {
        let pt = GridPoint { abs_row: 3, col: 4 };
        let pending = Selection::new(pt);
        assert!(pending.is_empty());
        assert!(!pending.contains(3, 4));

        let active_one_cell = Selection::range(pt, pt);
        assert!(!active_one_cell.is_empty());
        assert!(active_one_cell.contains(3, 4));
        assert!(!active_one_cell.contains(3, 5));
    }

    #[test]
    fn finds_word_boundaries_for_paths_and_identifiers() {
        let row: Vec<char> = "ls ~/Projects/niri-term/src --all".chars().collect();
        let (l, r) = word_bounds_at(&row, 10);
        let word: String = row[l..=r].iter().collect();
        assert_eq!(word, "~/Projects/niri-term/src");
    }
}
