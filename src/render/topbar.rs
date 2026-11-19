use std::time::{Duration, Instant};

use crate::term::color::{
    Rgb, TOPBAR_BG, TOPBAR_BORDER, TOPBAR_CWD_TEXT, TOPBAR_SCROLL_BADGE, TOPBAR_TEXT_ACTIVE,
    TOPBAR_TEXT_IDLE,
};

use super::canvas::Canvas;
use super::font::FontRenderer;

/// Logical pixel height of the minimal flat top bar.
pub const TOPBAR_HEIGHT_LOGICAL: usize = 28;
/// Minimum duration a foreground command must stay active before changing the top bar (>50ms).
pub const FOREGROUND_MIN_DURATION: Duration = Duration::from_millis(60);

const TOPBAR_FONT_LOGICAL_PX: f32 = 13.5;

/// Tracks debounced foreground commands and live working directory for the top bar.
#[derive(Default)]
pub struct TopbarTracker {
    active: Option<String>,
    pending: Option<(String, Instant)>,
    cwd: Option<String>,
}

impl TopbarTracker {
    pub fn with_initial_cwd(cwd: Option<String>) -> Self {
        Self {
            active: None,
            pending: None,
            cwd,
        }
    }

    pub fn active_command(&self) -> Option<&str> {
        self.active.as_deref()
    }

    pub fn cwd(&self) -> Option<&str> {
        self.cwd.as_deref()
    }

    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Updates the displayed working directory; returns `true` only when it changed.
    pub fn update_cwd(&mut self, next: Option<String>) -> bool {
        if next != self.cwd {
            self.cwd = next;
            true
        } else {
            false
        }
    }

    /// Updates command state from the latest PTY observation; returns `true` only when active changes.
    pub fn observe(&mut self, observed: Option<String>, now: Instant) -> bool {
        let Some(cmd) = observed else {
            self.pending = None;
            if self.active.is_some() {
                self.active = None;
                return true;
            }
            return false;
        };

        if self.active.as_deref() == Some(cmd.as_str()) {
            self.pending = None;
            return false;
        }

        match self.pending {
            Some((ref pending_cmd, started_at)) if pending_cmd == &cmd => {
                if now.saturating_duration_since(started_at) >= FOREGROUND_MIN_DURATION {
                    self.active = Some(cmd);
                    self.pending = None;
                    true
                } else {
                    false
                }
            }
            _ => {
                self.pending = Some((cmd, now));
                false
            }
        }
    }
}

/// Parameters describing what to paint inside the 28px flat top bar.
pub struct TopbarParams<'a> {
    pub label: &'a str,
    pub cwd: Option<&'a str>,
    pub has_active_command: bool,
    pub scroll_offset: usize,
    pub scale: usize,
}

#[derive(Clone, Copy)]
struct TextRunStyle {
    start_y: usize,
    char_w: usize,
    baseline: isize,
    font_px: f32,
    color: Rgb,
}

/// Renders the minimal flat top bar: shortened CWD on the left, app/command centered, `[↑ N]` on right.
/// Performs zero heap allocations per frame.
pub fn draw_topbar(
    canvas: &mut Canvas<'_>,
    font: &mut FontRenderer,
    params: TopbarParams<'_>,
) -> usize {
    let scale = params.scale.max(1);
    let bar_height = TOPBAR_HEIGHT_LOGICAL * scale;
    let border_px = scale;

    canvas.fill_rect(0, 0, canvas.width, bar_height, TOPBAR_BG);
    if bar_height > border_px {
        canvas.fill_rect(
            0,
            bar_height - border_px,
            canvas.width,
            border_px,
            TOPBAR_BORDER,
        );
    }

    let font_px = TOPBAR_FONT_LOGICAL_PX * (scale as f32);
    let (char_w, char_h, baseline) = font.metrics_for_px(font_px);
    if char_w == 0 || canvas.width <= char_w * 2 {
        return bar_height;
    }

    let content_h = bar_height.saturating_sub(border_px);
    let start_y = content_h.saturating_sub(char_h) / 2;
    let margin = 10 * scale;
    let base_style = TextRunStyle {
        start_y,
        char_w,
        baseline,
        font_px,
        color: TOPBAR_TEXT_IDLE,
    };

    // 1. Right-aligned scrollback badge (`[↑ N]`) when viewing history.
    let badge_reserve_px = if params.scroll_offset > 0 {
        let mut badge_buf = [' '; 28];
        let badge = format_scroll_badge(params.scroll_offset, &mut badge_buf);
        let badge_w = badge.len() * char_w;
        if badge_w + margin * 2 < canvas.width {
            let bx = canvas.width - badge_w - margin;
            draw_text_iter(
                canvas,
                font,
                bx,
                badge.iter().copied(),
                TextRunStyle {
                    color: TOPBAR_SCROLL_BADGE,
                    ..base_style
                },
            );
            (badge_w + margin * 2) * 2
        } else {
            0
        }
    } else {
        margin * 2
    };

    let max_center_chars = (canvas.width.saturating_sub(badge_reserve_px)) / char_w;
    if max_center_chars == 0 {
        return bar_height;
    }

    // 2. Centered app name (`niri-term`) or active foreground command (`nvim`, `cargo`, ...).
    let label_len = params.label.chars().count();
    let truncated = label_len > max_center_chars;
    let display_len = label_len.min(max_center_chars);
    let text_w = display_len * char_w;
    let center_x = (canvas.width.saturating_sub(text_w)) / 2;
    let label_style = TextRunStyle {
        color: if params.has_active_command {
            TOPBAR_TEXT_ACTIVE
        } else {
            TOPBAR_TEXT_IDLE
        },
        ..base_style
    };
    if truncated {
        let keep = max_center_chars.saturating_sub(1);
        draw_text_iter(
            canvas,
            font,
            center_x,
            params.label.chars().take(keep).chain(std::iter::once('…')),
            label_style,
        );
    } else {
        draw_text_iter(canvas, font, center_x, params.label.chars(), label_style);
    }

    // 3. Left-aligned working directory (smart-shortened so it never collides with centered title).
    if let Some(cwd) = params.cwd {
        let left_budget_px = center_x.saturating_sub(margin + 12 * scale);
        let max_cwd_chars = left_budget_px / char_w;
        if max_cwd_chars >= 3 {
            let cwd_style = TextRunStyle {
                color: TOPBAR_CWD_TEXT,
                ..base_style
            };
            if cwd.chars().count() <= max_cwd_chars {
                draw_text_iter(canvas, font, margin, cwd.chars(), cwd_style);
            } else {
                let mut cwd_buf = [' '; 256];
                let len = shorten_cwd_into(cwd, max_cwd_chars, &mut cwd_buf);
                draw_text_iter(canvas, font, margin, cwd_buf[..len].iter().copied(), cwd_style);
            }
        }
    }

    bar_height
}

fn draw_text_iter(
    canvas: &mut Canvas<'_>,
    font: &mut FontRenderer,
    start_x: usize,
    chars: impl IntoIterator<Item = char>,
    style: TextRunStyle,
) {
    for (i, ch) in chars.into_iter().enumerate() {
        if ch != ' ' {
            font.draw_char_with_metrics(
                canvas,
                start_x + i * style.char_w,
                style.start_y,
                style.baseline,
                style.font_px,
                ch,
                style.color,
            );
        }
    }
}

fn format_scroll_badge(mut offset: usize, buf: &mut [char; 28]) -> &[char] {
    let mut digits = [0u8; 20];
    let mut dlen = 0usize;
    if offset == 0 {
        digits[0] = b'0';
        dlen = 1;
    } else {
        while offset > 0 && dlen < digits.len() {
            digits[dlen] = b'0' + (offset % 10) as u8;
            offset /= 10;
            dlen += 1;
        }
    }

    buf[0] = '[';
    buf[1] = '↑';
    buf[2] = ' ';
    let mut pos = 3;
    for &d in digits[..dlen].iter().rev() {
        buf[pos] = d as char;
        pos += 1;
    }
    buf[pos] = ']';
    pos += 1;
    &buf[..pos]
}

fn visit_abbreviated_cwd(path: &str, mut f: impl FnMut(char)) {
    let leading_slash = path.starts_with('/');
    let part_count = path.split('/').filter(|s| !s.is_empty()).count();
    if part_count < 2 {
        for c in path.chars() {
            f(c);
        }
        return;
    }

    if leading_slash {
        f('/');
    }
    for (idx, part) in path.split('/').filter(|s| !s.is_empty()).enumerate() {
        if idx > 0 {
            f('/');
        }
        let is_last = idx + 1 == part_count;
        if is_last || part == "~" {
            for c in part.chars() {
                f(c);
            }
        } else if let Some(first) = part.chars().next() {
            f(first);
        }
    }
}

/// Zero-allocation directory shortener writing into a caller-provided stack buffer.
fn shorten_cwd_into(path: &str, max_chars: usize, out: &mut [char]) -> usize {
    let limit = max_chars.min(out.len());
    if limit == 0 {
        return 0;
    }

    let raw_len = path.chars().count();
    if raw_len <= limit {
        for (slot, c) in out.iter_mut().zip(path.chars()) {
            *slot = c;
        }
        return raw_len;
    }

    let mut cand_len = 0usize;
    visit_abbreviated_cwd(path, |_| cand_len += 1);

    if cand_len <= limit {
        let mut idx = 0usize;
        visit_abbreviated_cwd(path, |c| {
            if idx < limit {
                out[idx] = c;
                idx += 1;
            }
        });
        idx
    } else if limit == 1 {
        out[0] = '…';
        1
    } else {
        let skip = cand_len - (limit - 1);
        out[0] = '…';
        let mut seen = 0usize;
        let mut idx = 1usize;
        visit_abbreviated_cwd(path, |c| {
            if seen >= skip && idx < limit {
                out[idx] = c;
                idx += 1;
            }
            seen += 1;
        });
        idx
    }
}

/// Fits a directory path into `max_chars` by abbreviating intermediate segments first
/// (`~/Projects/niri-term/src` -> `~/P/n/src`), then left-truncating with `…` if still wide.
#[cfg(test)]
pub fn shorten_cwd(path: &str, max_chars: usize) -> String {
    let mut buf = [' '; 256];
    let len = shorten_cwd_into(path, max_chars, &mut buf);
    buf[..len].iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::color::DEFAULT_BG;

    #[test]
    fn ignores_short_lived_commands_under_threshold() {
        let mut tracker = TopbarTracker::default();
        let t0 = Instant::now();

        assert!(!tracker.observe(Some("ls".to_string()), t0));
        assert_eq!(tracker.active_command(), None);
        assert!(tracker.has_pending());

        assert!(!tracker.observe(Some("ls".to_string()), t0 + Duration::from_millis(30)));
        assert_eq!(tracker.active_command(), None);

        assert!(!tracker.observe(None, t0 + Duration::from_millis(35)));
        assert_eq!(tracker.active_command(), None);
        assert!(!tracker.has_pending());
    }

    #[test]
    fn promotes_command_after_threshold_and_reverts_immediately() {
        let mut tracker = TopbarTracker::default();
        let t0 = Instant::now();

        assert!(!tracker.observe(Some("nvim".to_string()), t0));
        assert!(tracker.observe(Some("nvim".to_string()), t0 + Duration::from_millis(65)));
        assert_eq!(tracker.active_command(), Some("nvim"));
        assert!(!tracker.has_pending());

        assert!(tracker.observe(None, t0 + Duration::from_millis(500)));
        assert_eq!(tracker.active_command(), None);
    }

    #[test]
    fn shortens_deep_paths_intelligently() {
        assert_eq!(shorten_cwd("~/Projects/niri-term", 30), "~/Projects/niri-term");
        assert_eq!(shorten_cwd("~/Projects/niri-term/src", 12), "~/P/n/src");
        assert_eq!(shorten_cwd("~/Projects/super-long-folder-name", 12), "…folder-name");
    }

    #[test]
    fn renders_topbar_cwd_centered_label_and_scroll_badge() {
        let width = 640;
        let height = 100;
        let mut raw = vec![0u8; width * height * 4];
        let mut canvas = Canvas::new(&mut raw, width, height);
        canvas.clear(DEFAULT_BG);

        let mut font = FontRenderer::new(15.0).expect("load system font");
        let bar_h = draw_topbar(
            &mut canvas,
            &mut font,
            TopbarParams {
                label: "nvim",
                cwd: Some("~/Projects/niri-term"),
                has_active_command: true,
                scroll_offset: 12,
                scale: 1,
            },
        );
        assert_eq!(bar_h, TOPBAR_HEIGHT_LOGICAL);

        assert_eq!(&canvas.bytes[0..4], &[TOPBAR_BG.2, TOPBAR_BG.1, TOPBAR_BG.0, 0xFF]);

        let border_idx = (bar_h - 1) * width * 4;
        assert_eq!(
            &canvas.bytes[border_idx..border_idx + 4],
            &[TOPBAR_BORDER.2, TOPBAR_BORDER.1, TOPBAR_BORDER.0, 0xFF]
        );

        let interior_end = (bar_h - 1) * width * 4;
        let bg_px = [TOPBAR_BG.2, TOPBAR_BG.1, TOPBAR_BG.0, 0xFF];
        let painted_glyph_pixels = canvas.bytes[0..interior_end]
            .chunks_exact(4)
            .filter(|px| *px != bg_px)
            .count();
        assert!(painted_glyph_pixels > 80);
    }
}
