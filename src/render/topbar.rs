use std::time::{Duration, Instant};

use crate::term::color::{
    TOPBAR_BG, TOPBAR_BORDER, TOPBAR_CWD_TEXT, TOPBAR_SCROLL_BADGE, TOPBAR_TEXT_ACTIVE,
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

/// Renders the minimal flat top bar: shortened CWD on the left, app/command centered, `[↑ N]` on right.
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

    // 1. Right-aligned scrollback badge (`[↑ N]`) when viewing history.
    let badge_reserve_px = if params.scroll_offset > 0 {
        let badge = format!("[↑ {}]", params.scroll_offset);
        let badge_chars: Vec<char> = badge.chars().collect();
        let badge_w = badge_chars.len() * char_w;
        if badge_w + margin * 2 < canvas.width {
            let bx = canvas.width - badge_w - margin;
            draw_chars(
                canvas,
                font,
                bx,
                start_y,
                char_w,
                baseline,
                font_px,
                &badge_chars,
                TOPBAR_SCROLL_BADGE,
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
    let label_chars: Vec<char> = params.label.chars().collect();
    let display_label: Vec<char> = if label_chars.len() > max_center_chars {
        let mut truncated: Vec<char> = label_chars
            .into_iter()
            .take(max_center_chars.saturating_sub(1))
            .collect();
        truncated.push('…');
        truncated
    } else {
        label_chars
    };

    let text_w = display_label.len() * char_w;
    let center_x = (canvas.width.saturating_sub(text_w)) / 2;
    let label_color = if params.has_active_command {
        TOPBAR_TEXT_ACTIVE
    } else {
        TOPBAR_TEXT_IDLE
    };
    draw_chars(
        canvas,
        font,
        center_x,
        start_y,
        char_w,
        baseline,
        font_px,
        &display_label,
        label_color,
    );

    // 3. Left-aligned working directory (smart-shortened so it never collides with centered title).
    if let Some(cwd) = params.cwd {
        let left_budget_px = center_x.saturating_sub(margin + 12 * scale);
        let max_cwd_chars = left_budget_px / char_w;
        if max_cwd_chars >= 3 {
            let shortened = shorten_cwd(cwd, max_cwd_chars);
            let cwd_chars: Vec<char> = shortened.chars().collect();
            draw_chars(
                canvas,
                font,
                margin,
                start_y,
                char_w,
                baseline,
                font_px,
                &cwd_chars,
                TOPBAR_CWD_TEXT,
            );
        }
    }

    bar_height
}

#[allow(clippy::too_many_arguments)]
fn draw_chars(
    canvas: &mut Canvas<'_>,
    font: &mut FontRenderer,
    start_x: usize,
    start_y: usize,
    char_w: usize,
    baseline: isize,
    font_px: f32,
    chars: &[char],
    color: crate::term::color::Rgb,
) {
    for (i, &ch) in chars.iter().enumerate() {
        if ch != ' ' {
            font.draw_char_with_metrics(
                canvas,
                start_x + i * char_w,
                start_y,
                baseline,
                font_px,
                ch,
                color,
            );
        }
    }
}

/// Fits a directory path into `max_chars` by abbreviating intermediate segments first
/// (`~/Projects/niri-term/src` -> `~/P/n/src`), then left-truncating with `…` if still wide.
pub fn shorten_cwd(path: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if path.chars().count() <= max_chars {
        return path.to_string();
    }

    let leading_slash = path.starts_with('/');
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let candidate = if parts.len() >= 2 {
        let mut out = String::new();
        if leading_slash {
            out.push('/');
        }
        for (idx, part) in parts.iter().enumerate() {
            if idx > 0 {
                out.push('/');
            }
            let is_last = idx + 1 == parts.len();
            if is_last || *part == "~" {
                out.push_str(part);
            } else if let Some(first) = part.chars().next() {
                out.push(first);
            }
        }
        out
    } else {
        path.to_string()
    };

    let chars: Vec<char> = candidate.chars().collect();
    if chars.len() <= max_chars {
        candidate
    } else if max_chars == 1 {
        "…".to_string()
    } else {
        let tail_start = chars.len() - (max_chars - 1);
        let mut out = String::with_capacity(max_chars + 3);
        out.push('…');
        for &c in &chars[tail_start..] {
            out.push(c);
        }
        out
    }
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
