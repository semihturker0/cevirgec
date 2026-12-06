//! What we ask about a word, and what comes back.
//!
//! Provider-independent: the AI crate fills these in, the store caches them,
//! the UI shows them.

/// "What does `term` mean in `sentence`?"
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalysisRequest {
    /// The tapped word or phrase, as it appears.
    pub term: String,
    /// The sentence around it: the meaning depends on it.
    pub sentence: String,
    /// BCP 47 codes, e.g. "en" and "tr".
    pub source_lang: String,
    pub target_lang: String,
    /// Field of the text ("software", "medicine", ...); empty for general.
    pub domain: String,
}

impl AnalysisRequest {
    /// The cache key: the same question to the same model gets the same
    /// answer for free. `prompt_version` is part of it so that improving the
    /// prompt does not keep serving answers to the old one.
    ///
    /// Kept as readable text rather than a hash: it is stable across Rust
    /// versions and easy to inspect in the database.
    pub fn cache_key(&self, model: &str, prompt_version: u32) -> String {
        format!(
            "v{prompt_version}|{}|{}|{}|{model}|{}|{}",
            self.source_lang,
            self.target_lang,
            self.domain,
            self.term.trim().to_lowercase(),
            self.sentence.trim(),
        )
    }
}

/// The answer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WordAnalysis {
    /// Dictionary form, in the source language.
    pub lemma: String,
    /// In the target language, e.g. "isim".
    pub part_of_speech: String,
    /// IPA, or empty.
    pub pronunciation: String,
    /// A few words in the target language: the sense in this sentence.
    pub meaning: String,
    /// One short sentence in the target language.
    pub explanation: String,
    /// An example sentence in the source language.
    pub example: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(term: &str) -> AnalysisRequest {
        AnalysisRequest {
            term: term.into(),
            sentence: "A cluster reaches consensus.".into(),
            source_lang: "en".into(),
            target_lang: "tr".into(),
            domain: "software".into(),
        }
    }

    #[test]
    fn cache_key_ignores_case_of_the_term_but_not_the_model() {
        let a = request("Consensus").cache_key("model-a", 1);
        assert_eq!(a, request("consensus").cache_key("model-a", 1));
        assert_ne!(a, request("consensus").cache_key("model-b", 1));
        assert_ne!(a, request("consensus").cache_key("model-a", 2));
    }
}
