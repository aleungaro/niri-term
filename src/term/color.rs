use vte::Params;

/// Default terminal foreground text color.
pub const DEFAULT_FG: Rgb = Rgb(0xcd, 0xd6, 0xf4);
/// Default terminal background surface color.
pub const DEFAULT_BG: Rgb = Rgb(0x18, 0x18, 0x25);
/// Terminal block/hollow cursor color on dark backgrounds.
pub const CURSOR_COLOR: Rgb = Rgb(0xf5, 0xe0, 0xdc);
/// Terminal block/hollow cursor color on light backgrounds.
pub const CURSOR_COLOR_DARK: Rgb = Rgb(0x31, 0x32, 0x44);

/// Flat top bar background color.
pub const TOPBAR_BG: Rgb = Rgb(0x11, 0x11, 0x1b);
/// Subtle 1px divider below the top bar.
pub const TOPBAR_BORDER: Rgb = Rgb(0x31, 0x32, 0x44);
/// Top bar text color when idle at the shell (`"niri-term"`).
pub const TOPBAR_TEXT_IDLE: Rgb = Rgb(0xa6, 0xad, 0xc8);
/// Top bar text color when a foreground command is running (e.g. `"nvim"`).
pub const TOPBAR_TEXT_ACTIVE: Rgb = Rgb(0x89, 0xb4, 0xfa);
/// Top bar working directory label color (subtle muted tone on the left).
pub const TOPBAR_CWD_TEXT: Rgb = Rgb(0x7f, 0x84, 0x9c);
/// Top bar scrollback offset badge color (e.g. `"[↑ 42]"`).
pub const TOPBAR_SCROLL_BADGE: Rgb = Rgb(0xf9, 0xe2, 0xaf);
/// Highlight background for mouse-selected text cells.
pub const SELECTION_BG: Rgb = Rgb(0x45, 0x47, 0x5a);
/// Highlight foreground for mouse-selected text cells.
pub const SELECTION_FG: Rgb = Rgb(0xf5, 0xe0, 0xdc);

/// 24-bit RGB color with Wayland `Argb8888` conversion and CLI color parsing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const fn to_argb8888(self) -> u32 {
        0xFF00_0000 | ((self.0 as u32) << 16) | ((self.1 as u32) << 8) | (self.2 as u32)
    }

    /// Returns `true` if perceived luminance is bright (used to keep the cursor visible).
    pub const fn is_light(self) -> bool {
        let luma = (self.0 as u32 * 299 + self.1 as u32 * 587 + self.2 as u32 * 114) / 1000;
        luma > 160
    }

    /// Parses a hex color (`#RRGGBB`, `RRGGBB`, `#RGB`, `RGB`) or a named preset.
    pub fn parse(input: &str) -> Result<Self, String> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err("color value cannot be empty".to_string());
        }

        if let Some(named) = parse_named_color(trimmed) {
            return Ok(named);
        }

        let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
        match hex.len() {
            6 if hex.is_ascii() => {
                let r = u8::from_str_radix(&hex[0..2], 16)
                    .map_err(|_| format!("invalid hex color '{input}'"))?;
                let g = u8::from_str_radix(&hex[2..4], 16)
                    .map_err(|_| format!("invalid hex color '{input}'"))?;
                let b = u8::from_str_radix(&hex[4..6], 16)
                    .map_err(|_| format!("invalid hex color '{input}'"))?;
                Ok(Self(r, g, b))
            }
            3 if hex.is_ascii() => {
                let r = u8::from_str_radix(&hex[0..1], 16)
                    .map_err(|_| format!("invalid short hex color '{input}'"))?;
                let g = u8::from_str_radix(&hex[1..2], 16)
                    .map_err(|_| format!("invalid short hex color '{input}'"))?;
                let b = u8::from_str_radix(&hex[2..3], 16)
                    .map_err(|_| format!("invalid short hex color '{input}'"))?;
                Ok(Self(r * 17, g * 17, b * 17))
            }
            _ => Err(format!(
                "invalid color '{input}' (expected #RRGGBB, #RGB, or preset name like 'black', 'dracula', 'nord')"
            )),
        }
    }
}

fn parse_named_color(name: &str) -> Option<Rgb> {
    match name.to_ascii_lowercase().as_str() {
        "default" | "mocha" => Some(DEFAULT_BG),
        "black" => Some(Rgb(0x00, 0x00, 0x00)),
        "charcoal" => Some(Rgb(0x12, 0x12, 0x12)),
        "slate" => Some(Rgb(0x1e, 0x29, 0x3b)),
        "navy" => Some(Rgb(0x0a, 0x19, 0x2f)),
        "dracula" => Some(Rgb(0x28, 0x2a, 0x36)),
        "nord" => Some(Rgb(0x2e, 0x34, 0x40)),
        "gruvbox" => Some(Rgb(0x28, 0x28, 0x28)),
        "solarized-dark" => Some(Rgb(0x00, 0x2b, 0x36)),
        "solarized-light" => Some(Rgb(0xfd, 0xf6, 0xe3)),
        "white" => Some(Rgb(0xff, 0xff, 0xff)),
        _ => None,
    }
}

/// Default 16-color ANSI palette (Catppuccin Mocha inspired, with visibly distinct bright variants).
pub const ANSI_16: [Rgb; 16] = [
    Rgb(0x45, 0x47, 0x5a), // 0 Black
    Rgb(0xf3, 0x8b, 0xa8), // 1 Red
    Rgb(0xa6, 0xe3, 0xa1), // 2 Green
    Rgb(0xf9, 0xe2, 0xaf), // 3 Yellow
    Rgb(0x89, 0xb4, 0xfa), // 4 Blue
    Rgb(0xf5, 0xc2, 0xe7), // 5 Magenta
    Rgb(0x94, 0xe2, 0xd5), // 6 Cyan
    Rgb(0xba, 0xc2, 0xde), // 7 White
    Rgb(0x58, 0x5b, 0x70), // 8 Bright Black
    Rgb(0xff, 0xa4, 0xbe), // 9 Bright Red
    Rgb(0xc0, 0xf2, 0xbb), // 10 Bright Green
    Rgb(0xff, 0xf0, 0xca), // 11 Bright Yellow
    Rgb(0xa8, 0xca, 0xff), // 12 Bright Blue
    Rgb(0xff, 0xd9, 0xf5), // 13 Bright Magenta
    Rgb(0xb2, 0xf2, 0xe7), // 14 Bright Cyan
    Rgb(0xcd, 0xd6, 0xf4), // 15 Bright White
];

/// Parses 256-color (`38;5;N` / `38:5:N`) or 24-bit TrueColor (`38;2;R;G;B` / `38:2::R:G:B`) SGR sequences.
pub fn parse_extended_color<'a>(
    sub: &[u16],
    iter: &mut impl Iterator<Item = &'a [u16]>,
    palette: &[Rgb; 16],
) -> Option<Rgb> {
    if sub.len() >= 3 {
        return match sub[1] {
            5 => Some(ansi_256_to_rgb_with_palette(sub[2] as u8, palette)),
            2 if sub.len() >= 6 => Some(Rgb(sub[3] as u8, sub[4] as u8, sub[5] as u8)),
            2 if sub.len() == 5 => Some(Rgb(sub[2] as u8, sub[3] as u8, sub[4] as u8)),
            _ => None,
        };
    }

    let kind = iter.next()?.first().copied()?;
    match kind {
        5 => {
            let idx = iter.next()?.first().copied()?;
            Some(ansi_256_to_rgb_with_palette(idx as u8, palette))
        }
        2 => {
            let r = iter.next()?.first().copied()? as u8;
            let g = iter.next()?.first().copied()? as u8;
            let b = iter.next()?.first().copied()? as u8;
            Some(Rgb(r, g, b))
        }
        _ => None,
    }
}

/// Converts a standard 8-bit xterm color index (0..=255) into `Rgb` using the default `ANSI_16` palette.
pub fn ansi_256_to_rgb(idx: u8) -> Rgb {
    ansi_256_to_rgb_with_palette(idx, &ANSI_16)
}

/// Converts a standard 8-bit xterm color index (0..=255) into `Rgb`, using `palette` for `0..16`.
pub fn ansi_256_to_rgb_with_palette(idx: u8, palette: &[Rgb; 16]) -> Rgb {
    match idx {
        0..=15 => palette[idx as usize],
        16..=231 => {
            let c = idx - 16;
            let r = c / 36;
            let g = (c % 36) / 6;
            let b = c % 6;
            let conv = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Rgb(conv(r), conv(g), conv(b))
        }
        232..=255 => {
            let gray = 8 + (idx - 232) * 10;
            Rgb(gray, gray, gray)
        }
    }
}

/// Helper to read the first SGR/CSI parameter with a fallback when omitted or zero.
pub fn first_csi_param(params: &Params, default: usize) -> usize {
    params
        .iter()
        .next()
        .and_then(|p| p.first().copied())
        .map(|v| if v == 0 { default } else { v as usize })
        .unwrap_or(default)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_and_named_colors() {
        assert_eq!(Rgb::parse("#1e1e2e"), Ok(Rgb(0x1e, 0x1e, 0x2e)));
        assert_eq!(Rgb::parse("002b36"), Ok(Rgb(0x00, 0x2b, 0x36)));
        assert_eq!(Rgb::parse("#0f8"), Ok(Rgb(0x00, 0xff, 0x88)));
        assert_eq!(Rgb::parse("dracula"), Ok(Rgb(0x28, 0x2a, 0x36)));
        assert!(Rgb::parse("#zzzzzz").is_err());
        assert!(Rgb::parse("").is_err());
    }
}
