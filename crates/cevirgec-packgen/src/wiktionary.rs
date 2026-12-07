//! The parts of a Wiktextract JSONL line this tool reads.
//!
//! Wiktextract (https://github.com/tatuylonen/wiktextract) turns Wiktionary
//! pages into one JSON object per word, language and part of speech. Every
//! field is optional here: editions differ, and an unknown or missing field
//! must never stop a run over millions of lines.

use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct WEntry {
    pub word: String,
    pub lang_code: String,
    pub pos: String,
    pub senses: Vec<WSense>,
    pub sounds: Vec<WSound>,
    pub forms: Vec<WForm>,
    /// English edition: translation tables, per entry or per sense.
    pub translations: Vec<WTranslation>,
    pub categories: Vec<Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct WSense {
    pub glosses: Vec<String>,
    pub tags: Vec<String>,
    /// Labels the extractor could not map to English tags, as the edition
    /// writes them (Turkish Wiktionary: "çok kaba").
    pub raw_tags: Vec<String>,
    pub topics: Vec<String>,
    pub categories: Vec<Value>,
    pub examples: Vec<WExample>,
    pub translations: Vec<WTranslation>,
    /// Set when the sense only says "plural of X", "past tense of X".
    pub form_of: Vec<WLink>,
    pub alt_of: Vec<WLink>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct WExample {
    pub text: String,
    pub translation: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct WSound {
    pub ipa: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct WForm {
    pub form: String,
    pub tags: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct WLink {
    pub word: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct WTranslation {
    pub code: String,
    pub lang_code: String,
    pub word: String,
    /// The sense the translation table is for, in English ("not imprisoned").
    pub sense: String,
    pub tags: Vec<String>,
    /// Wiktextract's guess at which sense the table belongs to: one score per
    /// sense, space-separated. The highest score wins.
    #[serde(rename = "_dis1")]
    pub dis1: String,
}

impl WTranslation {
    pub fn language(&self) -> &str {
        if self.lang_code.is_empty() {
            &self.code
        } else {
            &self.lang_code
        }
    }

    /// Index of the sense this translation most likely belongs to, if the
    /// scores pick one.
    pub fn sense_index(&self) -> Option<usize> {
        let scores: Vec<u32> = self
            .dis1
            .split_whitespace()
            .filter_map(|s| s.parse().ok())
            .collect();
        let best = *scores.iter().max()?;
        if best == 0 {
            return None;
        }
        // A tie is no answer.
        let mut at_best = scores.iter().enumerate().filter(|(_, s)| **s == best);
        let (index, _) = at_best.next()?;
        at_best.next().is_none().then_some(index)
    }
}

/// Category names, whether the edition writes them as strings or objects.
pub fn category_names(values: &[Value]) -> impl Iterator<Item = &str> {
    values.iter().filter_map(|v| match v {
        Value::String(s) => Some(s.as_str()),
        Value::Object(o) => o.get("name").and_then(Value::as_str),
        _ => None,
    })
}

/// Parses one line, or `None` if it is not for `lang`. Lines for other
/// languages are skipped by a cheap text check before any parsing: the
/// English edition has millions of them.
pub fn parse_line(line: &str, lang: &str) -> Option<WEntry> {
    let needle = format!("\"lang_code\": \"{lang}\"");
    let compact = format!("\"lang_code\":\"{lang}\"");
    if !line.contains(&needle) && !line.contains(&compact) {
        return None;
    }
    let entry: WEntry = serde_json::from_str(line).ok()?;
    (entry.lang_code == lang).then_some(entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sense_index_needs_a_clear_winner() {
        let t = |d: &str| WTranslation {
            dis1: d.into(),
            ..Default::default()
        };
        assert_eq!(t("1 9 2").sense_index(), Some(1));
        assert_eq!(t("5 5 0").sense_index(), None);
        assert_eq!(t("0 0").sense_index(), None);
        assert_eq!(t("").sense_index(), None);
    }

    #[test]
    fn other_languages_are_skipped() {
        let fr = r#"{"word": "chat", "lang_code": "fr", "pos": "noun"}"#;
        let en = r#"{"word": "cat", "lang_code": "en", "pos": "noun", "unknown": [1]}"#;
        assert!(parse_line(fr, "en").is_none());
        assert_eq!(parse_line(en, "en").unwrap().word, "cat");
    }
}
