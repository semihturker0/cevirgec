//! Rude-usage labels the extractor leaves unmapped.
//!
//! The app warns about a rude sense and never shows it first, but only if
//! the sense carries one of `RUDE_TAGS`. Wiktextract maps many labels to
//! those tags, not all: Turkish Wiktionary's "çok kaba" stays a raw tag, some
//! senses only say it through a category ("İngilizce kaba konuşma"), and an
//! English translation table sometimes only says it in its heading ("to have
//! sexual intercourse—obscene or vulgar"). This module turns those into
//! tags. Matches are exact, or whole words: "kabakgiller" (the squash family)
//! must not count as "kaba".

use cevirgec_core::pack::RUDE_TAGS;

use crate::wiktionary::{WSense, category_names};

/// Turkish Wiktionary raw tags, lowercased, and the tag each means.
const TURKISH_RAW_TAGS: &[(&str, &str)] = &[
    ("kaba", "vulgar"),
    ("çok kaba", "vulgar"),
    ("müstehcen", "obscene"),
    ("aşağılayıcı", "derogatory"),
    ("hakaret", "offensive"),
];

/// Ends of Turkish Wiktionary category names ("İngilizce kaba konuşma"), and
/// the tag each means.
const TURKISH_CATEGORY_ENDS: &[(&str, &str)] = &[
    (" kaba konuşma", "vulgar"),
    (" aşağılayıcı ifadeler", "derogatory"),
    (" hakaret yollu sözcükler", "offensive"),
];

/// Rude tags a target-edition sense implies through raw tags or categories.
pub fn rude_tags_of_sense(sense: &WSense) -> Vec<String> {
    let mut tags = Vec::new();
    for raw in &sense.raw_tags {
        let raw = raw.trim().to_lowercase();
        if let Some((_, tag)) = TURKISH_RAW_TAGS.iter().find(|(r, _)| *r == raw) {
            tags.push(tag.to_string());
        }
    }
    for category in category_names(&sense.categories) {
        let category = category.to_lowercase();
        if let Some((_, tag)) = TURKISH_CATEGORY_ENDS
            .iter()
            .find(|(end, _)| category.ends_with(end))
        {
            tags.push(tag.to_string());
        }
    }
    tags
}

/// Rude tags named as words in an English sense label ("obscene or
/// vulgar"). "offensive" is left out: in labels it is mostly the military
/// sense ("an offensive", "offensive weapon").
pub fn rude_tags_of_label(label: &str) -> Vec<String> {
    let label = label.to_lowercase();
    let words: Vec<&str> = label
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| !w.is_empty())
        .collect();
    RUDE_TAGS
        .iter()
        .filter(|tag| **tag != "offensive" && words.contains(tag))
        .map(|tag| tag.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sense(raw_tags: &[&str], categories: &[&str]) -> WSense {
        WSense {
            raw_tags: raw_tags.iter().map(|t| t.to_string()).collect(),
            categories: categories.iter().map(|c| json!(c)).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn turkish_raw_tags_and_categories_become_tags() {
        assert_eq!(rude_tags_of_sense(&sense(&["çok kaba"], &[])), ["vulgar"]);
        assert_eq!(
            rude_tags_of_sense(&sense(&[], &["İngilizce kaba konuşma"])),
            ["vulgar"]
        );
        assert_eq!(
            rude_tags_of_sense(&sense(&[], &["İngilizce hakaret yollu sözcükler"])),
            ["offensive"]
        );
    }

    #[test]
    fn look_alike_words_do_not_count() {
        assert!(
            rude_tags_of_sense(&sense(&["kabakgiller"], &["İngilizcede kabakgiller"])).is_empty()
        );
        assert!(rude_tags_of_sense(&sense(&["İnternet argosu"], &["İngilizce argo"])).is_empty());
    }

    #[test]
    fn labels_are_read_word_by_word() {
        assert_eq!(
            rude_tags_of_label("to have sexual intercourse—obscene or vulgar"),
            ["vulgar", "obscene"]
        );
        assert!(rude_tags_of_label("vulgarity in speech").is_empty());
        assert!(rude_tags_of_label("an offensive (military attack)").is_empty());
    }
}
