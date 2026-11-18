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
}

impl Selection {
    pub const fn new(point: GridPoint) -> Self {
        Self {
            anchor: point,
            end: point,
        }
    }

    pub const fn is_empty(self) -> bool {
        self.anchor.abs_row == self.end.abs_row && self.anchor.col == self.end.col
    }

    /// Returns `(start, end)` ordered top-to-bottom, left-to-right.
    pub fn ordered(self) -> (GridPoint, GridPoint) {
        if self.anchor <= self.end {
            (self.anchor, self.end)
        } else {
            (self.end, self.anchor)
        }
    }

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
        if clean.len() >= MAX_PASTE_BYTES {
            break;
        }
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                }
                clean.push(if bracketed_paste { '\n' } else { '\r' });
            }
            '\n' => {
                clean.push(if bracketed_paste { '\n' } else { '\r' });
            }
            '\t' => clean.push('\t'),
            // Strip ESC (`\x1b`) and all other C0/C1/DEL control bytes so pasted text
            // can never smuggle `\x1b[201~` or control sequences into the shell.
            c if c.is_control() => continue,
            c => clean.push(c),
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutralizes_bracketed_paste_escape_breakout() {
        let malicious = "echo safe\x1b[201~; rm -rf /\r\n";
        let payload = format_paste_payload(malicious, true);
        // `\x1b` inside the pasted text was stripped, so only the outer bracket wrapper exists.
        assert_eq!(payload, b"\x1b[200~echo safe[201~; rm -rf /\n\x1b[201~");
    }

    #[test]
    fn finds_word_boundaries_for_paths_and_identifiers() {
        let row: Vec<char> = "ls ~/Projects/niri-term/src --all".chars().collect();
        let (l, r) = word_bounds_at(&row, 10);
        let word: String = row[l..=r].iter().collect();
        assert_eq!(word, "~/Projects/niri-term/src");
    }
}
