//! End-to-end tests: tag silent fixture files the way various players do,
//! then run the `arm` binary against them and inspect its output.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use lofty::TextEncoding;
use lofty::config::WriteOptions;
use lofty::id3::v2::{ExtendedTextFrame, Frame, Id3v2Tag, PopularimeterFrame};
use lofty::mp4::{Atom, AtomData, AtomIdent, Ilst};
use lofty::ogg::tag::VorbisComments;
use lofty::tag::TagExt;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// A fresh, empty working directory unique to this test.
fn work_dir(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn copy_fixture(fixture_name: &str, dest_dir: &Path, dest_name: &str) -> PathBuf {
    let dest = dest_dir.join(dest_name);
    fs::copy(fixture(fixture_name), &dest).unwrap();
    dest
}

fn arm(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_arm"))
        .args(args)
        .output()
        .unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn mp3_popm_frames_identify_players() {
    let dir = work_dir("mp3_popm");
    let path = copy_fixture("silence.mp3", &dir, "song.mp3");

    let mut tag = Id3v2Tag::new();
    tag.insert(Frame::Popularimeter(PopularimeterFrame::new(
        "no@email", 196, 3,
    )));
    tag.insert(Frame::Popularimeter(PopularimeterFrame::new(
        "Windows Media Player 9 Series",
        255,
        0,
    )));
    tag.insert(Frame::UserText(ExtendedTextFrame::new(
        TextEncoding::UTF8,
        "FMPS_Rating",
        "0.6",
    )));
    tag.save_to_path(&path, WriteOptions::default()).unwrap();

    let out = arm(&["-sf", path.to_str().unwrap(), "-c"]);
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("identifier \"no@email\""), "{text}");
    assert!(text.contains("****- (4/5)  [raw value: 196]"), "{text}");
    assert!(text.contains("Likely set by: MediaMonkey\n"), "{text}");
    assert!(text.contains("***** (5/5)  [raw value: 255]"), "{text}");
    assert!(text.contains("Windows Media Player, "), "{text}");
    assert!(text.contains("TXXX:FMPS_Rating"), "{text}");
    assert!(text.contains("***-- (3/5)"), "{text}");
    assert!(text.contains("Clementine, Strawberry, Amarok"), "{text}");
}

#[test]
fn flac_vorbis_rating_scale_hints_player() {
    let dir = work_dir("flac_vorbis");
    let path = copy_fixture("silence.flac", &dir, "song.flac");

    let mut tag = VorbisComments::default();
    tag.push("RATING".into(), "80".into());
    tag.save_to_path(&path, WriteOptions::default()).unwrap();

    let text = stdout(&arm(&["-c", "-sf", path.to_str().unwrap()]));
    assert!(text.contains("Vorbis comment RATING"), "{text}");
    assert!(text.contains("(4/5)  [raw value: 80]"), "{text}");
    assert!(text.contains("MusicBee, MediaMonkey"), "{text}");
}

#[test]
fn ogg_quodlibet_rating() {
    let dir = work_dir("ogg_ql");
    let path = copy_fixture("silence.ogg", &dir, "song.ogg");

    let mut tag = VorbisComments::default();
    tag.push("RATING:quodlibet@lists.sacredchao.net".into(), "0.5".into());
    tag.save_to_path(&path, WriteOptions::default()).unwrap();

    let text = stdout(&arm(&["-sf", path.to_str().unwrap(), "-c"]));
    assert!(text.contains("(2.5/5)"), "{text}");
    assert!(text.contains("Quod Libet / Ex Falso"), "{text}");
}

#[test]
fn m4a_rate_atom() {
    let dir = work_dir("m4a_rate");
    let path = copy_fixture("silence.m4a", &dir, "song.m4a");

    let mut tag = Ilst::default();
    tag.insert(Atom::new(
        AtomIdent::Fourcc(*b"rate"),
        AtomData::UTF8("60".into()),
    ));
    tag.save_to_path(&path, WriteOptions::default()).unwrap();

    let text = stdout(&arm(&["-sf", path.to_str().unwrap(), "-c"]));
    assert!(text.contains("MP4 atom 'rate'"), "{text}");
    assert!(text.contains("(3/5)"), "{text}");
    assert!(text.contains("MediaMonkey, MusicBee"), "{text}");
}

#[test]
fn directory_scan_reports_summary() {
    let dir = work_dir("dir_scan");
    let rated = copy_fixture("silence.flac", &dir, "rated.flac");
    fs::create_dir(dir.join("sub")).unwrap();
    copy_fixture("silence.mp3", &dir.join("sub"), "unrated.mp3");
    fs::write(dir.join("notes.txt"), "not audio").unwrap();
    fs::write(dir.join("broken.mp3"), "not really an mp3").unwrap();

    let mut tag = VorbisComments::default();
    tag.push("RATING".into(), "5".into());
    tag.save_to_path(&rated, WriteOptions::default()).unwrap();

    let out = arm(&["-sd", dir.to_str().unwrap(), "-c"]);
    let text = stdout(&out);
    assert!(!text.contains("notes.txt"), "{text}");
    assert!(text.contains("No rating found."), "{text}");
    assert!(text.contains("foobar2000, Mp3tag"), "{text}");
    let summary = &text[text.find("\nSummary\n").expect("summary printed")..];
    assert!(
        summary.contains("  Files processed            3\n"),
        "{summary}"
    );
    assert!(
        summary.contains("  Could not be read          1\n"),
        "{summary}"
    );
    assert!(
        summary.contains("  With a rating              1\n"),
        "{summary}"
    );
    assert!(
        summary.contains("  Without a rating           1\n"),
        "{summary}"
    );
    assert!(
        summary.contains("  Exit code                  1  (finished with errors)"),
        "{summary}"
    );
    // -c only: no write lines.
    assert!(!summary.contains("Ratings written"), "{summary}");
    // A file that failed to parse makes the run exit non-zero.
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn several_source_directories() {
    let dir = work_dir("multi_sd");
    let a = dir.join("a");
    let b = dir.join("b");
    fs::create_dir_all(a.join("sub")).unwrap();
    fs::create_dir_all(&b).unwrap();
    for path in [
        copy_fixture("silence.flac", &a.join("sub"), "one.flac"),
        copy_fixture("silence.flac", &b, "two.flac"),
    ] {
        let mut vc = VorbisComments::default();
        vc.push("RATING".into(), "80".into());
        vc.save_to_path(&path, WriteOptions::default()).unwrap();
    }
    let (a_s, b_s) = (a.to_str().unwrap(), b.to_str().unwrap());

    let text = stdout(&arm(&["-sd", &format!("{a_s};{b_s}"), "-c"]));
    assert!(text.contains("one.flac"), "{text}");
    assert!(text.contains("two.flac"), "{text}");
    assert!(text.contains("  Files processed            2\n"), "{text}");

    // Overlapping directories process each file once.
    let sub = a.join("sub");
    let text = stdout(&arm(&[
        "-sd",
        &format!("{a_s};{};{a_s};", sub.to_str().unwrap()),
        "-c",
    ]));
    assert!(text.contains("  Files processed            1\n"), "{text}");

    // A missing directory anywhere in the list is an error.
    let missing = dir.join("missing");
    let out = arm(&["-sd", &format!("{a_s};{}", missing.to_str().unwrap()), "-c"]);
    assert_eq!(out.status.code(), Some(1));

    // With -dd, each file keeps its path relative to its own source folder.
    let out_dir = dir.join("out");
    let text = stdout(&arm(&[
        "-sd",
        &format!("{a_s};{b_s}"),
        "-w",
        "flac:6",
        "-dd",
        out_dir.to_str().unwrap(),
        "-t",
    ]));
    for expected in [out_dir.join("sub").join("one.flac"), out_dir.join("two.flac")] {
        assert!(
            text.contains(&expected.display().to_string()),
            "{expected:?} missing from: {text}"
        );
    }
    // The destination can't be any of the source directories.
    assert_eq!(
        arm(&["-sd", &format!("{a_s};{b_s}"), "-w", "flac:6", "-dd", b_s])
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn usage_errors() {
    assert_eq!(arm(&[]).status.code(), Some(2));
    assert_eq!(arm(&["-sf", "a", "-sd", "b", "-c"]).status.code(), Some(2));
    // A source with no action is also a usage error.
    assert_eq!(arm(&["-sf", "a"]).status.code(), Some(2));
    assert_eq!(arm(&["-h"]).status.code(), Some(0));
}

#[test]
fn missing_source_file() {
    let out = arm(&["-sf", "/definitely/not/here.mp3", "-c"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("does not exist"));
}

#[test]
fn m4a_multiple_rate_values_all_listed() {
    let dir = work_dir("m4a_multi");
    let path = copy_fixture("silence.m4a", &dir, "song.m4a");

    // Inserting the same atom twice makes lofty hold both values in one atom.
    let mut tag = Ilst::default();
    tag.insert(Atom::new(
        AtomIdent::Fourcc(*b"rate"),
        AtomData::UTF8("60".into()),
    ));
    tag.insert(Atom::new(
        AtomIdent::Fourcc(*b"rate"),
        AtomData::UTF8("100".into()),
    ));
    tag.save_to_path(&path, WriteOptions::default()).unwrap();

    let text = stdout(&arm(&["-sf", path.to_str().unwrap(), "-c"]));
    assert!(text.contains("MP4 atom 'rate' [value 1/2]"), "{text}");
    assert!(text.contains("MP4 atom 'rate' [value 2/2]"), "{text}");
    assert!(text.contains("(3/5)  [raw value: 60]"), "{text}");
    assert!(text.contains("(5/5)  [raw value: 100]"), "{text}");
}

#[test]
fn flac_repeated_rating_fields_all_listed() {
    let dir = work_dir("flac_multi");
    let path = copy_fixture("silence.flac", &dir, "song.flac");

    let mut tag = VorbisComments::default();
    tag.push("RATING".into(), "4".into());
    tag.push("RATING".into(), "60".into());
    tag.push("FMPS_RATING".into(), "1.0".into());
    tag.save_to_path(&path, WriteOptions::default()).unwrap();

    let text = stdout(&arm(&["-sf", path.to_str().unwrap(), "-c"]));
    assert_eq!(text.matches("Rating :").count(), 3, "{text}");
    assert!(text.contains("[raw value: 4]"), "{text}");
    assert!(text.contains("[raw value: 60]"), "{text}");
    assert!(text.contains("[raw value: 1.0]"), "{text}");
}

#[test]
fn mp3_multi_value_txxx_all_listed() {
    let dir = work_dir("mp3_multi_txxx");
    let path = copy_fixture("silence.mp3", &dir, "song.mp3");

    let mut tag = Id3v2Tag::new();
    tag.insert(Frame::UserText(ExtendedTextFrame::new(
        TextEncoding::UTF8,
        "RATING",
        "3\u{0}80",
    )));
    tag.save_to_path(&path, WriteOptions::default()).unwrap();

    let text = stdout(&arm(&["-sf", path.to_str().unwrap(), "-c"]));
    assert!(text.contains("TXXX:RATING [value 1/2]"), "{text}");
    assert!(text.contains("TXXX:RATING [value 2/2]"), "{text}");
    assert!(text.contains("[raw value: 3]"), "{text}");
    assert!(text.contains("[raw value: 80]"), "{text}");
}

#[test]
fn list_locations_alone() {
    let out = arm(&["-l"]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.contains("   1  ID3v2 POPM frame"), "{text}");
    assert!(text.contains("   6  Vorbis comment FMPS_RATING"), "{text}");
    assert!(text.contains("  14  MP4 'rate' atom"), "{text}");
}

#[test]
fn list_locations_for_format() {
    let out = arm(&["-lf", "flac"]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.contains("Known rating locations in .flac files"), "{text}");
    assert!(text.contains("   6  Vorbis comment FMPS_RATING"), "{text}");
    // Location 9 has no fixed field name, so -w can't target it.
    assert!(text.contains("   9  Vorbis comment <other field"), "{text}");
    assert!(
        text.lines()
            .any(|l| l.starts_with("   9 ") && l.ends_with("[read only]")),
        "{text}"
    );
    assert!(!text.contains("APE item"), "{text}");
    assert!(!text.contains("MP4"), "{text}");

    let text = stdout(&arm(&["-lf", ".MP3"]));
    assert!(text.contains("   1  ID3v2 POPM frame"), "{text}");
    assert!(text.contains("  12  APE item RATING"), "{text}");
    assert!(!text.contains("Vorbis comment"), "{text}");

    // Printed before the report when combined with an action.
    let dir = work_dir("lf_combined");
    let path = copy_fixture("silence.flac", &dir, "song.flac");
    let text = stdout(&arm(&["-sf", path.to_str().unwrap(), "-c", "-lf", "flac"]));
    let list_at = text.find("Known rating locations in .flac").unwrap();
    let report_at = text.find("song.flac").unwrap();
    assert!(list_at < report_at, "{text}");

    assert_eq!(arm(&["-lf", "jpg"]).status.code(), Some(2));
    assert_eq!(arm(&["-lf"]).status.code(), Some(2));
}

#[test]
fn source_rating_limits_to_one_location() {
    let dir = work_dir("flac_sr");
    let path = copy_fixture("silence.flac", &dir, "song.flac");

    let mut tag = VorbisComments::default();
    tag.push("RATING".into(), "100".into());
    tag.push("FMPS_RATING".into(), "0.4".into());
    tag.save_to_path(&path, WriteOptions::default()).unwrap();
    let p = path.to_str().unwrap();

    // 6 = Vorbis comment FMPS_RATING
    let text = stdout(&arm(&["-sf", p, "-c", "-sr", "6"]));
    assert!(text.contains("Only using rating location 6"), "{text}");
    assert_eq!(text.matches("Rating :").count(), 1, "{text}");
    assert!(text.contains("[raw value: 0.4]"), "{text}");
    assert!(!text.contains("[raw value: 100]"), "{text}");

    // 1 = ID3v2 POPM, which this file doesn't have
    let text = stdout(&arm(&["-sf", p, "-c", "-sr", "1"]));
    assert!(text.contains("No rating found in ID3v2 POPM frame."), "{text}");

    // -l combined with -c prints the list first, then the report.
    let text = stdout(&arm(&["-l", "-sf", p, "-c"]));
    let list_at = text.find("Known rating locations").unwrap();
    let report_at = text.find("song.flac").unwrap();
    assert!(list_at < report_at, "{text}");
    assert_eq!(text.matches("Rating :").count(), 2, "{text}");
}

#[test]
fn source_rating_usage_errors() {
    assert_eq!(
        arm(&["-sf", "a", "-c", "-sr", "999"]).status.code(),
        Some(2)
    );
    assert_eq!(
        arm(&["-sf", "a", "-c", "-sr", "abc"]).status.code(),
        Some(2)
    );
    assert_eq!(arm(&["-l", "-sr", "1"]).status.code(), Some(2));
}

#[test]
fn write_converts_flac_rating_to_fmps() {
    let dir = work_dir("w_flac");
    let path = copy_fixture("silence.flac", &dir, "song.flac");
    let mut tag = VorbisComments::default();
    tag.push("RATING".into(), "80".into());
    tag.push("TITLE".into(), "Kept".into());
    tag.save_to_path(&path, WriteOptions::default()).unwrap();
    let p = path.to_str().unwrap();

    let out = arm(&["-sf", p, "-w", "flac:6"]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(
        text.contains("4/5 from Vorbis comment RATING -> Vorbis comment FMPS_RATING as 4/5 (raw value: 0.8)"),
        "{text}"
    );
    assert!(text.contains("Integrity check: passed"), "{text}");
    assert!(
        text.contains("[ok]     audio data unchanged (FLAC frames"),
        "{text}"
    );

    let text = stdout(&arm(&["-sf", p, "-c"]));
    assert!(text.contains("FMPS_RATING"), "{text}");
    assert!(text.contains("[raw value: 0.8]"), "{text}");
    assert!(text.contains("[raw value: 80]"), "{text}");

    // Running again (with the original bare-number form) finds nothing to do.
    let text = stdout(&arm(&["-sf", p, "-w", "6"]));
    assert!(
        text.contains("Vorbis comment FMPS_RATING already holds 4/5 (raw value: 0.8); nothing written"),
        "{text}"
    );
}

#[test]
fn write_mp3_popm_from_fmps_keeps_id3v23() {
    let dir = work_dir("w_mp3");
    let path = copy_fixture("silence.mp3", &dir, "song.mp3");
    let mut tag = Id3v2Tag::new();
    tag.insert(Frame::UserText(ExtendedTextFrame::new(
        TextEncoding::Latin1,
        "FMPS_Rating",
        "0.6",
    )));
    tag.save_to_path(&path, WriteOptions::default().use_id3v23(true))
        .unwrap();
    let p = path.to_str().unwrap();

    let text = stdout(&arm(&["-sf", p, "-w", "mp3:1"]));
    assert!(
        text.contains("3/5 from ID3v2 TXXX:FMPS_Rating -> ID3v2 POPM frame as 3/5 (raw value: 128)"),
        "{text}"
    );
    assert!(text.contains("Integrity check: passed"), "{text}");
    assert!(
        text.contains("[ok]     audio data unchanged (MPEG frames"),
        "{text}"
    );

    let text = stdout(&arm(&["-sf", p, "-c", "-sr", "1"]));
    assert!(
        text.contains("identifier \"Windows Media Player 9 Series\""),
        "{text}"
    );
    assert!(text.contains("[raw value: 128]"), "{text}");
    // ID3v2 major version byte is still 3.
    assert_eq!(&fs::read(&path).unwrap()[..4], b"ID3\x03");
}

#[test]
fn write_m4a_and_ogg() {
    let dir = work_dir("w_m4a_ogg");

    let m4a = copy_fixture("silence.m4a", &dir, "song.m4a");
    let mut ilst = Ilst::default();
    ilst.insert(Atom::new(
        AtomIdent::Fourcc(*b"rate"),
        AtomData::UTF8("100".into()),
    ));
    ilst.save_to_path(&m4a, WriteOptions::default()).unwrap();
    // 15 = MP4 freeform FMPS_RATING
    let text = stdout(&arm(&["-sf", m4a.to_str().unwrap(), "-w", "m4a:15"]));
    assert!(text.contains("-> MP4 freeform atom ----:<mean>:FMPS_RATING as 5/5 (raw value: 1.0)"), "{text}");
    assert!(text.contains("Integrity check: passed"), "{text}");
    assert!(
        text.contains("[ok]     audio data unchanged (MP4 media data"),
        "{text}"
    );

    let ogg = copy_fixture("silence.ogg", &dir, "song.ogg");
    let mut vc = VorbisComments::default();
    vc.push("FMPS_RATING".into(), "0.4".into());
    vc.save_to_path(&ogg, WriteOptions::default()).unwrap();
    // 8 = Vorbis comment RATING (written on the 0-100 scale)
    let text = stdout(&arm(&["-sf", ogg.to_str().unwrap(), "-w", "ogg:8"]));
    assert!(
        text.contains("2/5 from Vorbis comment FMPS_RATING -> Vorbis comment RATING as 2/5 (raw value: 40)"),
        "{text}"
    );
    assert!(text.contains("Integrity check: passed"), "{text}");
    assert!(
        text.contains("[ok]     audio data unchanged (Ogg Vorbis"),
        "{text}"
    );
}

#[test]
fn write_skips_unsupported_conflicting_and_unrated() {
    let dir = work_dir("w_skip");
    let mp3 = copy_fixture("silence.mp3", &dir, "a.mp3");
    let mut tag = Id3v2Tag::new();
    tag.insert(Frame::Popularimeter(PopularimeterFrame::new(
        "no@email", 196, 0,
    )));
    tag.insert(Frame::UserText(ExtendedTextFrame::new(
        TextEncoding::Latin1,
        "FMPS_Rating",
        "0.2",
    )));
    tag.save_to_path(&mp3, WriteOptions::default()).unwrap();
    let flac = copy_fixture("silence.flac", &dir, "b.flac");
    copy_fixture("silence.flac", &dir, "c.flac");

    // MP3 can't hold Vorbis comments, which is caught before any file is read.
    let out = arm(&["-sf", mp3.to_str().unwrap(), "-w", "mp3:6"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{err}");
    assert!(
        err.contains("-w can't write .mp3 files to location 6"),
        "{err}"
    );
    assert!(err.contains("Mpeg files can't store Vorbis comment tags"), "{err}");
    // A bare location isn't tied to an extension, so the file is skipped instead.
    let out = arm(&["-sf", mp3.to_str().unwrap(), "-w", "6"]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(
        text.contains("skipped - Mpeg files can't store Vorbis comment tags"),
        "{text}"
    );

    // POPM says 4 stars, FMPS says 1: -sr picks the FMPS one.
    let text = stdout(&arm(&["-sf", mp3.to_str().unwrap(), "-w", "mp3:4", "-sr", "2"]));
    assert!(!text.contains("Note"), "{text}");
    assert!(text.contains("-> ID3v2 TXXX:RATING as 1/5 (raw value: 20)"), "{text}");
    assert!(text.contains("Integrity check: passed"), "{text}");
    // Without -sr the first one found (POPM) is used, and that is logged.
    let text = stdout(&arm(&["-sf", mp3.to_str().unwrap(), "-w", "mp3:4"]));
    assert!(
        text.contains(
            "Note   : ratings disagree; using the first one found \
             (ID3v2 POPM (identifier \"no@email\") = 4/5) and ignoring \
             ID3v2 TXXX:FMPS_Rating = 1/5. Use -sr to choose a different one."
        ),
        "{text}"
    );
    assert!(text.contains("4/5 from ID3v2 POPM"), "{text}");
    assert!(text.contains("-> ID3v2 TXXX:RATING as 4/5 (raw value: 80)"), "{text}");
    assert!(text.contains("Integrity check: passed"), "{text}");

    let mut vc = VorbisComments::default();
    vc.push("RATING".into(), "0".into());
    vc.save_to_path(&flac, WriteOptions::default()).unwrap();
    // Only .flac files get a location, so the .mp3 file is skipped.
    let out = arm(&["-sd", dir.to_str().unwrap(), "-w", "flac:6"]);
    let text = stdout(&out);
    assert!(
        text.contains("skipped - -w gives no location for .mp3 files"),
        "{text}"
    );
    assert!(text.contains("source rating is 0 (unrated)"), "{text}");
    assert!(text.contains("skipped - no rating to convert"), "{text}");
    let summary = &text[text.find("\nSummary\n").expect("summary printed")..];
    assert!(
        summary.contains(
            "  Ratings written            0  (integrity check passed; originals updated in place)"
        ),
        "{summary}"
    );
    assert!(
        summary.contains("  Already up to date         0\n"),
        "{summary}"
    );
    assert!(
        summary.contains("  Skipped                    3\n"),
        "{summary}"
    );
    assert!(
        summary.contains("      source rating is 0 (unrated)                     1\n"),
        "{summary}"
    );
    assert!(
        summary.contains("      -w gives no location for .mp3 files              1\n"),
        "{summary}"
    );
    assert!(
        summary.contains("      no rating to convert                             1\n"),
        "{summary}"
    );
    assert!(
        summary.contains("  Failed                     0\n"),
        "{summary}"
    );
    assert!(
        summary.contains("  Exit code                  0  (success)"),
        "{summary}"
    );
    assert_eq!(out.status.code(), Some(0));
}

#[test]
fn write_several_formats_in_one_pass() {
    let dir = work_dir("w_multi");
    let mp3 = copy_fixture("silence.mp3", &dir, "a.mp3");
    let mut tag = Id3v2Tag::new();
    tag.insert(Frame::Popularimeter(PopularimeterFrame::new(
        "no@email", 196, 0,
    )));
    tag.save_to_path(&mp3, WriteOptions::default()).unwrap();
    let flac = copy_fixture("silence.flac", &dir, "b.flac");
    let mut vc = VorbisComments::default();
    vc.push("RATING".into(), "80".into());
    vc.save_to_path(&flac, WriteOptions::default()).unwrap();
    copy_fixture("silence.ogg", &dir, "c.ogg");

    // 2 = ID3v2 TXXX:FMPS_RATING, 6 = Vorbis comment FMPS_RATING
    let out = arm(&["-sd", dir.to_str().unwrap(), "-w", "mp3:2,FLAC:6"]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.contains("  .mp3 files: location 2: ID3v2 TXXX:FMPS_RATING"), "{text}");
    assert!(text.contains("  .flac files: location 6: Vorbis comment FMPS_RATING"), "{text}");
    assert!(text.contains("-> ID3v2 TXXX:FMPS_RATING as 4/5 (raw value: 0.8)"), "{text}");
    assert!(text.contains("-> Vorbis comment FMPS_RATING as 4/5 (raw value: 0.8)"), "{text}");
    assert!(
        text.contains("skipped - -w gives no location for .ogg files"),
        "{text}"
    );
    assert!(text.contains("  Ratings written            2  "), "{text}");
    assert!(text.contains("  Skipped                    1\n"), "{text}");
    assert!(text.contains("  other files: skipped"), "{text}");

    let text = stdout(&arm(&["-sf", mp3.to_str().unwrap(), "-c", "-sr", "2"]));
    assert!(text.contains("[raw value: 0.8]"), "{text}");
    let text = stdout(&arm(&["-sf", flac.to_str().unwrap(), "-c", "-sr", "6"]));
    assert!(text.contains("[raw value: 0.8]"), "{text}");

    // A bare number covers the other extensions: 8 = Vorbis comment RATING.
    let out = arm(&["-sd", dir.to_str().unwrap(), "-w", "mp3:2,flac:6,8"]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.contains("  other files: location 8: Vorbis comment RATING"), "{text}");
    assert!(text.contains("skipped - no rating to convert"), "{text}");
    assert!(!text.contains("gives no location"), "{text}");

    // Bad -w values are usage errors.
    let d = dir.to_str().unwrap();
    for bad in ["mp3", "mp3:x", "jpg:1", "mp3:1,mp3:2", "ogg:14", "6,8", "9"] {
        assert_eq!(arm(&["-sd", d, "-w", bad]).status.code(), Some(2), "{bad}");
    }
}

#[test]
fn source_rating_per_extension() {
    let dir = work_dir("sr_multi");
    // POPM says 4 stars, TXXX:FMPS_Rating says 1.
    let mp3 = copy_fixture("silence.mp3", &dir, "a.mp3");
    let mut tag = Id3v2Tag::new();
    tag.insert(Frame::Popularimeter(PopularimeterFrame::new(
        "no@email", 196, 0,
    )));
    tag.insert(Frame::UserText(ExtendedTextFrame::new(
        TextEncoding::Latin1,
        "FMPS_Rating",
        "0.2",
    )));
    tag.save_to_path(&mp3, WriteOptions::default()).unwrap();
    // RATING says 4 stars, FMPS_RATING says 2.
    let flac = copy_fixture("silence.flac", &dir, "b.flac");
    let mut vc = VorbisComments::default();
    vc.push("RATING".into(), "80".into());
    vc.push("FMPS_RATING".into(), "0.4".into());
    vc.save_to_path(&flac, WriteOptions::default()).unwrap();
    let d = dir.to_str().unwrap();

    // 2 = ID3v2 TXXX:FMPS_RATING, 6 = Vorbis comment FMPS_RATING
    let out = arm(&["-sd", d, "-c", "-sr", "mp3:2,flac:6"]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.contains("Only using rating:"), "{text}");
    assert!(
        text.contains("  .mp3 files: location 2: ID3v2 TXXX:FMPS_RATING"),
        "{text}"
    );
    assert!(text.contains("  other files: every location"), "{text}");
    assert_eq!(text.matches("Rating :").count(), 2, "{text}");
    assert!(text.contains("[raw value: 0.2]"), "{text}");
    assert!(text.contains("[raw value: 0.4]"), "{text}");
    assert!(!text.contains("[raw value: 196]"), "{text}");
    assert!(!text.contains("[raw value: 80]"), "{text}");

    // Only .mp3 is restricted; .flac files show every rating.
    let text = stdout(&arm(&["-sd", d, "-c", "-sr", "mp3:2"]));
    assert_eq!(text.matches("Rating :").count(), 3, "{text}");

    // Each file converts the rating from its own -sr location, with no
    // "ratings disagree" note. 8 = Vorbis comment RATING, 4 = ID3v2 TXXX:RATING
    let out = arm(&["-sd", d, "-w", "mp3:4,flac:8", "-sr", "mp3:2,flac:6", "-t"]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(!text.contains("Note"), "{text}");
    assert!(text.contains("would write 1/5 from"), "{text}");
    assert!(text.contains("would write 2/5 from"), "{text}");

    // Bad -sr values are usage errors; mp3:6 because MP3 has no Vorbis comments.
    for bad in ["mp3", "mp3:x", "jpg:1", "mp3:1,mp3:2", "mp3:6", "1,2"] {
        assert_eq!(arm(&["-sd", d, "-c", "-sr", bad]).status.code(), Some(2), "{bad}");
    }
    // The same location for one extension in -sr and -w.
    assert_eq!(
        arm(&["-sd", d, "-w", "mp3:4,flac:8", "-sr", "flac:8"]).status.code(),
        Some(2)
    );
}

#[test]
fn write_with_check_and_list() {
    let dir = work_dir("w_combo");
    let path = copy_fixture("silence.flac", &dir, "song.flac");
    let mut vc = VorbisComments::default();
    vc.push("RATING".into(), "60".into());
    vc.save_to_path(&path, WriteOptions::default()).unwrap();

    let text = stdout(&arm(&[
        "-l",
        "-sf",
        path.to_str().unwrap(),
        "-c",
        "-w",
        "flac:6",
    ]));
    let list = text.find("Known rating locations").unwrap();
    let report = text.find("Vorbis comment RATING\n").unwrap();
    let write = text.find("Write  :").unwrap();
    assert!(list < report && report < write, "{text}");
}

#[test]
fn write_to_destination_dir_mirrors_structure() {
    let dir = work_dir("w_dd");
    let src = dir.join("src");
    let out = dir.join("out");
    fs::create_dir_all(src.join("Artist/Album")).unwrap();
    let rated = copy_fixture("silence.flac", &src.join("Artist/Album"), "01.flac");
    copy_fixture("silence.flac", &src, "unrated.flac");
    let mut vc = VorbisComments::default();
    vc.push("RATING".into(), "80".into());
    vc.save_to_path(&rated, WriteOptions::default()).unwrap();
    let original = fs::read(&rated).unwrap();

    let args = [
        "-sd",
        src.to_str().unwrap(),
        "-w",
        "flac:6",
        "-dd",
        out.to_str().unwrap(),
    ];
    let out_run = arm(&args);
    let text = stdout(&out_run);
    assert_eq!(out_run.status.code(), Some(0), "{text}");
    assert!(text.contains("originals are not changed"), "{text}");
    assert!(text.contains("Integrity check: passed"), "{text}");

    let saved = out.join("Artist").join("Album").join("01.flac");
    assert!(
        text.contains(&format!("Saved  : {}", saved.display())),
        "{text}"
    );
    // Original untouched; only the modified file is in the destination.
    assert_eq!(fs::read(&rated).unwrap(), original);
    assert!(!out.join("unrated.flac").exists());
    let names: Vec<_> = fs::read_dir(out.join("Artist/Album")).unwrap().collect();
    assert_eq!(names.len(), 1, "no temporary files left behind");

    let text = stdout(&arm(&["-sf", saved.to_str().unwrap(), "-c", "-sr", "6"]));
    assert!(text.contains("[raw value: 0.8]"), "{text}");

    // A second run leaves the earlier output alone...
    fs::write(&saved, "earlier output").unwrap();
    let text = stdout(&arm(&args));
    assert!(
        text.contains("01.flac already exists (use -dr to replace it)"),
        "{text}"
    );
    assert!(text.contains("  Ratings written            0  "), "{text}");
    assert!(
        text.contains("      destination file already exists (use -dr)        1\n"),
        "{text}"
    );
    assert_eq!(fs::read(&saved).unwrap(), b"earlier output");

    // ...unless -dr is given.
    let mut replace_args = args.to_vec();
    replace_args.push("-dr");
    let text = stdout(&arm(&replace_args));
    assert!(text.contains("(replaced existing file)"), "{text}");
    assert!(text.contains("Integrity check: passed"), "{text}");
    let text = stdout(&arm(&["-sf", saved.to_str().unwrap(), "-c", "-sr", "6"]));
    assert!(text.contains("[raw value: 0.8]"), "{text}");
}

#[test]
fn write_single_file_to_destination_dir() {
    let dir = work_dir("w_dd_file");
    let path = copy_fixture("silence.flac", &dir, "song.flac");
    let mut vc = VorbisComments::default();
    vc.push("FMPS_RATING".into(), "0.6".into());
    vc.save_to_path(&path, WriteOptions::default()).unwrap();
    let out = dir.join("converted");

    let text = stdout(&arm(&[
        "-sf",
        path.to_str().unwrap(),
        "-w",
        "flac:8",
        "-dd",
        out.to_str().unwrap(),
    ]));
    assert!(text.contains("Integrity check: passed"), "{text}");
    let text = stdout(&arm(&[
        "-sf",
        out.join("song.flac").to_str().unwrap(),
        "-c",
    ]));
    assert!(text.contains("Vorbis comment RATING\n"), "{text}");
    assert!(text.contains("[raw value: 60]"), "{text}");
    // The source still has only its FMPS rating.
    let text = stdout(&arm(&["-sf", path.to_str().unwrap(), "-c"]));
    assert!(!text.contains("Vorbis comment RATING\n"), "{text}");
}

#[test]
fn destination_dir_usage_errors() {
    let dir = work_dir("w_dd_err");
    let d = dir.to_str().unwrap();
    assert_eq!(arm(&["-sd", d, "-w", "flac:6", "-dd", d]).status.code(), Some(2));
    assert_eq!(arm(&["-sd", d, "-c", "-dd", "x"]).status.code(), Some(2));
    assert_eq!(arm(&["-sd", d, "-w", "flac:6", "-dr"]).status.code(), Some(2));
    let file = dir.join("not-a-dir");
    fs::write(&file, "x").unwrap();
    assert_eq!(
        arm(&["-sd", d, "-w", "flac:6", "-dd", file.to_str().unwrap()])
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn summary_for_single_file_write_with_notes() {
    let dir = work_dir("w_summary");
    let path = copy_fixture("silence.flac", &dir, "song.flac");
    let mut vc = VorbisComments::default();
    vc.push("RATING".into(), "80".into());
    vc.push("RATING:x@y".into(), "0.2".into());
    vc.save_to_path(&path, WriteOptions::default()).unwrap();

    let out = arm(&["-sf", path.to_str().unwrap(), "-c", "-w", "flac:6"]);
    let text = stdout(&out);
    let summary = &text[text.find("\nSummary\n").expect("summary printed")..];
    assert!(
        summary.contains("  Files processed            1\n"),
        "{summary}"
    );
    assert!(
        summary.contains("  With a rating              1\n"),
        "{summary}"
    );
    assert!(
        summary.contains(
            "  Ratings written            1  (integrity check passed; originals updated in place)"
        ),
        "{summary}"
    );
    assert!(
        summary.contains("  First rating used          1  (ratings disagreed"),
        "{summary}"
    );
    assert!(
        summary.contains("  Exit code                  0  (success)"),
        "{summary}"
    );
    assert_eq!(out.status.code(), Some(0));
}

/// Every file under `dir` with its contents, for before/after comparison.
fn tree(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let data = fs::read(&p).unwrap();
                out.push((p, data));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn test_run_changes_nothing_and_predicts_summary() {
    let dir = work_dir("w_test_run");
    let src = dir.join("src");
    fs::create_dir_all(src.join("A")).unwrap();
    let a = copy_fixture("silence.flac", &src.join("A"), "a.flac");
    let mut vc = VorbisComments::default();
    vc.push("RATING".into(), "80".into());
    vc.save_to_path(&a, WriteOptions::default()).unwrap();
    copy_fixture("silence.flac", &src, "unrated.flac");
    let out_dir = dir.join("out");

    // In place and with -dd: nothing on disk changes, no folders are created.
    let before = tree(&dir);
    let text = stdout(&arm(&["-sd", src.to_str().unwrap(), "-w", "flac:6", "-t"]));
    assert!(
        text.starts_with("TEST RUN: no files will be changed."),
        "{text}"
    );
    assert!(
        text.contains("Write  : would write 4/5 from Vorbis comment RATING -> Vorbis comment FMPS_RATING as 4/5 (raw value: 0.8)"),
        "{text}"
    );
    assert!(
        text.contains("Test   : rating written to a temporary copy"),
        "{text}"
    );
    assert!(text.contains("Integrity check: passed"), "{text}");
    assert!(
        text.contains("Summary (TEST RUN: no files were changed"),
        "{text}"
    );
    assert!(text.contains("  Would be written           1  (integrity check passed on test copies; originals would be updated)"), "{text}");
    assert!(text.contains("  Skipped                    1\n"), "{text}");

    let text = stdout(&arm(&[
        "-sd",
        src.to_str().unwrap(),
        "-w",
        "flac:6",
        "-dd",
        out_dir.to_str().unwrap(),
        "-t",
    ]));
    assert!(
        text.contains("Modified files would be saved under:"),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "would be saved to {}",
            out_dir.join("A").join("a.flac").display()
        )),
        "{text}"
    );
    assert_eq!(tree(&dir), before, "test run changed files");
    assert!(!out_dir.exists(), "test run created the destination");

    // The real run then does what the test run predicted.
    let text = stdout(&arm(&["-sd", src.to_str().unwrap(), "-w", "flac:6"]));
    assert!(text.contains("  Ratings written            1  "), "{text}");
    assert!(text.contains("  Skipped                    1\n"), "{text}");
}

#[test]
fn test_run_predicts_read_only_failure() {
    let dir = work_dir("w_test_ro");
    let path = copy_fixture("silence.flac", &dir, "ro.flac");
    let mut vc = VorbisComments::default();
    vc.push("RATING".into(), "60".into());
    vc.save_to_path(&path, WriteOptions::default()).unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&path, perms).unwrap();

    let out = arm(&["-sf", path.to_str().unwrap(), "-w", "flac:6", "-t"]);
    let text = stdout(&out);
    assert!(
        text.contains("would FAIL - the file is read-only"),
        "{text}"
    );
    assert!(text.contains("      the write would fail"), "{text}");
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn check_differ_lists_only_files_with_differing_ratings() {
    let dir = work_dir("cd_list");
    // Two ratings, both 4 stars on different scales: consistent.
    let same = copy_fixture("silence.flac", &dir, "same.flac");
    let mut vc = VorbisComments::default();
    vc.push("RATING".into(), "80".into());
    vc.push("FMPS_RATING".into(), "0.8".into());
    vc.save_to_path(&same, WriteOptions::default()).unwrap();
    // 5 stars vs 2 stars: differs.
    let differ = copy_fixture("silence.flac", &dir, "differ.flac");
    let mut vc = VorbisComments::default();
    vc.push("RATING".into(), "100".into());
    vc.push("FMPS_RATING".into(), "0.4".into());
    vc.save_to_path(&differ, WriteOptions::default()).unwrap();
    // A single rating, and no rating.
    let single = copy_fixture("silence.flac", &dir, "single.flac");
    let mut vc = VorbisComments::default();
    vc.push("RATING".into(), "60".into());
    vc.save_to_path(&single, WriteOptions::default()).unwrap();
    copy_fixture("silence.flac", &dir, "none.flac");

    let out = arm(&["-sd", dir.to_str().unwrap(), "-cd"]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.contains("differ.flac"), "{text}");
    assert!(!text.contains("same.flac"), "{text}");
    assert!(!text.contains("single.flac"), "{text}");
    assert!(!text.contains("none.flac"), "{text}");
    // The listed file shows every rating, like -c.
    assert!(
        text.contains("Vorbis comment RATING\n    Rating : ***** (5/5)  [raw value: 100]"),
        "{text}"
    );
    assert!(
        text.contains("Vorbis comment FMPS_RATING\n    Rating : **--- (2/5)  [raw value: 0.4]"),
        "{text}"
    );
    assert!(
        text.contains("Likely set by: Clementine, Strawberry, Amarok"),
        "{text}"
    );

    let summary = &text[text.find("\nSummary\n").expect("summary printed")..];
    assert!(
        summary.contains("  Differing ratings          1  (listed above)"),
        "{summary}"
    );
    assert!(
        summary.contains("  Consistent ratings         2\n"),
        "{summary}"
    );
    assert!(
        summary.contains("  Without a rating           1\n"),
        "{summary}"
    );

    // -sr narrows the comparison to one location, where these files agree.
    let text = stdout(&arm(&["-sd", dir.to_str().unwrap(), "-cd", "-sr", "8"]));
    assert!(!text.contains("differ.flac"), "{text}");
    assert!(text.contains("  Differing ratings          0\n"), "{text}");

    assert_eq!(
        arm(&["-sd", dir.to_str().unwrap(), "-c", "-cd"])
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn check_differ_runs_first_and_does_not_affect_writes() {
    // Two identical folders: one written with -w, the other with -cd -w.
    let base = work_dir("cd_with_w");
    let mut dirs = Vec::new();
    for name in ["plain", "with_cd"] {
        let d = base.join(name);
        fs::create_dir_all(&d).unwrap();
        let differ = copy_fixture("silence.flac", &d, "a_differ.flac");
        let mut vc = VorbisComments::default();
        vc.push("RATING".into(), "100".into());
        vc.push("RATING:x@y".into(), "0.4".into());
        vc.save_to_path(&differ, WriteOptions::default()).unwrap();
        let single = copy_fixture("silence.flac", &d, "b_single.flac");
        let mut vc = VorbisComments::default();
        vc.push("RATING".into(), "60".into());
        vc.save_to_path(&single, WriteOptions::default()).unwrap();
        dirs.push(d);
    }

    let plain = stdout(&arm(&["-sd", dirs[0].to_str().unwrap(), "-w", "flac:6"]));
    let with_cd = stdout(&arm(&["-sd", dirs[1].to_str().unwrap(), "-cd", "-w", "flac:6"]));

    // The -cd listing comes first, before any write output.
    let listing = with_cd.find("Files whose ratings differ:").unwrap();
    let listed = with_cd
        .find("a_differ.flac\n  Vorbis comment RATING\n")
        .unwrap();
    let first_write = with_cd.find("Write  :").unwrap();
    assert!(listing < listed && listed < first_write, "{with_cd}");
    assert!(
        !with_cd[..first_write].contains("b_single.flac"),
        "{with_cd}"
    );

    // The write part of the output and summary are identical to a plain -w run.
    let rows = |t: &str| -> Vec<String> {
        t.lines()
            .filter(|l| {
                l.contains("Write  :")
                    || l.contains("Note   :")
                    || l.starts_with("  Ratings written")
                    || l.starts_with("  Skipped")
                    || l.starts_with("  Failed")
                    || l.starts_with("  First rating used")
            })
            .map(|l| {
                l.replace(dirs[0].to_str().unwrap(), "")
                    .replace(dirs[1].to_str().unwrap(), "")
            })
            .collect()
    };
    assert_eq!(rows(&plain), rows(&with_cd));
    assert!(
        with_cd.contains("  Differing ratings          1  (listed above)"),
        "{with_cd}"
    );
    assert!(
        with_cd.contains("  Consistent ratings         1\n"),
        "{with_cd}"
    );

    // ...and so are the resulting files.
    for f in ["a_differ.flac", "b_single.flac"] {
        let a = stdout(&arm(&["-sf", dirs[0].join(f).to_str().unwrap(), "-c"]));
        let b = stdout(&arm(&["-sf", dirs[1].join(f).to_str().unwrap(), "-c"]));
        assert_eq!(
            a.replace(dirs[0].to_str().unwrap(), ""),
            b.replace(dirs[1].to_str().unwrap(), "")
        );
    }
}

#[test]
fn check_differ_ignores_zero_ratings() {
    let dir = work_dir("cd_zero");
    let mp3 = copy_fixture("silence.mp3", &dir, "zero.mp3");
    let mut tag = Id3v2Tag::new();
    // An unrated (0) POPM next to a real 4-star rating: not a difference.
    tag.insert(Frame::Popularimeter(PopularimeterFrame::new(
        "Windows Media Player 9 Series",
        0,
        0,
    )));
    tag.insert(Frame::Popularimeter(PopularimeterFrame::new(
        "no@email", 196, 0,
    )));
    tag.save_to_path(&mp3, WriteOptions::default()).unwrap();

    let text = stdout(&arm(&["-sd", dir.to_str().unwrap(), "-cd"]));
    assert!(!text.contains("zero.mp3"), "{text}");
    assert!(text.contains("  None found."), "{text}");
    assert!(text.contains("  Consistent ratings         1\n"), "{text}");
}
