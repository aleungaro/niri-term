use std::env;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process;

use crate::config::{
    AppConfig, DEFAULT_SCROLLBACK_LINES, MAX_SCROLLBACK_LINES, expand_tilde_with_home,
    load_config_file, parse_scrollback_value,
};
use crate::term::color::Rgb;

pub const PKG_NAME: &str = env!("CARGO_PKG_NAME");
pub const PKG_VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_CLI_IDENTITY_CHARS: usize = 128;

const fn is_disallowed_identity_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{034F}'
                | '\u{061C}'
                | '\u{180E}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{206F}'
                | '\u{FEFF}'
                | '\u{E0000}'..='\u{E007F}'
        )
}

fn sanitize_cli_identity(raw: &str, empty_err: impl FnOnce() -> String) -> Result<String, String> {
    let mut clean: String = raw
        .chars()
        .filter(|&c| !is_disallowed_identity_char(c))
        .skip_while(|c| c.is_whitespace())
        .take(MAX_CLI_IDENTITY_CHARS)
        .collect();
    let trimmed_len = clean.trim_end().len();
    clean.truncate(trimmed_len);
    if clean.is_empty() {
        return Err(empty_err());
    }
    Ok(clean)
}

#[derive(Debug, PartialEq)]
pub enum CliOutcome {
    Run(AppConfig),
    ShowHelp(String),
    ShowVersion(String),
}

/// Parses config file + CLI overrides, exiting cleanly on `-h`/`--help` or `-V`/`--version`.
pub fn parse_cli_or_exit() -> AppConfig {
    match parse_os_args(env::args_os().skip(1)) {
        Ok(CliOutcome::Run(cfg)) => cfg,
        Ok(CliOutcome::ShowHelp(text)) | Ok(CliOutcome::ShowVersion(text)) => {
            print!("{text}");
            process::exit(0);
        }
        Err(err) => {
            eprintln!("{PKG_NAME}: {err}");
            eprintln!("Try '{PKG_NAME} --help' for usage information.");
            process::exit(2);
        }
    }
}

pub fn help_message() -> String {
    format!(
        "{PKG_NAME} {PKG_VERSION}
Minimal native Wayland terminal emulator for niri

USAGE:
    {PKG_NAME} [OPTIONS] [-e <CMD> [ARGS...] | -- <CMD> [ARGS...]]

OPTIONS:
    -c, --config <PATH>               Load config file (default: ~/.config/niri-term/config)
    -b, --bg, --background <COLOR>    Set terminal background color (default: #181825)
                                      Accepts #RRGGBB, #RGB, or presets:
                                      default, mocha, black, charcoal, slate, navy,
                                      dracula, nord, gruvbox, solarized-dark,
                                      solarized-light, white
    -s, --scrollback <LINES>          Set maximum scrollback history lines (default: {DEFAULT_SCROLLBACK_LINES}, max: {MAX_SCROLLBACK_LINES})
    -D, --working-directory <DIR>     Set initial working directory (expands leading ~/)
    -t, --title <TITLE>               Set initial window title
        --app-id, --class <ID>        Set Wayland app_id / window class
        --no-topbar                   Hide the top header bar
        --no-osc52                    Disable OSC 52 clipboard write sequences (default: off; overrides config)
    -e <CMD> [ARGS...]                Execute command instead of the default shell
    -- <CMD> [ARGS...]                Stop option parsing and execute command with remaining args
    -h, --help                        Show application name, version, and this help message
    -V, --version                     Show application name and version
"
    )
}

pub fn version_message() -> String {
    format!("{PKG_NAME} {PKG_VERSION}\n")
}

pub fn parse_os_args<I>(args: I) -> Result<CliOutcome, String>
where
    I: IntoIterator<Item = OsString>,
{
    let mut utf8_args = Vec::new();
    for (idx, arg) in args.into_iter().enumerate() {
        match arg.into_string() {
            Ok(s) => utf8_args.push(s),
            Err(_) => {
                return Err(format!("argument #{} contains invalid UTF-8", idx + 1));
            }
        }
    }
    parse_args(utf8_args)
}

pub fn parse_args<I, S>(args: I) -> Result<CliOutcome, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let home = env::var("HOME").ok();
    parse_args_with_options(args, true, home.as_deref())
}

fn parse_args_with_options<I, S>(
    args: I,
    load_default_config: bool,
    home: Option<&str>,
) -> Result<CliOutcome, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let collected: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();

    // Pass 1: Check help/version and extract optional `-c` / `--config` path first,
    // stopping immediately at `-e` or `--` so child command arguments are never inspected.
    let mut explicit_config: Option<PathBuf> = None;
    let mut idx = 0;
    while idx < collected.len() {
        let arg = collected[idx].as_str();
        match arg {
            "-e" | "--" => break,
            "-h" | "--help" => return Ok(CliOutcome::ShowHelp(help_message())),
            "-V" | "--version" => return Ok(CliOutcome::ShowVersion(version_message())),
            "-c" | "--config" => {
                idx += 1;
                let path = collected
                    .get(idx)
                    .ok_or_else(|| format!("option '{arg}' requires a <PATH> value"))?;
                if path.is_empty() {
                    return Err("config file path cannot be empty".to_string());
                }
                explicit_config = Some(PathBuf::from(path));
            }
            "-b" | "--bg" | "--background" | "-s" | "--scrollback" | "-D"
            | "--working-directory" | "-t" | "--title" | "--app-id" | "--class" => {
                // Skip the option's value token so values like `-h` or `-e` are not misparsed.
                idx += 1;
            }
            _ => {
                if let Some(val) = arg
                    .strip_prefix("--config=")
                    .or_else(|| arg.strip_prefix("-c="))
                {
                    if val.is_empty() {
                        return Err("config file path cannot be empty".to_string());
                    }
                    explicit_config = Some(PathBuf::from(val));
                }
            }
        }
        idx += 1;
    }

    // Load defaults + config file (`~/.config/niri-term/config` or `-c <PATH>`).
    let mut cfg = match explicit_config.as_deref() {
        Some(path) => load_config_file(Some(path))?,
        None if load_default_config => load_config_file(None)?,
        None => AppConfig::default(),
    };

    // Pass 2: Apply CLI flags so command-line options always override the config file.
    let mut iter = collected.iter().map(String::as_str);
    while let Some(arg) = iter.next() {
        match arg {
            "-c" | "--config" => {
                let _ = iter.next();
            }
            "-b" | "--bg" | "--background" => {
                let val = iter
                    .next()
                    .ok_or_else(|| format!("option '{arg}' requires a <COLOR> value"))?;
                cfg.background = Rgb::parse(val)?;
            }
            "-s" | "--scrollback" => {
                let val = iter
                    .next()
                    .ok_or_else(|| format!("option '{arg}' requires a <LINES> number"))?;
                cfg.scrollback_lines = parse_scrollback_value(val)?;
            }
            "-D" | "--working-directory" => {
                let val = iter
                    .next()
                    .ok_or_else(|| format!("option '{arg}' requires a <DIR> value"))?;
                if val.is_empty() {
                    return Err(format!("option '{arg}' directory cannot be empty"));
                }
                cfg.working_dir = Some(expand_tilde_with_home(val, home));
            }
            "-t" | "--title" => {
                let val = iter
                    .next()
                    .ok_or_else(|| format!("option '{arg}' requires a <TITLE> value"))?;
                cfg.title = Some(sanitize_cli_identity(val, || {
                    format!("option '{arg}' title cannot be empty")
                })?);
            }
            "--app-id" | "--class" => {
                let val = iter
                    .next()
                    .ok_or_else(|| format!("option '{arg}' requires an <ID> value"))?;
                cfg.app_id = Some(sanitize_cli_identity(val, || {
                    format!("option '{arg}' value cannot be empty")
                })?);
            }
            "--no-topbar" => {
                cfg.topbar = false;
            }
            "--no-osc52" => {
                cfg.osc52 = false;
            }
            "-e" | "--" => {
                let cmd: Vec<String> = iter.map(str::to_string).collect();
                if cmd.is_empty() || cmd[0].is_empty() {
                    return Err(match arg {
                        "-e" => "option '-e' requires a <CMD> to execute".to_string(),
                        _ => "expected a <CMD> after '--'".to_string(),
                    });
                }
                cfg.command = Some(cmd);
                break;
            }
            _ => {
                if arg.starts_with("--config=") || arg.starts_with("-c=") {
                    continue;
                } else if let Some(val) = arg
                    .strip_prefix("--background=")
                    .or_else(|| arg.strip_prefix("--bg="))
                    .or_else(|| arg.strip_prefix("-b="))
                {
                    cfg.background = Rgb::parse(val)?;
                } else if let Some(val) = arg
                    .strip_prefix("--scrollback=")
                    .or_else(|| arg.strip_prefix("-s="))
                {
                    cfg.scrollback_lines = parse_scrollback_value(val)?;
                } else if let Some(val) = arg
                    .strip_prefix("--working-directory=")
                    .or_else(|| arg.strip_prefix("-D="))
                {
                    if val.is_empty() {
                        return Err("working directory cannot be empty".to_string());
                    }
                    cfg.working_dir = Some(expand_tilde_with_home(val, home));
                } else if let Some(val) = arg
                    .strip_prefix("--title=")
                    .or_else(|| arg.strip_prefix("-t="))
                {
                    cfg.title = Some(sanitize_cli_identity(val, || {
                        "window title cannot be empty".to_string()
                    })?);
                } else if let Some(val) = arg
                    .strip_prefix("--app-id=")
                    .or_else(|| arg.strip_prefix("--class="))
                {
                    cfg.app_id = Some(sanitize_cli_identity(val, || {
                        "app-id value cannot be empty".to_string()
                    })?);
                } else {
                    return Err(format!("unrecognized option '{arg}'"));
                }
            }
        }
    }

    Ok(CliOutcome::Run(cfg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_contains_app_name_and_version() {
        for flag in ["-h", "--help"] {
            let out = parse_args_with_options([flag], false, None).expect("parse help");
            match out {
                CliOutcome::ShowHelp(msg) => {
                    assert!(msg.starts_with(&format!("{PKG_NAME} {PKG_VERSION}\n")));
                    assert!(msg.contains("--config"));
                    assert!(msg.contains("--background"));
                    assert!(msg.contains("--scrollback"));
                    assert!(msg.contains("--working-directory"));
                    assert!(msg.contains("--title"));
                    assert!(msg.contains("--app-id"));
                    assert!(msg.contains("--class"));
                    assert!(msg.contains("--no-topbar"));
                    assert!(msg.contains("--no-osc52"));
                    assert!(msg.contains("-e <CMD>"));
                    assert!(msg.contains("-- <CMD>"));
                }
                other => panic!("unexpected outcome: {other:?}"),
            }
        }
    }

    #[test]
    fn version_contains_app_name_and_version() {
        for flag in ["-V", "--version"] {
            let out = parse_args_with_options([flag], false, None).expect("parse version");
            assert_eq!(out, CliOutcome::ShowVersion(format!("{PKG_NAME} {PKG_VERSION}\n")));
        }
    }

    #[test]
    fn parses_background_and_scrollback_variants() {
        let out = parse_args_with_options(["-b", "#112233", "-s", "5000"], false, None)
            .expect("parse flags");
        match out {
            CliOutcome::Run(cfg) => {
                let mut expected = AppConfig::default();
                expected.background = Rgb(0x11, 0x22, 0x33);
                expected.scrollback_lines = 5000;
                assert_eq!(cfg, expected);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn parses_new_window_and_runtime_flags() {
        let out = parse_args_with_options(
            [
                "-D",
                "~/projects/niri-term",
                "-t",
                "Dev Shell",
                "--app-id",
                "niri-term-dev",
                "--no-topbar",
                "--no-osc52",
            ],
            false,
            Some("/home/alice"),
        )
        .expect("parse new flags");
        match out {
            CliOutcome::Run(cfg) => {
                assert_eq!(cfg.working_dir.as_deref(), Some("/home/alice/projects/niri-term"));
                assert_eq!(cfg.title.as_deref(), Some("Dev Shell"));
                assert_eq!(cfg.app_id.as_deref(), Some("niri-term-dev"));
                assert!(!cfg.topbar);
                assert!(!cfg.osc52);
                assert_eq!(cfg.command, None);
            }
            other => panic!("unexpected: {other:?}"),
        }

        // Also test `--class` alias and `=` forms.
        let out_eq = parse_args_with_options(
            [
                "--working-directory=/tmp/work",
                "--title=Build",
                "--class=floating-term",
            ],
            false,
            Some("/home/alice"),
        )
        .expect("parse equals variants");
        match out_eq {
            CliOutcome::Run(cfg) => {
                assert_eq!(cfg.working_dir.as_deref(), Some("/tmp/work"));
                assert_eq!(cfg.title.as_deref(), Some("Build"));
                assert_eq!(cfg.app_id.as_deref(), Some("floating-term"));
                assert!(cfg.topbar);
                assert!(!cfg.osc52);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn command_e_and_double_dash_capture_args_verbatim() {
        // `-e ls -la` must pass `["ls", "-la"]` without parsing `-la` as a niri-term flag.
        let out_e = parse_args_with_options(
            ["--no-topbar", "-e", "ls", "-la", "--help", "-V", "-c", "ignored"],
            false,
            None,
        )
        .expect("parse -e command");
        match out_e {
            CliOutcome::Run(cfg) => {
                assert!(!cfg.topbar);
                assert_eq!(
                    cfg.command,
                    Some(vec![
                        "ls".to_string(),
                        "-la".to_string(),
                        "--help".to_string(),
                        "-V".to_string(),
                        "-c".to_string(),
                        "ignored".to_string(),
                    ])
                );
            }
            other => panic!("unexpected: {other:?}"),
        }

        let out_dd = parse_args_with_options(
            ["-t", "Monitor", "--", "htop", "-d", "10", "--help"],
            false,
            None,
        )
        .expect("parse -- command");
        match out_dd {
            CliOutcome::Run(cfg) => {
                assert_eq!(cfg.title.as_deref(), Some("Monitor"));
                assert_eq!(
                    cfg.command,
                    Some(vec![
                        "htop".to_string(),
                        "-d".to_string(),
                        "10".to_string(),
                        "--help".to_string(),
                    ])
                );
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn option_values_resembling_flags_do_not_trigger_help_or_version() {
        let out = parse_args_with_options(["-t", "--help", "--class", "-V"], false, None)
            .expect("parse flag-like values");
        match out {
            CliOutcome::Run(cfg) => {
                assert_eq!(cfg.title.as_deref(), Some("--help"));
                assert_eq!(cfg.app_id.as_deref(), Some("-V"));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn explicit_config_is_overridden_by_cli_flags() {
        let path = env::temp_dir().join(format!(
            "niri-term-cli-test-{}.conf",
            process::id()
        ));
        std::fs::write(
            &path,
            "background = #000000\nscrollback = 1200\npadding = 14\ntopbar = on\nosc52 = write-only\n",
        )
        .expect("write temp config");

        let path_str = path.to_string_lossy().into_owned();
        let res = parse_args_with_options(
            ["-c", &path_str, "--bg=#223344", "--no-topbar", "--no-osc52"],
            false,
            None,
        );
        let _ = std::fs::remove_file(&path);

        match res.expect("parse with explicit config") {
            CliOutcome::Run(cfg) => {
                assert_eq!(cfg.background, Rgb(0x22, 0x33, 0x44));
                assert_eq!(cfg.scrollback_lines, 1200);
                assert_eq!(cfg.padding_logical, 14);
                assert!(!cfg.topbar);
                assert!(!cfg.osc52);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn rejects_missing_or_invalid_options() {
        assert!(parse_args_with_options(["--bg"], false, None).is_err());
        assert!(parse_args_with_options(["--config"], false, None).is_err());
        assert!(
            parse_args_with_options(["--config", "/nonexistent/niri-term-missing.conf"], false, None)
                .is_err()
        );
        assert!(parse_args_with_options(["--scrollback", "9999999"], false, None).is_err());
        assert!(parse_args_with_options(["--bg", "not-a-color"], false, None).is_err());
        assert!(parse_args_with_options(["--unknown"], false, None).is_err());
        assert!(parse_args_with_options(["-e"], false, None).is_err());
        assert!(parse_args_with_options(["--"], false, None).is_err());
        assert!(parse_args_with_options(["-e", ""], false, None).is_err());
        assert!(parse_args_with_options(["--", ""], false, None).is_err());
        assert!(parse_args_with_options(["-D"], false, None).is_err());
        assert!(parse_args_with_options(["--working-directory="], false, None).is_err());
        assert!(parse_args_with_options(["-t"], false, None).is_err());
        assert!(parse_args_with_options(["--title="], false, None).is_err());
        assert!(parse_args_with_options(["--app-id"], false, None).is_err());
        assert!(parse_args_with_options(["--class="], false, None).is_err());
        assert!(parse_args_with_options(["-t", "\x1b\x07\u{202E}\0  "], false, None).is_err());
        assert!(parse_args_with_options(["--app-id", "\x00\x1b\u{2066}\r\n"], false, None).is_err());
    }

    #[test]
    fn sanitizes_and_caps_cli_title_and_app_id() {
        let dirty_title = " \x1b]0;Dev\x07\u{202E}Shell\0\r\n ";
        let dirty_app_id = "\u{2066}niri\x00-term\x1b\u{200F}";
        let out = parse_args_with_options(
            ["-t", dirty_title, "--app-id", dirty_app_id],
            false,
            None,
        )
        .expect("parse dirty title and app-id");
        match out {
            CliOutcome::Run(cfg) => {
                assert_eq!(cfg.title.as_deref(), Some("]0;DevShell"));
                assert_eq!(cfg.app_id.as_deref(), Some("niri-term"));
            }
            other => panic!("unexpected: {other:?}"),
        }

        let long_title = format!("--title={}", "T".repeat(200));
        let long_class = format!("--class={}", "C".repeat(200));
        let out_long = parse_args_with_options([long_title, long_class], false, None)
            .expect("parse overlong title and class");
        match out_long {
            CliOutcome::Run(cfg) => {
                assert_eq!(cfg.title.as_deref().map(|s| s.chars().count()), Some(128));
                assert_eq!(cfg.app_id.as_deref().map(|s| s.chars().count()), Some(128));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn rejects_non_utf8_os_args_without_panicking() {
        use std::os::unix::ffi::OsStringExt;

        let bad_first = [OsString::from_vec(vec![b'-', b't', 0xff])];
        let err1 = parse_os_args(bad_first).expect_err("invalid UTF-8 arg must return Err");
        assert!(err1.contains("invalid UTF-8"), "unexpected error: {err1}");

        let bad_second = [
            OsString::from("-D"),
            OsString::from_vec(vec![b'/', b't', b'm', b'p', b'/', 0xfe, 0xff]),
        ];
        let err2 = parse_os_args(bad_second).expect_err("invalid UTF-8 value must return Err");
        assert!(err2.contains("argument #2"), "unexpected error: {err2}");

        let ok = parse_os_args([OsString::from("--version")]).expect("valid UTF-8 os args");
        assert_eq!(ok, CliOutcome::ShowVersion(version_message()));
    }

    #[test]
    fn rejects_and_strips_invisible_line_sep_and_control_wrapped_spaces_in_identity() {
        // Pure line/paragraph separators, zero-width/invisible format chars, and control-wrapped spaces reject as empty.
        let rejected = [
            "\u{2028}",
            "\u{2029}",
            "\u{200B}\u{200C}\u{200D}\u{FEFF}",
            "\u{00AD}\u{034F}\u{180E}\u{2060}\u{2064}\u{206A}\u{206F}\u{E0000}\u{E007F}",
            "\x1b   \x07",
            "\x1b \u{200B} \u{2028} \x00",
        ];
        for sample in rejected {
            assert!(
                parse_args_with_options(["--title", sample], false, None).is_err(),
                "expected --title {sample:?} to be rejected"
            );
            assert!(
                parse_args_with_options(["--app-id", sample], false, None).is_err(),
                "expected --app-id {sample:?} to be rejected"
            );
        }

        // Mixed strings strip disallowed chars and trim surrounding spaces that were wrapped in controls/ZWSP.
        let out = parse_args_with_options(
            [
                "--title",
                "\x1b  \u{200B}Dev\u{2028}Shell\u{2029}\u{FEFF}\u{E0041}  \x07",
                "--app-id",
                "\u{200B} \x1b niri\u{00AD}\u{034F}\u{180E}\u{2060}\u{206F}-term \x07",
            ],
            false,
            None,
        )
        .expect("parse sanitized identity");
        match out {
            CliOutcome::Run(cfg) => {
                assert_eq!(cfg.title.as_deref(), Some("DevShell"));
                assert_eq!(cfg.app_id.as_deref(), Some("niri-term"));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }
}
