//! What we ask about a word, and what comes back.
//!
//! Provider-independent: the AI crate fills these in, the store caches them,
//! the UI shows them.

/// Languages offered for texts and translations (BCP 47 codes), in the
/// order the UI shows them. More are added gradually (docs/decisions.md, D3).
pub const LANGUAGES: [&str; 8] = ["en", "tr", "es", "it", "ru", "zh", "ja", "de"];

/// Fields a text can belong to. "general" is everyday and academic language;
/// the others make the AI prefer that profession's established terminology.
pub const DOMAINS: [&str; 4] = ["general", "software", "medicine", "law"];

/// How a domain is named to the AI. Empty for general texts: no
/// terminology hint at all, rather than a vague one.
pub fn domain_for_prompt(domain: &str) -> &'static str {
    match domain {
        "software" => "software engineering",
        "medicine" => "medicine",
        "law" => "law",
        _ => "",
    }
}

/// "Translate this": a sentence or a few (see `text::sentences_around`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslationRequest {
    pub text: String,
    /// BCP 47 codes, e.g. "en" and "tr".
    pub source_lang: String,
    pub target_lang: String,
    /// As in `AnalysisRequest`: empty for general texts.
    pub domain: String,
}

impl TranslationRequest {
    /// The longest text sent in one request: a long paragraph. Longer
    /// selections are refused rather than cut, so nothing is silently left
    /// out of the translation.
    pub const MAX_CHARS: usize = 3000;

    /// The cache key: translations share the AI answer cache with word
    /// analyses, under their own prefix.
    pub fn cache_key(&self, model: &str, prompt_version: u32) -> String {
        format!(
            "t{prompt_version}|{}|{}|{}|{model}|{}",
            self.source_lang,
            self.target_lang,
            self.domain,
            self.text.trim(),
        )
    }
}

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
    /// Field of the text as named to the AI (see `domain_for_prompt`);
    /// empty for general texts.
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
    fn general_texts_get_no_terminology_hint() {
        assert_eq!(domain_for_prompt("general"), "");
        assert_eq!(domain_for_prompt("software"), "software engineering");
        assert_eq!(domain_for_prompt("unknown"), "");
        for domain in DOMAINS {
            assert_eq!(domain_for_prompt(domain).is_empty(), domain == "general");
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
