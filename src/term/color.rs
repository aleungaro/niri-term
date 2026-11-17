use vte::Params;

/// Default terminal foreground text color.
pub const DEFAULT_FG: Rgb = Rgb(0xcd, 0xd6, 0xf4);
/// Default terminal background surface color.
pub const DEFAULT_BG: Rgb = Rgb(0x18, 0x18, 0x25);
/// Terminal block/hollow cursor color.
pub const CURSOR_COLOR: Rgb = Rgb(0xf5, 0xe0, 0xdc);

/// Flat top bar background color.
pub const TOPBAR_BG: Rgb = Rgb(0x11, 0x11, 0x1b);
/// Subtle 1px divider below the top bar.
pub const TOPBAR_BORDER: Rgb = Rgb(0x31, 0x32, 0x44);
/// Top bar text color when idle at the shell (`"niri-term"`).
pub const TOPBAR_TEXT_IDLE: Rgb = Rgb(0xa6, 0xad, 0xc8);
/// Top bar text color when a foreground command is running (e.g. `"nvim"`).
pub const TOPBAR_TEXT_ACTIVE: Rgb = Rgb(0x89, 0xb4, 0xfa);

/// 24-bit RGB color with Wayland `Argb8888` conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const fn to_argb8888(self) -> u32 {
        0xFF00_0000 | ((self.0 as u32) << 16) | ((self.1 as u32) << 8) | (self.2 as u32)
    }
}

/// Parses 256-color (`38;5;N` / `38:5:N`) or 24-bit TrueColor (`38;2;R;G;B` / `38:2::R:G:B`) SGR sequences.
pub fn parse_extended_color<'a>(
    sub: &[u16],
    iter: &mut impl Iterator<Item = &'a [u16]>,
) -> Option<Rgb> {
    if sub.len() >= 3 {
        return match sub[1] {
            5 => Some(ansi_256_to_rgb(sub[2] as u8)),
            2 if sub.len() >= 6 => Some(Rgb(sub[3] as u8, sub[4] as u8, sub[5] as u8)),
            2 if sub.len() == 5 => Some(Rgb(sub[2] as u8, sub[3] as u8, sub[4] as u8)),
            _ => None,
        };
    }

    let kind = iter.next()?.first().copied()?;
    match kind {
        5 => {
            let idx = iter.next()?.first().copied()?;
            Some(ansi_256_to_rgb(idx as u8))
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

/// Converts a standard 8-bit xterm color index (0..=255) into `Rgb`.
pub fn ansi_256_to_rgb(idx: u8) -> Rgb {
    const ANSI_16: [Rgb; 16] = [
        Rgb(0x45, 0x47, 0x5a), // 0 Black
        Rgb(0xf3, 0x8b, 0xa8), // 1 Red
        Rgb(0xa6, 0xe3, 0xa1), // 2 Green
        Rgb(0xf9, 0xe2, 0xaf), // 3 Yellow
        Rgb(0x89, 0xb4, 0xfa), // 4 Blue
        Rgb(0xf5, 0xc2, 0xe7), // 5 Magenta
        Rgb(0x94, 0xe2, 0xd5), // 6 Cyan
        Rgb(0xba, 0xc2, 0xde), // 7 White
        Rgb(0x58, 0x5b, 0x70), // 8 Bright Black
        Rgb(0xf3, 0x8b, 0xa8), // 9 Bright Red
        Rgb(0xa6, 0xe3, 0xa1), // 10 Bright Green
        Rgb(0xf9, 0xe2, 0xaf), // 11 Bright Yellow
        Rgb(0x89, 0xb4, 0xfa), // 12 Bright Blue
        Rgb(0xf5, 0xc2, 0xe7), // 13 Bright Magenta
        Rgb(0x94, 0xe2, 0xd5), // 14 Bright Cyan
        Rgb(0xa6, 0xad, 0xc8), // 15 Bright White
    ];

    match idx {
        0..=15 => ANSI_16[idx as usize],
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
