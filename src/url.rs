use std::io::ErrorKind;
use std::net::Ipv6Addr;
use std::process::{Child, Command, Stdio};

use crate::clipboard::GridPoint;

/// Hard upper bound on accepted URL length in bytes (covers RFC-typical URLs while
/// preventing oversized IPC/process-argument abuse).
pub const MAX_URL_BYTES: usize = 2048;

/// Caps failed plain-text URL candidate retries covering the hovered cell so adversarial
/// repeated `http://...` lines stay strictly `O(line_chars.len())`.
const MAX_CANDIDATE_RETRIES: usize = 16;

/// Explicit absolute allowlist for `xdg-open` (never falls back to relative `PATH` lookup).
const XDG_OPEN_PATHS: &[&str] = &[
    "/usr/bin/xdg-open",
    "/usr/local/bin/xdg-open",
    "/bin/xdg-open",
    "/run/current-system/sw/bin/xdg-open",
];

/// A validated clickable URL (from either an `OSC 8` hyperlink span or plain-text detection)
/// along with its inclusive virtual-buffer coordinate range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedUrl {
    pub url: String,
    pub start: GridPoint,
    pub end: GridPoint,
}

/// Returns `true` if `ch` is forbidden anywhere inside an accepted `http(s)://` URL.
#[inline]
fn is_forbidden_url_char(ch: char) -> bool {
    ch.is_control()
        || ch.is_whitespace()
        || matches!(
            ch,
            '\u{00AD}'
                | '\u{034F}'
                | '\u{061C}'
                | '\u{180E}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{3164}'
                | '\u{FE00}'..='\u{FE0F}'
                | '\u{FEFF}'
                | '\u{FFA0}'
                | '\u{E0000}'..='\u{E007F}'
                | '"'
                | '\''
                | '`'
                | '<'
                | '>'
                | '\\'
        )
}

#[inline]
fn is_valid_host_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '-' | '.')
}

#[inline]
fn is_valid_port(port: &str) -> bool {
    !port.is_empty()
        && port.bytes().all(|b| b.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|p| p >= 1)
}

fn is_valid_ipv6_hostport(hostport: &str) -> bool {
    let Some(rest) = hostport.strip_prefix('[') else {
        return false;
    };
    let Some(close_idx) = rest.find(']') else {
        return false;
    };
    let addr = &rest[..close_idx];
    let after = &rest[close_idx + 1..];
    if addr.is_empty() {
        return false;
    }

    let (ip_part, zone_part) = match addr.split_once('%') {
        Some((ip, after_pct)) => {
            let Some(zone) = after_pct.strip_prefix("25") else {
                return false;
            };
            (ip, Some(zone))
        }
        None => (addr, None),
    };
    if ip_part.parse::<Ipv6Addr>().is_err() {
        return false;
    }
    if let Some(zone) = zone_part {
        if zone.is_empty()
            || !zone
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
        {
            return false;
        }
    }

    if after.is_empty() {
        true
    } else if let Some(port) = after.strip_prefix(':') {
        is_valid_port(port)
    } else {
        false
    }
}

fn is_valid_hostport(hostport: &str) -> bool {
    let Some(&first) = hostport.as_bytes().first() else {
        return false;
    };
    if first == b'[' {
        return is_valid_ipv6_hostport(hostport);
    }
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    let (host, port) = match hostport.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (hostport, None),
    };
    if host.is_empty() || !host.chars().all(is_valid_host_char) {
        return false;
    }
    match port {
        Some(p) => is_valid_port(p),
        None => true,
    }
}

/// Strictly validates an `http://` or `https://` URL for safe terminal storage and launching.
///
/// Rejects empty strings, lengths above `MAX_URL_BYTES`, non-HTTP(S) schemes (`file://`,
/// `javascript:`, `data:`, `ssh:`, `smb:`, etc.), invalid or empty hosts, control/whitespace/
/// Bidi-override characters, and shell/HTML metacharacters (`"`, `'`, `` ` ``, `<`, `>`, `\`).
pub fn validate_http_url(raw: &str) -> Option<&str> {
    if raw.is_empty() || raw.len() > MAX_URL_BYTES {
        return None;
    }

    let bytes = raw.as_bytes();
    let rest = if bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://") {
        &raw[8..]
    } else if bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://") {
        &raw[7..]
    } else {
        return None;
    };

    let first = *rest.as_bytes().first()?;
    if !(first.is_ascii_alphanumeric() || first == b'[') {
        return None;
    }

    if rest.chars().any(is_forbidden_url_char) {
        return None;
    }

    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return None;
    }

    // Reject deprecated HTTP(S) `userinfo@` authority per RFC 9110 §4.2.4.
    if authority.contains('@') || !is_valid_hostport(authority) {
        return None;
    }

    Some(raw)
}

#[inline]
fn scheme_prefix_len(line_chars: &[(char, GridPoint)], start: usize) -> Option<usize> {
    let rem = line_chars.len().saturating_sub(start);
    if rem < 7 {
        return None;
    }
    let eq = |idx: usize, expected_lower: u8| -> bool {
        let ch = line_chars[start + idx].0;
        ch.is_ascii() && (ch as u8).to_ascii_lowercase() == expected_lower
    };
    if !(eq(0, b'h') && eq(1, b't') && eq(2, b't') && eq(3, b'p')) {
        return None;
    }
    if rem >= 8 && eq(4, b's') && eq(5, b':') && eq(6, b'/') && eq(7, b'/') {
        Some(8)
    } else if eq(4, b':') && eq(5, b'/') && eq(6, b'/') {
        Some(7)
    } else {
        None
    }
}

/// Scans a logical line of `(char, GridPoint)` cells for a valid `http://` or `https://`
/// URL covering `target_idx`, trimming trailing sentence punctuation while preserving balanced
/// parentheses, brackets, and braces inside the URL.
pub fn detect_url_in_line(
    line_chars: &[(char, GridPoint)],
    target_idx: usize,
) -> Option<DetectedUrl> {
    if target_idx >= line_chars.len() {
        return None;
    }

    let mut i = 0usize;
    let mut failed_retries = 0usize;
    while i <= target_idx {
        let Some(scheme_len) = scheme_prefix_len(line_chars, i) else {
            i += 1;
            continue;
        };

        // Do not match a scheme glued onto the end of an identifier (e.g. `foohttp://...`).
        if i > 0 && line_chars[i - 1].0.is_ascii_alphanumeric() {
            i += 1;
            continue;
        }

        let start = i;
        let Some(&(first_host_ch, _)) = line_chars.get(start + scheme_len) else {
            break;
        };
        if !(first_host_ch.is_ascii_alphanumeric() || first_host_ch == '[') {
            i = start + scheme_len;
            continue;
        }

        let mut orig_end = start + scheme_len;
        let mut byte_len = scheme_len;
        while orig_end < line_chars.len() {
            let ch = line_chars[orig_end].0;
            if is_forbidden_url_char(ch) {
                break;
            }
            byte_len += ch.len_utf8();
            orig_end += 1;
            // Allow modest slack above MAX_URL_BYTES for trailing punctuation before trimming.
            if byte_len > MAX_URL_BYTES + 32 {
                break;
            }
        }

        if target_idx >= orig_end {
            i = orig_end;
            continue;
        }

        let mut open_paren = 0usize;
        let mut close_paren = 0usize;
        let mut open_bracket = 0usize;
        let mut close_bracket = 0usize;
        let mut open_brace = 0usize;
        let mut close_brace = 0usize;
        for &(c, _) in &line_chars[start..orig_end] {
            match c {
                '(' => open_paren += 1,
                ')' => close_paren += 1,
                '[' => open_bracket += 1,
                ']' => close_bracket += 1,
                '{' => open_brace += 1,
                '}' => close_brace += 1,
                _ => {}
            }
        }

        let mut end_excl = orig_end;
        while end_excl > start + scheme_len {
            let last = line_chars[end_excl - 1].0;
            let should_trim = match last {
                '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' | '>' => true,
                ')' if close_paren > open_paren => {
                    close_paren -= 1;
                    true
                }
                ']' if close_bracket > open_bracket => {
                    close_bracket -= 1;
                    true
                }
                '}' if close_brace > open_brace => {
                    close_brace -= 1;
                    true
                }
                _ => false,
            };
            if should_trim {
                end_excl -= 1;
            } else {
                break;
            }
        }

        if target_idx < end_excl && end_excl > start + scheme_len {
            let candidate: String = line_chars[start..end_excl].iter().map(|&(c, _)| c).collect();
            if validate_http_url(&candidate).is_some() {
                return Some(DetectedUrl {
                    url: candidate,
                    start: line_chars[start].1,
                    end: line_chars[end_excl - 1].1,
                });
            }
            failed_retries += 1;
            if failed_retries >= MAX_CANDIDATE_RETRIES {
                break;
            }
            // Invalid candidate (e.g., `http://http://good.com`): resume after scheme prefix.
            i = start + scheme_len;
        } else {
            // Target was on trimmed trailing punctuation after this candidate.
            i = end_excl.max(start + scheme_len);
        }
    }

    None
}

/// Re-validates `url` via [`validate_http_url`] and launches `xdg-open` detached from stdio.
pub fn spawn_url_opener(url: &str) -> Option<Child> {
    let safe = validate_http_url(url)?;
    for &program in XDG_OPEN_PATHS {
        match Command::new(program)
            .arg(safe)
            .env_remove("XDG_ACTIVATION_TOKEN")
            .env_remove("DESKTOP_STARTUP_ID")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => return Some(child),
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(_) => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_line_chars(s: &str, row: usize) -> Vec<(char, GridPoint)> {
        s.chars()
            .enumerate()
            .map(|(col, ch)| (ch, GridPoint { abs_row: row, col }))
            .collect()
    }

    #[test]
    fn validates_http_and_https_schemes_and_rejects_dangerous_protocols() {
        assert_eq!(
            validate_http_url("https://example.com/path?a=1&b=2#frag"),
            Some("https://example.com/path?a=1&b=2#frag")
        );
        assert_eq!(
            validate_http_url("http://localhost:8080"),
            Some("http://localhost:8080")
        );
        assert_eq!(
            validate_http_url("HTTP://EXAMPLE.ORG/Test"),
            Some("HTTP://EXAMPLE.ORG/Test")
        );
        assert_eq!(
            validate_http_url("https://[::1]:8080"),
            Some("https://[::1]:8080")
        );
        assert_eq!(
            validate_http_url("https://[::1]:8443/api?x=1#top"),
            Some("https://[::1]:8443/api?x=1#top")
        );
        assert_eq!(
            validate_http_url("http://[2001:db8::1]/"),
            Some("http://[2001:db8::1]/")
        );
        assert_eq!(
            validate_http_url("https://[fe80::1%25eth0]:9000/status"),
            Some("https://[fe80::1%25eth0]:9000/status")
        );
        assert_eq!(
            validate_http_url("https://xn--bcher-kva.example/path"),
            Some("https://xn--bcher-kva.example/path")
        );

        // Dangerous / non-HTTP(S) / malformed authority URLs must be rejected.
        for bad in [
            "",
            "http://",
            "https://",
            "https:///etc/passwd",
            "https://-flag-injection.example",
            "https://?query",
            "https://#frag",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<h1>x</h1>",
            "ssh://root@example.com",
            "smb://server/share",
            "ftp://example.com/pub",
            "mailto:user@example.com",
            "http://[::1",
            "http://[]/a",
            "http://[:::]/",
            "http://[not-v6]/a",
            "http://[::1]oops/a",
            "http://[::1]:/",
            "http://[::1]:0/",
            "https://[fe80::1%eth0]/",
            "https://[fe80::1%25]/",
            "https://[fe80::1%25eth0%25extra]/",
            "http://http://evil.com",
            "https://example.com:/",
            "https://example.com:0/",
            "https://example.com:abc",
            "https://example.com:99999",
            "https://user@example.com/repo.git",
            "https://github.com@evil.com/login",
            "https://user@-bad.com",
            "https://user@/path",
            "https://a@b@example.com",
            "https://g\u{043E}\u{043E}gle.com/",
            "https://example\u{3002}com/",
            "https://example.com\u{200B}/",
        ] {
            assert_eq!(validate_http_url(bad), None, "must reject {bad:?}");
        }
    }

    #[test]
    fn rejects_control_whitespace_bidi_metachars_and_oversized_urls() {
        for bad in [
            "https://example.com/hello world",
            "https://example.com/\tfoo",
            "https://example.com/\nfoo",
            "https://example.com/\x1b[31mred",
            "https://example.com/\x00nul",
            "https://example.com/\u{00AD}shy",
            "https://example.com/\u{034F}cgj",
            "https://example.com/\u{061C}alm",
            "https://example.com/\u{180E}mvs",
            "https://example.com/\u{200B}zwsp",
            "https://example.com/\u{200C}zwnj",
            "https://example.com/\u{200D}zwj",
            "https://example.com/\u{200E}lrm",
            "https://example.com/\u{200F}rlm",
            "https://example.com/\u{202E}rlo",
            "https://example.com/\u{2060}wj",
            "https://example.com/\u{2064}invplus",
            "https://example.com/\u{2066}lri",
            "https://example.com/\u{2069}pdi",
            "https://example.com/\u{3164}filler",
            "https://example.com/\u{FE0F}vs16",
            "https://example.com/\u{FEFF}bom",
            "https://example.com/\u{FFA0}hwfiller",
            "https://example.com/\u{E0001}tag",
            "https://example.com/\"quote\"",
            "https://example.com/'quote'",
            "https://example.com/`cmd`",
            "https://example.com/<tag>",
            "https://example.com/a\\b",
        ] {
            assert_eq!(validate_http_url(bad), None, "must reject {bad:?}");
        }

        let exact_max = format!("https://example.com/{}", "a".repeat(MAX_URL_BYTES - 20));
        assert_eq!(exact_max.len(), MAX_URL_BYTES);
        assert_eq!(validate_http_url(&exact_max), Some(exact_max.as_str()));

        let over_max = format!("{exact_max}b");
        assert_eq!(over_max.len(), MAX_URL_BYTES + 1);
        assert_eq!(validate_http_url(&over_max), None);
    }

    #[test]
    fn detects_plain_text_urls_trims_punctuation_and_preserves_balanced_delimiters() {
        // Wikipedia URL wrapped in outer parentheses + trailing period.
        let text = "See (https://en.wikipedia.org/wiki/Rust_(programming_language)).";
        let chars = to_line_chars(text, 2);
        let target = text.find("wikipedia").unwrap();
        let found = detect_url_in_line(&chars, target).unwrap();
        assert_eq!(
            found.url,
            "https://en.wikipedia.org/wiki/Rust_(programming_language)"
        );
        assert_eq!(found.start, GridPoint { abs_row: 2, col: 5 });
        assert_eq!(
            found.end,
            GridPoint {
                abs_row: 2,
                col: 5 + found.url.len() - 1
            }
        );

        // Hovering on outer closing paren or trailing dot must NOT match.
        assert_eq!(detect_url_in_line(&chars, text.len() - 1), None);
        assert_eq!(detect_url_in_line(&chars, text.len() - 2), None);

        // Balanced brackets inside URL + IPv6 host inside outer brackets.
        let text2 = "[https://[::1]:8080/api/items[0]],";
        let chars2 = to_line_chars(text2, 0);
        let found2 = detect_url_in_line(&chars2, 10).unwrap();
        assert_eq!(found2.url, "https://[::1]:8080/api/items[0]");
        assert_eq!(found2.start, GridPoint { abs_row: 0, col: 1 });
        assert_eq!(found2.end, GridPoint { abs_row: 0, col: 31 });

        // Query + fragment + trailing sentence punctuation.
        let text3 = "Check <https://example.com/search?q=rust&page=2#results>; thanks!";
        let chars3 = to_line_chars(text3, 4);
        let found3 = detect_url_in_line(&chars3, 20).unwrap();
        assert_eq!(
            found3.url,
            "https://example.com/search?q=rust&page=2#results"
        );

        // Two URLs on one line: hovering each returns the right one, space returns None.
        let text4 = "http://first.example.com! and https://second.example.org/p?a=1.";
        let chars4 = to_line_chars(text4, 1);
        assert_eq!(
            detect_url_in_line(&chars4, 5).map(|d| d.url),
            Some("http://first.example.com".to_string())
        );
        assert_eq!(detect_url_in_line(&chars4, 27), None);
        assert_eq!(
            detect_url_in_line(&chars4, 40).map(|d| d.url),
            Some("https://second.example.org/p?a=1".to_string())
        );

        // Glued scheme prefix after alphanumeric is ignored.
        let text5 = "myhttp://example.com";
        let chars5 = to_line_chars(text5, 0);
        assert_eq!(detect_url_in_line(&chars5, 10), None);

        // Invalid candidate followed by comma and valid URL still detects the valid URL.
        let text6 = "http://-bad,https://good.example.com/ok";
        let chars6 = to_line_chars(text6, 0);
        assert_eq!(
            detect_url_in_line(&chars6, 20).map(|d| d.url),
            Some("https://good.example.com/ok".to_string())
        );
    }

    #[test]
    fn detect_url_in_line_handles_adversarial_cubic_dos_payloads_fast() {
        use std::time::Instant;

        let payloads = [
            format!("{}{}", "http://-".repeat(256), ")".repeat(2080)),
            format!("{}x{}", "http://a:".repeat(256), ")".repeat(2080)),
            "http://a:)".repeat(256),
        ];

        for payload in &payloads {
            let chars = to_line_chars(payload, 0);
            let target = (chars.len() / 2).min(2047);
            let t0 = Instant::now();
            assert_eq!(detect_url_in_line(&chars, target), None);
            assert!(
                t0.elapsed().as_millis() < 100,
                "adversarial detect_url_in_line took {:?}",
                t0.elapsed()
            );
        }

        // Valid URL after a malformed `http://http://` prefix is still detected within retry cap.
        let nested = "http://http://good.example.com/ok";
        let chars = to_line_chars(nested, 0);
        assert_eq!(
            detect_url_in_line(&chars, 18).map(|d| d.url),
            Some("http://good.example.com/ok".to_string())
        );
    }

    #[test]
    fn spawn_url_opener_rejects_invalid_urls_without_spawning() {
        assert!(spawn_url_opener("file:///etc/passwd").is_none());
        assert!(spawn_url_opener("javascript:alert(1)").is_none());
        assert!(spawn_url_opener("--help").is_none());
        assert!(spawn_url_opener("").is_none());
    }
}
