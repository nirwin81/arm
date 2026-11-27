//! Command line parsing.
//!
//! The tool uses single-dash multi-letter switches (`-sf`, `-sd`), which
//! common argument parsers don't support, so parsing is done by hand.

use std::fmt;
use std::path::PathBuf;

use crate::rating::{ALL_LOCATIONS, Location};
use crate::write::is_writable_location;

pub const USAGE: &str = "\
Usage: arm (-sf <FILE> | -sd <DIR>) (-c | -cd | -w <N>)... [-sr <N>] [-dd <DIR> [-dr]] [-t] [-l]
       arm -l

Source (exactly one required, unless only -l is given):
  -sf <FILE>   Source file to process
  -sd <DIR>    Source directory to process (searched recursively)

Actions:
  -c           Check the rating stored in each file and report which
               audio player(s) most likely set it.
               Cannot be combined with -cd
  -cd          Check the ratings stored in each file and report any
               files that contain ratings that do no match each other,
               what those ratings are and which audio player(s) most 
               likely set them.
               Report only: printed first, before any file is changed,
               Cannot be combined with -c.
  -w <N>       Write each file's rating to location number N (see -l),
               converting it to that location's rating scale. The
               original file is updated, then checked for integrity;
               if the check fails the original is restored
  -l           List every known rating location with its number
               (printed first when combined with -c, -cd or -w)

Options:
  -sr <N>      Only use the rating from location number N (see -l).
               With -w this is the rating that gets converted; without
               it, ratings from all other locations are used; if they
               disagree, the first one found is used
  -dd <DIR>    With -w: save modified files under DIR instead of
               changing the originals. With -sd, the source folder
               structure is recreated under DIR. Files that already
               exist in DIR are skipped unless -dr is given
  -dr          With -dd: replace files that already exist in DIR
  -t           Test run, with -w: go through the whole process,
               writing each rating to a temporary copy and checking
               it, but change no files; the summary shows what a real
               run would most likely do

Other:
  -h, --help     Show this help
  -V, --version  Show the version";

/// Where the audio files come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    File(PathBuf),
    Dir(PathBuf),
}

/// Fully parsed command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    /// `None` only when just listing locations.
    pub source: Option<Source>,
    pub check: bool,
    /// List files whose ratings differ (`-cd`).
    pub check_differ: bool,
    pub list: bool,
    /// Restrict rating reads to this one location (`-sr`).
    pub only: Option<Location>,
    /// Write the rating to this location (`-w`).
    pub write: Option<Location>,
    /// Save modified files here instead of changing the originals (`-dd`).
    pub dest_dir: Option<PathBuf>,
    /// Replace files that already exist in the destination (`-dr`).
    pub dest_replace: bool,
    /// Test run: simulate `-w` without changing any files (`-t`).
    pub test: bool,
}

/// Outcome of parsing: either arguments to run with, or an informational request.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Run(Args),
    Help,
    Version,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CliError {
    MissingValue(&'static str),
    Duplicate(&'static str),
    ConflictingSources,
    NoSource,
    NoAction,
    SourceRatingWithoutAction,
    InvalidLocation(&'static str, String),
    NotWritable(Location),
    SameSourceAndTarget,
    DestWithoutWrite,
    ReplaceWithoutDest,
    TestWithoutWrite,
    CheckAndCheckDiffer,
    Unknown(String),
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CliError::MissingValue(flag) => write!(f, "{flag} requires a value"),
            CliError::Duplicate(flag) => write!(f, "{flag} was given more than once"),
            CliError::ConflictingSources => write!(f, "-sf and -sd cannot be used together"),
            CliError::NoSource => write!(f, "one of -sf or -sd is required"),
            CliError::NoAction => write!(
                f,
                "no action given (use -c or -cd to check ratings, or -w to write them)"
            ),
            CliError::SourceRatingWithoutAction => {
                write!(f, "-sr can only be used with -c, -cd or -w")
            }
            CliError::InvalidLocation(flag, v) => write!(
                f,
                "{flag} value '{v}' is not a rating location number (1-{}; see -l)",
                ALL_LOCATIONS.len()
            ),
            CliError::NotWritable(loc) => write!(
                f,
                "location {} ({}) has no fixed field name, so it can't be written to",
                loc.number(),
                loc.describe()
            ),
            CliError::DestWithoutWrite => write!(f, "-dd can only be used with -w"),
            CliError::ReplaceWithoutDest => write!(f, "-dr can only be used with -dd"),
            CliError::TestWithoutWrite => write!(f, "-t can only be used with -w"),
            CliError::CheckAndCheckDiffer => write!(
                f,
                "-c and -cd cannot be used together (-c already lists every file)"
            ),
            CliError::SameSourceAndTarget => {
                write!(f, "-sr and -w name the same location; nothing to convert")
            }
            CliError::Unknown(arg) => write!(f, "unrecognised argument '{arg}'"),
        }
    }
}

impl std::error::Error for CliError {}

/// Parse arguments (excluding the program name).
pub fn parse<I>(args: I) -> Result<Command, CliError>
where
    I: IntoIterator<Item = String>,
{
    let mut file: Option<PathBuf> = None;
    let mut dir: Option<PathBuf> = None;
    let mut check = false;
    let mut check_differ = false;
    let mut list = false;
    let mut only: Option<Location> = None;
    let mut write: Option<Location> = None;
    let mut dest_dir: Option<PathBuf> = None;
    let mut dest_replace = false;
    let mut test = false;

    fn location(flag: &'static str, value: String) -> Result<Location, CliError> {
        value
            .parse()
            .ok()
            .and_then(Location::from_number)
            .ok_or(CliError::InvalidLocation(flag, value))
    }

    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "-V" | "--version" => return Ok(Command::Version),
            "-sf" => {
                let value = iter.next().ok_or(CliError::MissingValue("-sf"))?;
                if file.replace(PathBuf::from(value)).is_some() {
                    return Err(CliError::Duplicate("-sf"));
                }
            }
            "-sd" => {
                let value = iter.next().ok_or(CliError::MissingValue("-sd"))?;
                if dir.replace(PathBuf::from(value)).is_some() {
                    return Err(CliError::Duplicate("-sd"));
                }
            }
            "-c" => check = true,
            "-cd" => check_differ = true,
            "-l" => list = true,
            "-sr" => {
                let value = iter.next().ok_or(CliError::MissingValue("-sr"))?;
                if only.replace(location("-sr", value)?).is_some() {
                    return Err(CliError::Duplicate("-sr"));
                }
            }
            "-dr" => dest_replace = true,
            "-t" => test = true,
            "-dd" => {
                let value = iter.next().ok_or(CliError::MissingValue("-dd"))?;
                if dest_dir.replace(PathBuf::from(value)).is_some() {
                    return Err(CliError::Duplicate("-dd"));
                }
            }
            "-w" => {
                let value = iter.next().ok_or(CliError::MissingValue("-w"))?;
                let loc = location("-w", value)?;
                if !is_writable_location(loc) {
                    return Err(CliError::NotWritable(loc));
                }
                if write.replace(loc).is_some() {
                    return Err(CliError::Duplicate("-w"));
                }
            }
            _ => return Err(CliError::Unknown(arg)),
        }
    }

    let source = match (file, dir) {
        (Some(_), Some(_)) => return Err(CliError::ConflictingSources),
        (Some(f), None) => Some(Source::File(f)),
        (None, Some(d)) => Some(Source::Dir(d)),
        (None, None) => None,
    };

    if check && check_differ {
        return Err(CliError::CheckAndCheckDiffer);
    }
    let action = check || check_differ || write.is_some();
    if only.is_some() && !action {
        return Err(CliError::SourceRatingWithoutAction);
    }
    if test && write.is_none() {
        return Err(CliError::TestWithoutWrite);
    }
    if dest_replace && dest_dir.is_none() {
        return Err(CliError::ReplaceWithoutDest);
    }
    if dest_dir.is_some() && write.is_none() {
        return Err(CliError::DestWithoutWrite);
    }
    if only.is_some() && only == write {
        return Err(CliError::SameSourceAndTarget);
    }
    match (&source, action) {
        (None, true) => return Err(CliError::NoSource),
        (None, false) if !list => return Err(CliError::NoSource),
        (Some(_), false) => return Err(CliError::NoAction),
        _ => {}
    }

    Ok(Command::Run(Args {
        source,
        check,
        check_differ,
        list,
        only,
        write,
        dest_dir,
        dest_replace,
        test,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Command, CliError> {
        parse(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn file_with_check() {
        assert_eq!(
            p(&["-sf", "a.mp3", "-c"]),
            Ok(Command::Run(Args {
                source: Some(Source::File("a.mp3".into())),
                check: true,
                check_differ: false,
                list: false,
                only: None,
                write: None,
                dest_dir: None,
                dest_replace: false,
                test: false,
            }))
        );
    }

    #[test]
    fn dir_order_independent() {
        assert_eq!(
            p(&["-c", "-sd", "music"]),
            Ok(Command::Run(Args {
                source: Some(Source::Dir("music".into())),
                check: true,
                check_differ: false,
                list: false,
                only: None,
                write: None,
                dest_dir: None,
                dest_replace: false,
                test: false,
            }))
        );
    }

    #[test]
    fn sources_are_mutually_exclusive() {
        assert_eq!(
            p(&["-sf", "a", "-sd", "b"]),
            Err(CliError::ConflictingSources)
        );
    }

    #[test]
    fn source_required() {
        assert_eq!(p(&["-c"]), Err(CliError::NoSource));
    }

    #[test]
    fn list_alone() {
        assert_eq!(
            p(&["-l"]),
            Ok(Command::Run(Args {
                source: None,
                check: false,
                check_differ: false,
                list: true,
                only: None,
                write: None,
                dest_dir: None,
                dest_replace: false,
                test: false,
            }))
        );
    }

    #[test]
    fn source_rating_selects_location() {
        assert_eq!(
            p(&["-sf", "a", "-c", "-sr", "1", "-l"]),
            Ok(Command::Run(Args {
                source: Some(Source::File("a".into())),
                check: true,
                check_differ: false,
                list: true,
                only: Location::from_number(1),
                write: None,
                dest_dir: None,
                dest_replace: false,
                test: false,
            }))
        );
    }

    #[test]
    fn source_rating_validation() {
        let max = ALL_LOCATIONS.len().to_string();
        let over = (ALL_LOCATIONS.len() + 1).to_string();
        assert!(p(&["-sf", "a", "-c", "-sr", &max]).is_ok());
        assert_eq!(
            p(&["-sf", "a", "-c", "-sr", &over]),
            Err(CliError::InvalidLocation("-sr", over.clone()))
        );
        assert_eq!(
            p(&["-sf", "a", "-c", "-sr", "0"]),
            Err(CliError::InvalidLocation("-sr", "0".into()))
        );
        assert_eq!(
            p(&["-sf", "a", "-c", "-sr", "x"]),
            Err(CliError::InvalidLocation("-sr", "x".into()))
        );
        assert_eq!(
            p(&["-sf", "a", "-c", "-sr"]),
            Err(CliError::MissingValue("-sr"))
        );
        assert_eq!(
            p(&["-l", "-sr", "1"]),
            Err(CliError::SourceRatingWithoutAction)
        );
    }

    #[test]
    fn write_target() {
        // -w alone is an action; -sr may accompany it.
        let args = match p(&["-sd", "m", "-w", "6", "-sr", "8"]) {
            Ok(Command::Run(a)) => a,
            other => panic!("{other:?}"),
        };
        assert_eq!(args.write, Location::from_number(6));
        assert_eq!(args.only, Location::from_number(8));
        assert!(!args.check);

        assert_eq!(
            p(&["-sd", "m", "-w", "6", "-sr", "6"]),
            Err(CliError::SameSourceAndTarget)
        );
        // 9 = Vorbis comment <other field>, which has no name to write.
        assert_eq!(
            p(&["-sd", "m", "-w", "9"]),
            Err(CliError::NotWritable(Location::from_number(9).unwrap()))
        );
        assert_eq!(
            p(&["-sd", "m", "-w", "0"]),
            Err(CliError::InvalidLocation("-w", "0".into()))
        );
        assert_eq!(p(&["-sd", "m", "-w"]), Err(CliError::MissingValue("-w")));
        assert_eq!(p(&["-w", "6"]), Err(CliError::NoSource));
    }

    #[test]
    fn destination_dir() {
        let args = match p(&["-sd", "m", "-w", "6", "-dd", "out"]) {
            Ok(Command::Run(a)) => a,
            other => panic!("{other:?}"),
        };
        assert_eq!(args.dest_dir, Some(PathBuf::from("out")));
        assert!(!args.dest_replace);
        assert!(matches!(
            p(&["-sd", "m", "-w", "6", "-dd", "out", "-dr"]),
            Ok(Command::Run(Args {
                dest_replace: true,
                ..
            }))
        ));
        assert_eq!(
            p(&["-sd", "m", "-w", "6", "-dr"]),
            Err(CliError::ReplaceWithoutDest)
        );
    }

    #[test]
    fn test_run_flag() {
        assert!(matches!(
            p(&["-sd", "m", "-w", "6", "-t"]),
            Ok(Command::Run(Args { test: true, .. }))
        ));
        assert_eq!(
            p(&["-sd", "m", "-c", "-t"]),
            Err(CliError::TestWithoutWrite)
        );
        assert_eq!(
            p(&["-sd", "m", "-c", "-dd", "out"]),
            Err(CliError::DestWithoutWrite)
        );
        assert_eq!(
            p(&["-sd", "m", "-w", "6", "-dd"]),
            Err(CliError::MissingValue("-dd"))
        );
        assert_eq!(
            p(&["-sd", "m", "-w", "6", "-dd", "a", "-dd", "b"]),
            Err(CliError::Duplicate("-dd"))
        );
    }

    #[test]
    fn source_without_action() {
        assert_eq!(p(&["-sf", "a"]), Err(CliError::NoAction));
        assert!(matches!(
            p(&["-sf", "a", "-cd", "-sr", "1"]),
            Ok(Command::Run(Args {
                check_differ: true,
                check: false,
                ..
            }))
        ));
        assert_eq!(
            p(&["-sf", "a", "-c", "-cd"]),
            Err(CliError::CheckAndCheckDiffer)
        );
        assert_eq!(p(&["-sf", "a", "-l"]), Err(CliError::NoAction));
    }

    #[test]
    fn nothing_given() {
        assert_eq!(p(&[]), Err(CliError::NoSource));
    }

    #[test]
    fn missing_value() {
        assert_eq!(p(&["-sf"]), Err(CliError::MissingValue("-sf")));
    }

    #[test]
    fn duplicate_flag() {
        assert_eq!(
            p(&["-sf", "a", "-sf", "b"]),
            Err(CliError::Duplicate("-sf"))
        );
    }

    #[test]
    fn unknown_flag() {
        assert_eq!(p(&["-x"]), Err(CliError::Unknown("-x".into())));
    }
}
