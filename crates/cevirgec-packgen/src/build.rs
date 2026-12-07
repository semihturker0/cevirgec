//! Turns Wiktionary entries into a term pack.
//!
//! Two sources are combined for a pack of words in language L explained in
//! language T:
//!
//! - the Wiktionary edition written in T (here: Turkish Wiktionary), whose
//!   entries for L-words have definitions and examples in T;
//! - the English Wiktionary, whose translation tables give short
//!   T-equivalents per sense, and whose L-entries have pronunciations and
//!   inflected forms.
//!
//! Output is sorted, so the same input always gives the same pack.

use std::collections::{BTreeMap, HashMap};

use cevirgec_core::pack::{Entry, FORMAT, Sense, TermPack, is_rude};

use crate::filter;
use crate::labels::{rude_tags_of_label, rude_tags_of_sense};
use crate::wiktionary::WEntry;

/// At most this many equivalents per entry: past a handful they stop
/// helping and start burying the common ones.
const MAX_EQUIVALENTS: usize = 8;

/// Forms not worth finding an entry by: markup, and spellings no modern
/// text uses.
const SKIPPED_FORM_TAGS: &[&str] = &[
    "table-tags",
    "inflection-template",
    "romanization",
    "class",
    "obsolete",
    "archaic",
    "dialectal",
    "misspelling",
    "nonstandard",
];

/// Tags that only describe the source's markup, never shown.
const NOISE_TAGS: &[&str] = &[
    "no-gloss",
    "form-of",
    "alt-of",
    "table-tags",
    "inflection-template",
];

type Key = (String, String); // (term, part of speech)

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Stats {
    /// Senses left out because they only name a person.
    pub senses_names: usize,
    pub translations_used: usize,
}

#[derive(Default)]
struct English {
    pronunciation: String,
    forms: Vec<String>,
    translations: Vec<Translation>,
}

/// A target-language equivalent from a translation table, with what is
/// known about the sense it is for.
struct Translation {
    word: String,
    /// The sense in English, e.g. "not imprisoned".
    label: String,
    topics: Vec<String>,
    tags: Vec<String>,
}

#[derive(Default)]
pub struct Builder {
    target: String,
    entries: BTreeMap<Key, Entry>,
    english: BTreeMap<Key, English>,
    /// (dictionary form, other form): "go" ← "went".
    forms_of: Vec<(String, String)>,
    stats: Stats,
}

impl Builder {
    /// `target` is the language meanings are written in, e.g. "tr".
    pub fn new(target: &str) -> Self {
        Builder {
            target: target.into(),
            ..Default::default()
        }
    }

    /// An entry from the Wiktionary edition written in the target language.
    pub fn add_target_edition(&mut self, w: WEntry) {
        if filter::is_name_pos(&w.pos) || w.word.trim().is_empty() {
            return;
        }
        let mut senses = Vec::new();
        for s in &w.senses {
            // "plural of X": a form of another entry, not a sense.
            if let Some(link) = s.form_of.iter().chain(&s.alt_of).next() {
                if !link.word.trim().is_empty() {
                    self.forms_of.push((link.word.clone(), w.word.clone()));
                }
                continue;
            }
            if filter::is_name_sense(s) {
                self.stats.senses_names += 1;
                continue;
            }
            let Some(gloss) = s.glosses.last().map(|g| g.trim()).filter(|g| !g.is_empty()) else {
                continue;
            };
            let example = s.examples.iter().find(|e| !e.text.trim().is_empty());
            let mut tags = s.tags.clone();
            tags.extend(rude_tags_of_sense(s));
            senses.push(Sense {
                gloss: gloss.to_owned(),
                topics: s.topics.clone(),
                tags: clean_tags(&tags),
                example: example
                    .map(|e| e.text.trim().to_owned())
                    .unwrap_or_default(),
                example_translation: example
                    .map(|e| e.translation.trim().to_owned())
                    .unwrap_or_default(),
                ..Default::default()
            });
        }
        if senses.is_empty() {
            return;
        }
        let entry = self
            .entries
            .entry((w.word.clone(), w.pos.clone()))
            .or_insert_with(|| Entry {
                term: w.word.clone(),
                pos: w.pos.clone(),
                ..Default::default()
            });
        entry.senses.extend(senses);
        if entry.pronunciation.is_empty() {
            entry.pronunciation = first_ipa(&w);
        }
        entry.forms.extend(useful_forms(&w));
    }

    /// An entry from the English Wiktionary for a word in the source
    /// language (also English, for an English → target pack).
    pub fn add_english_edition(&mut self, w: WEntry) {
        if filter::is_name_pos(&w.pos) || w.word.trim().is_empty() {
            return;
        }
        // Tables on the entry carry a sense guess; tables inside a sense
        // belong to it.
        let tables = w.translations.iter().map(|t| (t, t.sense_index())).chain(
            w.senses
                .iter()
                .enumerate()
                .flat_map(|(i, s)| s.translations.iter().map(move |t| (t, Some(i)))),
        );
        let mut translations = Vec::new();
        for (t, sense) in tables {
            if t.language() != self.target || t.word.trim().is_empty() {
                continue;
            }
            // No clear score: the table's heading is often the sense's
            // gloss, word for word.
            let of_sense = sense.and_then(|i| w.senses.get(i)).or_else(|| {
                let label = t.sense.trim();
                (!label.is_empty()).then_some(())?;
                w.senses
                    .iter()
                    .find(|s| s.glosses.last().is_some_and(|g| g.trim() == label))
            });
            let mut tags = t.tags.clone();
            if let Some(s) = of_sense {
                tags.extend(s.tags.iter().cloned());
            }
            tags.extend(rude_tags_of_label(&t.sense));
            translations.push(Translation {
                word: t.word.trim().to_owned(),
                label: t.sense.trim().to_owned(),
                topics: of_sense.map(|s| s.topics.clone()).unwrap_or_default(),
                tags: clean_tags(&tags),
            });
        }
        self.stats.translations_used += translations.len();

        let english = self
            .english
            .entry((w.word.clone(), w.pos.clone()))
            .or_default();
        if english.pronunciation.is_empty() {
            english.pronunciation = first_ipa(&w);
        }
        english.forms.extend(useful_forms(&w));
        english.translations.extend(translations);
    }

    /// The finished pack, and what was left out. `meta` supplies everything
    /// but the entries.
    pub fn finish(mut self, meta: TermPack) -> (TermPack, Stats) {
        for (key, english) in std::mem::take(&mut self.english) {
            // Equivalents of rude senses go last: they are shown without
            // their label, so a neutral one should be what the reader sees.
            let mut ordered: Vec<&Translation> = english.translations.iter().collect();
            ordered.sort_by_key(|t| is_rude(&t.tags));
            let mut equivalents = unique(ordered.iter().map(|t| t.word.clone()));
            equivalents.truncate(MAX_EQUIVALENTS);
            match self.entries.get_mut(&key) {
                Some(entry) => {
                    if entry.pronunciation.is_empty() {
                        entry.pronunciation = english.pronunciation;
                    }
                    entry.forms.extend(english.forms);
                    entry.equivalents = equivalents;
                }
                None if !english.translations.is_empty() => {
                    // Only the English edition knows this word: one sense
                    // per translation table, labelled in English.
                    let mut senses: Vec<Sense> = Vec::new();
                    for t in english.translations {
                        match senses.iter_mut().find(|s| s.hint == t.label) {
                            Some(sense) => {
                                if !sense.meaning.split(", ").any(|m| m == t.word) {
                                    sense.meaning.push_str(", ");
                                    sense.meaning.push_str(&t.word);
                                }
                            }
                            None => senses.push(Sense {
                                meaning: t.word,
                                hint: t.label,
                                topics: t.topics,
                                tags: t.tags,
                                ..Default::default()
                            }),
                        }
                    }
                    self.entries.insert(
                        key.clone(),
                        Entry {
                            term: key.0,
                            pos: key.1,
                            pronunciation: english.pronunciation,
                            forms: english.forms,
                            equivalents,
                            senses,
                        },
                    );
                }
                None => {}
            }
        }

        // "went" → every entry for "go".
        let mut by_term: HashMap<&str, Vec<String>> = HashMap::new();
        for (lemma, form) in &self.forms_of {
            by_term
                .entry(lemma.as_str())
                .or_default()
                .push(form.clone());
        }
        for entry in self.entries.values_mut() {
            if let Some(forms) = by_term.get(entry.term.as_str()) {
                entry.forms.extend(forms.iter().cloned());
            }
            let term = entry.term.to_lowercase();
            entry.forms = unique(entry.forms.drain(..).filter(|f| f.to_lowercase() != term));
            entry.forms.truncate(32);
        }

        let pack = TermPack {
            format: FORMAT,
            entries: self.entries.into_values().collect(),
            ..meta
        };
        (pack, self.stats)
    }
}

/// The first pronunciation, always written /like this/ (sources mix
/// "/fɹiː/", "[ɡəʊ]" and bare "ɹʌn").
fn first_ipa(w: &WEntry) -> String {
    let Some(ipa) = w
        .sounds
        .iter()
        .map(|s| s.ipa.trim())
        .find(|i| !i.is_empty())
    else {
        return String::new();
    };
    if ipa.starts_with('/') || ipa.starts_with('[') {
        ipa.to_owned()
    } else {
        format!("/{ipa}/")
    }
}

/// Inflections worth finding the entry by: real spellings, not table labels
/// or analytic forms like "more free".
fn useful_forms(w: &WEntry) -> Vec<String> {
    let multiword = w.word.contains(' ');
    w.forms
        .iter()
        .filter(|f| {
            !f.tags
                .iter()
                .any(|t| SKIPPED_FORM_TAGS.contains(&t.as_str()))
        })
        .map(|f| f.form.trim())
        .filter(|f| !f.is_empty() && f != &w.word && (multiword || !f.contains(' ')))
        // Censored spellings ("f#$k") are not words anyone needs found.
        .filter(|f| {
            f.chars()
                .all(|c| c.is_alphabetic() || matches!(c, ' ' | '-' | '\'' | '’'))
        })
        .filter(|f| f.chars().any(char::is_alphabetic))
        .map(str::to_owned)
        .collect()
}

/// Without markup tags, and each tag once (a sense may say "vulgar" both
/// as a tag and through a category).
fn clean_tags(tags: &[String]) -> Vec<String> {
    unique(
        tags.iter()
            .filter(|t| !NOISE_TAGS.contains(&t.as_str()))
            .cloned(),
    )
}

/// First occurrences only, in order.
fn unique(items: impl Iterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        if !out.iter().any(|o| o == &item) {
            out.push(item);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wiktionary::parse_line;

    fn meta() -> TermPack {
        TermPack {
            format: FORMAT,
            id: "t".into(),
            name: "t".into(),
            version: "1".into(),
            source: "en".into(),
            target: "tr".into(),
            domain: String::new(),
            license: "CC-BY-SA-4.0".into(),
            attribution: "Wiktionary contributors".into(),
            url: String::new(),
            entries: Vec::new(),
        }
    }

    fn build(target_edition: &[&str], english_edition: &[&str]) -> (TermPack, Stats) {
        let mut b = Builder::new("tr");
        for line in target_edition {
            b.add_target_edition(parse_line(line, "en").expect("test line"));
        }
        for line in english_edition {
            b.add_english_edition(parse_line(line, "en").expect("test line"));
        }
        b.finish(meta())
    }

    // Turkish Wiktionary: "fare" with a definition, an example and a topic.
    const FARE_TR: &str = r#"{"word": "fare", "lang_code": "en", "pos": "noun",
        "senses": [{"glosses": ["taşıma ücreti, bilet fiyatı"], "topics": ["commerce"],
                    "examples": [{"text": "The fare is two dollars.", "translation": "Ücret iki dolar."}]}]}"#;
    // English Wiktionary: the same word, with IPA, a plural and translations.
    const FARE_EN: &str = r#"{"word": "fare", "lang_code": "en", "pos": "noun",
        "sounds": [{"ipa": "/fɛə/"}], "forms": [{"form": "fares", "tags": ["plural"]}],
        "senses": [{"glosses": ["money paid for a journey"]}],
        "translations": [{"code": "tr", "word": "ücret", "sense": "money paid", "_dis1": "9"},
                         {"code": "de", "word": "Fahrpreis", "sense": "money paid", "_dis1": "9"}]}"#;

    #[test]
    fn both_editions_are_merged() {
        let (pack, _) = build(&[FARE_TR], &[FARE_EN]);
        assert_eq!(pack.entries.len(), 1);
        let e = &pack.entries[0];
        assert_eq!(e.pronunciation, "/fɛə/");
        assert_eq!(e.forms, ["fares"]);
        assert_eq!(e.equivalents, ["ücret"]); // German left out
        assert_eq!(e.senses[0].gloss, "taşıma ücreti, bilet fiyatı");
        assert_eq!(e.senses[0].example_translation, "Ücret iki dolar.");
        assert_eq!(e.senses[0].topics, ["commerce"]);
        pack.check().unwrap();
    }

    #[test]
    fn english_only_words_get_senses_from_translation_tables() {
        let free = r#"{"word": "free", "lang_code": "en", "pos": "adj",
            "senses": [{"glosses": ["unconstrained"]}, {"glosses": ["not imprisoned"]}],
            "translations": [
                {"code": "tr", "word": "serbest", "sense": "unconstrained", "_dis1": "9 1"},
                {"code": "tr", "word": "özgür", "sense": "not imprisoned", "_dis1": "1 9"},
                {"code": "tr", "word": "hür", "sense": "not imprisoned", "_dis1": "1 9"}]}"#;
        let (pack, _) = build(&[], &[free]);
        let e = &pack.entries[0];
        assert_eq!(e.equivalents, ["serbest", "özgür", "hür"]);
        assert_eq!(e.senses.len(), 2);
        assert_eq!(e.senses[1].meaning, "özgür, hür");
        assert_eq!(e.senses[1].hint, "not imprisoned");
    }

    #[test]
    fn rude_senses_stay_labelled_and_their_equivalents_go_last() {
        // A reader who meets a rude word needs its meaning too.
        let tr = r#"{"word": "ass", "lang_code": "en", "pos": "noun", "senses": [
            {"glosses": ["eşek"]},
            {"glosses": ["kalça"], "tags": ["vulgar"]}]}"#;
        let en = r#"{"word": "ass", "lang_code": "en", "pos": "noun",
            "senses": [{"glosses": ["buttocks"], "tags": ["vulgar"]}, {"glosses": ["donkey"]}],
            "translations": [
                {"code": "tr", "word": "kıç", "sense": "buttocks", "_dis1": "9 0"},
                {"code": "tr", "word": "eşek", "sense": "donkey", "_dis1": "0 9"}]}"#;
        let (pack, _) = build(&[tr], &[en]);
        let e = &pack.entries[0];
        assert_eq!(e.senses.len(), 2);
        assert_eq!(e.senses[1].tags, ["vulgar"]);
        assert_eq!(e.equivalents, ["eşek", "kıç"]);
    }

    #[test]
    fn english_only_senses_carry_their_labels() {
        let en = r#"{"word": "frak", "lang_code": "en", "pos": "verb",
            "senses": [{"glosses": ["a"], "tags": ["vulgar"]}],
            "translations": [{"code": "tr", "word": "x", "sense": "a", "_dis1": "9"}]}"#;
        let (pack, _) = build(&[], &[en]);
        assert_eq!(pack.entries[0].senses[0].tags, ["vulgar"]);
    }

    #[test]
    fn unmapped_rude_labels_still_mark_the_sense() {
        // Turkish Wiktionary: a raw tag, and a category next to a real tag.
        let tr = r#"{"word": "cunt", "lang_code": "en", "pos": "noun", "senses": [
            {"glosses": ["am"], "raw_tags": ["çok kaba"]},
            {"glosses": ["bok"], "tags": ["vulgar"], "categories": ["İngilizce kaba konuşma"]}]}"#;
        // English Wiktionary: no clear score, but the heading is a gloss; and
        // a heading that names the label itself.
        let en = r#"{"word": "frak", "lang_code": "en", "pos": "verb",
            "senses": [{"glosses": ["to annoy"], "tags": ["vulgar"]}, {"glosses": ["to mate"]}],
            "translations": [
                {"code": "tr", "word": "x", "sense": "to annoy", "_dis1": "5 5"},
                {"code": "tr", "word": "y", "sense": "to mate—obscene or vulgar", "_dis1": "5 5"}]}"#;
        let (pack, _) = build(&[tr], &[en]);
        let cunt = &pack.entries[0];
        assert_eq!(cunt.senses[0].tags, ["vulgar"]);
        assert_eq!(cunt.senses[1].tags, ["vulgar"]); // once, not twice
        let frak = &pack.entries[1];
        assert_eq!(frak.senses[0].tags, ["vulgar"]);
        assert_eq!(frak.senses[1].tags, ["vulgar", "obscene"]);
    }

    #[test]
    fn forms_and_pronunciations_are_tidied() {
        let en = r#"{"word": "run", "lang_code": "en", "pos": "verb",
            "sounds": [{"ipa": "ɹʌn"}],
            "forms": [{"form": "ran", "tags": ["past"]}, {"form": "rin", "tags": ["obsolete"]}, {"form": "-"},
                      {"form": "r#n"}, {"form": "has run", "tags": ["perfect"]}],
            "senses": [{"glosses": ["move fast"]}],
            "translations": [{"code": "tr", "word": "koşmak", "sense": "move fast", "_dis1": "9"}]}"#;
        let (pack, _) = build(&[], &[en]);
        assert_eq!(pack.entries[0].pronunciation, "/ɹʌn/");
        assert_eq!(pack.entries[0].forms, ["ran"]);
    }

    #[test]
    fn names_are_left_out() {
        let surname = r#"{"word": "Smith", "lang_code": "en", "pos": "noun",
            "senses": [{"glosses": ["bir soyadı"], "categories": ["İngilizce soyadlar"]}]}"#;
        let name = r#"{"word": "Alice", "lang_code": "en", "pos": "name",
            "senses": [{"glosses": ["bir kız adı"]}]}"#;
        let (pack, stats) = build(&[surname, name], &[]);
        assert!(pack.entries.is_empty());
        assert_eq!(stats.senses_names, 1);
    }

    #[test]
    fn form_of_senses_become_forms_of_the_lemma() {
        let go = r#"{"word": "go", "lang_code": "en", "pos": "verb",
            "senses": [{"glosses": ["gitmek"]}]}"#;
        let went = r#"{"word": "went", "lang_code": "en", "pos": "verb",
            "senses": [{"glosses": ["go fiilinin geçmiş zamanı"], "form_of": [{"word": "go"}]}]}"#;
        let (pack, _) = build(&[go, went], &[]);
        assert_eq!(pack.entries.len(), 1); // "went" is not an entry of its own
        assert_eq!(pack.entries[0].forms, ["went"]);
    }

    #[test]
    fn output_is_sorted() {
        let w = |word: &str| {
            format!(
                r#"{{"word": "{word}", "lang_code": "en", "pos": "noun", "senses": [{{"glosses": ["x"]}}]}}"#
            )
        };
        let (b, z, a) = (w("b"), w("z"), w("a"));
        let (pack, _) = build(&[&b, &z, &a], &[]);
        let terms: Vec<_> = pack.entries.iter().map(|e| e.term.as_str()).collect();
        assert_eq!(terms, ["a", "b", "z"]);
    }
}
