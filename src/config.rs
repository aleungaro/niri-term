use std::env;
use std::fmt;
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::term::color::{DEFAULT_BG, DEFAULT_FG, Rgb, ansi_256_to_rgb};

pub const DEFAULT_SCROLLBACK_LINES: usize = 3_000;
pub const MAX_SCROLLBACK_LINES: usize = 100_000;
pub const DEFAULT_FONT_PX: f32 = 15.0;
pub const DEFAULT_PADDING_LOGICAL: usize = 8;
const MAX_CONFIG_FILE_BYTES: u64 = 64 * 1024;

/// Default cursor shape configured via `cursor_style`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CursorStyle {
    #[default]
    Block,
    Beam,
    Underline,
}

impl CursorStyle {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "block" => Ok(Self::Block),
            "beam" => Ok(Self::Beam),
            "underline" => Ok(Self::Underline),
            _ => Err(format!(
                "invalid cursor_style '{raw}' (expected 'block', 'beam', or 'underline')"
            )),
        }
    }
}

/// Effective runtime configuration merged from defaults, config file, and CLI flags.
#[derive(Clone, Debug, PartialEq)]
pub struct AppConfig {
    pub background: Rgb,
    pub foreground: Rgb,
    pub palette: [Rgb; 16],
    pub cursor_color: Option<Rgb>,
    pub cursor_style: CursorStyle,
    pub topbar: bool,
    pub osc52: bool,
    pub font_path: Option<String>,
    pub font_size: f32,
    pub scrollback_lines: usize,
    pub padding_logical: usize,
    pub title: Option<String>,
    pub app_id: Option<String>,
    pub working_dir: Option<String>,
    pub command: Option<Vec<String>>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            background: DEFAULT_BG,
            foreground: DEFAULT_FG,
            palette: std::array::from_fn(|i| ansi_256_to_rgb(i as u8)),
            cursor_color: None,
            cursor_style: CursorStyle::default(),
            topbar: true,
            osc52: false,
            font_path: None,
            font_size: DEFAULT_FONT_PX,
            scrollback_lines: DEFAULT_SCROLLBACK_LINES,
            padding_logical: DEFAULT_PADDING_LOGICAL,
            title: None,
            app_id: None,
            working_dir: None,
            command: None,
        }
    }
}

/// Returns `$XDG_CONFIG_HOME/niri-term/config` (when absolute) or `~/.config/niri-term/config`.
pub fn default_config_path() -> Option<PathBuf> {
    let xdg = env::var("XDG_CONFIG_HOME").ok();
    let home = env::var("HOME").ok();
    default_config_path_from(xdg.as_deref(), home.as_deref())
}

fn default_config_path_from(xdg: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    if let Some(xdg) = xdg {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() && Path::new(trimmed).is_absolute() {
            return Some(PathBuf::from(trimmed).join("niri-term").join("config"));
        }
    }
    let home = home?;
    if home.trim().is_empty() {
        return None;
    }
    Some(PathBuf::from(home).join(".config").join("niri-term").join("config"))
}

enum ReadConfigError {
    Io(io::Error),
    Invalid(String),
}

impl fmt::Display for ReadConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => err.fmt(f),
            Self::Invalid(msg) => f.write_str(msg),
        }
    }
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
            load_optional_config_file(&default_path)
        }
    }
}

fn load_optional_config_file(path: &Path) -> Result<AppConfig, String> {
    let text = match read_bounded_config(path) {
        Ok(text) => text,
        Err(ReadConfigError::Io(err)) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(AppConfig::default());
        }
        Err(err) => {
            return Err(format!("failed to read config '{}': {err}", path.display()));
        }
    };
    parse_config_str(&text).map_err(|e| format!("in '{}': {e}", path.display()))
}

fn read_bounded_config(path: &Path) -> Result<String, ReadConfigError> {
    // Open non-blockingly first (`O_NONBLOCK | O_CLOEXEC | O_NOCTTY`) and inspect `fstat` on the
    // open FD + bounded `take` read (prevents TOCTOU, controlling-TTY acquisition, and FIFO hangs).
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_NOCTTY)
        .open(path)
        .map_err(ReadConfigError::Io)?;
    let meta = file.metadata().map_err(ReadConfigError::Io)?;
    if !meta.is_file() {
        return Err(ReadConfigError::Invalid(
            "path is not a regular file".to_string(),
        ));
    }
    if meta.len() > MAX_CONFIG_FILE_BYTES {
        return Err(ReadConfigError::Invalid(format!(
            "config file exceeds {MAX_CONFIG_FILE_BYTES} bytes"
        )));
    }
    let mut text = String::new();
    file.take(MAX_CONFIG_FILE_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(ReadConfigError::Io)?;
    if text.len() as u64 > MAX_CONFIG_FILE_BYTES {
        return Err(ReadConfigError::Invalid(format!(
            "config file exceeds {MAX_CONFIG_FILE_BYTES} bytes"
        )));
    }
    Ok(text)
}

/// Parses a zero-dependency `key = value` configuration document.
pub fn parse_config_str(input: &str) -> Result<AppConfig, String> {
    let home = env::var("HOME").ok();
    parse_config_str_with_home(input, home.as_deref())
}

fn parse_config_str_with_home(input: &str, home: Option<&str>) -> Result<AppConfig, String> {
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
                cfg.font_path = Some(expand_tilde_with_home(val, home));
            }
            "font_size" => {
                let sz: f32 = val
                    .parse()
                    .map_err(|_| format!("line {line_no}: invalid font_size '{val}'"))?;
                if !sz.is_finite() || !(9.0..=42.0).contains(&sz) {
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
            "cursor_color" => {
                cfg.cursor_color =
                    Some(Rgb::parse(val).map_err(|e| format!("line {line_no}: {e}"))?);
            }
            "cursor_style" => {
                cfg.cursor_style =
                    CursorStyle::parse(val).map_err(|e| format!("line {line_no}: {e}"))?;
            }
            "topbar" => {
                cfg.topbar = parse_bool_value("topbar", val)
                    .map_err(|e| format!("line {line_no}: {e}"))?;
            }
            "osc52" => {
                cfg.osc52 = parse_osc52_value(val)
                    .map_err(|e| format!("line {line_no}: {e}"))?;
            }
            _ => {
                if let Some(idx) = parse_palette_key(key) {
                    cfg.palette[idx] =
                        Rgb::parse(val).map_err(|e| format!("line {line_no}: {e}"))?;
                } else {
                    return Err(format!("line {line_no}: unknown config key '{key}'"));
                }
            }
        }
    }

    Ok(cfg)
}

fn parse_palette_key(key: &str) -> Option<usize> {
    let suffix = key.strip_prefix("color")?;
    if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if suffix.len() > 1 && suffix.starts_with('0') {
        return None;
    }
    let idx: usize = suffix.parse().ok()?;
    (idx < 16).then_some(idx)
}

fn parse_bool_value(key: &str, raw: &str) -> Result<bool, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "on" | "true" => Ok(true),
        "off" | "false" => Ok(false),
        _ => Err(format!(
            "invalid {key} value '{raw}' (expected 'on', 'off', 'true', or 'false')"
        )),
    }
}

fn parse_osc52_value(raw: &str) -> Result<bool, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "on" | "write-only" | "true" => Ok(true),
        "off" | "false" => Ok(false),
        _ => Err(format!(
            "invalid osc52 value '{raw}' (expected 'write-only', 'on', 'off', 'true', or 'false')"
        )),
    }
}

pub(crate) fn expand_tilde_with_home(path: &str, home: Option<&str>) -> String {
    let Some(home) = home.map(str::trim).filter(|h| !h.is_empty()) else {
        return path.to_string();
    };
    if path == "~" {
        return home.to_string();
    }
    if let Some(rest) = path.strip_prefix("~/") {
        let rest = rest.trim_start_matches('/');
        if rest.is_empty() {
            return home.to_string();
        }
        let base = home.trim_end_matches('/');
        return if base.is_empty() {
            format!("/{rest}")
        } else {
            format!("{base}/{rest}")
        };
    }
    path.to_string()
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
        assert!(parse_config_str("color16 = #ffffff").is_err());
        assert!(parse_config_str("color01 = #ffffff").is_err());
        assert!(parse_config_str("color = #ffffff").is_err());
        assert!(parse_config_str("color0 = not-a-color").is_err());
        assert!(parse_config_str("cursor_color = nope").is_err());
        assert!(parse_config_str("cursor_style = blinking").is_err());
        assert!(parse_config_str("topbar = maybe").is_err());
        assert!(parse_config_str("topbar = 1").is_err());
        assert!(parse_config_str("osc52 = read-write").is_err());
        assert!(parse_config_str("osc52 = read").is_err());
        assert!(parse_config_str("osc52 = maybe").is_err());
        assert!(parse_config_str("osc52 = 1").is_err());
    }

    #[test]
    fn parses_osc52_modes() {
        assert!(!AppConfig::default().osc52);
        let empty = parse_config_str("").expect("parse empty config");
        assert!(!empty.osc52);
        for enabled in ["on", "ON", "write-only", "WRITE-ONLY", "true", "True"] {
            let cfg = parse_config_str(&format!("osc52 = {enabled}"))
                .unwrap_or_else(|e| panic!("expected '{enabled}' to parse: {e}"));
            assert!(cfg.osc52, "expected '{enabled}' to enable osc52");
        }
        for disabled in ["off", "OFF", "false", "False"] {
            let cfg = parse_config_str(&format!("osc52 = {disabled}"))
                .unwrap_or_else(|e| panic!("expected '{disabled}' to parse: {e}"));
            assert!(!cfg.osc52, "expected '{disabled}' to disable osc52");
        }
    }

    #[test]
    fn parses_palette_cursor_and_topbar_keys() {
        let doc = r##"
            color0 = #010203
            color1 = #110000
            color2 = #002200
            color3 = #333300
            color4 = #000044
            color5 = #550055
            color6 = #006666
            color7 = #777777
            color8 = #888888
            color9 = #ff1111
            color10 = #11ff11
            color11 = #ffff11
            color12 = #1111ff
            color13 = #ff11ff
            color14 = #11ffff
            color15 = white
            cursor_color = #f5e0dc
            cursor_style = beam
            topbar = off
        "##;

        let cfg = parse_config_str(doc).expect("parse palette/cursor/topbar config");
        assert_eq!(cfg.palette[0], Rgb(0x01, 0x02, 0x03));
        assert_eq!(cfg.palette[1], Rgb(0x11, 0x00, 0x00));
        assert_eq!(cfg.palette[7], Rgb(0x77, 0x77, 0x77));
        assert_eq!(cfg.palette[8], Rgb(0x88, 0x88, 0x88));
        assert_eq!(cfg.palette[14], Rgb(0x11, 0xff, 0xff));
        assert_eq!(cfg.palette[15], Rgb(0xff, 0xff, 0xff));
        assert_eq!(cfg.cursor_color, Some(Rgb(0xf5, 0xe0, 0xdc)));
        assert_eq!(cfg.cursor_style, CursorStyle::Beam);
        assert!(!cfg.topbar);

        let underline = parse_config_str("cursor_style = UNDERLINE\ntopbar = true\n")
            .expect("parse uppercase underline and true");
        assert_eq!(underline.cursor_style, CursorStyle::Underline);
        assert!(underline.topbar);

        let block_false = parse_config_str("cursor_style = block\ntopbar = false\n")
            .expect("parse block and false");
        assert_eq!(block_false.cursor_style, CursorStyle::Block);
        assert!(!block_false.topbar);

        let named_cursor = parse_config_str("cursor_color = dracula\ntopbar = ON\n")
            .expect("parse named cursor color and on");
        assert_eq!(named_cursor.cursor_color, Some(Rgb(0x28, 0x2a, 0x36)));
        assert!(named_cursor.topbar);
    }

    #[test]
    fn expands_tilde_in_font_path() {
        let cfg = parse_config_str_with_home(
            "font = ~/.local/share/fonts/MyFont.ttf",
            Some("/home/alice"),
        )
        .expect("parse tilde font");
        assert_eq!(
            cfg.font_path.as_deref(),
            Some("/home/alice/.local/share/fonts/MyFont.ttf")
        );

        let exact = parse_config_str_with_home("font = ~", Some("/home/alice/"))
            .expect("parse exact tilde");
        assert_eq!(exact.font_path.as_deref(), Some("/home/alice/"));

        let trailing_slash = parse_config_str_with_home(
            "font = \"~/.local/share/fonts/MyFont.ttf\"",
            Some("/home/alice/"),
        )
        .expect("parse quoted tilde with trailing slash home");
        assert_eq!(
            trailing_slash.font_path.as_deref(),
            Some("/home/alice/.local/share/fonts/MyFont.ttf")
        );

        let other_user =
            parse_config_str_with_home("font = ~bob/MyFont.ttf", Some("/home/alice"))
                .expect("leave ~user unchanged");
        assert_eq!(other_user.font_path.as_deref(), Some("~bob/MyFont.ttf"));

        let no_home =
            parse_config_str_with_home("font = ~/.local/share/fonts/MyFont.ttf", None)
                .expect("fallback without HOME");
        assert_eq!(
            no_home.font_path.as_deref(),
            Some("~/.local/share/fonts/MyFont.ttf")
        );
    }

    #[test]
    fn rejects_nan_and_inf_font_sizes() {
        for raw in ["NaN", "nan", "inf", "+inf", "-inf", "infinity", "-infinity"] {
            assert!(
                parse_config_str(&format!("font_size = {raw}")).is_err(),
                "expected '{raw}' to be rejected"
            );
        }
    }

    struct TempPathGuard(PathBuf);

    impl Drop for TempPathGuard {
        fn drop(&mut self) {
            if self.0.is_dir() {
                let _ = std::fs::remove_dir_all(&self.0);
            } else {
                let _ = std::fs::remove_file(&self.0);
            }
        }
    }

    fn unique_temp_path(label: &str) -> TempPathGuard {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "niri-term-config-test-{}-{}-{label}",
            std::process::id(),
            id
        ));
        TempPathGuard(path)
    }

    #[test]
    fn rejects_oversized_config_file() {
        let guard = unique_temp_path("oversized.conf");
        let oversized = vec![b'#'; (MAX_CONFIG_FILE_BYTES + 1) as usize];
        std::fs::write(&guard.0, oversized).expect("write oversized config");

        let err = load_config_file(Some(&guard.0)).expect_err("expected size limit error");
        assert!(
            err.contains("exceeds"),
            "expected size limit message, got: {err}"
        );
    }

    #[test]
    fn rejects_non_regular_directory_config() {
        let guard = unique_temp_path("dir");
        std::fs::create_dir(&guard.0).expect("create temp dir");

        let err = load_config_file(Some(&guard.0)).expect_err("expected non-regular file error");
        assert!(
            err.contains("not a regular file"),
            "expected non-regular file message, got: {err}"
        );

        // Optional default-config loading must also surface non-NotFound errors (such as a directory).
        let opt_err = load_optional_config_file(&guard.0)
            .expect_err("expected optional loader to surface directory error");
        assert!(
            opt_err.contains("not a regular file"),
            "expected non-regular file message, got: {opt_err}"
        );
    }

    #[test]
    fn optional_loader_ignores_only_not_found_and_surfaces_permission_errors() {
        use std::os::unix::fs::PermissionsExt;

        let missing = unique_temp_path("does-not-exist.conf");
        let cfg = load_optional_config_file(&missing.0).expect("missing default config is ok");
        assert_eq!(cfg, AppConfig::default());

        let unreadable = unique_temp_path("unreadable.conf");
        std::fs::write(&unreadable.0, "padding = 12\n").expect("write temp config");
        std::fs::set_permissions(&unreadable.0, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");

        // Skip permission assertion only if running with root/CAP_DAC_OVERRIDE.
        let open_res = std::fs::File::open(&unreadable.0);
        if open_res.is_err() {
            let err = load_optional_config_file(&unreadable.0)
                .expect_err("expected permission error to be surfaced");
            assert!(
                err.contains("failed to read config"),
                "expected read error message, got: {err}"
            );
        }

        let _ = std::fs::set_permissions(&unreadable.0, std::fs::Permissions::from_mode(0o644));
    }

    #[test]
    fn rejects_fifo_config_without_blocking() {
        let guard = unique_temp_path("fifo.conf");
        let status = std::process::Command::new("mkfifo")
            .arg(&guard.0)
            .status();
        let Ok(status) = status else {
            return;
        };
        if !status.success() {
            return;
        }

        let err = load_config_file(Some(&guard.0)).expect_err("expected FIFO config to be rejected");
        assert!(
            err.contains("not a regular file"),
            "expected non-regular file message for FIFO, got: {err}"
        );
    }

    #[test]
    fn default_config_path_requires_absolute_xdg_config_home() {
        assert_eq!(
            default_config_path_from(Some("/etc/xdg/custom"), Some("/home/alice")),
            Some(PathBuf::from("/etc/xdg/custom/niri-term/config"))
        );

        for rel in ["./evil", "relative/dir", "../escape", "   ", ""] {
            assert_eq!(
                default_config_path_from(Some(rel), Some("/home/alice")),
                Some(PathBuf::from("/home/alice/.config/niri-term/config")),
                "expected relative/empty XDG_CONFIG_HOME '{rel}' to fall back to $HOME/.config"
            );
        }

        assert_eq!(default_config_path_from(Some("./evil"), None), None);
    }
}
