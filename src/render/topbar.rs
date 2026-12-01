use std::time::{Duration, Instant};

use crate::term::color::{
    Rgb, TOPBAR_BG, TOPBAR_BORDER, TOPBAR_CWD_TEXT, TOPBAR_SCROLL_BADGE, TOPBAR_TEXT_ACTIVE,
    TOPBAR_TEXT_IDLE,
};

use super::canvas::Canvas;
use super::font::{FontRenderer, GlyphBatch};

/// Logical pixel height of the minimal flat top bar.
pub const TOPBAR_HEIGHT_LOGICAL: usize = 28;
/// Minimum duration a foreground command must stay active before changing the top bar (>50ms).
pub const FOREGROUND_MIN_DURATION: Duration = Duration::from_millis(60);

const TOPBAR_FONT_LOGICAL_PX: f32 = 13.5;

// Light-theme top bar palette (Catppuccin Latte inspired, auto-selected when `default_bg.is_light()`).
const TOPBAR_LIGHT_BG: Rgb = Rgb(0xe6, 0xe9, 0xef);
const TOPBAR_LIGHT_BORDER: Rgb = Rgb(0xcc, 0xd0, 0xda);
const TOPBAR_LIGHT_TEXT_IDLE: Rgb = Rgb(0x4c, 0x4f, 0x69);
const TOPBAR_LIGHT_TEXT_ACTIVE: Rgb = Rgb(0x1e, 0x66, 0xf5);
const TOPBAR_LIGHT_CWD_TEXT: Rgb = Rgb(0x6c, 0x6f, 0x85);
const TOPBAR_LIGHT_SCROLL_BADGE: Rgb = Rgb(0xdf, 0x8e, 0x1d);

// Visual bell border accent colors (warm, noticeable without jarring full-screen flash).
const BELL_BORDER_DARK: Rgb = Rgb(0xfa, 0xb3, 0x87);
const BELL_BORDER_LIGHT: Rgb = Rgb(0xfe, 0x64, 0x0b);

/// Computes the physical pixel height of the top bar at fractional scale `scale_120`.
/// Returns `0` when `show_topbar` is `false`.
pub fn topbar_height_phys(show_topbar: bool, scale_120: u32) -> usize {
    if !show_topbar {
        return 0;
    }
    ((TOPBAR_HEIGHT_LOGICAL as u64 * scale_120.max(120) as u64 + 60) / 120) as usize
}

/// Returns the subtle warm visual-bell accent color harmonized with `default_bg`.
pub const fn bell_accent_color(default_bg: Rgb) -> Rgb {
    if default_bg.is_light() {
        BELL_BORDER_LIGHT
    } else {
        BELL_BORDER_DARK
    }
}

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
    pub scale_120: u32,
    pub default_bg: Rgb,
    pub bell_active: bool,
}

#[derive(Clone, Copy)]
struct TopbarPalette {
    bg: Rgb,
    border: Rgb,
    text_idle: Rgb,
    text_active: Rgb,
    cwd_text: Rgb,
    scroll_badge: Rgb,
}

impl TopbarPalette {
    const fn for_theme(default_bg: Rgb, bell_active: bool) -> Self {
        let is_light = default_bg.is_light();
        let border = if bell_active {
            bell_accent_color(default_bg)
        } else if is_light {
            TOPBAR_LIGHT_BORDER
        } else {
            TOPBAR_BORDER
        };
        if is_light {
            Self {
                bg: TOPBAR_LIGHT_BG,
                border,
                text_idle: TOPBAR_LIGHT_TEXT_IDLE,
                text_active: TOPBAR_LIGHT_TEXT_ACTIVE,
                cwd_text: TOPBAR_LIGHT_CWD_TEXT,
                scroll_badge: TOPBAR_LIGHT_SCROLL_BADGE,
            }
        } else {
            Self {
                bg: TOPBAR_BG,
                border,
                text_idle: TOPBAR_TEXT_IDLE,
                text_active: TOPBAR_TEXT_ACTIVE,
                cwd_text: TOPBAR_CWD_TEXT,
                scroll_badge: TOPBAR_SCROLL_BADGE,
            }
        }
    }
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
/// Automatically harmonizes with light/dark terminal themes and performs zero heap allocations per frame.
pub fn draw_topbar(
    canvas: &mut Canvas<'_>,
    font: &mut FontRenderer,
    params: TopbarParams<'_>,
) -> usize {
    let scale_120 = params.scale_120.max(120);
    let bar_height = topbar_height_phys(true, scale_120);
    let border_px = (((scale_120 as usize) + 60) / 120).max(1);
    let draw_border_px = if params.bell_active {
        (border_px * 2).min(bar_height)
    } else {
        border_px
    };
    let palette = TopbarPalette::for_theme(params.default_bg, params.bell_active);

    canvas.fill_rect(0, 0, canvas.width, bar_height, palette.bg);
    if bar_height > draw_border_px {
        canvas.fill_rect(
            0,
            bar_height - draw_border_px,
            canvas.width,
            draw_border_px,
            palette.border,
        );
    }

    let font_px = TOPBAR_FONT_LOGICAL_PX * (scale_120 as f32 / 120.0);
    let (char_w, char_h, baseline) = font.metrics_for_px(font_px);
    if char_w == 0 || canvas.width <= char_w * 2 {
        return bar_height;
    }

    let mut batch = font.begin_frame();
    let content_h = bar_height.saturating_sub(border_px);
    let start_y = content_h.saturating_sub(char_h) / 2;
    let margin = (10 * scale_120 as usize + 60) / 120;
    let cwd_gap = (12 * scale_120 as usize + 60) / 120;
    let base_style = TextRunStyle {
        start_y,
        char_w,
        baseline,
        font_px,
        color: palette.text_idle,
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
                &mut batch,
                bx,
                badge.iter().copied(),
                TextRunStyle {
                    color: palette.scroll_badge,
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
            palette.text_active
        } else {
            palette.text_idle
        },
        ..base_style
    };
    if truncated {
        let keep = max_center_chars.saturating_sub(1);
        draw_text_iter(
            canvas,
            &mut batch,
            center_x,
            params.label.chars().take(keep).chain(std::iter::once('…')),
            label_style,
        );
    } else {
        draw_text_iter(
            canvas,
            &mut batch,
            center_x,
            params.label.chars(),
            label_style,
        );
    }

    // 3. Left-aligned working directory (smart-shortened so it never collides with centered title).
    if let Some(cwd) = params.cwd {
        let left_budget_px = center_x.saturating_sub(margin + cwd_gap);
        let max_cwd_chars = left_budget_px / char_w;
        if max_cwd_chars >= 3 {
            let cwd_style = TextRunStyle {
                color: palette.cwd_text,
                ..base_style
            };
            if cwd.chars().count() <= max_cwd_chars {
                draw_text_iter(canvas, &mut batch, margin, cwd.chars(), cwd_style);
            } else {
                let mut cwd_buf = [' '; 256];
                let len = shorten_cwd_into(cwd, max_cwd_chars, &mut cwd_buf);
                draw_text_iter(
                    canvas,
                    &mut batch,
                    margin,
                    cwd_buf[..len].iter().copied(),
                    cwd_style,
                );
            }
        }
    }

    bar_height
}

fn draw_text_iter(
    canvas: &mut Canvas<'_>,
    batch: &mut GlyphBatch<'_>,
    start_x: usize,
    chars: impl IntoIterator<Item = char>,
    style: TextRunStyle,
) {
    for (i, ch) in chars.into_iter().enumerate() {
        if ch != ' ' {
            batch.draw_char_with_metrics(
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
    fn topbar_height_phys_scales_fractionally_and_respects_toggle() {
        assert_eq!(topbar_height_phys(false, 120), 0);
        assert_eq!(topbar_height_phys(false, 240), 0);
        assert_eq!(topbar_height_phys(true, 120), 28);
        assert_eq!(topbar_height_phys(true, 150), 35);
        assert_eq!(topbar_height_phys(true, 180), 42);
        assert_eq!(topbar_height_phys(true, 240), 56);
    }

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
        assert_eq!(
            shorten_cwd("~/Projects/niri-term", 30),
            "~/Projects/niri-term"
        );
        assert_eq!(shorten_cwd("~/Projects/niri-term/src", 12), "~/P/n/src");
        assert_eq!(
            shorten_cwd("~/Projects/super-long-folder-name", 12),
            "…folder-name"
        );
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
                scale_120: 120,
                default_bg: DEFAULT_BG,
                bell_active: false,
            },
        );
        assert_eq!(bar_h, TOPBAR_HEIGHT_LOGICAL);

        assert_eq!(
            &canvas.bytes[0..4],
            &[TOPBAR_BG.2, TOPBAR_BG.1, TOPBAR_BG.0, 0xFF]
        );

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

    #[test]
    fn light_theme_topbar_and_bell_border_tint() {
        let width = 400;
        let height = 80;
        let light_bg = Rgb(0xfd, 0xf6, 0xe3); // solarized-light
        let mut raw = vec![0u8; width * height * 4];
        let mut canvas = Canvas::new(&mut raw, width, height);
        canvas.clear(light_bg);

        let mut font = FontRenderer::new(15.0).expect("load system font");
        let bar_h = draw_topbar(
            &mut canvas,
            &mut font,
            TopbarParams {
                label: "niri-term",
                cwd: Some("~/src"),
                has_active_command: false,
                scroll_offset: 0,
                scale_120: 150, // 1.25x -> 35px
                default_bg: light_bg,
                bell_active: true,
            },
        );
        assert_eq!(bar_h, 35);

        // Background uses light topbar palette, not dark Catppuccin Mocha
        assert_eq!(
            &canvas.bytes[0..4],
            &[
                TOPBAR_LIGHT_BG.2,
                TOPBAR_LIGHT_BG.1,
                TOPBAR_LIGHT_BG.0,
                0xFF
            ]
        );

        // Bottom border uses warm bell accent tint
        let border_idx = (bar_h - 1) * width * 4;
        assert_eq!(
            &canvas.bytes[border_idx..border_idx + 4],
            &[
                BELL_BORDER_LIGHT.2,
                BELL_BORDER_LIGHT.1,
                BELL_BORDER_LIGHT.0,
                0xFF
            ]
        );
    }
}
