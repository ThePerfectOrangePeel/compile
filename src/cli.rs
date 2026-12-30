//! Hand-rolled, allocation-light command-line parsing.
//!
//! Flags are matched on `&str` views of the [`OsString`] arguments, so a
//! non-UTF-8 path still works as a file operand. No parsing framework, no
//! startup cost.

use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

/// A parsed command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Count stream statistics.
    Stats(StatsArgs),
    /// Print the version.
    Version,
    /// Print the usage text.
    Help,
}

/// Options for the `stats` command.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatsArgs {
    /// Input files; empty means standard input.
    pub files: Vec<PathBuf>,
    /// Emit JSON instead of aligned columns.
    pub json: bool,
    /// Worker threads to scan with; `None` uses all available cores.
    pub threads: Option<usize>,
}

/// Why parsing failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    /// An unknown subcommand was given.
    UnknownCommand(String),
    /// An unknown flag was given.
    UnknownFlag(String),
    /// A flag that needs a value was given none.
    MissingValue(&'static str),
    /// A flag's value could not be accepted.
    InvalidValue {
        /// The flag that received the value.
        flag: &'static str,
        /// The rejected value.
        value: String,
    },
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownCommand(command) => write!(f, "unknown command `{command}`"),
            Self::UnknownFlag(flag) => write!(f, "unknown flag `{flag}`"),
            Self::MissingValue(flag) => write!(f, "flag `{flag}` needs a value"),
            Self::InvalidValue { flag, value } => {
                write!(f, "invalid value `{value}` for `{flag}`")
            }
        }
    }
}

impl std::error::Error for ParseError {}

/// Parse arguments (without the program name) into a [`Command`].
///
/// With no arguments the help text is returned, so running `compile` on its
/// own is always safe.
pub fn parse(args: &[OsString]) -> Result<Command, ParseError> {
    let Some(first) = args.first() else {
        return Ok(Command::Help);
    };
    let Some(first_str) = first.to_str() else {
        return Err(ParseError::UnknownCommand(
            first.to_string_lossy().into_owned(),
        ));
    };
    match first_str {
        "stats" => parse_stats(&args[1..]),
        "version" | "--version" | "-V" => Ok(Command::Version),
        "help" | "--help" | "-h" => Ok(Command::Help),
        other if other.starts_with('-') => Err(ParseError::UnknownFlag(other.to_owned())),
        other => Err(ParseError::UnknownCommand(other.to_owned())),
    }
}

fn parse_stats(args: &[OsString]) -> Result<Command, ParseError> {
    let mut options = StatsArgs::default();
    let mut literal = false;
    let mut i = 0;

    while i < args.len() {
        let arg = &args[i];
        i += 1;
        if literal {
            options.files.push(PathBuf::from(arg));
            continue;
        }
        match arg.to_str() {
            Some("--") => literal = true,
            Some("--json") => options.json = true,
            Some("--threads") => {
                let Some(value) = args.get(i) else {
                    return Err(ParseError::MissingValue("--threads"));
                };
                i += 1;
                match value.to_str().and_then(|text| text.parse::<usize>().ok()) {
                    Some(parsed) if parsed >= 1 => options.threads = Some(parsed),
                    _ => {
                        return Err(ParseError::InvalidValue {
                            flag: "--threads",
                            value: value.to_string_lossy().into_owned(),
                        });
                    }
                }
            }
            Some("-h" | "--help") => return Ok(Command::Help),
            Some(flag) if flag.starts_with('-') && flag != "-" => {
                return Err(ParseError::UnknownFlag(flag.to_owned()));
            }
            _ => options.files.push(PathBuf::from(arg)),
        }
    }

    Ok(Command::Stats(options))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(|item| OsString::from(*item)).collect()
    }

    fn parse_stats_options(items: &[&str]) -> StatsArgs {
        match parse(&args(items)) {
            Ok(Command::Stats(options)) => options,
            other => panic!("expected stats command, got {other:?}"),
        }
    }

    #[test]
    fn no_arguments_shows_help() {
        assert_eq!(parse(&[]), Ok(Command::Help));
    }

    #[test]
    fn version_aliases() {
        for flag in ["version", "--version", "-V"] {
            assert_eq!(parse(&args(&[flag])), Ok(Command::Version));
        }
    }

    #[test]
    fn stats_collects_files_and_flags() {
        let options = parse_stats_options(&["stats", "--json", "a.txt", "b.txt"]);
        assert_eq!(
            options.files,
            vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")]
        );
        assert!(options.json);
        assert_eq!(options.threads, None);
    }

    #[test]
    fn threads_flag_is_parsed() {
        let options = parse_stats_options(&["stats", "--threads", "4", "a.txt"]);
        assert_eq!(options.threads, Some(4));
        assert_eq!(options.files, vec![PathBuf::from("a.txt")]);
    }

    #[test]
    fn threads_flag_requires_a_positive_number() {
        assert_eq!(
            parse(&args(&["stats", "--threads"])),
            Err(ParseError::MissingValue("--threads"))
        );
        assert_eq!(
            parse(&args(&["stats", "--threads", "0"])),
            Err(ParseError::InvalidValue {
                flag: "--threads",
                value: "0".to_owned(),
            })
        );
        assert_eq!(
            parse(&args(&["stats", "--threads", "many"])),
            Err(ParseError::InvalidValue {
                flag: "--threads",
                value: "many".to_owned(),
            })
        );
    }

    #[test]
    fn double_dash_makes_the_rest_operands() {
        let options = parse_stats_options(&["stats", "--", "--json", "-"]);
        assert_eq!(
            options.files,
            vec![PathBuf::from("--json"), PathBuf::from("-")]
        );
        assert!(!options.json);
    }

    #[test]
    fn dash_is_stdin_not_a_flag() {
        let options = parse_stats_options(&["stats", "-"]);
        assert_eq!(options.files, vec![PathBuf::from("-")]);
        assert!(!options.json);
    }

    #[test]
    fn unknown_flag_is_an_error() {
        assert_eq!(
            parse(&args(&["stats", "--nope"])),
            Err(ParseError::UnknownFlag("--nope".to_owned()))
        );
    }

    #[test]
    fn unknown_command_is_an_error() {
        assert_eq!(
            parse(&args(&["frobnicate"])),
            Err(ParseError::UnknownCommand("frobnicate".to_owned()))
        );
    }
}
