use std::time::{Duration, Instant};

use crate::term::color::{
    TOPBAR_BG, TOPBAR_BORDER, TOPBAR_SCROLL_BADGE, TOPBAR_TEXT_ACTIVE, TOPBAR_TEXT_IDLE,
};

use super::canvas::Canvas;
use super::font::FontRenderer;

/// Logical pixel height of the minimal flat top bar.
pub const TOPBAR_HEIGHT_LOGICAL: usize = 28;
/// Minimum duration a foreground command must stay active before changing the top bar (>50ms).
pub const FOREGROUND_MIN_DURATION: Duration = Duration::from_millis(60);

const TOPBAR_FONT_LOGICAL_PX: f32 = 13.5;

/// Debounces foreground process transitions so transient commands (`ls`, `pwd`) don't flicker.
#[derive(Default)]
pub struct TopbarTracker {
    active: Option<String>,
    pending: Option<(String, Instant)>,
}

impl TopbarTracker {
    pub fn active_command(&self) -> Option<&str> {
        self.active.as_deref()
    }

    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Updates state from the latest PTY observation; returns `true` only when the displayed title changes.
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

/// Renders the minimal flat top bar displaying `"niri-term"`, active command, and scrollback badge.
pub fn draw_topbar(
    canvas: &mut Canvas<'_>,
    font: &mut FontRenderer,
    scale: usize,
    label: &str,
    has_active_command: bool,
    scroll_offset: usize,
) -> usize {
    let scale = scale.max(1);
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

    // Optional right-aligned scrollback badge (`[↑ N]`) when viewing history.
    let badge_reserve_px = if scroll_offset > 0 {
        let badge = format!("[↑ {scroll_offset}]");
        let badge_chars: Vec<char> = badge.chars().collect();
        let badge_w = badge_chars.len() * char_w;
        let margin = 10 * scale;
        if badge_w + margin * 2 < canvas.width {
            let bx = canvas.width - badge_w - margin;
            for (i, ch) in badge_chars.into_iter().enumerate() {
                if ch != ' ' {
                    font.draw_char_with_metrics(
                        canvas,
                        bx + i * char_w,
                        start_y,
                        baseline,
                        font_px,
                        ch,
                        TOPBAR_SCROLL_BADGE,
                    );
                }
            }
            (badge_w + margin * 2) * 2
        } else {
            0
        }
    } else {
        16 * scale
    };

    let max_chars = (canvas.width.saturating_sub(badge_reserve_px)) / char_w;
    if max_chars == 0 {
        return bar_height;
    }

    let chars: Vec<char> = label.chars().collect();
    let display_chars: Vec<char> = if chars.len() > max_chars {
        let mut truncated: Vec<char> = chars.into_iter().take(max_chars.saturating_sub(1)).collect();
        truncated.push('…');
        truncated
    } else {
        chars
    };

    let text_w = display_chars.len() * char_w;
    let start_x = (canvas.width.saturating_sub(text_w)) / 2;

    let text_color = if has_active_command {
        TOPBAR_TEXT_ACTIVE
    } else {
        TOPBAR_TEXT_IDLE
    };

    for (i, ch) in display_chars.into_iter().enumerate() {
        if ch != ' ' {
            font.draw_char_with_metrics(
                canvas,
                start_x + i * char_w,
                start_y,
                baseline,
                font_px,
                ch,
                text_color,
            );
        }
    }

    bar_height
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

        // Still under 60ms threshold -> should not switch.
        assert!(!tracker.observe(Some("ls".to_string()), t0 + Duration::from_millis(30)));
        assert_eq!(tracker.active_command(), None);

        // Exits before 60ms -> never flickers top bar.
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

        // Reverts immediately upon command completion.
        assert!(tracker.observe(None, t0 + Duration::from_millis(500)));
        assert_eq!(tracker.active_command(), None);
    }

    #[test]
    fn renders_topbar_background_border_and_centered_label() {
        let width = 320;
        let height = 100;
        let mut raw = vec![0u8; width * height * 4];
        let mut canvas = Canvas::new(&mut raw, width, height);
        canvas.clear(DEFAULT_BG);

        let mut font = FontRenderer::new(15.0).expect("load system font");
        let bar_h = draw_topbar(&mut canvas, &mut font, 1, "nvim", true, 12);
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
        assert!(painted_glyph_pixels > 20);
    }
}
