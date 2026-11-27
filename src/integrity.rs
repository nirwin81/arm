//! Verifying that a file is intact after its tags were rewritten.
//!
//! A snapshot is taken before writing and compared with the file afterwards:
//! - the file still parses (strictly, if the original did);
//! - audio properties (duration, sample rate, channels, bit depth) match;
//! - the audio data itself is byte-for-byte unchanged, for formats where the
//!   audio can be separated from the tags;
//! - all non-rating metadata (text, pictures, other tags) is unchanged;
//! - the new rating reads back with the expected value.

use std::collections::hash_map::DefaultHasher;
use std::error::Error;
use std::fs::File;
use std::hash::Hasher;
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;

use lofty::config::{ParseOptions, ParsingMode};
use lofty::file::{AudioFile, FileType};
use lofty::id3::v2::Frame;
use lofty::mp4::AtomIdent;
use lofty::probe::Probe;

use crate::rating::{self, FileTags, Location, is_rating_key};

/// Audio properties that a tag edit must never change.
#[derive(Debug, Clone, PartialEq)]
pub struct Props {
    pub duration_ms: u128,
    pub sample_rate: Option<u32>,
    pub channels: Option<u8>,
    pub bit_depth: Option<u8>,
}

/// A checksum of the audio data, separated from any tags.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioDigest {
    pub what: &'static str,
    pub bytes: u64,
    pub hash: u64,
}

/// State of a file captured for later comparison.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub strict_ok: bool,
    pub props: Props,
    pub audio: Option<AudioDigest>,
    /// Sorted fingerprints of every non-rating tag item and picture.
    pub metadata: Vec<u64>,
}

pub fn snapshot(path: &Path) -> Result<Snapshot, Box<dyn Error>> {
    let strict = read_tagged(path, ParsingMode::Strict);
    let strict_ok = strict.is_ok();
    let tagged = match strict {
        Ok(t) => t,
        Err(_) => read_tagged(path, ParsingMode::BestAttempt)?,
    };
    let p = tagged.properties();
    let props = Props {
        duration_ms: p.duration().as_millis(),
        sample_rate: p.sample_rate(),
        channels: p.channels(),
        bit_depth: p.bit_depth(),
    };
    let tags = rating::load_tags(path)?;
    Ok(Snapshot {
        strict_ok,
        props,
        audio: audio_digest(path, tags.file_type)?,
        metadata: metadata_fingerprint(&tags),
    })
}

fn read_tagged(path: &Path, mode: ParsingMode) -> Result<lofty::file::TaggedFile, Box<dyn Error>> {
    Probe::open(path)?
        .options(ParseOptions::new().parsing_mode(mode))
        .read()
        .map_err(Into::into)
}

/// Result of one check.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Pass,
    Fail(String),
    NotChecked(String),
}

#[derive(Debug, Clone)]
pub struct Check {
    pub name: String,
    pub outcome: Outcome,
}

impl Check {
    fn new(name: impl Into<String>, outcome: Outcome) -> Self {
        Check {
            name: name.into(),
            outcome,
        }
    }
}

pub fn all_passed(checks: &[Check]) -> bool {
    !checks.iter().any(|c| matches!(c.outcome, Outcome::Fail(_)))
}

/// Compare the file at `path` with the snapshot taken before writing, and
/// confirm `target` now holds `expected`.
pub fn verify(before: &Snapshot, path: &Path, target: Location, expected: &str) -> Vec<Check> {
    let mut checks = Vec::new();

    let after = match snapshot(path) {
        Ok(s) => s,
        Err(e) => {
            checks.push(Check::new(
                "file re-reads",
                Outcome::Fail(format!("cannot read file: {e}")),
            ));
            return checks;
        }
    };

    checks.push(if before.strict_ok && !after.strict_ok {
        Check::new(
            "file re-reads (strict parsing)",
            Outcome::Fail("parsed strictly before writing but not after".into()),
        )
    } else if before.strict_ok {
        Check::new("file re-reads (strict parsing)", Outcome::Pass)
    } else {
        Check::new(
            "file re-reads (lenient parsing; the original also failed strict parsing)",
            Outcome::Pass,
        )
    });

    checks.push(Check::new(
        "audio properties unchanged",
        if before.props == after.props {
            Outcome::Pass
        } else {
            Outcome::Fail(format!(
                "before {:?}, after {:?}",
                before.props, after.props
            ))
        },
    ));

    checks.push(match (&before.audio, &after.audio) {
        (Some(b), Some(a)) if b == a => Check::new(
            format!(
                "audio data unchanged ({}, {} compared)",
                b.what,
                human_bytes(b.bytes)
            ),
            Outcome::Pass,
        ),
        (Some(b), Some(a)) => Check::new(
            format!("audio data unchanged ({})", b.what),
            Outcome::Fail(format!(
                "audio differs ({} before, {} after)",
                human_bytes(b.bytes),
                human_bytes(a.bytes)
            )),
        ),
        (Some(b), None) => Check::new(
            format!("audio data unchanged ({})", b.what),
            Outcome::Fail("audio data could no longer be located".into()),
        ),
        (None, _) => Check::new(
            "audio data unchanged",
            Outcome::NotChecked("not supported for this format".into()),
        ),
    });

    checks.push(Check::new(
        "other metadata unchanged",
        if before.metadata == after.metadata {
            Outcome::Pass
        } else {
            let differ = multiset_difference(&before.metadata, &after.metadata);
            Outcome::Fail(format!("{differ} tag item(s) or picture(s) differ"))
        },
    ));

    let readback = match rating::read_ratings(path) {
        Ok(findings) => {
            let values: Vec<_> = findings.into_iter().filter(|f| f.kind == target).collect();
            if values.is_empty() {
                Outcome::Fail("no rating found in the target location".into())
            } else if let Some(bad) = values.iter().find(|f| f.raw != expected) {
                Outcome::Fail(format!("{} holds '{}'", bad.location, bad.raw))
            } else {
                Outcome::Pass
            }
        }
        Err(e) => Outcome::Fail(format!("cannot read ratings: {e}")),
    };
    checks.push(Check::new(
        format!("rating reads back as {expected}"),
        readback,
    ));

    checks
}

/// Number of items present in one sorted list but not the other.
fn multiset_difference(a: &[u64], b: &[u64]) -> usize {
    let (mut i, mut j, mut diff) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Equal => {
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Less => {
                diff += 1;
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                diff += 1;
                j += 1;
            }
        }
    }
    diff + (a.len() - i) + (b.len() - j)
}

fn human_bytes(n: u64) -> String {
    match n {
        n if n >= 1 << 20 => format!("{:.1} MB", n as f64 / (1 << 20) as f64),
        n if n >= 1 << 10 => format!("{:.1} KB", n as f64 / (1 << 10) as f64),
        n => format!("{n} bytes"),
    }
}

// ---------------------------------------------------------------------------
// Metadata fingerprint
// ---------------------------------------------------------------------------

/// Hash every tag item and picture except rating fields. The result is
/// sorted, because rewriting a tag may legitimately reorder its items.
pub fn metadata_fingerprint(tags: &FileTags) -> Vec<u64> {
    let mut out = Vec::new();
    let mut add = |prefix: &str, debug: String| {
        let mut h = DefaultHasher::new();
        h.write(prefix.as_bytes());
        h.write(debug.as_bytes());
        out.push(h.finish());
    };

    if let Some(t) = &tags.id3v2 {
        for frame in t {
            let rating = match frame {
                Frame::Popularimeter(_) => true,
                Frame::UserText(x) => is_rating_key(&x.description),
                _ => false,
            };
            if !rating {
                add("id3v2", format!("{frame:?}"));
            }
        }
    }
    if let Some(t) = &tags.vorbis {
        for (k, v) in t.items() {
            if !is_rating_key(k) {
                add("vorbis", format!("{k}={v}"));
            }
        }
        for p in lofty::ogg::OggPictureStorage::pictures(t) {
            add("vorbis-picture", format!("{p:?}"));
        }
    }
    if let Some(t) = &tags.ape {
        for item in t {
            if !is_rating_key(item.key()) {
                add("ape", format!("{item:?}"));
            }
        }
    }
    if let Some(t) = &tags.ilst {
        for atom in t {
            let rating = match atom.ident() {
                AtomIdent::Fourcc(f) => f == b"rate",
                AtomIdent::Freeform { name, .. } => is_rating_key(name),
            };
            if !rating {
                add("mp4", format!("{atom:?}"));
            }
        }
    }
    for p in &tags.flac_pictures {
        add("flac-picture", format!("{p:?}"));
    }

    out.sort_unstable();
    out
}

// ---------------------------------------------------------------------------
// Audio data digest
// ---------------------------------------------------------------------------

struct HashWriter {
    hasher: DefaultHasher,
    bytes: u64,
}

impl Write for HashWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.hasher.write(buf);
        self.bytes += buf.len() as u64;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl HashWriter {
    fn new() -> Self {
        HashWriter {
            hasher: DefaultHasher::new(),
            bytes: 0,
        }
    }
    fn finish(self, what: &'static str) -> AudioDigest {
        AudioDigest {
            what,
            bytes: self.bytes,
            hash: self.hasher.finish(),
        }
    }
}

/// Checksum the audio part of the file, excluding everything a tag write may
/// touch. `None` for formats where the audio can't be isolated.
pub fn audio_digest(path: &Path, file_type: FileType) -> io::Result<Option<AudioDigest>> {
    let mut f = BufReader::new(File::open(path)?);
    let len = f.get_ref().metadata()?.len();
    Ok(match file_type {
        FileType::Flac => flac_frames(&mut f, len)?,
        FileType::Mpeg => between_tags(&mut f, len, "MPEG frames")?,
        FileType::Aac => between_tags(&mut f, len, "AAC frames")?,
        FileType::Ape => between_tags(&mut f, len, "APE audio")?,
        FileType::Mpc => between_tags(&mut f, len, "Musepack audio")?,
        FileType::WavPack => between_tags(&mut f, len, "WavPack blocks")?,
        FileType::Wav => iff_chunk(&mut f, len, *b"data", false, "WAV data chunk")?,
        FileType::Aiff => iff_chunk(&mut f, len, *b"SSND", true, "AIFF sound chunk")?,
        FileType::Mp4 => mp4_mdat(&mut f, len)?,
        FileType::Vorbis => ogg_packets(&mut f, 3, "Ogg Vorbis audio packets")?,
        FileType::Opus => ogg_packets(&mut f, 2, "Ogg Opus audio packets")?,
        FileType::Speex => ogg_packets(&mut f, 2, "Ogg Speex audio packets")?,
        _ => None,
    })
}

fn hash_range<R: Read + Seek>(
    f: &mut R,
    start: u64,
    end: u64,
    w: &mut HashWriter,
) -> io::Result<()> {
    f.seek(SeekFrom::Start(start))?;
    let copied = io::copy(&mut f.take(end.saturating_sub(start)), w)?;
    if copied != end.saturating_sub(start) {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

/// Size of a leading ID3v2 tag (0 if none). Leaves the reader after it.
fn skip_id3v2<R: Read + Seek>(f: &mut R) -> io::Result<u64> {
    f.seek(SeekFrom::Start(0))?;
    let mut h = [0u8; 10];
    if f.read_exact(&mut h).is_err() || &h[..3] != b"ID3" {
        f.seek(SeekFrom::Start(0))?;
        return Ok(0);
    }
    let size = h[6..10]
        .iter()
        .fold(0u64, |acc, &b| (acc << 7) | u64::from(b & 0x7f));
    let footer = if h[5] & 0x10 != 0 { 10 } else { 0 };
    let total = 10 + size + footer;
    f.seek(SeekFrom::Start(total))?;
    Ok(total)
}

/// Audio between a leading ID3v2 tag and trailing APE / Lyrics3 / ID3v1 tags.
fn between_tags<R: Read + Seek>(
    f: &mut R,
    len: u64,
    what: &'static str,
) -> io::Result<Option<AudioDigest>> {
    let start = skip_id3v2(f)?;
    let mut end = len;
    loop {
        if end >= start + 128 {
            let mut b = [0u8; 3];
            f.seek(SeekFrom::Start(end - 128))?;
            f.read_exact(&mut b)?;
            if &b == b"TAG" {
                end -= 128;
                continue;
            }
        }
        if end >= start + 32 {
            let mut b = [0u8; 32];
            f.seek(SeekFrom::Start(end - 32))?;
            f.read_exact(&mut b)?;
            if &b[..8] == b"APETAGEX" {
                let size = u64::from(u32::from_le_bytes(b[12..16].try_into().unwrap()));
                let flags = u32::from_le_bytes(b[20..24].try_into().unwrap());
                let header = if flags & (1 << 31) != 0 { 32 } else { 0 };
                end = end.saturating_sub(size + header).max(start);
                continue;
            }
        }
        if end >= start + 15 {
            let mut b = [0u8; 15];
            f.seek(SeekFrom::Start(end - 15))?;
            f.read_exact(&mut b)?;
            if &b[6..] == b"LYRICS200"
                && let Some(size) = std::str::from_utf8(&b[..6])
                    .ok()
                    .and_then(|s| s.parse::<u64>().ok())
            {
                end = end.saturating_sub(size + 15).max(start);
                continue;
            }
        }
        break;
    }
    let mut w = HashWriter::new();
    hash_range(f, start, end, &mut w)?;
    Ok(Some(w.finish(what)))
}

/// FLAC: everything after the last metadata block is audio frames.
fn flac_frames<R: Read + Seek>(f: &mut R, len: u64) -> io::Result<Option<AudioDigest>> {
    let mut pos = skip_id3v2(f)?;
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic)?;
    if &magic != b"fLaC" {
        return Ok(None);
    }
    pos += 4;
    loop {
        let mut h = [0u8; 4];
        f.read_exact(&mut h)?;
        let size = u64::from(u32::from_be_bytes([0, h[1], h[2], h[3]]));
        pos += 4 + size;
        f.seek(SeekFrom::Start(pos))?;
        if h[0] & 0x80 != 0 {
            break;
        }
    }
    let mut w = HashWriter::new();
    hash_range(f, pos, len, &mut w)?;
    Ok(Some(w.finish("FLAC frames")))
}

/// RIFF (little-endian) or AIFF (big-endian) chunk contents.
fn iff_chunk<R: Read + Seek>(
    f: &mut R,
    len: u64,
    id: [u8; 4],
    big_endian: bool,
    what: &'static str,
) -> io::Result<Option<AudioDigest>> {
    let mut pos = 12u64;
    while pos + 8 <= len {
        f.seek(SeekFrom::Start(pos))?;
        let mut h = [0u8; 8];
        f.read_exact(&mut h)?;
        let size_bytes: [u8; 4] = h[4..8].try_into().unwrap();
        let size = u64::from(if big_endian {
            u32::from_be_bytes(size_bytes)
        } else {
            u32::from_le_bytes(size_bytes)
        });
        if h[..4] == id {
            let mut w = HashWriter::new();
            hash_range(f, pos + 8, (pos + 8 + size).min(len), &mut w)?;
            return Ok(Some(w.finish(what)));
        }
        pos += 8 + size + (size & 1);
    }
    Ok(None)
}

/// MP4: contents of every top-level `mdat` atom. Tag edits rewrite `moov`
/// and may move `mdat`, but must not change its contents.
fn mp4_mdat<R: Read + Seek>(f: &mut R, len: u64) -> io::Result<Option<AudioDigest>> {
    let mut w = HashWriter::new();
    let mut found = false;
    let mut pos = 0u64;
    while pos + 8 <= len {
        f.seek(SeekFrom::Start(pos))?;
        let mut h = [0u8; 8];
        f.read_exact(&mut h)?;
        let mut size = u64::from(u32::from_be_bytes(h[..4].try_into().unwrap()));
        let mut header = 8;
        if size == 1 {
            let mut ext = [0u8; 8];
            f.read_exact(&mut ext)?;
            size = u64::from_be_bytes(ext);
            header = 16;
        } else if size == 0 {
            size = len - pos;
        }
        if size < header {
            break;
        }
        if &h[4..8] == b"mdat" {
            found = true;
            hash_range(f, pos + header, (pos + size).min(len), &mut w)?;
        }
        pos += size;
    }
    Ok(found.then(|| w.finish("MP4 media data")))
}

/// Ogg: the logical stream's packets after the `headers` header packets
/// (the comment packet is one of those). Page numbering and checksums may
/// legitimately change when the comment packet grows, so pages aren't compared.
fn ogg_packets<R: Read>(
    f: &mut R,
    headers: usize,
    what: &'static str,
) -> io::Result<Option<AudioDigest>> {
    let mut w = HashWriter::new();
    let mut serial = None;
    let mut packet = 0usize;
    loop {
        let mut h = [0u8; 27];
        match f.read_exact(&mut h) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e),
        }
        if &h[..4] != b"OggS" {
            return Ok(None);
        }
        let page_serial = u32::from_le_bytes(h[14..18].try_into().unwrap());
        let mut lacing = vec![0u8; usize::from(h[26])];
        f.read_exact(&mut lacing)?;
        let body_len: usize = lacing.iter().map(|&l| usize::from(l)).sum();
        let mut body = vec![0u8; body_len];
        f.read_exact(&mut body)?;
        if *serial.get_or_insert(page_serial) != page_serial {
            continue;
        }
        let mut off = 0;
        for &l in &lacing {
            let seg = &body[off..off + usize::from(l)];
            off += usize::from(l);
            if packet >= headers {
                w.write_all(seg)?;
            }
            if l < 255 {
                if packet >= headers {
                    // Mark packet boundaries so re-segmenting is detected.
                    w.hasher.write_u8(0xff);
                }
                packet += 1;
            }
        }
    }
    Ok(Some(w.finish(what)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiset_diff() {
        assert_eq!(multiset_difference(&[1, 2, 3], &[1, 2, 3]), 0);
        assert_eq!(multiset_difference(&[1, 2, 3], &[1, 3]), 1);
        assert_eq!(multiset_difference(&[1, 2], &[1, 4, 5]), 3);
    }
}

#[cfg(test)]
mod corruption_tests {
    use super::*;

    #[test]
    fn detects_changed_audio_and_metadata() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/silence.flac");
        let dir = std::env::temp_dir().join(format!("arm-integrity-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x.flac");
        std::fs::copy(&src, &path).unwrap();

        let before = snapshot(&path).unwrap();
        assert!(before.audio.is_some());

        // Flip the last byte, which is inside the audio frames.
        let mut bytes = std::fs::read(&path).unwrap();
        *bytes.last_mut().unwrap() ^= 0xff;
        std::fs::write(&path, &bytes).unwrap();

        let checks = verify(
            &before,
            &path,
            Location::Vorbis(rating::TextKey::Fmps),
            "1.0",
        );
        assert!(!all_passed(&checks));
        let audio = checks
            .iter()
            .find(|c| c.name.starts_with("audio data"))
            .unwrap();
        assert!(matches!(audio.outcome, Outcome::Fail(_)), "{checks:?}");
        // Nothing was written, so the read-back fails too.
        let readback = checks.last().unwrap();
        assert!(matches!(readback.outcome, Outcome::Fail(_)), "{checks:?}");

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
