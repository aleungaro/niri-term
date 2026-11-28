use std::env;
use std::path::PathBuf;
use std::process;

use crate::config::{
    AppConfig, DEFAULT_SCROLLBACK_LINES, MAX_SCROLLBACK_LINES, load_config_file,
    parse_scrollback_value,
};
use crate::term::color::Rgb;

pub const PKG_NAME: &str = env!("CARGO_PKG_NAME");
pub const PKG_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, PartialEq)]
pub enum CliOutcome {
    Run(AppConfig),
    ShowHelp(String),
    ShowVersion(String),
}

/// Parses config file + CLI overrides, exiting cleanly on `-h`/`--help` or `-V`/`--version`.
pub fn parse_cli_or_exit() -> AppConfig {
    match parse_args(env::args().skip(1)) {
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
    {PKG_NAME} [OPTIONS]

OPTIONS:
    -c, --config <PATH>               Load config file (default: ~/.config/niri-term/config)
    -b, --bg, --background <COLOR>    Set terminal background color (default: #181825)
                                      Accepts #RRGGBB, #RGB, or presets:
                                      black, charcoal, slate, navy, mocha, dracula,
                                      nord, gruvbox, solarized-dark, solarized-light, white
    -s, --scrollback <LINES>          Set maximum scrollback history lines (default: {DEFAULT_SCROLLBACK_LINES}, max: {MAX_SCROLLBACK_LINES})
    -h, --help                        Show application name, version, and this help message
    -V, --version                     Show application name and version
"
    )
}

pub fn version_message() -> String {
    format!("{PKG_NAME} {PKG_VERSION}\n")
}

pub fn parse_args<I, S>(args: I) -> Result<CliOutcome, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    parse_args_with_options(args, true)
}

fn parse_args_with_options<I, S>(args: I, load_default_config: bool) -> Result<CliOutcome, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let collected: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();

    // Pass 1: Check help/version and extract optional `-c` / `--config` path first.
    let mut explicit_config: Option<PathBuf> = None;
    let mut idx = 0;
    while idx < collected.len() {
        let arg = collected[idx].as_str();
        match arg {
            "-h" | "--help" => return Ok(CliOutcome::ShowHelp(help_message())),
            "-V" | "--version" => return Ok(CliOutcome::ShowVersion(version_message())),
            "-c" | "--config" => {
                idx += 1;
                let path = collected
                    .get(idx)
                    .ok_or_else(|| format!("option '{arg}' requires a <PATH> value"))?;
                explicit_config = Some(PathBuf::from(path));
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
            let out = parse_args_with_options([flag], false).expect("parse help");
            match out {
                CliOutcome::ShowHelp(msg) => {
                    assert!(msg.starts_with(&format!("{PKG_NAME} {PKG_VERSION}\n")));
                    assert!(msg.contains("--config"));
                    assert!(msg.contains("--background"));
                    assert!(msg.contains("--scrollback"));
                }
                other => panic!("unexpected outcome: {other:?}"),
            }
        }
    }

    #[test]
    fn version_contains_app_name_and_version() {
        for flag in ["-V", "--version"] {
            let out = parse_args_with_options([flag], false).expect("parse version");
            assert_eq!(out, CliOutcome::ShowVersion(format!("{PKG_NAME} {PKG_VERSION}\n")));
        }
    }

    #[test]
    fn parses_background_and_scrollback_variants() {
        let out = parse_args_with_options(["-b", "#112233", "-s", "5000"], false)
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
    fn explicit_config_is_overridden_by_cli_flags() {
        let path = env::temp_dir().join(format!(
            "niri-term-cli-test-{}.conf",
            process::id()
        ));
        std::fs::write(
            &path,
            "background = #000000\nscrollback = 1200\npadding = 14\n",
        )
        .expect("write temp config");

        let path_str = path.to_string_lossy().into_owned();
        let res = parse_args_with_options(["-c", &path_str, "--bg=#223344"], false);
        let _ = std::fs::remove_file(&path);

        match res.expect("parse with explicit config") {
            CliOutcome::Run(cfg) => {
                assert_eq!(cfg.background, Rgb(0x22, 0x33, 0x44));
                assert_eq!(cfg.scrollback_lines, 1200);
                assert_eq!(cfg.padding_logical, 14);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn rejects_missing_or_invalid_options() {
        assert!(parse_args_with_options(["--bg"], false).is_err());
        assert!(parse_args_with_options(["--config"], false).is_err());
        assert!(
            parse_args_with_options(["--config", "/nonexistent/niri-term-missing.conf"], false)
                .is_err()
        );
        assert!(parse_args_with_options(["--scrollback", "9999999"], false).is_err());
        assert!(parse_args_with_options(["--bg", "not-a-color"], false).is_err());
        assert!(parse_args_with_options(["--unknown"], false).is_err());
    }
}
