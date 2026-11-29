//! Command line parsing.
//!
//! The tool uses single-dash multi-letter switches (`-sf`, `-sd`), which
//! common argument parsers don't support, so parsing is done by hand.

use std::fmt;
use std::path::PathBuf;

use lofty::file::FileType;

use crate::rating::{ALL_LOCATIONS, Location, format_for_extension};
use crate::write::{is_writable_location, unsupported_reason};

pub const USAGE: &str = "\
Usage: arm (-sf <FILE> | -sd <DIR>) (-c | -cd | -w <N> | -w <EXT>:<N>[,<EXT>:<N>...])... [-sr <N>] [-dd <DIR> [-dr]] [-t] [-l] [-lf <EXT>]
       arm -l
       arm -lf <EXT>

Source (exactly one required, unless only -l and/or -lf are given):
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
  -w <EXT>:<N>[,<EXT>:<N>...]
               As above, but choose the location by file extension
               (see -lf), e.g. -w mp3:1,flac:6 writes .mp3 files to
               location 1 and .flac files to location 6. Files with
               other extensions are skipped, unless a bare number is
               also given for them: -w 8,mp3:1
  -l           List every known rating location with its number
               (printed first when combined with -c, -cd or -w)
  -lf <EXT>    List the known rating locations for one audio format,
               given by its file extension (e.g. -lf mp3, -lf flac),
               and mark those -w can't write in that format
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

/// An audio format named by its file extension (`-lf`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListFormat {
    /// The extension as given, without a leading dot.
    pub ext: String,
    pub file_type: FileType,
}

/// Where `-w` writes the rating for files with one extension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteTarget {
    /// Lower case, without a leading dot.
    pub ext: String,
    pub location: Location,
}

/// Where `-w` writes ratings: a location per extension, plus an optional
/// location for every other file (a bare number, as in `-w 6`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WritePlan {
    pub targets: Vec<WriteTarget>,
    pub default: Option<Location>,
}

impl WritePlan {
    /// True when `-w` wasn't given.
    pub fn is_empty(&self) -> bool {
        self.targets.is_empty() && self.default.is_none()
    }

    /// The location for a file with this extension (any case, no dot).
    pub fn location_for(&self, ext: Option<&str>) -> Option<Location> {
        ext.and_then(|ext| {
            self.targets
                .iter()
                .find(|t| t.ext.eq_ignore_ascii_case(ext))
                .map(|t| t.location)
        })
        .or(self.default)
    }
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
    /// List the rating locations for one audio format (`-lf`).
    pub list_format: Option<ListFormat>,
    /// Restrict rating reads to this one location (`-sr`).
    pub only: Option<Location>,
    /// Where to write the rating (`-w`). Empty when not writing.
    pub write: WritePlan,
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
    UnknownFormat(&'static str, String),
    InvalidWriteTarget(String),
    DuplicateWriteExt(String),
    DuplicateWriteDefault,
    NotWritable(Location),
    UnsupportedTarget(String, Location, String),
    /// `None`: the location for files without their own `-w` pair.
    SameSourceAndTarget(Option<String>),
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
            CliError::UnknownFormat(flag, ext) => write!(
                f,
                "{flag} extension '{ext}' is not a supported audio file extension (e.g. mp3, flac, m4a, ogg)"
            ),
            CliError::InvalidWriteTarget(v) => write!(
                f,
                "-w value '{v}' is not a location number or <extension>:<location number> \
                 (e.g. -w 6 or -w mp3:1,flac:6)"
            ),
            CliError::DuplicateWriteExt(ext) => {
                write!(f, "-w names the .{ext} extension more than once")
            }
            CliError::DuplicateWriteDefault => {
                write!(f, "-w gives more than one location without an extension")
            }
            CliError::UnsupportedTarget(ext, loc, why) => write!(
                f,
                "-w can't write .{ext} files to location {} ({}): {why} (see -lf {ext})",
                loc.number(),
                loc.describe()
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
            CliError::SameSourceAndTarget(Some(ext)) => write!(
                f,
                "-sr and -w name the same location for .{ext} files; nothing to convert"
            ),
            CliError::SameSourceAndTarget(None) => {
                write!(f, "-sr and -w name the same location; nothing to convert")
            }
            CliError::Unknown(arg) => write!(f, "unrecognised argument '{arg}'"),
        }
    }
}

impl std::error::Error for CliError {}

/// Parse a `-w` value: comma separated `<extension>:<location number>` pairs
/// and at most one bare location number, used for all other files.
fn write_plan(value: &str) -> Result<WritePlan, CliError> {
    let mut targets: Vec<WriteTarget> = Vec::new();
    let mut default: Option<Location> = None;
    for pair in value.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let Some((ext, number)) = pair.split_once(':') else {
            // A bare number, as in the original `-w <N>`. Whether each
            // file's format can hold it is decided per file at write time.
            if !pair.bytes().all(|b| b.is_ascii_digit()) {
                return Err(CliError::InvalidWriteTarget(pair.to_string()));
            }
            let loc = pair
                .parse()
                .ok()
                .and_then(Location::from_number)
                .ok_or_else(|| CliError::InvalidLocation("-w", pair.to_string()))?;
            if !is_writable_location(loc) {
                return Err(CliError::NotWritable(loc));
            }
            if default.replace(loc).is_some() {
                return Err(CliError::DuplicateWriteDefault);
            }
            continue;
        };
        let ext = ext.trim();
        let file_type =
            format_for_extension(ext).ok_or_else(|| CliError::UnknownFormat("-w", ext.into()))?;
        let ext = ext.strip_prefix('.').unwrap_or(ext).to_ascii_lowercase();
        let loc = number
            .trim()
            .parse()
            .ok()
            .and_then(Location::from_number)
            .ok_or_else(|| CliError::InvalidLocation("-w", number.trim().to_string()))?;
        if !is_writable_location(loc) {
            return Err(CliError::NotWritable(loc));
        }
        if let Some(why) = unsupported_reason(file_type, loc) {
            return Err(CliError::UnsupportedTarget(ext, loc, why));
        }
        if targets.iter().any(|t| t.ext == ext) {
            return Err(CliError::DuplicateWriteExt(ext));
        }
        targets.push(WriteTarget { ext, location: loc });
    }
    let plan = WritePlan { targets, default };
    if plan.is_empty() {
        return Err(CliError::InvalidWriteTarget(value.to_string()));
    }
    Ok(plan)
}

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
    let mut list_format: Option<ListFormat> = None;
    let mut only: Option<Location> = None;
    let mut write = WritePlan::default();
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
            "-lf" => {
                let value = iter.next().ok_or(CliError::MissingValue("-lf"))?;
                let file_type = format_for_extension(&value)
                    .ok_or_else(|| CliError::UnknownFormat("-lf", value.clone()))?;
                let ext = value.strip_prefix('.').unwrap_or(&value).to_string();
                if list_format.replace(ListFormat { ext, file_type }).is_some() {
                    return Err(CliError::Duplicate("-lf"));
                }
            }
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
                if !write.is_empty() {
                    return Err(CliError::Duplicate("-w"));
                }
                write = write_plan(&value)?;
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
    let action = check || check_differ || !write.is_empty();
    if only.is_some() && !action {
        return Err(CliError::SourceRatingWithoutAction);
    }
    if test && write.is_empty() {
        return Err(CliError::TestWithoutWrite);
    }
    if dest_replace && dest_dir.is_none() {
        return Err(CliError::ReplaceWithoutDest);
    }
    if dest_dir.is_some() && write.is_empty() {
        return Err(CliError::DestWithoutWrite);
    }
    if let Some(t) = write.targets.iter().find(|t| Some(t.location) == only) {
        return Err(CliError::SameSourceAndTarget(Some(t.ext.clone())));
    }
    if only.is_some() && write.default == only {
        return Err(CliError::SameSourceAndTarget(None));
    }
    match (&source, action) {
        (None, true) => return Err(CliError::NoSource),
        (None, false) if !list && list_format.is_none() => return Err(CliError::NoSource),
        (Some(_), false) => return Err(CliError::NoAction),
        _ => {}
    }

    Ok(Command::Run(Args {
        source,
        check,
        check_differ,
        list,
        list_format,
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
                list_format: None,
                only: None,
                write: WritePlan::default(),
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
                list_format: None,
                only: None,
                write: WritePlan::default(),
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
                list_format: None,
                only: None,
                write: WritePlan::default(),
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
                list_format: None,
                only: Location::from_number(1),
                write: WritePlan::default(),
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
        let args = match p(&["-sd", "m", "-w", "flac:6", "-sr", "8"]) {
            Ok(Command::Run(a)) => a,
            other => panic!("{other:?}"),
        };
        let loc = |n| Location::from_number(n).unwrap();
        assert_eq!(
            args.write,
            WritePlan {
                targets: vec![WriteTarget {
                    ext: "flac".into(),
                    location: loc(6),
                }],
                default: None,
            }
        );
        assert_eq!(args.only, Location::from_number(8));
        assert!(!args.check);

        assert_eq!(
            p(&["-sd", "m", "-w", "flac:6", "-sr", "6"]),
            Err(CliError::SameSourceAndTarget(Some("flac".into())))
        );
        // 9 = Vorbis comment <other field>, which has no name to write.
        assert_eq!(
            p(&["-sd", "m", "-w", "ogg:9"]),
            Err(CliError::NotWritable(loc(9)))
        );
        assert_eq!(
            p(&["-sd", "m", "-w", "flac:0"]),
            Err(CliError::InvalidLocation("-w", "0".into()))
        );
        assert_eq!(p(&["-sd", "m", "-w"]), Err(CliError::MissingValue("-w")));
        assert_eq!(p(&["-w", "flac:6"]), Err(CliError::NoSource));
    }

    #[test]
    fn write_target_list() {
        let loc = |n| Location::from_number(n).unwrap();
        let args = match p(&["-sd", "m", "-w", "mp3:1, .FLAC:6,m4a:14"]) {
            Ok(Command::Run(a)) => a,
            other => panic!("{other:?}"),
        };
        assert_eq!(args.write.default, None);
        let pairs: Vec<(&str, Location)> = args
            .write
            .targets
            .iter()
            .map(|t| (t.ext.as_str(), t.location))
            .collect();
        assert_eq!(
            pairs,
            vec![("mp3", loc(1)), ("flac", loc(6)), ("m4a", loc(14))]
        );

        assert_eq!(
            p(&["-sd", "m", "-w", "mp3"]),
            Err(CliError::InvalidWriteTarget("mp3".into()))
        );
        assert_eq!(
            p(&["-sd", "m", "-w", ","]),
            Err(CliError::InvalidWriteTarget(",".into()))
        );
        assert_eq!(
            p(&["-sd", "m", "-w", "jpg:1"]),
            Err(CliError::UnknownFormat("-w", "jpg".into()))
        );
        assert_eq!(
            p(&["-sd", "m", "-w", "mp3:1,MP3:2"]),
            Err(CliError::DuplicateWriteExt("mp3".into()))
        );
        assert_eq!(
            p(&["-sd", "m", "-w", "mp3:1", "-w", "flac:6"]),
            Err(CliError::Duplicate("-w"))
        );
        // Ogg Vorbis files can't hold MP4 atoms.
        assert!(matches!(
            p(&["-sd", "m", "-w", "ogg:14"]),
            Err(CliError::UnsupportedTarget(ext, l, _)) if ext == "ogg" && l == loc(14)
        ));
        // -sr can't name a location that any extension is written to.
        assert_eq!(
            p(&["-sd", "m", "-w", "mp3:1,flac:6", "-sr", "6"]),
            Err(CliError::SameSourceAndTarget(Some("flac".into())))
        );
    }

    #[test]
    fn write_bare_location() {
        let loc = |n| Location::from_number(n).unwrap();
        // The original form: one location for every file.
        let args = match p(&["-sd", "m", "-w", "6"]) {
            Ok(Command::Run(a)) => a,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            args.write,
            WritePlan {
                targets: Vec::new(),
                default: Some(loc(6)),
            }
        );
        assert_eq!(args.write.location_for(Some("ogg")), Some(loc(6)));
        assert_eq!(args.write.location_for(None), Some(loc(6)));

        // Mixed: pairs win, the bare number covers everything else.
        let args = match p(&["-sd", "m", "-w", "mp3:1,8"]) {
            Ok(Command::Run(a)) => a,
            other => panic!("{other:?}"),
        };
        assert_eq!(args.write.location_for(Some("MP3")), Some(loc(1)));
        assert_eq!(args.write.location_for(Some("flac")), Some(loc(8)));

        // Pairs only: other extensions have no location.
        let args = match p(&["-sd", "m", "-w", "mp3:1"]) {
            Ok(Command::Run(a)) => a,
            other => panic!("{other:?}"),
        };
        assert_eq!(args.write.location_for(Some("flac")), None);
        assert_eq!(args.write.location_for(None), None);

        // A bare number isn't checked against formats up front (mp3:6 is).
        assert!(p(&["-sd", "m", "-w", "6,flac:8"]).is_ok());
        assert_eq!(
            p(&["-sd", "m", "-w", "6,8"]),
            Err(CliError::DuplicateWriteDefault)
        );
        assert_eq!(
            p(&["-sd", "m", "-w", "9"]),
            Err(CliError::NotWritable(loc(9)))
        );
        assert_eq!(
            p(&["-sd", "m", "-w", "0"]),
            Err(CliError::InvalidLocation("-w", "0".into()))
        );
        assert_eq!(
            p(&["-sd", "m", "-w", "-1"]),
            Err(CliError::InvalidWriteTarget("-1".into()))
        );
        assert_eq!(
            p(&["-sd", "m", "-w", "6", "-sr", "6"]),
            Err(CliError::SameSourceAndTarget(None))
        );
        // The bare number still applies to unlisted files, so it can't be -sr.
        assert_eq!(
            p(&["-sd", "m", "-w", "6,mp3:1", "-sr", "6"]),
            Err(CliError::SameSourceAndTarget(None))
        );
    }

    #[test]
    fn destination_dir() {
        let args = match p(&["-sd", "m", "-w", "flac:6", "-dd", "out"]) {
            Ok(Command::Run(a)) => a,
            other => panic!("{other:?}"),
        };
        assert_eq!(args.dest_dir, Some(PathBuf::from("out")));
        assert!(!args.dest_replace);
        assert!(matches!(
            p(&["-sd", "m", "-w", "flac:6", "-dd", "out", "-dr"]),
            Ok(Command::Run(Args {
                dest_replace: true,
                ..
            }))
        ));
        assert_eq!(
            p(&["-sd", "m", "-w", "flac:6", "-dr"]),
            Err(CliError::ReplaceWithoutDest)
        );
    }

    #[test]
    fn test_run_flag() {
        assert!(matches!(
            p(&["-sd", "m", "-w", "flac:6", "-t"]),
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
            p(&["-sd", "m", "-w", "flac:6", "-dd"]),
            Err(CliError::MissingValue("-dd"))
        );
        assert_eq!(
            p(&["-sd", "m", "-w", "flac:6", "-dd", "a", "-dd", "b"]),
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
    fn list_format() {
        let args = match p(&["-lf", ".MP3"]) {
            Ok(Command::Run(a)) => a,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            args.list_format,
            Some(ListFormat {
                ext: "MP3".into(),
                file_type: FileType::Mpeg,
            })
        );
        assert!(args.source.is_none());
        assert!(!args.list);

        assert!(matches!(
            p(&["-sf", "a", "-c", "-lf", "flac", "-l"]),
            Ok(Command::Run(Args {
                list: true,
                list_format: Some(ListFormat {
                    file_type: FileType::Flac,
                    ..
                }),
                ..
            }))
        ));
        assert_eq!(
            p(&["-lf", "jpg"]),
            Err(CliError::UnknownFormat("-lf", "jpg".into()))
        );
        assert_eq!(p(&["-lf"]), Err(CliError::MissingValue("-lf")));
        assert_eq!(
            p(&["-lf", "mp3", "-lf", "ogg"]),
            Err(CliError::Duplicate("-lf"))
        );
        assert_eq!(p(&["-sf", "a", "-lf", "mp3"]), Err(CliError::NoAction));
        assert_eq!(
            p(&["-lf", "mp3", "-sr", "1"]),
            Err(CliError::SourceRatingWithoutAction)
        );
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
