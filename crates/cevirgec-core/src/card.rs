//! A vocabulary card: one word or phrase the user wants to remember.

/// Seconds since 1970-01-01 UTC. The core never reads the clock itself:
/// callers pass the time in, so tests can pick any moment they like.
pub type Timestamp = i64;

/// What the user saves. Everything the card needs that is not decided by
/// the store (id, creation time).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCard {
    /// The text as it appeared, e.g. "İstanbul'da".
    pub term: String,
    /// Dictionary form, e.g. "İstanbul". Duplicate checks use this.
    pub lemma: String,
    /// Meaning in the target language, in this context.
    pub meaning: String,
    /// The sentence the term was found in.
    pub context: String,
    /// BCP 47 language codes, e.g. "en" and "tr".
    pub source_lang: String,
    pub target_lang: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    /// UUIDv7 as text: unique across devices without coordination, and
    /// sorts by creation time.
    pub id: String,
    pub term: String,
    pub lemma: String,
    pub meaning: String,
    pub context: String,
    pub source_lang: String,
    pub target_lang: String,
    pub created_at: Timestamp,
}

/// The key two cards are compared by: same lemma, same language pair.
///
/// `lang` is the lemma's language (the card's source language), because
/// lowercasing depends on it: in Turkish "I" becomes "ı" and "İ" becomes
/// "i", while Rust's `to_lowercase` always follows the English rule.
pub fn lemma_key(lemma: &str, lang: &str) -> String {
    if lang == "tr" {
        lemma
            .trim()
            .replace('I', "ı")
            .replace('İ', "i")
            .to_lowercase()
    } else {
        lemma.trim().to_lowercase()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turkish_dotless_i() {
        assert_eq!(lemma_key("IŞIK", "tr"), "ışık");
        assert_eq!(lemma_key("İSTANBUL", "tr"), "istanbul");
        assert_eq!(lemma_key("IRON", "en"), "iron"); // İngilizce eskisi gibi kalmalı
    }
}
