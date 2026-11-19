use std::env;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::term::color::{DEFAULT_BG, DEFAULT_FG, Rgb};

pub const DEFAULT_SCROLLBACK_LINES: usize = 3_000;
pub const MAX_SCROLLBACK_LINES: usize = 100_000;
pub const DEFAULT_FONT_PX: f32 = 15.0;
pub const DEFAULT_PADDING_LOGICAL: usize = 8;
const MAX_CONFIG_FILE_BYTES: u64 = 64 * 1024;

/// Effective runtime configuration merged from defaults, config file, and CLI flags.
#[derive(Clone, Debug, PartialEq)]
pub struct AppConfig {
    pub background: Rgb,
    pub foreground: Rgb,
    pub font_path: Option<String>,
    pub font_size: f32,
    pub scrollback_lines: usize,
    pub padding_logical: usize,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            background: DEFAULT_BG,
            foreground: DEFAULT_FG,
            font_path: None,
            font_size: DEFAULT_FONT_PX,
            scrollback_lines: DEFAULT_SCROLLBACK_LINES,
            padding_logical: DEFAULT_PADDING_LOGICAL,
        }
    }
}

/// Returns `$XDG_CONFIG_HOME/niri-term/config` or `~/.config/niri-term/config`.
pub fn default_config_path() -> Option<PathBuf> {
    if let Ok(xdg) = env::var("XDG_CONFIG_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed).join("niri-term").join("config"));
        }
    }
    let home = env::var("HOME").ok()?;
    if home.trim().is_empty() {
        return None;
    }
    Some(PathBuf::from(home).join(".config").join("niri-term").join("config"))
}

/// Loads configuration from `explicit_path` (must exist if provided) or the default XDG path (optional).
pub fn load_config_file(explicit_path: Option<&Path>) -> Result<AppConfig, String> {
    match explicit_path {
        Some(path) => {
            let text = read_bounded_config(path)
                .map_err(|e| format!("failed to read config '{}': {e}", path.display()))?;
            parse_config_str(&text)
                .map_err(|e| format!("in '{}': {e}", path.display()))
        }
        None => {
            let Some(default_path) = default_config_path() else {
                return Ok(AppConfig::default());
            };
            if !default_path.exists() {
                return Ok(AppConfig::default());
            }
            let text = read_bounded_config(&default_path)
                .map_err(|e| format!("failed to read config '{}': {e}", default_path.display()))?;
            parse_config_str(&text)
                .map_err(|e| format!("in '{}': {e}", default_path.display()))
        }
    }
}

fn read_bounded_config(path: &Path) -> Result<String, String> {
    // Open first and inspect `fstat` on the open FD + bounded `take` read (prevents TOCTOU).
    let file = File::open(path).map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("path is not a regular file".to_string());
    }
    if meta.len() > MAX_CONFIG_FILE_BYTES {
        return Err(format!("config file exceeds {MAX_CONFIG_FILE_BYTES} bytes"));
    }
    let mut text = String::new();
    file.take(MAX_CONFIG_FILE_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() as u64 > MAX_CONFIG_FILE_BYTES {
        return Err(format!("config file exceeds {MAX_CONFIG_FILE_BYTES} bytes"));
    }
    Ok(text)
}

/// Parses a zero-dependency `key = value` configuration document.
pub fn parse_config_str(input: &str) -> Result<AppConfig, String> {
    let mut cfg = AppConfig::default();

    for (idx, raw_line) in input.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        let Some((raw_key, raw_val)) = line.split_once('=') else {
            return Err(format!("line {line_no}: expected 'key = value'"));
        };

        let key = raw_key.trim();
        let val = unquote(raw_val.trim());

        match key {
            "background" | "bg" => {
                cfg.background =
                    Rgb::parse(val).map_err(|e| format!("line {line_no}: {e}"))?;
            }
            "foreground" | "fg" => {
                cfg.foreground =
                    Rgb::parse(val).map_err(|e| format!("line {line_no}: {e}"))?;
            }
            "font" => {
                if val.is_empty() {
                    return Err(format!("line {line_no}: 'font' path cannot be empty"));
                }
                cfg.font_path = Some(val.to_string());
            }
            "font_size" => {
                let sz: f32 = val
                    .parse()
                    .map_err(|_| format!("line {line_no}: invalid font_size '{val}'"))?;
                if !(9.0..=42.0).contains(&sz) {
                    return Err(format!("line {line_no}: font_size must be between 9 and 42"));
                }
                cfg.font_size = sz;
            }
            "scrollback" => {
                cfg.scrollback_lines = parse_scrollback_value(val)
                    .map_err(|e| format!("line {line_no}: {e}"))?;
            }
            "padding" => {
                let pad: usize = val
                    .parse()
                    .map_err(|_| format!("line {line_no}: invalid padding '{val}'"))?;
                if pad > 64 {
                    return Err(format!("line {line_no}: padding must be <= 64"));
                }
                cfg.padding_logical = pad;
            }
            _ => {
                return Err(format!("line {line_no}: unknown config key '{key}'"));
            }
        }
    }

    Ok(cfg)
}

pub fn parse_scrollback_value(raw: &str) -> Result<usize, String> {
    let lines: usize = raw
        .trim()
        .parse()
        .map_err(|_| format!("invalid scrollback line count '{raw}'"))?;
    if lines > MAX_SCROLLBACK_LINES {
        return Err(format!(
            "scrollback line count {lines} exceeds maximum ({MAX_SCROLLBACK_LINES})"
        ));
    }
    Ok(lines)
}

fn unquote(s: &str) -> &str {
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_config_with_unquoted_hex_and_comments() {
        let doc = r##"
            # Custom niri-term config
            background = #1e1e2e
            foreground = "#cdd6f4"
            font_size = 16.5
            scrollback = 8000
            padding = 12
            font = "/usr/share/fonts/TTF/JetBrainsMonoNerdFontMono-Regular.ttf"
        "##;

        let cfg = parse_config_str(doc).expect("parse config");
        assert_eq!(cfg.background, Rgb(0x1e, 0x1e, 0x2e));
        assert_eq!(cfg.foreground, Rgb(0xcd, 0xd6, 0xf4));
        assert_eq!(cfg.font_size, 16.5);
        assert_eq!(cfg.scrollback_lines, 8000);
        assert_eq!(cfg.padding_logical, 12);
        assert_eq!(
            cfg.font_path.as_deref(),
            Some("/usr/share/fonts/TTF/JetBrainsMonoNerdFontMono-Regular.ttf")
        );
    }

    #[test]
    fn rejects_unknown_keys_and_out_of_range_values() {
        assert!(parse_config_str("mystery_option = 1").is_err());
        assert!(parse_config_str("font_size = 200").is_err());
        assert!(parse_config_str("padding = 500").is_err());
    }
}
