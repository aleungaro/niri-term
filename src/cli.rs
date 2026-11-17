use std::env;
use std::process;

use crate::term::color::{DEFAULT_BG, Rgb};

pub const PKG_NAME: &str = env!("CARGO_PKG_NAME");
pub const PKG_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_SCROLLBACK_LINES: usize = 3_000;
pub const MAX_SCROLLBACK_LINES: usize = 100_000;

/// Runtime configuration parsed from command-line options.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CliConfig {
    pub background: Rgb,
    pub scrollback_lines: usize,
}

impl Default for CliConfig {
    fn default() -> Self {
        Self {
            background: DEFAULT_BG,
            scrollback_lines: DEFAULT_SCROLLBACK_LINES,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum CliOutcome {
    Run(CliConfig),
    ShowHelp(String),
    ShowVersion(String),
}

/// Parses process command-line arguments, exiting cleanly on `-h`/`--help` or `-V`/`--version`.
pub fn parse_cli_or_exit() -> CliConfig {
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
    let mut cfg = CliConfig::default();
    let mut iter = args.into_iter();

    while let Some(raw) = iter.next() {
        let arg = raw.as_ref();
        match arg {
            "-h" | "--help" => return Ok(CliOutcome::ShowHelp(help_message())),
            "-V" | "--version" => return Ok(CliOutcome::ShowVersion(version_message())),
            "-b" | "--bg" | "--background" => {
                let val = iter
                    .next()
                    .ok_or_else(|| format!("option '{arg}' requires a <COLOR> value"))?;
                cfg.background = Rgb::parse(val.as_ref())?;
            }
            "-s" | "--scrollback" => {
                let val = iter
                    .next()
                    .ok_or_else(|| format!("option '{arg}' requires a <LINES> number"))?;
                cfg.scrollback_lines = parse_scrollback(val.as_ref())?;
            }
            _ => {
                if let Some(val) = arg
                    .strip_prefix("--background=")
                    .or_else(|| arg.strip_prefix("--bg="))
                    .or_else(|| arg.strip_prefix("-b="))
                {
                    cfg.background = Rgb::parse(val)?;
                } else if let Some(val) = arg
                    .strip_prefix("--scrollback=")
                    .or_else(|| arg.strip_prefix("-s="))
                {
                    cfg.scrollback_lines = parse_scrollback(val)?;
                } else {
                    return Err(format!("unrecognized option '{arg}'"));
                }
            }
        }
    }

    Ok(CliOutcome::Run(cfg))
}

fn parse_scrollback(raw: &str) -> Result<usize, String> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_contains_app_name_and_version() {
        for flag in ["-h", "--help"] {
            let out = parse_args([flag]).expect("parse help");
            match out {
                CliOutcome::ShowHelp(msg) => {
                    assert!(msg.starts_with(&format!("{PKG_NAME} {PKG_VERSION}\n")));
                    assert!(msg.contains("--background"));
                    assert!(msg.contains("--scrollback"));
                }
                other => panic!("unexpected outcome: {other:?}"),
            }
        }
    }

    #[test]
    fn parses_background_and_scrollback_variants() {
        assert_eq!(
            parse_args(["-b", "#112233", "-s", "5000"]),
            Ok(CliOutcome::Run(CliConfig {
                background: Rgb(0x11, 0x22, 0x33),
                scrollback_lines: 5000,
            }))
        );
        assert_eq!(
            parse_args(["--bg=nord", "--scrollback=0"]),
            Ok(CliOutcome::Run(CliConfig {
                background: Rgb(0x2e, 0x34, 0x40),
                scrollback_lines: 0,
            }))
        );
    }

    #[test]
    fn rejects_missing_or_invalid_options() {
        assert!(parse_args(["--bg"]).is_err());
        assert!(parse_args(["--scrollback", "9999999"]).is_err());
        assert!(parse_args(["--bg", "not-a-color"]).is_err());
        assert!(parse_args(["--unknown"]).is_err());
    }
}
