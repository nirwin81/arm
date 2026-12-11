//! Converting a file's rating to another rating system and writing it to a
//! chosen location.

use std::borrow::Cow;
use std::error::Error;
use std::fs::File;
use std::path::Path;

use lofty::TextEncoding;
use lofty::ape::{ApeItem, ApeTag};
use lofty::config::WriteOptions;
use lofty::file::{AudioFile, FileType};
use lofty::id3::v2::{ExtendedTextFrame, Frame, Id3v2Tag, Id3v2Version, PopularimeterFrame};
use lofty::mp4::{Atom, AtomData, AtomIdent, Ilst};
use lofty::ogg::tag::VorbisComments;
use lofty::tag::{ItemValue, TagExt, TagType};

use crate::rating::{
    FileTags, Location, RatingFinding, TextKey, classify_key, is_rating_key, tag_parse_options,
};

/// POPM identifier used when a file has no POPM frame yet. Windows Media
/// Player's identifier is the one most other players also read.
pub const DEFAULT_POPM_EMAIL: &str = "Windows Media Player 9 Series";
/// Identifier used for a new Quod Libet style `RATING:<identifier>` field.
pub const DEFAULT_QUODLIBET_ID: &str = "quodlibet@lists.sacredchao.net";
/// `mean` used for new MP4 freeform atoms.
pub const DEFAULT_MP4_MEAN: &str = "com.apple.iTunes";

/// Which rating to convert, decided from what the file already holds.
#[derive(Debug, Clone, PartialEq)]
pub enum SourceDecision {
    /// Convert this rating (0–5 stars). `from` lists where it was found;
    /// `ignored` lists differing ratings that were passed over because an
    /// earlier one was used.
    Rating {
        stars: f32,
        from: Vec<String>,
        ignored: Vec<(String, f32)>,
    },
    /// No interpretable rating was found in the source location(s).
    NoRating,
    /// The only ratings present are 0, i.e. explicitly unrated.
    Unrated,
}

/// Choose the rating to convert. With `only`, just that location is used;
/// otherwise every location except `target`. If the ratings disagree, the
/// first non-zero one found wins and the rest are reported as ignored.
pub fn choose_source(
    findings: &[RatingFinding],
    only: Option<Location>,
    target: Location,
) -> SourceDecision {
    let candidates: Vec<(&RatingFinding, f32)> = findings
        .iter()
        .filter(|f| match only {
            Some(loc) => f.kind == loc,
            None => f.kind != target,
        })
        .filter_map(|f| f.stars.map(|s| (f, s)))
        .collect();

    if candidates.is_empty() {
        return SourceDecision::NoRating;
    }
    let rated: Vec<_> = candidates.iter().filter(|(_, s)| *s > 0.0).collect();
    let Some(&&(_, first)) = rated.first() else {
        return SourceDecision::Unrated;
    };
    let (same, ignored): (Vec<_>, Vec<_>) = rated
        .into_iter()
        .partition(|(_, s)| (s - first).abs() <= 0.01);
    SourceDecision::Rating {
        stars: first,
        from: same.iter().map(|(f, _)| f.location.clone()).collect(),
        ignored: ignored
            .iter()
            .map(|(f, s)| (f.location.clone(), *s))
            .collect(),
    }
}

/// The tag type that holds a location.
pub fn tag_type(target: Location) -> TagType {
    match target {
        Location::Id3v2Popm | Location::Id3v2Txxx(_) => TagType::Id3v2,
        Location::Vorbis(_) => TagType::VorbisComments,
        Location::Ape(_) => TagType::Ape,
        Location::Mp4Rate | Location::Mp4Freeform(_) => TagType::Mp4Ilst,
    }
}

/// Whether a location can be written at all. The "other field" locations
/// have no fixed field name, so there is nothing to write to.
pub fn is_writable_location(target: Location) -> bool {
    !matches!(
        target,
        Location::Id3v2Txxx(TextKey::Other)
            | Location::Vorbis(TextKey::Other)
            | Location::Ape(TextKey::Other)
            | Location::Mp4Freeform(TextKey::Other)
    )
}

/// Why `target` can't be written to a file of this type, if it can't.
pub fn unsupported_reason(file_type: FileType, target: Location) -> Option<String> {
    let tt = tag_type(target);
    if file_type.tag_support(tt).is_writable() {
        None
    } else {
        Some(format!(
            "{file_type:?} files can't store {} tags",
            tag_type_name(tt)
        ))
    }
}

fn tag_type_name(tt: TagType) -> &'static str {
    match tt {
        TagType::Id3v2 => "ID3v2",
        TagType::VorbisComments => "Vorbis comment",
        TagType::Ape => "APE",
        TagType::Mp4Ilst => "MP4",
        _ => "these",
    }
}

/// The value to store for `stars` in `target`'s rating system.
///
/// `existing` are the values already in the target location. They only
/// matter for a plain `RATING` field, which players store on either a 1–5 or
/// a 0–100 scale: an existing 1–5 value keeps that scale, otherwise 0–100 is
/// used (MediaMonkey / MusicBee).
pub fn target_value(target: Location, stars: f32, existing: &[&RatingFinding]) -> String {
    let stars = stars.clamp(0.0, 5.0);
    let percent = || ((stars * 20.0).round() as u32).to_string();
    match target {
        Location::Id3v2Popm => stars_to_popm(stars).to_string(),
        Location::Mp4Rate => percent(),
        Location::Id3v2Txxx(k)
        | Location::Vorbis(k)
        | Location::Ape(k)
        | Location::Mp4Freeform(k) => match k {
            TextKey::Fmps | TextKey::QuodLibet => unit_string(stars / 5.0),
            TextKey::Plain => {
                if five_scale(existing) {
                    (stars.round().max(1.0) as u32).to_string()
                } else {
                    percent()
                }
            }
            TextKey::Other => unreachable!("'other' locations are rejected before writing"),
        },
    }
}

/// The star rating `target_value` actually stores, after any rounding the
/// target's scale forces.
pub fn stored_stars(target: Location, stars: f32, existing: &[&RatingFinding]) -> f32 {
    let stars = stars.clamp(0.0, 5.0);
    match target {
        Location::Id3v2Popm => stars.round(),
        Location::Id3v2Txxx(TextKey::Plain)
        | Location::Vorbis(TextKey::Plain)
        | Location::Ape(TextKey::Plain)
        | Location::Mp4Freeform(TextKey::Plain)
            if five_scale(existing) =>
        {
            stars.round().max(1.0)
        }
        _ => stars,
    }
}

/// Whether the existing plain RATING values all use a 1–5 scale.
fn five_scale(existing: &[&RatingFinding]) -> bool {
    !existing.is_empty()
        && existing
            .iter()
            .all(|f| f.raw.parse::<u32>().is_ok_and(|v| (1..=5).contains(&v)))
}

/// Stars to the POPM byte most players use (whole stars only).
pub fn stars_to_popm(stars: f32) -> u8 {
    match stars.round() as u32 {
        0 => 0,
        1 => 1,
        2 => 64,
        3 => 128,
        4 => 196,
        _ => 255,
    }
}

/// A 0.0–1.0 value with up to two decimals and at least one, e.g. "0.8", "1.0".
fn unit_string(v: f32) -> String {
    let s = format!("{:.2}", v.clamp(0.0, 1.0));
    let s = s.trim_end_matches('0');
    if s.ends_with('.') {
        format!("{s}0")
    } else {
        s.to_string()
    }
}

/// Write `value` to every entry of `target` in the file at `path`, creating
/// a standard entry when there is none. All other tag data is kept.
pub fn write_rating(
    path: &Path,
    tags: &FileTags,
    target: Location,
    value: &str,
) -> Result<(), Box<dyn Error>> {
    let opts = WriteOptions::default();
    match target {
        Location::Id3v2Popm | Location::Id3v2Txxx(_) => {
            let mut tag = tags.id3v2.clone().unwrap_or_default();
            // Keep ID3v2.3 files as v2.3: lofty otherwise writes v2.4,
            // which some players (e.g. Windows Media Player) can't read.
            let v23 = tags.id3v2.is_some() && tag.original_version() == Id3v2Version::V3;
            edit_id3v2(&mut tag, target, value);
            tag.save_to_path(path, opts.clone().use_id3v23(v23))?;
        }
        Location::Vorbis(k) => {
            if tags.file_type == FileType::Flac {
                // FLAC pictures live in their own blocks, outside the tag. Saving
                // through the FlacFile keeps them; saving the bare tag would drop them.
                let mut flac =
                    lofty::flac::FlacFile::read_from(&mut File::open(path)?, tag_parse_options())?;
                // ID3v2 in FLAC is read-only in lofty; leave it untouched on disk.
                flac.remove_id3v2();
                let mut vc = flac.vorbis_comments().cloned().unwrap_or_default();
                edit_text(&mut VorbisEditor(&mut vc), k, value);
                flac.set_vorbis_comments(vc);
                flac.save_to_path(path, opts)?;
            } else {
                let mut vc = tags.vorbis.clone().unwrap_or_default();
                edit_text(&mut VorbisEditor(&mut vc), k, value);
                vc.save_to_path(path, opts)?;
            }
        }
        Location::Ape(k) => {
            let mut tag = tags.ape.clone().unwrap_or_default();
            edit_text(&mut ApeEditor(&mut tag), k, value);
            tag.save_to_path(path, opts)?;
        }
        Location::Mp4Rate => {
            let mut ilst = tags.ilst.clone().unwrap_or_default();
            let ident = AtomIdent::Fourcc(*b"rate");
            ilst.remove(&ident).for_each(drop);
            ilst.insert(Atom::new(ident, AtomData::UTF8(value.to_string())));
            ilst.save_to_path(path, opts)?;
        }
        Location::Mp4Freeform(k) => {
            let mut ilst = tags.ilst.clone().unwrap_or_default();
            edit_text(&mut IlstEditor(&mut ilst), k, value);
            ilst.save_to_path(path, opts)?;
        }
    }
    Ok(())
}

fn edit_id3v2(tag: &mut Id3v2Tag, target: Location, value: &str) {
    match target {
        Location::Id3v2Popm => {
            let rating: u8 = value.parse().expect("POPM value is a byte");
            let existing: Vec<(String, u64)> = tag
                .iter()
                .filter_map(|f| match f {
                    Frame::Popularimeter(p) => Some((p.email.to_string(), p.counter)),
                    _ => None,
                })
                .collect();
            if existing.is_empty() {
                tag.insert(Frame::Popularimeter(PopularimeterFrame::new(
                    DEFAULT_POPM_EMAIL.to_string(),
                    rating,
                    0,
                )));
            }
            // Same identifier replaces the old frame; play counters are kept.
            for (email, counter) in existing {
                tag.insert(Frame::Popularimeter(PopularimeterFrame::new(
                    email, rating, counter,
                )));
            }
        }
        Location::Id3v2Txxx(k) => edit_text(&mut Id3v2Editor(tag), k, value),
        _ => unreachable!(),
    }
}

/// Common shape of the text-keyed tag formats, so one routine can update
/// them all the same way.
trait TextFields {
    fn keys(&self) -> Vec<String>;
    fn remove_key(&mut self, key: &str);
    fn add(&mut self, key: &str, value: &str);
}

/// Replace every field of kind `k` with `value`, keeping the existing field
/// names (e.g. another player's `RATING:<email>`), or add the standard name.
fn edit_text(tag: &mut dyn TextFields, k: TextKey, value: &str) {
    let mut keys: Vec<String> = tag
        .keys()
        .into_iter()
        .filter(|key| is_rating_key(key) && classify_key(key) == k)
        .collect();
    keys.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    for key in &keys {
        tag.remove_key(key);
    }
    if keys.is_empty() {
        keys.push(default_key(k).to_string());
    }
    for key in &keys {
        tag.add(key, value);
    }
}

fn default_key(k: TextKey) -> Cow<'static, str> {
    match k {
        TextKey::Fmps => "FMPS_RATING".into(),
        TextKey::QuodLibet => format!("RATING:{DEFAULT_QUODLIBET_ID}").into(),
        TextKey::Plain => "RATING".into(),
        TextKey::Other => unreachable!("'other' locations are rejected before writing"),
    }
}

struct Id3v2Editor<'a>(&'a mut Id3v2Tag);
impl TextFields for Id3v2Editor<'_> {
    fn keys(&self) -> Vec<String> {
        (&*self.0)
            .into_iter()
            .filter_map(|f| match f {
                Frame::UserText(t) => Some(t.description.to_string()),
                _ => None,
            })
            .collect()
    }
    fn remove_key(&mut self, key: &str) {
        self.0.retain(
            |f| !matches!(f, Frame::UserText(t) if t.description.eq_ignore_ascii_case(key)),
        );
    }
    fn add(&mut self, key: &str, value: &str) {
        // Latin-1 is valid in both ID3v2.3 and v2.4; fall back to UTF-16 otherwise.
        let enc = if key.is_ascii() {
            TextEncoding::Latin1
        } else {
            TextEncoding::UTF16
        };
        self.0.insert(Frame::UserText(ExtendedTextFrame::new(
            enc,
            key.to_string(),
            value.to_string(),
        )));
    }
}

struct VorbisEditor<'a>(&'a mut VorbisComments);
impl TextFields for VorbisEditor<'_> {
    fn keys(&self) -> Vec<String> {
        self.0.items().map(|(k, _)| k.to_string()).collect()
    }
    fn remove_key(&mut self, key: &str) {
        self.0.remove(key).for_each(drop);
    }
    fn add(&mut self, key: &str, value: &str) {
        self.0.push(key.to_string(), value.to_string());
    }
}

struct ApeEditor<'a>(&'a mut ApeTag);
impl TextFields for ApeEditor<'_> {
    fn keys(&self) -> Vec<String> {
        (&*self.0)
            .into_iter()
            .map(|i| i.key().to_string())
            .collect()
    }
    fn remove_key(&mut self, key: &str) {
        self.0.remove(key);
    }
    fn add(&mut self, key: &str, value: &str) {
        if let Ok(item) = ApeItem::new(key.to_string(), ItemValue::Text(value.to_string())) {
            self.0.insert(item);
        }
    }
}

struct IlstEditor<'a>(&'a mut Ilst);
impl TextFields for IlstEditor<'_> {
    fn keys(&self) -> Vec<String> {
        (&*self.0)
            .into_iter()
            .filter_map(|a| match a.ident() {
                AtomIdent::Freeform { name, .. } => Some(name.to_string()),
                _ => None,
            })
            .collect()
    }
    fn remove_key(&mut self, key: &str) {
        self.0.retain(|a| {
            !matches!(a.ident(), AtomIdent::Freeform { name, .. } if name.eq_ignore_ascii_case(key))
        });
    }
    fn add(&mut self, key: &str, value: &str) {
        self.0.insert(Atom::new(
            AtomIdent::Freeform {
                mean: Cow::Borrowed(DEFAULT_MP4_MEAN),
                name: Cow::Owned(key.to_string()),
            },
            AtomData::UTF8(value.to_string()),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(raw: &str, stars: Option<f32>, kind: Location) -> RatingFinding {
        RatingFinding {
            location: format!("loc {raw}"),
            raw: raw.into(),
            stars,
            players: vec![],
            kind,
        }
    }

    #[test]
    fn conversions() {
        let fmps = Location::Vorbis(TextKey::Fmps);
        assert_eq!(target_value(fmps, 4.0, &[]), "0.8");
        assert_eq!(target_value(fmps, 5.0, &[]), "1.0");
        assert_eq!(target_value(fmps, 2.5, &[]), "0.5");
        assert_eq!(target_value(Location::Id3v2Popm, 4.0, &[]), "196");
        assert_eq!(target_value(Location::Id3v2Popm, 5.0, &[]), "255");
        assert_eq!(target_value(Location::Mp4Rate, 3.0, &[]), "60");
        let plain = Location::Vorbis(TextKey::Plain);
        assert_eq!(target_value(plain, 4.0, &[]), "80");
        let old = finding("2", Some(2.0), plain);
        assert_eq!(target_value(plain, 4.0, &[&old]), "4");
    }

    #[test]
    fn source_selection() {
        let popm = finding("196", Some(4.0), Location::Id3v2Popm);
        let plain = finding("80", Some(4.0), Location::Vorbis(TextKey::Plain));
        let fmps = finding("0.4", Some(2.0), Location::Vorbis(TextKey::Fmps));
        let zero = finding("0", Some(0.0), Location::Id3v2Popm);
        let target = Location::Vorbis(TextKey::Fmps);

        // Agreeing sources, ignoring the target's own stale value.
        assert!(matches!(
            choose_source(&[popm.clone(), plain.clone(), fmps.clone()], None, target),
            SourceDecision::Rating { stars: 4.0, .. }
        ));
        // Disagreement without -sr: the first one found wins.
        assert_eq!(
            choose_source(
                &[plain.clone(), fmps.clone(), popm.clone()],
                None,
                Location::Mp4Rate
            ),
            SourceDecision::Rating {
                stars: 4.0,
                from: vec!["loc 80".into(), "loc 196".into()],
                ignored: vec![("loc 0.4".into(), 2.0)],
            }
        );
        // A leading zero (unrated) value doesn't count as the first rating.
        assert!(matches!(
            choose_source(
                &[zero.clone(), fmps.clone(), plain.clone()],
                None,
                Location::Mp4Rate
            ),
            SourceDecision::Rating { stars: 2.0, .. }
        ));
        // -sr picks one even when others disagree.
        assert!(matches!(
            choose_source(&[plain, fmps], Some(target), Location::Mp4Rate),
            SourceDecision::Rating { stars: 2.0, .. }
        ));
        assert_eq!(
            choose_source(&[zero], None, target),
            SourceDecision::Unrated
        );
        assert_eq!(choose_source(&[], None, target), SourceDecision::NoRating);
    }

    #[test]
    fn other_locations_not_writable() {
        assert!(!is_writable_location(Location::Vorbis(TextKey::Other)));
        assert!(is_writable_location(Location::Vorbis(TextKey::Fmps)));
        assert!(is_writable_location(Location::Id3v2Popm));
    }
}
