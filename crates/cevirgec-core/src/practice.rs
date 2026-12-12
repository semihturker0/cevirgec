//! Practice: exercises made from the user's cards (decisions.md, D19).
//!
//! Separate from review: answers here never touch the FSRS schedule. Every
//! exercise is built from cards of one language pair, with wrong options
//! taken from the other cards, so it works offline and costs nothing.
//!
//! Pure: cards and a random source in, exercises out; [`check_typed`] judges
//! a typed answer.

use std::ops::Range;

use crate::card::{Card, lemma_key};
use crate::text::words;

/// The kinds the user can pick; [`Kind::Mixed`] takes turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The word is shown; pick its meaning.
    Choice,
    /// The meaning is shown; pick the word.
    ChoiceReverse,
    /// Five words and five meanings, to pair up.
    Matching,
    /// The card's own sentence with the word left out.
    Cloze,
    /// The meaning is shown; type the word.
    Typing,
    Mixed,
}

impl Kind {
    pub const ALL: [Kind; 6] = [
        Kind::Choice,
        Kind::ChoiceReverse,
        Kind::Matching,
        Kind::Cloze,
        Kind::Typing,
        Kind::Mixed,
    ];

    /// How it is named between the UI and Rust.
    pub fn code(self) -> &'static str {
        match self {
            Kind::Choice => "choice",
            Kind::ChoiceReverse => "choice_reverse",
            Kind::Matching => "matching",
            Kind::Cloze => "cloze",
            Kind::Typing => "typing",
            Kind::Mixed => "mixed",
        }
    }

    pub fn from_code(code: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.code() == code)
    }
}

/// Options in a multiple-choice question, the right one included.
pub const OPTIONS: usize = 4;
/// Pairs in a matching exercise.
pub const PAIRS: usize = 5;
/// The fewest usable cards for practice: with fewer, the wrong options
/// would give the answer away.
pub const MIN_CARDS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exercise {
    /// `prompt` is the word (or the meaning, if `reverse`); one of `options`,
    /// at `answer`, is right.
    Choice {
        card_id: String,
        prompt: String,
        options: Vec<String>,
        answer: usize,
        reverse: bool,
    },
    /// `words[i]` belongs with `meanings[pairs[i]]`.
    Matching {
        card_ids: Vec<String>,
        words: Vec<String>,
        meanings: Vec<String>,
        pairs: Vec<usize>,
    },
    /// The sentence is `before` + the word + `after`; the word is
    /// `options[answer]`, in the form it has in the sentence. `meaning` is a
    /// hint.
    Cloze {
        card_id: String,
        before: String,
        after: String,
        meaning: String,
        options: Vec<String>,
        answer: usize,
    },
    /// Type `answer` (the lemma) for `prompt` (the meaning); `lang` is the
    /// word's language, for comparing (see [`check_typed`]).
    Typing {
        card_id: String,
        prompt: String,
        answer: String,
        lang: String,
    },
}

/// How a typed answer was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Correct,
    /// Right word, a letter or two off: counts as right, and the right
    /// spelling is shown.
    Almost,
    Wrong,
}

/// A small, seedable random source (xorshift64*). Not for secrets: it only
/// shuffles questions, and a fixed seed makes tests repeatable.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        // Mixed first (splitmix64): nearby seeds give unrelated sequences,
        // and the state is never zero, which xorshift would never leave.
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        Rng(if z == 0 { 1 } else { z })
    }

    /// Seeded from the system's random numbers (or the clock, if none).
    pub fn from_entropy() -> Rng {
        let mut bytes = [0; 8];
        if getrandom::fill(&mut bytes).is_err() {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() as u64);
            bytes = nanos.to_le_bytes();
        }
        Rng::new(u64::from_le_bytes(bytes))
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A number in `0..n` (`n` > 0).
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = self.below(i + 1);
            items.swap(i, j);
        }
    }
}

/// The cards practice can use: one per word (two cards for the same word,
/// from two devices, would be one question twice), with a meaning.
pub fn usable(cards: &[Card]) -> Vec<&Card> {
    let mut seen = std::collections::HashSet::new();
    cards
        .iter()
        .filter(|c| !c.meaning.trim().is_empty() && !c.lemma.trim().is_empty())
        .filter(|c| seen.insert(lemma_key(&c.lemma, &c.source_lang)))
        .collect()
}

/// Up to `count` exercises of `kind` from `cards` (one language pair).
/// Empty if there are fewer than [`MIN_CARDS`] usable cards. A matching
/// exercise uses [`PAIRS`] cards; cards without a usable sentence are left
/// out of cloze.
pub fn build(cards: &[Card], kind: Kind, count: usize, rng: &mut Rng) -> Vec<Exercise> {
    let cards = usable(cards);
    if cards.len() < MIN_CARDS || count == 0 {
        return Vec::new();
    }
    let mut order: Vec<usize> = (0..cards.len()).collect();
    rng.shuffle(&mut order);

    let mut out = Vec::new();
    let mut next_card = order.iter().copied().cycle();
    // Each card once before any comes again; stop when there is nothing
    // more to make.
    let mut tries = 0;
    while out.len() < count && tries < count + cards.len() * 2 {
        tries += 1;
        let this = match kind {
            Kind::Mixed => [
                Kind::Choice,
                Kind::ChoiceReverse,
                Kind::Cloze,
                Kind::Typing,
                Kind::Matching,
            ][out.len() % 5],
            other => other,
        };
        let made = match this {
            Kind::Matching => matching(&cards, rng),
            Kind::Choice | Kind::ChoiceReverse => {
                let i = next_card.next().expect("cycle never ends");
                Some(choice(&cards, i, this == Kind::ChoiceReverse, rng))
            }
            Kind::Cloze => {
                let i = next_card.next().expect("cycle never ends");
                cloze(&cards, i, rng)
            }
            Kind::Typing => {
                let i = next_card.next().expect("cycle never ends");
                let card = cards[i];
                Some(Exercise::Typing {
                    card_id: card.id.clone(),
                    prompt: card.meaning.trim().to_owned(),
                    answer: card.lemma.trim().to_owned(),
                    lang: card.source_lang.clone(),
                })
            }
            Kind::Mixed => unreachable!("picked a kind above"),
        };
        if let Some(exercise) = made {
            out.push(exercise);
        }
    }
    out
}

/// Wrong options for card `i`: `field` of other cards, different from the
/// right one and from each other (compared without case).
fn distractors(
    cards: &[&Card],
    i: usize,
    field: impl Fn(&Card) -> String,
    rng: &mut Rng,
) -> Vec<String> {
    let right = field(cards[i]).to_lowercase();
    let mut others: Vec<String> = Vec::new();
    let mut order: Vec<usize> = (0..cards.len()).filter(|&j| j != i).collect();
    rng.shuffle(&mut order);
    for j in order {
        let option = field(cards[j]);
        let key = option.to_lowercase();
        if key != right && !others.iter().any(|o| o.to_lowercase() == key) {
            others.push(option);
        }
        if others.len() == OPTIONS - 1 {
            break;
        }
    }
    others
}

/// The right option among the wrong ones, at a random place.
fn with_answer(right: String, mut wrong: Vec<String>, rng: &mut Rng) -> (Vec<String>, usize) {
    let answer = rng.below(wrong.len() + 1);
    wrong.insert(answer, right);
    (wrong, answer)
}

fn choice(cards: &[&Card], i: usize, reverse: bool, rng: &mut Rng) -> Exercise {
    let card = cards[i];
    let (prompt, field): (String, fn(&Card) -> String) = if reverse {
        (card.meaning.trim().to_owned(), |c| {
            c.lemma.trim().to_owned()
        })
    } else {
        (card.lemma.trim().to_owned(), |c| {
            c.meaning.trim().to_owned()
        })
    };
    let wrong = distractors(cards, i, field, rng);
    let (options, answer) = with_answer(field(card), wrong, rng);
    Exercise::Choice {
        card_id: card.id.clone(),
        prompt,
        options,
        answer,
        reverse,
    }
}

fn matching(cards: &[&Card], rng: &mut Rng) -> Option<Exercise> {
    let mut picked: Vec<usize> = (0..cards.len()).collect();
    rng.shuffle(&mut picked);
    // Distinct meanings, or two rows would have the same right answer.
    let mut chosen: Vec<usize> = Vec::new();
    for i in picked {
        let meaning = cards[i].meaning.trim().to_lowercase();
        if !chosen
            .iter()
            .any(|&j| cards[j].meaning.trim().to_lowercase() == meaning)
        {
            chosen.push(i);
        }
        if chosen.len() == PAIRS {
            break;
        }
    }
    if chosen.len() < MIN_CARDS {
        return None;
    }
    let mut order: Vec<usize> = (0..chosen.len()).collect();
    rng.shuffle(&mut order);
    // meanings[k] is the meaning of chosen[order[k]]; words[i] goes with the
    // k where order[k] == i.
    let meanings = order
        .iter()
        .map(|&o| cards[chosen[o]].meaning.trim().to_owned())
        .collect();
    let pairs = (0..chosen.len())
        .map(|i| order.iter().position(|&o| o == i).expect("a permutation"))
        .collect();
    Some(Exercise::Matching {
        card_ids: chosen.iter().map(|&i| cards[i].id.clone()).collect(),
        words: chosen
            .iter()
            .map(|&i| cards[i].lemma.trim().to_owned())
            .collect(),
        meanings,
        pairs,
    })
}

fn cloze(cards: &[&Card], i: usize, rng: &mut Rng) -> Option<Exercise> {
    let card = cards[i];
    let context = card.context.trim();
    let range = find_in(context, card)?;
    let form = context[range.clone()].to_owned();
    // Other cards' words, as their cards saved them (the term is the form
    // that was clicked, closer to a sentence's word than the lemma).
    let wrong = distractors(cards, i, |c| c.term.trim().to_owned(), rng)
        .into_iter()
        .filter(|w| w.to_lowercase() != form.to_lowercase())
        .collect();
    let (options, answer) = with_answer(form, wrong, rng);
    Some(Exercise::Cloze {
        card_id: card.id.clone(),
        before: context[..range.start].to_owned(),
        after: context[range.end..].to_owned(),
        meaning: card.meaning.trim().to_owned(),
        options,
        answer,
    })
}

/// Where the card's word is in its sentence: the term as it was clicked,
/// else the lemma. `None` if neither is there (an edited or empty sentence),
/// or the sentence is nothing but the word.
fn find_in(context: &str, card: &Card) -> Option<Range<usize>> {
    let lang = &card.source_lang;
    for wanted in [&card.term, &card.lemma] {
        let wanted = wanted.trim();
        if wanted.is_empty() {
            continue;
        }
        let key = lemma_key(wanted, lang);
        let found = if wanted.contains(char::is_whitespace) {
            // A phrase: case-insensitive search, only where lowercasing
            // keeps byte positions (most Latin text does).
            let lower = context.to_lowercase();
            (lower.len() == context.len())
                .then(|| lower.find(&key).map(|at| at..at + key.len()))
                .flatten()
        } else {
            words(context).find(|r| lemma_key(&context[r.clone()], lang) == key)
        };
        if let Some(range) = found {
            let rest = format!("{}{}", &context[..range.start], &context[range.end..]);
            if rest.chars().any(char::is_alphanumeric) {
                return Some(range);
            }
        }
    }
    None
}

/// Judges a typed answer: case, surrounding spaces and punctuation do not
/// matter; a letter or two off (by word length) is [`Verdict::Almost`].
pub fn check_typed(answer: &str, typed: &str, lang: &str) -> Verdict {
    let normal = |s: &str| {
        let key = lemma_key(s, lang);
        key.trim_matches(|c: char| !c.is_alphanumeric())
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let (answer, typed) = (normal(answer), normal(typed));
    if typed.is_empty() {
        return Verdict::Wrong;
    }
    if answer == typed {
        return Verdict::Correct;
    }
    let length = answer.chars().count();
    let allowed = match length {
        0..=4 => 0,
        5..=9 => 1,
        _ => 2,
    };
    if edit_distance(&answer, &typed) <= allowed {
        Verdict::Almost
    } else {
        Verdict::Wrong
    }
}

/// Levenshtein distance with swaps of two neighbours counting as one edit
/// (optimal string alignment), by characters.
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(id: &str, term: &str, lemma: &str, meaning: &str, context: &str) -> Card {
        Card {
            id: id.into(),
            term: term.into(),
            lemma: lemma.into(),
            meaning: meaning.into(),
            context: context.into(),
            source_lang: "en".into(),
            target_lang: "tr".into(),
            tags: Vec::new(),
            created_at: 0,
            updated_at: 0,
        }
    }

    fn deck() -> Vec<Card> {
        vec![
            card(
                "1",
                "consensus",
                "consensus",
                "uzlaşı",
                "A cluster reaches consensus when a majority agrees.",
            ),
            card(
                "2",
                "leader",
                "leader",
                "lider",
                "The leader proposes an entry.",
            ),
            card(
                "3",
                "committed",
                "commit",
                "işlemek",
                "Only then is the entry considered committed.",
            ),
            card(
                "4",
                "election",
                "election",
                "seçim",
                "A follower calls an election.",
            ),
            card(
                "5",
                "drifting",
                "drift",
                "sürüklenmek",
                "This keeps a log from drifting apart.",
            ),
            card("6", "quorum", "quorum", "yeter sayı", ""),
        ]
    }

    #[test]
    fn a_choice_has_four_different_options_and_the_right_one() {
        let cards = deck();
        let mut rng = Rng::new(7);
        for exercise in build(&cards, Kind::Choice, 6, &mut rng) {
            let Exercise::Choice {
                prompt,
                options,
                answer,
                reverse,
                card_id,
            } = exercise
            else {
                panic!("not a choice");
            };
            assert!(!reverse);
            assert_eq!(options.len(), OPTIONS);
            let right = cards.iter().find(|c| c.id == card_id).unwrap();
            assert_eq!(prompt, right.lemma);
            assert_eq!(options[answer], right.meaning);
            let mut unique = options.clone();
            unique.sort();
            unique.dedup();
            assert_eq!(unique.len(), OPTIONS, "{options:?}");
        }
    }

    #[test]
    fn the_reverse_choice_asks_for_the_word() {
        let cards = deck();
        let made = build(&cards, Kind::ChoiceReverse, 3, &mut Rng::new(3));
        let Exercise::Choice {
            prompt,
            options,
            answer,
            card_id,
            ..
        } = &made[0]
        else {
            panic!();
        };
        let right = cards.iter().find(|c| &c.id == card_id).unwrap();
        assert_eq!(prompt, &right.meaning);
        assert_eq!(options[*answer], right.lemma);
    }

    #[test]
    fn matching_pairs_each_word_with_its_own_meaning() {
        let cards = deck();
        let made = build(&cards, Kind::Matching, 1, &mut Rng::new(11));
        let Exercise::Matching {
            card_ids,
            words,
            meanings,
            pairs,
        } = &made[0]
        else {
            panic!();
        };
        assert_eq!(words.len(), PAIRS);
        for (i, id) in card_ids.iter().enumerate() {
            let c = cards.iter().find(|c| &c.id == id).unwrap();
            assert_eq!(words[i], c.lemma);
            assert_eq!(meanings[pairs[i]], c.meaning);
        }
    }

    #[test]
    fn a_cloze_blanks_the_word_in_its_own_sentence() {
        let cards = deck();
        let made = build(&cards, Kind::Cloze, 10, &mut Rng::new(5));
        assert!(!made.is_empty());
        for exercise in &made {
            let Exercise::Cloze {
                card_id,
                before,
                after,
                options,
                answer,
                ..
            } = exercise
            else {
                panic!();
            };
            let c = cards.iter().find(|c| &c.id == card_id).unwrap();
            assert_ne!(c.id, "6", "no sentence, no cloze");
            assert_eq!(format!("{before}{}{after}", options[*answer]), c.context);
        }
        // "commit" is in its sentence as "committed": the form in the
        // sentence is the answer.
        let commit = made.iter().find_map(|e| match e {
            Exercise::Cloze {
                card_id,
                options,
                answer,
                ..
            } if card_id == "3" => Some(options[*answer].clone()),
            _ => None,
        });
        assert_eq!(commit.as_deref(), Some("committed"));
    }

    #[test]
    fn too_few_cards_make_no_practice() {
        let cards = &deck()[..3];
        assert!(build(cards, Kind::Choice, 5, &mut Rng::new(1)).is_empty());
        // Two cards for one word count once.
        let mut twins = deck()[..3].to_vec();
        twins.push(card("7", "leader", "leader", "önder", "s"));
        assert!(build(&twins, Kind::Choice, 5, &mut Rng::new(1)).is_empty());
    }

    #[test]
    fn mixed_takes_turns_and_each_card_comes_before_any_repeats() {
        let cards = deck();
        let made = build(&cards, Kind::Mixed, 5, &mut Rng::new(9));
        assert_eq!(made.len(), 5);
        assert!(made.iter().any(|e| matches!(e, Exercise::Matching { .. })));
        assert!(made.iter().any(|e| matches!(e, Exercise::Typing { .. })));

        let choices = build(&cards, Kind::Choice, 6, &mut Rng::new(2));
        let mut ids: Vec<&str> = choices
            .iter()
            .map(|e| match e {
                Exercise::Choice { card_id, .. } => card_id.as_str(),
                _ => unreachable!(),
            })
            .collect();
        ids.sort();
        assert_eq!(ids, ["1", "2", "3", "4", "5", "6"]);
    }

    #[test]
    fn typed_answers_forgive_case_spaces_and_a_small_slip() {
        assert_eq!(
            check_typed("consensus", " Consensus. ", "en"),
            Verdict::Correct
        );
        assert_eq!(check_typed("consensus", "concensus", "en"), Verdict::Almost);
        assert_eq!(check_typed("consensus", "consnesus", "en"), Verdict::Almost);
        assert_eq!(check_typed("consensus", "census", "en"), Verdict::Wrong);
        // Short words must be exact: "lead" is not "lend".
        assert_eq!(check_typed("lead", "lend", "en"), Verdict::Wrong);
        assert_eq!(check_typed("lead", "", "en"), Verdict::Wrong);
        // Turkish case rules: "IŞIK" is "ışık".
        assert_eq!(check_typed("ışık", "IŞIK", "tr"), Verdict::Correct);
        assert_eq!(
            check_typed("replicated log", "replicated  log", "en"),
            Verdict::Correct
        );
    }

    #[test]
    fn the_same_seed_gives_the_same_questions() {
        let cards = deck();
        let a = build(&cards, Kind::Mixed, 8, &mut Rng::new(42));
        let b = build(&cards, Kind::Mixed, 8, &mut Rng::new(42));
        assert_eq!(a, b);
        assert_ne!(a, build(&cards, Kind::Mixed, 8, &mut Rng::new(43)));
    }
}
