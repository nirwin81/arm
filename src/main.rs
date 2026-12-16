mod cli;
mod integrity;
mod rating;
mod scan;
mod write;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};

use cli::{Args, Command, ListFormat, LocationPlan, Source};
use integrity::Outcome;
use rating::{ALL_LOCATIONS, FileTags, Location, RatingFinding};
use write::SourceDecision;

/// Exit codes.
const EXIT_OK: u8 = 0;
const EXIT_FAILURES: u8 = 1;
const EXIT_USAGE: u8 = 2;

fn main() -> ExitCode {
    let args = match cli::parse(std::env::args().skip(1)) {
        Ok(Command::Run(args)) => args,
        Ok(Command::Help) => {
            println!("{}", cli::USAGE);
            return ExitCode::from(EXIT_OK);
        }
        Ok(Command::Version) => {
            println!("arm {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::from(EXIT_OK);
        }
        Err(e) => {
            eprintln!("error: {e}\n\n{}", cli::USAGE);
            return ExitCode::from(EXIT_USAGE);
        }
    };

    ExitCode::from(run(&args))
}

fn run(args: &Args) -> u8 {
    if args.list {
        print_locations();
    }
    if let Some(format) = &args.list_format {
        if args.list {
            println!();
        }
        print_format_locations(format);
    }
    // The parser guarantees a source whenever -c, -cd or -w is given.
    let Some(source) = args
        .source
        .as_ref()
        .filter(|_| args.check || args.check_differ || !args.write.is_empty())
    else {
        return EXIT_OK;
    };
    if args.list || args.list_format.is_some() {
        println!();
    }
    if args.test {
        println!("TEST RUN: no files will be changed.");
    }
    print_plan(&args.only, "Only using rating", "every location");
    print_plan(&args.write, "Writing ratings to", "skipped");
    if let Some(dd) = &args.dest_dir {
        if dd.exists() && !dd.is_dir() {
            eprintln!(
                "error: destination '{}' exists and is not a directory",
                dd.display()
            );
            return EXIT_USAGE;
        }
        if let Source::Dir(dirs) = source
            && dirs.iter().any(|sd| same_file(sd, dd))
        {
            eprintln!(
                "error: the destination directory is the source directory; \
                 omit -dd to update the originals in place"
            );
            return EXIT_USAGE;
        }
        println!(
            "{} {} (originals are not changed; existing files are {})",
            if args.test {
                "Modified files would be saved under:"
            } else {
                "Saving modified files under:"
            },
            dd.display(),
            if args.dest_replace {
                "replaced"
            } else {
                "kept"
            }
        );
    }
    if !args.only.is_empty() || !args.write.is_empty() {
        println!();
    }

    let files = match resolve_files(source) {
        Ok(files) => files,
        Err(msg) => {
            eprintln!("error: {msg}");
            return EXIT_FAILURES;
        }
    };

    let mut summary = Summary {
        files: files.len(),
        ..Summary::default()
    };
    let main_pass = args.check || !args.write.is_empty();

    // -cd is a report on the files as they are before anything is changed,
    // so it runs as its own pass first and never influences the writes.
    if args.check_differ {
        println!("Files whose ratings differ:");
        let mut listed = 0usize;
        for path in &files {
            let tags = match rating::load_tags(path) {
                Ok(tags) => tags,
                Err(e) => {
                    // Reported (and counted) by the main pass if there is one.
                    if !main_pass {
                        summary.unreadable += 1;
                        println!();
                        println!("{}", path.display());
                        println!("  error: {e}");
                    }
                    continue;
                }
            };
            let only = args.only.location_for(extension(path).as_deref());
            let shown = shown_findings(&tags, only);
            if shown.is_empty() {
                summary.cd_without += 1;
            } else if rating::ratings_differ(&shown) {
                summary.differing += 1;
                listed += 1;
                println!();
                print_report(path, &shown, only);
            } else {
                summary.cd_consistent += 1;
            }
        }
        if listed == 0 {
            println!("  None found.");
        }
        if main_pass {
            println!();
            println!("{}", "-".repeat(60));
            println!();
        }
    }

    if main_pass {
        let mut first = true;
        for path in &files {
            if !first {
                println!();
            }
            first = false;
            let tags = match rating::load_tags(path) {
                Ok(tags) => tags,
                Err(e) => {
                    summary.unreadable += 1;
                    println!("{}", path.display());
                    println!("  error: {e}");
                    continue;
                }
            };
            let findings = rating::findings(&tags);
            let ext = extension(path);
            let only = args.only.location_for(ext.as_deref());

            if args.check {
                let shown = shown_findings(&tags, only);
                if shown.is_empty() {
                    summary.without_rating += 1;
                } else {
                    summary.with_rating += 1;
                }
                print_report(path, &shown, only);
            } else {
                println!("{}", path.display());
            }

            if !args.write.is_empty() {
                let dest = args
                    .dest_dir
                    .as_deref()
                    .map(|dd| destination(source, dd, path));
                let target = args.write.location_for(ext.as_deref());
                let status = match (target, &dest) {
                    (None, _) => {
                        let why = Skip::NoTarget(ext);
                        println!("  Write  : skipped - {}", why.describe());
                        WriteStatus::Skipped(why)
                    }
                    (Some(_), Some(d)) if d.exists() && !args.dest_replace => {
                        println!(
                            "  Write  : skipped - {} already exists (use -dr to replace it)",
                            d.display()
                        );
                        WriteStatus::Skipped(Skip::DestinationExists)
                    }
                    (Some(target), _) => write_file(
                        path,
                        dest.as_deref(),
                        &tags,
                        &findings,
                        args,
                        target,
                        &mut summary.notes,
                    ),
                };
                summary.record(status);
            }
        }
    }

    let code = if summary.unreadable > 0 || summary.failed() > 0 {
        EXIT_FAILURES
    } else {
        EXIT_OK
    };
    println!();
    print_summary(&summary, args, code);
    code
}

/// Everything counted during a run, for the closing summary.
#[derive(Default)]
struct Summary {
    files: usize,
    unreadable: usize,
    with_rating: usize,
    /// -cd: files holding several ratings that differ.
    differing: usize,
    /// -cd: files whose ratings all agree (or that have just one).
    cd_consistent: usize,
    /// -cd: files without a rating.
    cd_without: usize,
    without_rating: usize,
    written: usize,
    up_to_date: usize,
    skipped: Vec<Skip>,
    failed: Vec<Failure>,
    /// Backups that could not be restored automatically.
    kept_backups: Vec<PathBuf>,
    notes: Notes,
}

#[derive(Default)]
struct Notes {
    /// Files where ratings disagreed and the first one was used.
    used_first_rating: usize,
    /// Written files whose audio bytes could not be compared.
    audio_not_verified: usize,
}

impl Summary {
    fn record(&mut self, status: WriteStatus) {
        match status {
            WriteStatus::Written => self.written += 1,
            WriteStatus::UpToDate => self.up_to_date += 1,
            WriteStatus::Skipped(why) => self.skipped.push(why),
            WriteStatus::Failed(why, kept) => {
                self.failed.push(why);
                self.kept_backups.extend(kept);
            }
        }
    }

    fn failed(&self) -> usize {
        self.failed.len()
    }
}

enum WriteStatus {
    Written,
    UpToDate,
    Skipped(Skip),
    /// The failure, and a backup that had to be kept because the original
    /// could not be restored and verified.
    Failed(Failure, Option<PathBuf>),
}

/// Why a file's rating was not written.
#[derive(Clone, PartialEq, Eq)]
enum Skip {
    DestinationExists,
    /// `-w` gives no location for this file extension (lower case; `None`
    /// if the file has no extension).
    NoTarget(Option<String>),
    /// The file format can't hold the target tag type (message from `write`).
    Unsupported(String),
    NoRating,
    Unrated,
}

impl Skip {
    fn describe(&self) -> String {
        match self {
            Skip::DestinationExists => "destination file already exists (use -dr)".into(),
            Skip::NoTarget(Some(ext)) => format!("-w gives no location for .{ext} files"),
            Skip::NoTarget(None) => "-w gives no location for files without an extension".into(),
            Skip::Unsupported(why) => why.clone(),
            Skip::NoRating => "no rating to convert".into(),
            Skip::Unrated => "source rating is 0 (unrated)".into(),
        }
    }
}

/// Why a write failed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Failure {
    /// Couldn't examine, back up, copy or write the file.
    Error,
    /// The file was written but didn't pass the integrity check.
    Integrity,
}

/// The file's extension in lower case, used to pick its `-w` / `-sr` location.
fn extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
}

/// Print the locations given to `-w` or `-sr`. `other` describes what
/// happens to files whose extension has no location.
fn print_plan(plan: &LocationPlan, heading: &str, other: &str) {
    match (&plan.targets[..], plan.default) {
        ([], None) => {}
        ([], Some(loc)) => println!("{heading} location {}: {}", loc.number(), loc.describe()),
        (targets, default) => {
            println!("{heading}:");
            for t in targets {
                println!(
                    "  .{} files: location {}: {}",
                    t.ext,
                    t.location.number(),
                    t.location.describe()
                );
            }
            match default {
                Some(loc) => println!(
                    "  other files: location {}: {}",
                    loc.number(),
                    loc.describe()
                ),
                None => println!("  other files: {other}"),
            }
        }
    }
}

/// The file's ratings, limited to its `-sr` location if one applies.
fn shown_findings(tags: &FileTags, only: Option<Location>) -> Vec<RatingFinding> {
    rating::findings(tags)
        .into_iter()
        .filter(|f| only.is_none_or(|loc| f.kind == loc))
        .collect()
}

/// Print the closing summary of the run.
fn print_summary(s: &Summary, args: &Args, code: u8) {
    let row = |label: &str, n: usize, extra: &str| {
        println!("  {label:<22}{n:>6}{extra}");
    };
    let sub = |label: &str, n: usize| println!("      {label:<44}{n:>6}");
    // Group identical reasons, keeping first-seen order.
    fn grouped<T: PartialEq + Clone>(items: &[T]) -> Vec<(T, usize)> {
        let mut out: Vec<(T, usize)> = Vec::new();
        for it in items {
            match out.iter_mut().find(|(k, _)| k == it) {
                Some((_, n)) => *n += 1,
                None => out.push((it.clone(), 1)),
            }
        }
        out
    }

    if args.test {
        println!("Summary (TEST RUN: no files were changed; this is what a real run would do)");
    } else {
        println!("Summary");
    }
    row("Files processed", s.files, "");
    row("Could not be read", s.unreadable, "");
    if args.check {
        row("With a rating", s.with_rating, "");
        row("Without a rating", s.without_rating, "");
    }
    if args.check_differ {
        row(
            "Differing ratings",
            s.differing,
            if s.differing > 0 {
                "  (listed above)"
            } else {
                ""
            },
        );
        row("Consistent ratings", s.cd_consistent, "");
        row("Without a rating", s.cd_without, "");
    }
    if !args.write.is_empty() {
        let where_ = match (&args.dest_dir, args.test) {
            (Some(dd), false) => format!(
                "  (integrity check passed; saved under {}, originals unchanged)",
                dd.display()
            ),
            (None, false) => "  (integrity check passed; originals updated in place)".to_string(),
            (Some(dd), true) => format!(
                "  (integrity check passed on test copies; would be saved under {})",
                dd.display()
            ),
            (None, true) => {
                "  (integrity check passed on test copies; originals would be updated)".to_string()
            }
        };
        let label = if args.test {
            "Would be written"
        } else {
            "Ratings written"
        };
        row(label, s.written, &where_);
        row("Already up to date", s.up_to_date, "");
        row("Skipped", s.skipped.len(), "");
        for (why, n) in grouped(&s.skipped) {
            sub(&why.describe(), n);
        }
        row("Failed", s.failed(), "");
        for (why, n) in grouped(&s.failed) {
            let label = match (why, args.dest_dir.is_some(), args.test) {
                (Failure::Integrity, _, true) => "integrity check failed on the test copy",
                (Failure::Error, _, true) => "the write would fail",
                (Failure::Integrity, false, false) => "integrity check failed; original restored",
                (Failure::Integrity, true, false) => "integrity check failed; copy discarded",
                (Failure::Error, false, false) => "could not write; original left as it was",
                (Failure::Error, true, false) => "could not write; nothing saved",
            };
            sub(label, n);
        }
        if s.notes.used_first_rating > 0 {
            row(
                "First rating used",
                s.notes.used_first_rating,
                "  (ratings disagreed; see Note lines)",
            );
        }
        if s.notes.audio_not_verified > 0 {
            row(
                "Audio not compared",
                s.notes.audio_not_verified,
                "  (format not supported by the audio data check)",
            );
        }
        if !s.kept_backups.is_empty() {
            println!(
                "  WARNING: {} original(s) could not be restored automatically. \
                 Copies are kept at:",
                s.kept_backups.len()
            );
            for b in &s.kept_backups {
                println!("      {}", b.display());
            }
        }
    }
    let result = if code == EXIT_OK {
        "success"
    } else {
        "finished with errors"
    };
    println!("  {:<22}{code:>6}  ({result})", "Exit code");
}

/// Convert the file's rating and write it to `target`, then verify the file.
///
/// Without `dest` the original is updated: it is backed up first and restored
/// if anything goes wrong. With `dest` the original is left alone and only a
/// verified copy is saved at `dest`.
fn write_file(
    path: &Path,
    dest: Option<&Path>,
    tags: &FileTags,
    findings: &[RatingFinding],
    args: &Args,
    target: Location,
    notes: &mut Notes,
) -> WriteStatus {
    let only = args.only.location_for(extension(path).as_deref());
    let test = args.test;
    let skip = |why: Skip, detail: String| {
        println!("  Write  : skipped - {detail}");
        WriteStatus::Skipped(why)
    };

    if let Some(why) = write::unsupported_reason(tags.file_type, target) {
        return skip(Skip::Unsupported(why.clone()), why);
    }

    let (stars, from) = match write::choose_source(findings, only, target) {
        SourceDecision::Rating {
            stars,
            from,
            ignored,
        } => {
            if !ignored.is_empty() {
                notes.used_first_rating += 1;
                let list: Vec<String> = ignored
                    .iter()
                    .map(|(loc, s)| format!("{loc} = {}/5", trim_float(*s)))
                    .collect();
                println!(
                    "  Note   : ratings disagree; using the first one found ({} = {}/5) \
                     and ignoring {}. Use -sr to choose a different one.",
                    from[0],
                    trim_float(stars),
                    list.join(", ")
                );
            }
            (stars, from)
        }
        SourceDecision::NoRating => {
            return skip(
                Skip::NoRating,
                match only {
                    Some(loc) => format!("no rating in {} to convert", loc.name()),
                    None => "no rating to convert".to_string(),
                },
            );
        }
        SourceDecision::Unrated => {
            return skip(Skip::Unrated, "source rating is 0 (unrated)".to_string());
        }
    };

    let existing: Vec<&RatingFinding> = findings.iter().filter(|f| f.kind == target).collect();
    let value = write::target_value(target, stars, &existing);
    if !existing.is_empty() && existing.iter().all(|f| f.raw == value) {
        println!(
            "  Write  : {} already holds {}/5 (raw value: {value}); nothing written",
            target.name(),
            trim_float(write::stored_stars(target, stars, &existing))
        );
        return WriteStatus::UpToDate;
    }

    let rounded = if target == Location::Id3v2Popm && stars.fract() != 0.0 {
        " (POPM stores whole stars; rounded)"
    } else {
        ""
    };
    println!(
        "  Write  : {}{}/5 from {} -> {} as {}/5 (raw value: {value}){rounded}",
        if test { "would write " } else { "" },
        trim_float(stars),
        from.join(", "),
        target.name(),
        trim_float(write::stored_stars(target, stars, &existing))
    );

    let fail = |why: String| {
        println!("  Write  : FAILED - {why}");
        WriteStatus::Failed(Failure::Error, None)
    };

    let before = match integrity::snapshot(path) {
        Ok(s) => s,
        Err(e) => return fail(format!("could not examine the file before writing: {e}")),
    };
    if test {
        return simulate_write(path, dest, tags, target, &value, &before, notes);
    }
    if let Some(dest) = dest {
        return write_to_destination(path, dest, tags, target, &value, &before, notes);
    }

    let backup = match backup_copy(path) {
        Ok(b) => b,
        Err(e) => {
            return fail(format!(
                "could not back up the original, nothing written: {e}"
            ));
        }
    };

    if let Err(e) = write::write_rating(path, tags, target, &value) {
        println!("  Write  : FAILED - {e}");
        let kept = restore(path, &backup, &before);
        return WriteStatus::Failed(Failure::Error, kept);
    }

    if verify_and_report(&before, path, target, &value, notes) {
        let _ = fs::remove_file(&backup);
        WriteStatus::Written
    } else {
        let kept = restore(path, &backup, &before);
        WriteStatus::Failed(Failure::Integrity, kept)
    }
}

/// Test run (`-t`): do the write and integrity check on a throwaway copy in
/// the temp directory, so the outcome matches a real run as closely as
/// possible without changing the original or the destination.
fn simulate_write(
    path: &Path,
    dest: Option<&Path>,
    tags: &FileTags,
    target: Location,
    value: &str,
    before: &integrity::Snapshot,
    notes: &mut Notes,
) -> WriteStatus {
    let fail = |why: String| {
        println!("  Write  : would FAIL - {why}");
        WriteStatus::Failed(Failure::Error, None)
    };

    // Problems a real run would hit that a temporary copy can't reveal.
    match dest {
        Some(d) if same_file(path, d) => {
            return fail(format!(
                "the destination {} is the source file itself",
                d.display()
            ));
        }
        None if fs::metadata(path).is_ok_and(|m| m.permissions().readonly()) => {
            return fail("the file is read-only".to_string());
        }
        _ => {}
    }

    let tmp = match backup_copy(path) {
        Ok(t) => t,
        Err(e) => return fail(format!("could not make a test copy: {e}")),
    };
    let result = (|| {
        let mut perms = fs::metadata(&tmp)?.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&tmp, perms)?;
        write::write_rating(&tmp, tags, target, value)
    })();
    let status = match result {
        Err(e) => fail(e.to_string()),
        Ok(()) => {
            println!("  Test   : rating written to a temporary copy; your file was not changed");
            if verify_and_report(before, &tmp, target, value, notes) {
                if let Some(d) = dest {
                    println!(
                        "  Test   : would be saved to {}{}",
                        d.display(),
                        if d.exists() {
                            " (replacing the existing file)"
                        } else {
                            ""
                        }
                    );
                }
                WriteStatus::Written
            } else {
                WriteStatus::Failed(Failure::Integrity, None)
            }
        }
    };
    let _ = fs::remove_file(&tmp);
    status
}

/// Run the integrity check on `path` and print the results. True if it passed.
fn verify_and_report(
    before: &integrity::Snapshot,
    path: &Path,
    target: Location,
    value: &str,
    notes: &mut Notes,
) -> bool {
    let checks = integrity::verify(before, path, target, value);
    let passed = integrity::all_passed(&checks);
    if passed
        && checks
            .iter()
            .any(|c| matches!(c.outcome, Outcome::NotChecked(_)))
    {
        notes.audio_not_verified += 1;
    }
    println!(
        "  Integrity check: {}",
        if passed { "passed" } else { "FAILED" }
    );
    for c in &checks {
        match &c.outcome {
            Outcome::Pass => println!("    [ok]     {}", c.name),
            Outcome::Fail(why) => println!("    [FAILED] {}: {why}", c.name),
            Outcome::NotChecked(why) => println!("    [n/a]    {}: {why}", c.name),
        }
    }
    passed
}

/// Where a modified copy of `path` goes under the destination directory:
/// the same path relative to the source directory it was found in (the
/// most specific one, if several contain it), or just the file name for a
/// single source file.
fn destination(source: &Source, dest_dir: &Path, path: &Path) -> PathBuf {
    let relative = match source {
        Source::Dir(dirs) => dirs
            .iter()
            .filter_map(|sd| path.strip_prefix(sd).ok())
            .min_by_key(|rel| rel.components().count()),
        Source::File(_) => None,
    };
    match relative {
        Some(rel) => dest_dir.join(rel),
        None => dest_dir.join(path.file_name().unwrap_or_default()),
    }
}

/// True if both paths exist and refer to the same file or directory.
fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Write the converted rating into a copy of `path` saved at `dest`.
///
/// The copy is built under a temporary name next to `dest` and only renamed
/// into place once it passes the integrity check, so a failure never leaves
/// a damaged or half-written file (or clobbers an existing one) at `dest`.
fn write_to_destination(
    path: &Path,
    dest: &Path,
    tags: &FileTags,
    target: Location,
    value: &str,
    before: &integrity::Snapshot,
    notes: &mut Notes,
) -> WriteStatus {
    let fail = |why: String| {
        println!("  Write  : FAILED - {why}; the original was not changed");
        WriteStatus::Failed(Failure::Error, None)
    };

    if same_file(path, dest) {
        return fail(format!(
            "the destination {} is the source file itself",
            dest.display()
        ));
    }
    let parent = dest.parent().unwrap_or(Path::new("."));
    if let Err(e) = fs::create_dir_all(parent) {
        return fail(format!("cannot create {}: {e}", parent.display()));
    }
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // Keep the real name as the suffix so the extension is unchanged.
    let tmp = parent.join(format!(".arm-partial-{name}"));
    let discard = |why: String| {
        let _ = fs::remove_file(&tmp);
        fail(why)
    };

    let original_perms = match fs::metadata(path) {
        Ok(m) => m.permissions(),
        Err(e) => return fail(format!("cannot read {}: {e}", path.display())),
    };
    if let Err(e) = fs::copy(path, &tmp) {
        return discard(format!("cannot copy to {}: {e}", parent.display()));
    }
    // A read-only original gives a read-only copy; it must be writable to edit.
    let mut writable = original_perms.clone();
    #[allow(clippy::permissions_set_readonly_false)]
    writable.set_readonly(false);
    if let Err(e) = fs::set_permissions(&tmp, writable) {
        return discard(format!("cannot make the copy writable: {e}"));
    }

    if let Err(e) = write::write_rating(&tmp, tags, target, value) {
        return discard(e.to_string());
    }
    if !verify_and_report(before, &tmp, target, value, notes) {
        let _ = fs::remove_file(&tmp);
        println!(
            "  The modified copy was discarded; nothing was saved and the original was not changed."
        );
        return WriteStatus::Failed(Failure::Integrity, None);
    }

    let replaced = dest.exists();
    let _ = fs::set_permissions(&tmp, original_perms);
    if let Err(e) = fs::rename(&tmp, dest) {
        return discard(format!("cannot save {}: {e}", dest.display()));
    }
    println!(
        "  Saved  : {}{}",
        dest.display(),
        if replaced {
            " (replaced existing file)"
        } else {
            ""
        }
    );
    WriteStatus::Written
}

/// Byte-for-byte comparison of two files.
fn files_identical(a: &Path, b: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    if fs::metadata(a)?.len() != fs::metadata(b)?.len() {
        return Ok(false);
    }
    let (mut fa, mut fb) = (
        std::io::BufReader::new(fs::File::open(a)?),
        std::io::BufReader::new(fs::File::open(b)?),
    );
    let (mut ba, mut bb) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let n = fa.read(&mut ba)?;
        if n == 0 {
            return Ok(true);
        }
        fb.read_exact(&mut bb[..n])?;
        if ba[..n] != bb[..n] {
            return Ok(false);
        }
    }
}

/// Copy the file to the temp directory so it can be restored.
fn backup_copy(path: &Path) -> std::io::Result<PathBuf> {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let backup = std::env::temp_dir().join(format!(
        "arm-backup-{}-{}-{name}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::copy(path, &backup)?;
    Ok(backup)
}

/// Put the backup back and confirm the file matches its pre-write snapshot.
/// The backup is kept, and its path returned, if that can't be confirmed.
fn restore(path: &Path, backup: &Path, before: &integrity::Snapshot) -> Option<PathBuf> {
    if files_identical(path, backup).unwrap_or(false) {
        println!("  The original file was not modified.");
        let _ = fs::remove_file(backup);
        return None;
    }
    if let Err(e) = fs::copy(backup, path) {
        println!(
            "  WARNING: could not restore the original ({e}); it is saved at {}",
            backup.display()
        );
        return Some(backup.to_path_buf());
    }
    match integrity::snapshot(path) {
        Ok(now) if now.audio == before.audio && now.metadata == before.metadata => {
            println!("  Original file restored from backup.");
            let _ = fs::remove_file(backup);
            None
        }
        _ => {
            println!(
                "  WARNING: the restored file could not be verified; the original is saved at {}",
                backup.display()
            );
            Some(backup.to_path_buf())
        }
    }
}

fn resolve_files(source: &Source) -> Result<Vec<PathBuf>, String> {
    match source {
        Source::File(path) => {
            if path.is_file() {
                Ok(vec![path.clone()])
            } else {
                Err(format!(
                    "source file '{}' does not exist or is not a file",
                    path.display()
                ))
            }
        }
        Source::Dir(dirs) => {
            // Check every directory before scanning any, so a typo in the
            // last one is reported straight away.
            if let Some(dir) = dirs.iter().find(|d| !d.is_dir()) {
                return Err(format!(
                    "source directory '{}' does not exist or is not a directory",
                    dir.display()
                ));
            }
            let mut files = Vec::new();
            for dir in dirs {
                files.extend(
                    scan::collect_audio_files(dir, &mut |p, e| {
                        eprintln!("warning: skipping '{}': {e}", p.display())
                    })
                    .map_err(|e| format!("cannot read directory '{}': {e}", dir.display()))?,
                );
            }
            // Directories may overlap (the same one twice, or one inside
            // another); process each file once, keeping the first. Only the
            // containing folder is canonicalised, so two symlinks to one
            // file are still processed separately, as with a single -sd.
            let mut seen = std::collections::HashSet::new();
            files.retain(|f| {
                let key = match (f.parent().map(fs::canonicalize), f.file_name()) {
                    (Some(Ok(parent)), Some(name)) => parent.join(name),
                    _ => f.clone(),
                };
                seen.insert(key)
            });
            Ok(files)
        }
    }
}

/// Print every known rating location, one per line, with its `-sr` number.
fn print_locations() {
    println!("Known rating locations (use the number with -sr):");
    for loc in ALL_LOCATIONS {
        println!("{:>4}  {}", loc.number(), loc.describe());
    }
}

/// Print the known rating locations for one audio format, keeping their
/// global numbers, and mark those `-w` can't write in that format.
fn print_format_locations(format: &ListFormat) {
    println!(
        "Known rating locations in .{} files ({:?} format; use the number with -sr):",
        format.ext, format.file_type
    );
    let mut read_only = false;
    for loc in rating::locations_for(format.file_type) {
        let writable = write::is_writable_location(loc)
            && write::unsupported_reason(format.file_type, loc).is_none();
        read_only |= !writable;
        let mark = if writable { "" } else { "  [read only]" };
        println!("{:>4}  {}{mark}", loc.number(), loc.describe());
    }
    if read_only {
        println!("[read only]: checked by -c, -cd and -sr, but can't be the target of -w");
    }
}

fn print_report(path: &Path, findings: &[RatingFinding], only: Option<Location>) {
    println!("{}", path.display());
    if findings.is_empty() {
        match only {
            Some(loc) => println!("  No rating found in {}.", loc.name()),
            None => println!("  No rating found."),
        }
        return;
    }
    for f in findings {
        println!("  {}", f.location);
        let stars = match f.stars {
            Some(0.0) => "unrated (0)".to_string(),
            Some(s) => format!("{} ({}/5)", star_bar(s), trim_float(s)),
            None => "could not interpret value".to_string(),
        };
        println!("    Rating : {stars}  [raw value: {}]", f.raw);
        let players = if f.players.is_empty() {
            "unknown".to_string()
        } else {
            f.players.join(", ")
        };
        println!("    Likely set by: {players}");
    }
}

/// ASCII star bar, e.g. "***--" for 3/5, rounded to the nearest whole star.
fn star_bar(stars: f32) -> String {
    let filled = stars.round().clamp(0.0, 5.0) as usize;
    format!("{}{}", "*".repeat(filled), "-".repeat(5 - filled))
}

fn trim_float(v: f32) -> String {
    let s = format!("{v:.1}");
    s.strip_suffix(".0").map(str::to_string).unwrap_or(s)
}
