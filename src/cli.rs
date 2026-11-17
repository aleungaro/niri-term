use std::env;
use std::process;

use crate::term::color::{DEFAULT_BG, Rgb};

pub const PKG_NAME: &str = env!("CARGO_PKG_NAME");
pub const PKG_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Runtime configuration parsed from command-line options.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CliConfig {
    pub background: Rgb,
}

impl Default for CliConfig {
    fn default() -> Self {
        Self {
            background: DEFAULT_BG,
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
            _ => {
                if let Some(val) = arg
                    .strip_prefix("--background=")
                    .or_else(|| arg.strip_prefix("--bg="))
                    .or_else(|| arg.strip_prefix("-b="))
                {
                    cfg.background = Rgb::parse(val)?;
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
            let out = parse_args([flag]).expect("parse help");
            match out {
                CliOutcome::ShowHelp(msg) => {
                    assert!(msg.starts_with(&format!("{PKG_NAME} {PKG_VERSION}\n")));
                    assert!(msg.contains("--background"));
                }
                other => panic!("unexpected outcome: {other:?}"),
            }
        }
    }

    #[test]
    fn parses_background_option_variants() {
        assert_eq!(
            parse_args(["-b", "#112233"]),
            Ok(CliOutcome::Run(CliConfig {
                background: Rgb(0x11, 0x22, 0x33)
            }))
        );
        assert_eq!(
            parse_args(["--bg=nord"]),
            Ok(CliOutcome::Run(CliConfig {
                background: Rgb(0x2e, 0x34, 0x40)
            }))
        );
        assert_eq!(
            parse_args(["--background", "000"]),
            Ok(CliOutcome::Run(CliConfig {
                background: Rgb(0, 0, 0)
            }))
        );
    }

    #[test]
    fn rejects_missing_or_invalid_options() {
        assert!(parse_args(["--bg"]).is_err());
        assert!(parse_args(["--bg", "not-a-color"]).is_err());
        assert!(parse_args(["--unknown"]).is_err());
    }
}
