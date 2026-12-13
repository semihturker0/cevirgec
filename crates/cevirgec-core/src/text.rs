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

/// The byte ranges of all words in `text`, in order (the same words
/// [`word_at`] finds).
pub fn words(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    text.split_word_bound_indices()
        .filter(|(_, piece)| piece.chars().any(char::is_alphanumeric))
        .map(|(start, piece)| start..start + piece.len())
}

/// Returns the sentence that contains `offset`, without surrounding spaces.
///
/// Used as the context saved with a card. Sentence boundaries follow
/// Unicode UAX #29; abbreviations like "e.g." can still split a sentence.
pub fn sentence_at(text: &str, offset: usize) -> Option<&str> {
    sentence_range_at(text, offset).map(|range| &text[range])
}

/// Where [`sentence_at`]'s sentence is in `text` (a byte range).
pub fn sentence_range_at(text: &str, offset: usize) -> Option<Range<usize>> {
    if offset > text.len() {
        return None;
    }
    let (start, piece) = text
        .split_sentence_bound_indices()
        .find(|(start, piece)| *start <= offset && offset < start + piece.len())?;
    let lead = piece.len() - piece.trim_start().len();
    let trimmed = piece.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(start + lead..start + lead + trimmed.len())
}

/// The most words a selection may have and still be looked up as a term.
pub const MAX_PHRASE_WORDS: usize = 6;

/// True if `selection` is a word or a short phrase: at most
/// `MAX_PHRASE_WORDS` words, within one sentence. Anything longer is
/// translated instead of analysed (a word analysis has no room for it).
pub fn is_phrase(selection: &str) -> bool {
    let words = selection.unicode_words().count();
    // A plain loop: `.filter().count()` would call the sentence iterator's
    // `size_hint`, which underflows in unicode-segmentation 1.13 (a panic in
    // debug builds) when it has nothing left.
    let mut sentences = 0;
    for piece in selection.split_sentence_bounds() {
        if piece.chars().any(char::is_alphanumeric) {
            sentences += 1;
        }
    }
    (1..=MAX_PHRASE_WORDS).contains(&words) && sentences <= 1
}

/// The whole sentences that `start..end` touches, without surrounding
/// spaces: one sentence for a word, several for a selection across them.
/// What "Translate sentence" translates.
pub fn sentences_around(text: &str, start: usize, end: usize) -> Option<&str> {
    let end = end.max(start + 1).min(text.len());
    let mut from = None;
    let mut to = None;
    for (at, piece) in text.split_sentence_bound_indices() {
        let piece_end = at + piece.len();
        if from.is_none() && start < piece_end {
            from = Some(at);
        }
        if from.is_some() && at < end {
            to = Some(piece_end);
        }
    }
    let (from, to) = (from?, to?);
    Some(text[from..to].trim()).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_sentence_range_matches_the_sentence() {
        let text = "First one.  Second one here. Third.";
        let at = text.find("one here").unwrap();
        let range = super::sentence_range_at(text, at).unwrap();
        assert_eq!(&text[range], "Second one here.");
        assert_eq!(super::sentence_at(text, at), Some("Second one here."));
    }

    use super::*;

    #[test]
    fn words_are_listed_without_spaces_or_punctuation() {
        let text = "Bir kartı, iki-üç söz!";
        let found: Vec<&str> = words(text).map(|r| &text[r]).collect();
        assert_eq!(found, ["Bir", "kartı", "iki", "üç", "söz"]);
    }

    #[test]
    fn words_and_short_phrases_are_terms_longer_selections_are_not() {
        assert!(is_phrase("consensus"));
        assert!(is_phrase("reaches consensus"));
        assert!(is_phrase("state-of-the-art"));
        assert!(is_phrase("even if some of them crash"));
        assert!(!is_phrase("even if some of them crash or"));
        assert!(!is_phrase("to agree. A cluster"));
        assert!(!is_phrase(""));
        assert!(!is_phrase("  ,  "));
    }

    #[test]
    fn translates_whole_sentences_around_a_selection() {
        let t = "First one. A cluster reaches consensus. Last one here.";
        let at = t.find("consensus").unwrap();
        // A word: its sentence.
        assert_eq!(
            sentences_around(t, at, at + 9),
            Some("A cluster reaches consensus.")
        );
        // Across two sentences: both, whole.
        let from = t.find("cluster").unwrap();
        let to = t.find("Last").unwrap() + 4;
        assert_eq!(
            sentences_around(t, from, to),
            Some("A cluster reaches consensus. Last one here.")
        );
        // A caret with nothing selected still gets its sentence.
        assert_eq!(sentences_around(t, 2, 2), Some("First one."));
        assert_eq!(sentences_around(t, 999, 1000), None);
        assert_eq!(sentences_around("", 0, 0), None);
    }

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
