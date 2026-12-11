//! Reading ratings from audio file tags and guessing which player wrote them.
//!
//! There is no single standard for storing a track rating, so each player
//! uses its own field and scale. That is also what lets us guess the player:
//! the tag field used, the identifier stored with it (ID3v2 POPM email), and
//! the value scale all carry clues. Every attribution here is a heuristic.

use std::error::Error;
use std::fs::File;
use std::path::Path;

use lofty::ape::ApeTag;
use lofty::config::ParseOptions;
use lofty::file::{AudioFile, FileType};
use lofty::id3::v2::{Frame, Id3v2Tag};
use lofty::mp4::{AtomData, AtomIdent, Ilst};
use lofty::ogg::OggPictureStorage;
use lofty::ogg::tag::VorbisComments;
use lofty::picture::{Picture, PictureInformation};
use lofty::probe::Probe;
use lofty::tag::{ItemValue, TagType};

/// One rating value found in a file.
#[derive(Debug, Clone, PartialEq)]
pub struct RatingFinding {
    /// Human readable description of where the value was found.
    pub location: String,
    /// The value exactly as stored.
    pub raw: String,
    /// The value normalised to a 0–5 star scale, if it could be interpreted.
    pub stars: Option<f32>,
    /// Players that commonly write a rating in this form. Empty if unknown.
    pub players: Vec<&'static str>,
    /// Which of the known rating locations this value came from.
    pub kind: Location,
}

/// How a free-text rating field is named. Several tag formats share these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextKey {
    /// `FMPS_RATING` (0.0–1.0)
    Fmps,
    /// `RATING:<identifier>` (Quod Libet style, 0.0–1.0)
    QuodLibet,
    /// A bare `RATING`
    Plain,
    /// Any other field whose name contains "rating"
    Other,
}

/// A place a rating can be stored. Every value the tool reports maps to
/// exactly one of these, which is what `-l` lists and `-sr` selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Location {
    Id3v2Popm,
    Id3v2Txxx(TextKey),
    Vorbis(TextKey),
    Ape(TextKey),
    Mp4Rate,
    Mp4Freeform(TextKey),
}

/// All known rating locations, in the order they are numbered (from 1).
pub const ALL_LOCATIONS: [Location; 18] = {
    use Location::*;
    use TextKey::*;
    [
        Id3v2Popm,
        Id3v2Txxx(Fmps),
        Id3v2Txxx(QuodLibet),
        Id3v2Txxx(Plain),
        Id3v2Txxx(Other),
        Vorbis(Fmps),
        Vorbis(QuodLibet),
        Vorbis(Plain),
        Vorbis(Other),
        Ape(Fmps),
        Ape(QuodLibet),
        Ape(Plain),
        Ape(Other),
        Mp4Rate,
        Mp4Freeform(Fmps),
        Mp4Freeform(QuodLibet),
        Mp4Freeform(Plain),
        Mp4Freeform(Other),
    ]
};

impl Location {
    /// The 1-based number shown by `-l` and accepted by `-sr`.
    pub fn number(self) -> usize {
        ALL_LOCATIONS.iter().position(|&l| l == self).unwrap() + 1
    }

    pub fn from_number(n: usize) -> Option<Location> {
        n.checked_sub(1).and_then(|i| ALL_LOCATIONS.get(i)).copied()
    }

    /// Where the location is, e.g. "Vorbis comment RATING".
    pub fn name(self) -> String {
        fn field(prefix: &str, key: TextKey) -> String {
            match key {
                TextKey::Fmps => format!("{prefix}FMPS_RATING"),
                TextKey::QuodLibet => format!("{prefix}RATING:<identifier>"),
                TextKey::Plain => format!("{prefix}RATING"),
                TextKey::Other => format!("{prefix}<other field containing \"rating\">"),
            }
        }
        match self {
            Location::Id3v2Popm => "ID3v2 POPM frame".to_string(),
            Location::Id3v2Txxx(k) => field("ID3v2 TXXX:", k),
            Location::Vorbis(k) => field("Vorbis comment ", k),
            Location::Ape(k) => field("APE item ", k),
            Location::Mp4Rate => "MP4 'rate' atom".to_string(),
            Location::Mp4Freeform(k) => field("MP4 freeform atom ----:<mean>:", k),
        }
    }

    /// Where the location is, plus the players that typically use it.
    pub fn describe(self) -> String {
        let players = match self {
            Location::Id3v2Popm => " (MediaMonkey, Winamp, Windows Media Player, ...)",
            Location::Mp4Rate => " (MediaMonkey, MusicBee, Mp3tag)",
            Location::Id3v2Txxx(k)
            | Location::Vorbis(k)
            | Location::Ape(k)
            | Location::Mp4Freeform(k) => match k {
                TextKey::Fmps => " (Clementine, Strawberry, Amarok)",
                TextKey::QuodLibet => " (Quod Libet / Ex Falso)",
                TextKey::Plain => " (foobar2000, Mp3tag, MusicBee, MediaMonkey)",
                TextKey::Other => "",
            },
        };
        format!("{}{players}", self.name())
    }
}

/// The scale a stored rating value uses.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Scale {
    /// 0.0 – 1.0 (FMPS, Quod Libet)
    Unit,
    /// 0 – 255 (ID3v2 POPM)
    Byte,
    /// 0 – 100 (MediaMonkey, MusicBee)
    Percent,
    /// Work out the scale from the value itself.
    Auto,
}

/// Every tag in a file that can hold a rating, read without lossy conversions
/// so it can be modified and written back.
#[derive(Debug, Clone)]
pub struct FileTags {
    pub file_type: FileType,
    pub id3v2: Option<Id3v2Tag>,
    pub vorbis: Option<VorbisComments>,
    pub ape: Option<ApeTag>,
    pub ilst: Option<Ilst>,
    /// FLAC keeps pictures in their own blocks rather than in the tag.
    pub flac_pictures: Vec<(Picture, PictureInformation)>,
}

/// Options for reading tags exactly as stored (no implicit conversions), so
/// that anything written back matches the original.
pub fn tag_parse_options() -> ParseOptions {
    ParseOptions::new()
        .read_properties(false)
        .implicit_conversions(false)
}

/// The file's detected format.
pub fn file_type(path: &Path) -> Result<FileType, Box<dyn Error>> {
    Ok(Probe::open(path)?
        .guess_file_type()?
        .file_type()
        .ok_or("unrecognised audio format")?)
}

/// The audio format for a file extension such as `mp3` or `.flac` (any
/// case), if it is one the tool processes.
pub fn format_for_extension(ext: &str) -> Option<FileType> {
    let ext = ext.strip_prefix('.').unwrap_or(ext);
    if !crate::scan::is_audio_extension(ext) {
        return None;
    }
    if ext.eq_ignore_ascii_case("oga") {
        return Some(FileType::Vorbis);
    }
    FileType::from_ext(ext)
}

/// The tag types `load_tags` reads ratings from for each format. Keep this in
/// step with the `match` in `load_tags`.
pub fn tags_read(file_type: FileType) -> &'static [TagType] {
    match file_type {
        FileType::Mpeg | FileType::Ape | FileType::Mpc => &[TagType::Id3v2, TagType::Ape],
        FileType::Flac => &[TagType::Id3v2, TagType::VorbisComments],
        FileType::Mp4 => &[TagType::Mp4Ilst],
        FileType::Vorbis | FileType::Opus | FileType::Speex => &[TagType::VorbisComments],
        FileType::WavPack => &[TagType::Ape],
        FileType::Wav | FileType::Aiff | FileType::Aac => &[TagType::Id3v2],
        _ => &[],
    }
}

/// The known rating locations the tool reads in files of this format.
pub fn locations_for(file_type: FileType) -> Vec<Location> {
    let tags = tags_read(file_type);
    ALL_LOCATIONS
        .into_iter()
        .filter(|&l| tags.contains(&crate::write::tag_type(l)))
        .collect()
}

/// Read all rating-capable tags from the file at `path`.
pub fn load_tags(path: &Path) -> Result<FileTags, Box<dyn Error>> {
    let file_type = file_type(path)?;
    let mut reader = File::open(path)?;
    let opts = tag_parse_options();
    let mut tags = FileTags {
        file_type,
        id3v2: None,
        vorbis: None,
        ape: None,
        ilst: None,
        flac_pictures: Vec::new(),
    };

    macro_rules! read {
        ($ty:ty) => {
            <$ty>::read_from(&mut reader, opts)?
        };
    }

    match file_type {
        FileType::Mpeg => {
            let f = read!(lofty::mpeg::MpegFile);
            tags.id3v2 = f.id3v2().cloned();
            tags.ape = f.ape().cloned();
        }
        FileType::Flac => {
            let f = read!(lofty::flac::FlacFile);
            tags.id3v2 = f.id3v2().cloned();
            tags.vorbis = f.vorbis_comments().cloned();
            tags.flac_pictures = f.pictures().to_vec();
        }
        FileType::Mp4 => tags.ilst = read!(lofty::mp4::Mp4File).ilst().cloned(),
        FileType::Vorbis => {
            tags.vorbis = Some(read!(lofty::ogg::VorbisFile).vorbis_comments().clone())
        }
        FileType::Opus => tags.vorbis = Some(read!(lofty::ogg::OpusFile).vorbis_comments().clone()),
        FileType::Speex => {
            tags.vorbis = Some(read!(lofty::ogg::SpeexFile).vorbis_comments().clone())
        }
        FileType::Ape => {
            let f = read!(lofty::ape::ApeFile);
            tags.id3v2 = f.id3v2().cloned();
            tags.ape = f.ape().cloned();
        }
        FileType::Mpc => {
            let f = read!(lofty::musepack::MpcFile);
            tags.id3v2 = f.id3v2().cloned();
            tags.ape = f.ape().cloned();
        }
        FileType::WavPack => tags.ape = read!(lofty::wavpack::WavPackFile).ape().cloned(),
        FileType::Wav => tags.id3v2 = read!(lofty::iff::wav::WavFile).id3v2().cloned(),
        FileType::Aiff => tags.id3v2 = read!(lofty::iff::aiff::AiffFile).id3v2().cloned(),
        FileType::Aac => tags.id3v2 = read!(lofty::aac::AacFile).id3v2().cloned(),
        other => return Err(format!("unsupported audio format: {other:?}").into()),
    }

    Ok(tags)
}

/// Read every rating-like value from the file at `path`.
pub fn read_ratings(path: &Path) -> Result<Vec<RatingFinding>, Box<dyn Error>> {
    Ok(findings(&load_tags(path)?))
}

/// True if the findings hold two or more ratings that are not effectively
/// the same, comparing their values on the common 0–5 star scale (so POPM
/// 196, RATING=80 and FMPS_RATING=0.8 all count as 4 stars). Like `-w`,
/// 0 (unrated) values are ignored, as are values that can't be interpreted.
pub fn ratings_differ(findings: &[RatingFinding]) -> bool {
    let mut stars = findings.iter().filter_map(|f| f.stars).filter(|&s| s > 0.0);
    match stars.next() {
        Some(first) => stars.any(|s| (s - first).abs() > 0.01),
        None => false,
    }
}

/// Every rating-like value in already-loaded tags.
pub fn findings(tags: &FileTags) -> Vec<RatingFinding> {
    let mut out = Vec::new();
    if let Some(t) = &tags.id3v2 {
        from_id3v2(t, &mut out);
    }
    if let Some(t) = &tags.vorbis {
        from_vorbis(t, &mut out);
    }
    if let Some(t) = &tags.ape {
        from_ape(t, &mut out);
    }
    if let Some(t) = &tags.ilst {
        from_mp4(t, &mut out);
    }
    out
}

// ---------------------------------------------------------------------------
// Per-format extraction
// ---------------------------------------------------------------------------

fn from_id3v2(tag: &Id3v2Tag, out: &mut Vec<RatingFinding>) {
    for frame in tag {
        match frame {
            Frame::Popularimeter(popm) => {
                let email = popm.email.as_ref();
                out.push(RatingFinding {
                    location: format!("ID3v2 POPM (identifier \"{email}\")"),
                    raw: popm.rating.to_string(),
                    stars: Some(popm_to_stars(popm.rating)),
                    players: players_for_identifier(email),
                    kind: Location::Id3v2Popm,
                });
            }
            Frame::UserText(txxx) if is_rating_key(&txxx.description) => {
                // ID3v2.4 allows several null-separated values in one frame.
                let desc = txxx.description.as_ref();
                let values = split_values(&txxx.content);
                let n = values.len();
                for (i, value) in values.into_iter().enumerate() {
                    out.push(text_finding(
                        Location::Id3v2Txxx,
                        numbered(format!("ID3v2 TXXX:{desc}"), i, n),
                        value,
                        desc,
                    ));
                }
            }
            _ => {}
        }
    }
}

fn from_vorbis(tag: &VorbisComments, out: &mut Vec<RatingFinding>) {
    for (key, value) in tag.items() {
        if is_rating_key(key) {
            out.push(text_finding(
                Location::Vorbis,
                format!("Vorbis comment {key}"),
                value,
                key,
            ));
        }
    }
}

fn from_ape(tag: &ApeTag, out: &mut Vec<RatingFinding>) {
    for item in tag {
        let key = item.key();
        if !is_rating_key(key) {
            continue;
        }
        if let ItemValue::Text(text) = item.value() {
            // APEv2 stores multiple values in one item, separated by nulls.
            let values = split_values(text);
            let n = values.len();
            for (i, value) in values.into_iter().enumerate() {
                let mut f = text_finding(
                    Location::Ape,
                    numbered(format!("APE {key}"), i, n),
                    value,
                    key,
                );
                if key.eq_ignore_ascii_case("rating") {
                    f.players = vec!["MediaMonkey", "MusicBee", "foobar2000", "Mp3tag"];
                }
                out.push(f);
            }
        }
    }
}

fn from_mp4(tag: &Ilst, out: &mut Vec<RatingFinding>) {
    for atom in tag {
        // lofty merges duplicate atoms into one atom holding several values,
        // so read every value rather than just the first.
        let values: Vec<String> = atom
            .data()
            .filter_map(|d| match d {
                AtomData::UTF8(s) | AtomData::UTF16(s) => Some(s.clone()),
                AtomData::SignedInteger(i) => Some(i.to_string()),
                AtomData::UnsignedInteger(u) => Some(u.to_string()),
                _ => None,
            })
            .collect();
        let n = values.len();
        for (i, raw) in values.into_iter().enumerate() {
            match atom.ident() {
                // Note: `rtng` is the content advisory (explicit/clean) flag, not a rating.
                AtomIdent::Fourcc([b'r', b'a', b't', b'e']) => out.push(RatingFinding {
                    location: numbered("MP4 atom 'rate'".to_string(), i, n),
                    stars: interpret(&raw, Scale::Percent),
                    raw,
                    players: vec!["MediaMonkey", "MusicBee", "Mp3tag"],
                    kind: Location::Mp4Rate,
                }),
                AtomIdent::Freeform { mean, name } if is_rating_key(name) => {
                    out.push(text_finding(
                        Location::Mp4Freeform,
                        numbered(format!("MP4 atom ----:{mean}:{name}"), i, n),
                        &raw,
                        name,
                    ));
                }
                _ => {}
            }
        }
    }
}

/// Split a multi-value text field on null separators, dropping empty parts.
/// Always returns at least one value so an empty field is still reported.
fn split_values(text: &str) -> Vec<&str> {
    let parts: Vec<&str> = text.split('\0').filter(|v| !v.trim().is_empty()).collect();
    if parts.is_empty() { vec![text] } else { parts }
}

/// Label the `i`th of `n` values from one field, e.g. "APE Rating [value 2/3]".
fn numbered(location: String, i: usize, n: usize) -> String {
    if n > 1 {
        format!("{location} [value {}/{n}]", i + 1)
    } else {
        location
    }
}

// ---------------------------------------------------------------------------
// Interpretation
// ---------------------------------------------------------------------------

pub(crate) fn is_rating_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    k.contains("rating") && !k.contains("advisory") && !k.contains("itunesadvisory")
}

/// Build a finding for a free-text rating field, choosing the scale and
/// candidate players from the field name and value.
fn text_finding(
    container: fn(TextKey) -> Location,
    location: String,
    value: &str,
    key: &str,
) -> RatingFinding {
    let value = value.trim();
    let text_key = classify_key(key);

    let (scale, players): (Scale, Vec<&'static str>) = match text_key {
        TextKey::Fmps => (Scale::Unit, vec!["Clementine", "Strawberry", "Amarok"]),
        TextKey::QuodLibet => {
            // Quod Libet style: RATING:<email>=0.0–1.0
            let mut players = players_for_identifier(&key["RATING:".len()..]);
            if players.is_empty() {
                players = vec!["Quod Libet / Ex Falso"];
            }
            (Scale::Unit, players)
        }
        TextKey::Plain => (Scale::Auto, players_for_plain_rating(value)),
        TextKey::Other => (Scale::Auto, Vec::new()),
    };

    RatingFinding {
        location,
        raw: value.to_string(),
        stars: interpret(value, scale),
        players,
        kind: container(text_key),
    }
}

pub(crate) fn classify_key(key: &str) -> TextKey {
    let upper = key.to_ascii_uppercase();
    if upper == "FMPS_RATING" {
        TextKey::Fmps
    } else if upper.starts_with("RATING:") {
        TextKey::QuodLibet
    } else if upper == "RATING" {
        TextKey::Plain
    } else {
        TextKey::Other
    }
}

/// A bare `RATING` field is written by several players; the value range
/// is the best clue to which one.
fn players_for_plain_rating(value: &str) -> Vec<&'static str> {
    match value.parse::<f32>() {
        Ok(v) if value.contains('.') && v <= 1.0 => vec!["Quod Libet / Ex Falso"],
        Ok(v) if v <= 5.0 => vec!["foobar2000", "Mp3tag"],
        Ok(v) if v <= 100.0 => vec!["MusicBee", "MediaMonkey"],
        _ => Vec::new(),
    }
}

/// Map an identifier (ID3v2 POPM email, Quod Libet rating suffix) to players.
fn players_for_identifier(id: &str) -> Vec<&'static str> {
    let id = id.to_ascii_lowercase();
    const TABLE: &[(&str, &[&str])] = &[
        (
            "windows media player",
            &[
                "Windows Media Player",
                "Windows Explorer / Groove Music",
                "MusicBee",
                "MediaMonkey",
                "Mp3tag",
            ],
        ),
        ("no@email", &["MediaMonkey"]),
        ("mediamonkey", &["MediaMonkey"]),
        ("winamp", &["Winamp"]),
        ("musicbee", &["MusicBee"]),
        ("foobar2000", &["foobar2000"]),
        ("quodlibet", &["Quod Libet / Ex Falso"]),
        ("amarok", &["Amarok"]),
        ("banshee", &["Banshee"]),
        ("clementine", &["Clementine"]),
        ("strawberry", &["Strawberry"]),
        ("traktor", &["Traktor"]),
        ("musicbrainz", &["MusicBrainz Picard"]),
        ("aimp", &["AIMP"]),
        ("itunes", &["iTunes"]),
        ("rhythmbox", &["Rhythmbox"]),
        ("mixxx", &["Mixxx"]),
    ];
    TABLE
        .iter()
        .find(|(needle, _)| id.contains(needle))
        .map(|(_, players)| players.to_vec())
        .unwrap_or_default()
}

/// Standard POPM byte to star mapping (as used by Windows Media Player).
pub(crate) fn popm_to_stars(rating: u8) -> f32 {
    match rating {
        0 => 0.0,
        1..=31 => 1.0,
        32..=95 => 2.0,
        96..=159 => 3.0,
        160..=223 => 4.0,
        224..=255 => 5.0,
    }
}

/// Convert a stored value to 0–5 stars.
fn interpret(value: &str, scale: Scale) -> Option<f32> {
    let v: f32 = value.trim().parse().ok()?;
    if !v.is_finite() || v < 0.0 {
        return None;
    }
    let stars = match scale {
        Scale::Unit => v * 5.0,
        Scale::Percent => v / 20.0,
        Scale::Byte => popm_to_stars(v.min(255.0) as u8),
        Scale::Auto => {
            if value.contains('.') && v <= 1.0 {
                v * 5.0
            } else if v <= 5.0 {
                v
            } else if v <= 100.0 {
                v / 20.0
            } else if v <= 255.0 {
                return interpret(value, Scale::Byte);
            } else {
                return None;
            }
        }
    };
    Some(stars.clamp(0.0, 5.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_map_to_formats() {
        assert_eq!(format_for_extension("mp3"), Some(FileType::Mpeg));
        assert_eq!(format_for_extension(".FLAC"), Some(FileType::Flac));
        assert_eq!(format_for_extension("oga"), Some(FileType::Vorbis));
        assert_eq!(format_for_extension("m4a"), Some(FileType::Mp4));
        assert_eq!(format_for_extension("jpg"), None);
        assert_eq!(format_for_extension(""), None);
        // Known to lofty but not processed by the tool.
        assert_eq!(format_for_extension("3gp"), None);
    }

    #[test]
    fn locations_per_format() {
        let mp3 = locations_for(FileType::Mpeg);
        assert!(mp3.contains(&Location::Id3v2Popm));
        assert!(mp3.contains(&Location::Ape(TextKey::Plain)));
        assert!(!mp3.contains(&Location::Vorbis(TextKey::Plain)));
        assert!(!mp3.contains(&Location::Mp4Rate));

        let flac = locations_for(FileType::Flac);
        assert!(flac.contains(&Location::Vorbis(TextKey::Fmps)));
        assert!(flac.contains(&Location::Id3v2Popm));
        assert!(!flac.contains(&Location::Ape(TextKey::Plain)));

        assert_eq!(
            locations_for(FileType::Mp4).len(),
            5,
            "rate atom plus four freeform keys"
        );
    }

    #[test]
    fn location_numbers_round_trip() {
        for (i, &loc) in ALL_LOCATIONS.iter().enumerate() {
            assert_eq!(loc.number(), i + 1);
            assert_eq!(Location::from_number(i + 1), Some(loc));
        }
        assert_eq!(Location::from_number(0), None);
        assert_eq!(Location::from_number(ALL_LOCATIONS.len() + 1), None);
    }

    #[test]
    fn differing_ratings() {
        let f = |stars: Option<f32>| RatingFinding {
            location: String::new(),
            raw: String::new(),
            stars,
            players: vec![],
            kind: Location::Id3v2Popm,
        };
        assert!(!ratings_differ(&[]));
        assert!(!ratings_differ(&[f(Some(4.0))]));
        assert!(!ratings_differ(&[f(Some(4.0)), f(Some(4.0)), f(None)]));
        assert!(ratings_differ(&[f(Some(4.0)), f(Some(2.5))]));
        // 0 means unrated and is ignored, as with -w.
        assert!(!ratings_differ(&[f(Some(4.0)), f(Some(0.0))]));
        assert!(!ratings_differ(&[f(Some(0.0)), f(Some(3.0)), f(Some(0.0))]));
        assert!(ratings_differ(&[f(Some(0.0)), f(Some(3.0)), f(Some(5.0))]));
        assert!(!ratings_differ(&[f(None), f(Some(3.0))]));
    }

    #[test]
    fn keys_classified() {
        assert_eq!(classify_key("fmps_rating"), TextKey::Fmps);
        assert_eq!(classify_key("RATING:x@y"), TextKey::QuodLibet);
        assert_eq!(classify_key("Rating"), TextKey::Plain);
        assert_eq!(classify_key("RATING_WMP"), TextKey::Other);
    }

    #[test]
    fn popm_mapping() {
        assert_eq!(popm_to_stars(0), 0.0);
        assert_eq!(popm_to_stars(1), 1.0);
        assert_eq!(popm_to_stars(64), 2.0);
        assert_eq!(popm_to_stars(128), 3.0);
        assert_eq!(popm_to_stars(196), 4.0);
        assert_eq!(popm_to_stars(255), 5.0);
    }

    #[test]
    fn identifiers() {
        assert_eq!(players_for_identifier("no@email"), vec!["MediaMonkey"]);
        assert_eq!(players_for_identifier("rating@winamp.com"), vec!["Winamp"]);
        assert!(
            players_for_identifier("Windows Media Player 9 Series")
                .contains(&"Windows Media Player")
        );
        assert!(players_for_identifier("someone@example.com").is_empty());
    }

    #[test]
    fn scales() {
        assert_eq!(interpret("0.8", Scale::Unit), Some(4.0));
        assert_eq!(interpret("60", Scale::Percent), Some(3.0));
        assert_eq!(interpret("4", Scale::Auto), Some(4.0));
        assert_eq!(interpret("80", Scale::Auto), Some(4.0));
        assert_eq!(interpret("0.6", Scale::Auto), Some(3.0));
        assert_eq!(interpret("196", Scale::Auto), Some(4.0));
        assert_eq!(interpret("abc", Scale::Auto), None);
    }

    #[test]
    fn plain_rating_players() {
        assert_eq!(players_for_plain_rating("4"), vec!["foobar2000", "Mp3tag"]);
        assert_eq!(
            players_for_plain_rating("80"),
            vec!["MusicBee", "MediaMonkey"]
        );
    }

    #[test]
    fn fmps_and_quodlibet_keys() {
        let f = text_finding(Location::Vorbis, "x".into(), "0.4", "FMPS_RATING");
        assert_eq!(f.stars, Some(2.0));
        assert!(f.players.contains(&"Clementine"));

        let f = text_finding(
            Location::Vorbis,
            "x".into(),
            "1.0",
            "RATING:quodlibet@lists.sacredchao.net",
        );
        assert_eq!(f.stars, Some(5.0));
        assert_eq!(f.players, vec!["Quod Libet / Ex Falso"]);
    }
}
