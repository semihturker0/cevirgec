//! Term packs: word lists that answer lookups without asking the AI.
//!
//! A pack is one JSON file (optionally gzip-compressed) for one language
//! pair. The format is described for pack authors in docs/term-packs.md;
//! this module is its single source of truth. Bump `FORMAT` only for changes
//! old readers cannot handle; new optional fields do not need it.

use std::fmt;
use std::io::Read;

use serde::{Deserialize, Serialize};

use crate::card::{Timestamp, lemma_key};

/// The format version this code reads and writes.
pub const FORMAT: u32 = 1;

/// Usage labels that mark a sense as rude: shown as a warning, and such
/// senses never come first.
pub const RUDE_TAGS: &[&str] = &[
    "vulgar",
    "offensive",
    "derogatory",
    "pejorative",
    "slur",
    "obscene",
];

/// True if `tags` hold one of `RUDE_TAGS`.
pub fn is_rude(tags: &[String]) -> bool {
    tags.iter().any(|t| RUDE_TAGS.contains(&t.as_str()))
}

/// Packs larger than this (uncompressed) are refused, so a broken or hostile
/// file cannot exhaust memory.
pub const MAX_PACK_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermPack {
    pub format: u32,
    /// Stable identifier, e.g. "wiktionary-en-tr". A pack with the same id
    /// replaces the installed one.
    pub id: String,
    /// Shown to the user, e.g. "Wiktionary English → Turkish".
    pub name: String,
    /// Any text that sorts by age works; dates ("2026.10.01") are easiest.
    pub version: String,
    /// Language of the terms and of the text they are looked up in.
    pub source: String,
    /// Language of meanings and explanations.
    pub target: String,
    /// A field ("software", "medicine", "law") for packs that only make
    /// sense there; empty for packs that serve every text.
    #[serde(default)]
    pub domain: String,
    /// SPDX identifier, e.g. "CC-BY-SA-4.0" or "CC0-1.0".
    pub license: String,
    /// Who made the content and where it came from, as the license asks.
    /// Shown next to every answer from the pack.
    pub attribution: String,
    /// A web page about the pack or its source.
    #[serde(default)]
    pub url: String,
    pub entries: Vec<Entry>,
}

/// One word or phrase in one part of speech.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Entry {
    /// Dictionary form, e.g. "commit" or "load balancer".
    pub term: String,
    /// Part of speech, as the source names it ("noun", "verb"...).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pos: String,
    /// IPA, or empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pronunciation: String,
    /// Other spellings of the term in a text that should find this entry:
    /// inflections ("commits", "committed"), plurals, variants.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forms: Vec<String>,
    /// Short equivalents in the target language, most common first, e.g.
    /// ["özgür", "serbest"]. Shown as the meaning when present.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub equivalents: Vec<String>,
    pub senses: Vec<Sense>,
}

/// One meaning of an entry.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Sense {
    /// A few words in the target language. May be empty when `gloss` says it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub meaning: String,
    /// A definition in the target language.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub gloss: String,
    /// A short label for the sense in the source language, when there is no
    /// gloss in the target language (e.g. "not imprisoned").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hint: String,
    /// Subject areas in English, e.g. ["informatics"], ["medicine"]. Used to
    /// put the sense first in texts of that field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub topics: Vec<String>,
    /// Usage labels in English, e.g. ["informal"], ["archaic"].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// A sentence in the source language, and its translation.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub example: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub example_translation: String,
}

#[derive(Debug)]
pub enum PackError {
    /// Not JSON, or not this shape. The text says where.
    Invalid(String),
    /// Written for a newer cevirgec.
    NewerFormat(u32),
    TooLarge,
    Io(std::io::Error),
}

impl PackError {
    /// A short code for the UI, like `ImportError::code`.
    pub fn code(&self) -> &'static str {
        match self {
            PackError::Invalid(_) => "invalid_pack",
            PackError::NewerFormat(_) => "newer_pack",
            PackError::TooLarge => "too_large",
            PackError::Io(_) => "unreadable",
        }
    }
}

impl fmt::Display for PackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PackError::Invalid(why) => write!(f, "not a valid term pack: {why}"),
            PackError::NewerFormat(v) => {
                write!(f, "term pack format {v} is newer than this app ({FORMAT})")
            }
            PackError::TooLarge => write!(f, "term pack is too large"),
            PackError::Io(e) => write!(f, "term pack could not be read: {e}"),
        }
    }
}

impl std::error::Error for PackError {}

impl TermPack {
    /// Reads a pack from JSON bytes, gzip-compressed or not, and checks it.
    pub fn from_bytes(bytes: &[u8]) -> Result<TermPack, PackError> {
        let json = if bytes.starts_with(&[0x1f, 0x8b]) {
            let mut out = Vec::new();
            flate2::read::GzDecoder::new(bytes)
                .take(MAX_PACK_BYTES + 1)
                .read_to_end(&mut out)
                .map_err(PackError::Io)?;
            out
        } else {
            bytes.to_vec()
        };
        if json.len() as u64 > MAX_PACK_BYTES {
            return Err(PackError::TooLarge);
        }
        // Look at the format number first: a newer pack may not parse as
        // this version's shape, and "update the app" is the useful message.
        #[derive(Deserialize)]
        struct Header {
            format: u32,
        }
        let header: Header =
            serde_json::from_slice(&json).map_err(|e| PackError::Invalid(e.to_string()))?;
        if header.format > FORMAT {
            return Err(PackError::NewerFormat(header.format));
        }
        let pack: TermPack =
            serde_json::from_slice(&json).map_err(|e| PackError::Invalid(e.to_string()))?;
        pack.check()?;
        Ok(pack)
    }

    /// Gzip-compressed JSON, as packs are shipped.
    pub fn to_gzip(&self) -> Vec<u8> {
        use std::io::Write;
        let json = serde_json::to_vec(self).expect("a pack always serializes");
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        gz.write_all(&json).expect("writing to memory cannot fail");
        gz.finish().expect("writing to memory cannot fail")
    }

    /// The rules a pack must follow beyond its JSON shape.
    pub fn check(&self) -> Result<(), PackError> {
        let invalid = |why: String| Err(PackError::Invalid(why));
        if self.id.trim().is_empty() || self.name.trim().is_empty() {
            return invalid("id and name must not be empty".into());
        }
        if self.source.trim().is_empty() || self.target.trim().is_empty() {
            return invalid("source and target languages must be set".into());
        }
        if self.source == self.target {
            return invalid("source and target are the same language".into());
        }
        // Content under someone's license must say whose it is.
        if self.license.trim().is_empty() || self.attribution.trim().is_empty() {
            return invalid("license and attribution must not be empty".into());
        }
        for (i, entry) in self.entries.iter().enumerate() {
            if entry.term.trim().is_empty() {
                return invalid(format!("entry {i} has no term"));
            }
            let says_something = !entry.equivalents.is_empty()
                || entry
                    .senses
                    .iter()
                    .any(|s| !s.meaning.is_empty() || !s.gloss.is_empty());
            if !says_something {
                return invalid(format!("entry {i} ({}) has no meaning", entry.term));
            }
        }
        Ok(())
    }
}

/// An installed pack, without its entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub source: String,
    pub target: String,
    pub domain: String,
    pub license: String,
    pub attribution: String,
    pub url: String,
    /// How many entries it holds.
    pub entries: u32,
    /// Disabled packs stay installed but answer nothing.
    pub enabled: bool,
    pub installed_at: Timestamp,
}

/// One entry found for a lookup, with the pack it came from: the UI must
/// show the license and attribution next to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackMatch {
    pub pack_id: String,
    pub pack_name: String,
    pub pack_domain: String,
    pub license: String,
    pub attribution: String,
    /// True if the lookup found one of the entry's `forms` rather than its
    /// term ("left" finds "leave" this way).
    pub by_form: bool,
    /// Senses already in the order to show them (see `rank_matches`).
    pub entry: Entry,
}

/// The key a term or form is found by: words separated by one space,
/// lowercased the way the language lowercases ("load  Balancer" →
/// "load balancer"; Turkish "IŞIK" → "ışık").
pub fn term_key(term: &str, lang: &str) -> String {
    let words: Vec<&str> = term.split_whitespace().collect();
    lemma_key(&words.join(" "), lang)
}

/// Wiktionary topics that belong to a text's field. A sense with one of
/// them comes first in texts of that field.
pub fn domain_topics(domain: &str) -> &'static [&'static str] {
    match domain {
        "software" => &[
            "informatics",
            "computing",
            "computer-science",
            "computer-hardware",
            "programming",
            "software",
            "databases",
            "networking",
            "Internet",
        ],
        "medicine" => &[
            "medicine",
            "anatomy",
            "physiology",
            "pathology",
            "pharmacology",
            "illness",
            "surgery",
            "dentistry",
            "immunology",
            "oncology",
            "cardiology",
            "neurology",
            "psychiatry",
        ],
        "law" => &[
            "law",
            "legal",
            "criminal-law",
            "civil-law",
            "international-law",
        ],
        _ => &[],
    }
}

fn matches_domain(sense: &Sense, topics: &[&str]) -> bool {
    sense.topics.iter().any(|t| topics.contains(&t.as_str()))
}

/// Puts each entry's senses, and the entries themselves, in the order to
/// show them for a text of `domain`.
///
/// Senses: rude ones last, so a rude sense is never the first answer while
/// another exists; before them, senses of the text's field. Otherwise the
/// pack's own order, which puts the most common sense first.
///
/// Entries: entries with nothing but rude senses last; an entry found by its
/// term before one found by a form; a pack made for this field before a
/// general one; an entry with a sense of this field before others; then the
/// entry with more (non-rude) senses, which is usually the more common
/// word ("run" the verb before "run" the adjective). Packs list entries
/// alphabetically by part of speech, so without this "adj" would win.
pub fn rank_matches(matches: &mut [PackMatch], domain: &str) {
    let topics = domain_topics(domain);
    for m in matches.iter_mut() {
        // sort_by_key is stable: equal senses keep the pack's order.
        m.entry
            .senses
            .sort_by_key(|s| (is_rude(&s.tags), !matches_domain(s, topics)));
    }
    matches.sort_by_key(|m| {
        let senses = &m.entry.senses;
        let all_rude = !senses.is_empty() && senses.iter().all(|s| is_rude(&s.tags));
        let field_pack = !m.pack_domain.is_empty() && m.pack_domain == domain;
        let field_sense = senses
            .iter()
            .any(|s| !is_rude(&s.tags) && matches_domain(s, topics));
        let polite = senses.iter().filter(|s| !is_rude(&s.tags)).count();
        (
            all_rude,
            m.by_form,
            !field_pack,
            !field_sense,
            std::cmp::Reverse(polite),
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack() -> TermPack {
        TermPack {
            format: FORMAT,
            id: "test-en-tr".into(),
            name: "Test".into(),
            version: "1".into(),
            source: "en".into(),
            target: "tr".into(),
            domain: String::new(),
            license: "CC0-1.0".into(),
            attribution: "Written for the tests".into(),
            url: String::new(),
            entries: vec![Entry {
                term: "commit".into(),
                pos: "verb".into(),
                forms: vec!["commits".into(), "committed".into()],
                equivalents: vec!["işlemek".into()],
                senses: vec![Sense {
                    gloss: "Bir değişikliği kalıcı olarak kaydetmek.".into(),
                    topics: vec!["programming".into()],
                    ..Default::default()
                }],
                ..Default::default()
            }],
        }
    }

    #[test]
    fn round_trips_through_gzip() {
        let pack = pack();
        let bytes = pack.to_gzip();
        assert_eq!(&bytes[..2], &[0x1f, 0x8b]);
        assert_eq!(TermPack::from_bytes(&bytes).unwrap(), pack);
    }

    #[test]
    fn plain_json_is_read_and_empty_fields_are_left_out() {
        let json = serde_json::to_string(&pack()).unwrap();
        assert!(!json.contains("pronunciation")); // empty: not written
        assert_eq!(TermPack::from_bytes(json.as_bytes()).unwrap(), pack());
    }

    #[test]
    fn newer_format_is_refused_with_its_own_error() {
        let json = r#"{"format": 99, "whatever": true}"#;
        assert!(matches!(
            TermPack::from_bytes(json.as_bytes()),
            Err(PackError::NewerFormat(99))
        ));
    }

    #[test]
    fn license_and_attribution_are_required() {
        let mut p = pack();
        p.attribution = " ".into();
        assert_eq!(p.check().unwrap_err().code(), "invalid_pack");
    }

    #[test]
    fn entries_must_say_something() {
        let mut p = pack();
        p.entries[0].equivalents.clear();
        p.entries[0].senses[0].gloss.clear();
        assert!(p.check().is_err());
        assert!(TermPack::from_bytes(b"not json").is_err());
    }

    #[test]
    fn keys_join_words_with_one_space_and_lowercase_per_language() {
        assert_eq!(term_key("  Load \t Balancer ", "en"), "load balancer");
        assert_eq!(term_key("IŞIK", "tr"), "ışık");
        assert_eq!(term_key("IRON", "en"), "iron");
    }

    fn sense(meaning: &str, topics: &[&str], tags: &[&str]) -> Sense {
        Sense {
            meaning: meaning.into(),
            topics: topics.iter().map(|t| t.to_string()).collect(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            ..Default::default()
        }
    }

    fn found(term: &str, by_form: bool, pack_domain: &str, senses: Vec<Sense>) -> PackMatch {
        PackMatch {
            pack_id: "p".into(),
            pack_name: "P".into(),
            pack_domain: pack_domain.into(),
            license: "CC0-1.0".into(),
            attribution: "tests".into(),
            by_form,
            entry: Entry {
                term: term.into(),
                senses,
                ..Default::default()
            },
        }
    }

    fn meanings(m: &PackMatch) -> Vec<&str> {
        m.entry.senses.iter().map(|s| s.meaning.as_str()).collect()
    }

    #[test]
    fn senses_of_the_text_field_come_first() {
        let mut m = vec![found(
            "bug",
            false,
            "",
            vec![
                sense("böcek", &[], &[]),
                sense("hata", &["programming"], &[]),
            ],
        )];
        rank_matches(&mut m, "general");
        assert_eq!(meanings(&m[0]), ["böcek", "hata"]); // pack order kept
        rank_matches(&mut m, "software");
        assert_eq!(meanings(&m[0]), ["hata", "böcek"]);
    }

    #[test]
    fn a_rude_sense_is_never_first_unless_it_is_all_there_is() {
        let mut m = vec![
            found("cock", false, "", vec![sense("kaba", &[], &["vulgar"])]),
            found(
                "cock",
                false,
                "",
                vec![
                    sense("kaba anlam", &["anatomy"], &["vulgar"]),
                    sense("horoz", &[], &[]),
                ],
            ),
        ];
        // Even in a medical text, where the rude sense's topic matches.
        rank_matches(&mut m, "medicine");
        assert_eq!(meanings(&m[0]), ["horoz", "kaba anlam"]);
        assert_eq!(meanings(&m[1]), ["kaba"]); // kept, but last
    }

    #[test]
    fn term_before_form_and_field_pack_before_general() {
        let mut m = vec![
            found("leave", true, "", vec![sense("ayrılmak", &[], &[])]),
            found("left", false, "", vec![sense("sol", &[], &[])]),
            found("left", false, "law", vec![sense("bırakılan", &[], &[])]),
        ];
        rank_matches(&mut m, "law");
        let order: Vec<_> = m.iter().map(|m| meanings(m)[0]).collect();
        assert_eq!(order, ["bırakılan", "sol", "ayrılmak"]);
    }

    #[test]
    fn otherwise_the_entry_with_more_senses_comes_first() {
        let mut m = vec![
            found("run", false, "", vec![sense("erimiş", &[], &[])]),
            found(
                "run",
                false,
                "",
                vec![sense("koşmak", &[], &[]), sense("işletmek", &[], &[])],
            ),
        ];
        rank_matches(&mut m, "general");
        assert_eq!(meanings(&m[0]), ["koşmak", "işletmek"]);
    }
}
