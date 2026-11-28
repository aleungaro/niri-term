use std::env;
use std::fmt;
use std::fs::File;
use std::io::{self, Read};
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
    // Open first and inspect `fstat` on the open FD + bounded `take` read (prevents TOCTOU).
    let file = File::open(path).map_err(ReadConfigError::Io)?;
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
            _ => {
                return Err(format!("line {line_no}: unknown config key '{key}'"));
            }
        }
    }

    Ok(cfg)
}

fn expand_tilde_with_home(path: &str, home: Option<&str>) -> String {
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
        let open_res = File::open(&unreadable.0);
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
}
