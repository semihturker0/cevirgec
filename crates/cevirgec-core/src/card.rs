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
    /// The user's own labels, e.g. ["ielts", "week3"]. See `parse_tags`.
    pub tags: Vec<String>,
    pub created_at: Timestamp,
    /// When the user last edited the meaning or tags (equal to `created_at`
    /// until then). Sync keeps the edit with the latest time.
    pub updated_at: Timestamp,
}

impl Card {
    /// True if every word of `query` appears in the term, lemma, meaning or
    /// tags. Case and the Turkish dotted/dotless i are ignored: "ışık",
    /// "işik" and "IŞIK" all find each other (see `fold`). The sentence is
    /// not searched: almost every query would match some sentence. An empty
    /// query matches every card.
    pub fn matches(&self, query: &str) -> bool {
        let haystack = fold(&format!(
            "{} {} {} {}",
            self.term,
            self.lemma,
            self.meaning,
            self.tags.join(" ")
        ));
        query
            .split_whitespace()
            .all(|word| haystack.contains(&fold(word)))
    }
}

/// Turns what the user typed into a tag list: words split on spaces or
/// commas, a leading '#' dropped, duplicates removed (first one kept).
pub fn parse_tags(input: &str) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for tag in input
        .split(|c: char| c.is_whitespace() || c == ',')
        .map(|t| t.trim_start_matches('#'))
        .filter(|t| !t.is_empty())
    {
        if !tags.iter().any(|t| fold(t) == fold(tag)) {
            tags.push(tag.to_owned());
        }
    }
    tags
}

/// Lowercase for searching. All four Turkish i's (I, İ, ı, i) become "i":
/// the user may not know, or bother to type, which one a word uses.
fn fold(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'I' | 'İ' | 'ı' => 'i',
            c => c,
        })
        .collect::<String>()
        .to_lowercase()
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

    fn card(term: &str, meaning: &str, tags: &[&str]) -> Card {
        Card {
            id: "id".into(),
            term: term.into(),
            lemma: term.into(),
            meaning: meaning.into(),
            context: "Context is not searched.".into(),
            source_lang: "en".into(),
            target_lang: "tr".into(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            created_at: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn search_looks_at_term_meaning_and_tags() {
        let c = card("Consensus", "uzlaşı, ortak karar", &["ielts", "Politika"]);
        assert!(c.matches(""));
        assert!(c.matches("consensus"));
        assert!(c.matches("UZLAŞI"));
        assert!(c.matches("ortak karar")); // every word must appear
        assert!(c.matches("politika ielts"));
        assert!(!c.matches("ortak oy"));
        assert!(!c.matches("context")); // the sentence is left out
    }

    #[test]
    fn search_ignores_which_turkish_i() {
        let c = card("IŞIK", "light", &[]);
        assert!(c.matches("ışık"));
        assert!(c.matches("işik")); // ş stays ş: only the i's fold
        assert!(card("İstanbul", "", &[]).matches("istanbul"));
    }

    #[test]
    fn tags_are_split_and_deduplicated() {
        assert_eq!(
            parse_tags(" ielts, #tıp  week3 IELTS "),
            ["ielts", "tıp", "week3"]
        );
        assert!(parse_tags(" , # ").is_empty());
    }
}
