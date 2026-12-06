//! Finding words inside a text.
//!
//! All positions are **byte offsets** into a UTF-8 `&str`, because that is
//! what Rust slicing and the UI toolkit both use. A Turkish `ş` is two bytes,
//! so byte offsets and "character counts" differ: never mix them.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

/// Returns the byte range of the word that contains `offset`.
///
/// `offset` may point anywhere inside the word or just past its last
/// character (where a click on the right half of the last letter lands).
/// Returns `None` for spaces, punctuation and out-of-range offsets.
///
/// Word boundaries follow Unicode UAX #29, which is right for languages that
/// separate words with spaces. Chinese and Japanese need a dictionary-based
/// segmenter (ICU4X); that comes later.
pub fn word_at(text: &str, offset: usize) -> Option<Range<usize>> {
    if offset > text.len() {
        return None;
    }
    text.split_word_bound_indices()
        .map(|(start, piece)| (start..start + piece.len(), piece))
        .filter(|(_, piece)| piece.chars().any(char::is_alphanumeric))
        .find(|(range, _)| range.start <= offset && offset <= range.end)
        .map(|(range, _)| range)
}

/// Returns the sentence that contains `offset`, without surrounding spaces.
///
/// Used as the context saved with a card. Sentence boundaries follow
/// Unicode UAX #29; abbreviations like "e.g." can still split a sentence.
pub fn sentence_at(text: &str, offset: usize) -> Option<&str> {
    if offset > text.len() {
        return None;
    }
    text.split_sentence_bound_indices()
        .find(|(start, piece)| *start <= offset && offset < start + piece.len())
        .map(|(_, piece)| piece.trim())
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str, offset: usize) -> Option<&str> {
        word_at(text, offset).map(|r| &text[r])
    }

    #[test]
    fn finds_word_from_inside_and_edges() {
        let t = "A cluster reaches consensus.";
        assert_eq!(word(t, 20), Some("consensus"));
        assert_eq!(word(t, 18), Some("consensus")); // first letter
        assert_eq!(word(t, 27), Some("consensus")); // just past the end
    }

    #[test]
    fn ignores_space_and_punctuation() {
        let t = "one, two";
        assert_eq!(word(t, 4), None); // the comma
        assert_eq!(word(t, 99), None);
    }

    #[test]
    fn keeps_contractions_and_numbers_whole() {
        assert_eq!(word("it's fine", 1), Some("it's"));
        assert_eq!(word("in 1954 too", 4), Some("1954"));
    }

    #[test]
    fn finds_the_sentence_around_a_word() {
        let t = "They first need to agree. A cluster reaches consensus here.\n\nNext.";
        let at = t.find("consensus").unwrap();
        assert_eq!(
            sentence_at(t, at),
            Some("A cluster reaches consensus here.")
        );
        assert_eq!(sentence_at(t, 0), Some("They first need to agree."));
        assert_eq!(sentence_at(t, 999), None);
    }

    #[test]
    fn handles_multibyte_letters() {
        let t = "çok güzel";
        // "güzel" starts at byte 5: "ç" is two bytes, "ok" two, the space one.
        assert_eq!(word(t, 5), Some("güzel"));
        assert_eq!(word(t, 0), Some("çok"));
    }
    #[test]
    fn handles_turkish_apostrophe() {
        let t = "İstanbul'da güzel";
        // The selection keeps the suffix; finding the lemma ("İstanbul") is a separate step.
        assert_eq!(word(t, 3), Some("İstanbul'da"));
    }
}
