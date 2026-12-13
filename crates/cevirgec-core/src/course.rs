//! The course: lessons from A1 to C2, written as files in the repository
//! (`course/en-tr/`) and built into the app (decisions.md, D22).
//!
//! Layout: `<level>/<NN-unit>/unit.toml` names a unit, and every other
//! `<NN-lesson>.toml` next to it is a lesson. File names give the order;
//! each lesson carries its own `id`, which progress is kept under, so a file
//! can be renamed or moved without losing anyone's progress.
//!
//! A lesson has words (their exercises are made from them, see
//! [`word_cards`]), a short grammar note, and exercises written by hand
//! ([`Task`]). [`Course::load`] reads and checks everything; a test runs it
//! on the real files, so a mistake in a lesson fails CI.

use std::collections::{BTreeMap, HashSet};

use serde::Deserialize;

use crate::card::Card;
use crate::practice::{Verdict, check_typed};

/// The levels, in order (CEFR).
pub const LEVELS: [&str; 6] = ["a1", "a2", "b1", "b2", "c1", "c2"];

/// Where the gap is in a [`Task::Gap`] sentence.
pub const GAP: &str = "___";

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lesson {
    /// Stable, unique: progress is kept under it. Like "a1.hello.greetings".
    pub id: String,
    pub title: String,
    /// For the topic list ("greetings", "present simple", ...).
    #[serde(default)]
    pub topics: Vec<String>,
    /// What the fox says when the lesson opens.
    #[serde(default)]
    pub fox: String,
    #[serde(default)]
    pub words: Vec<Word>,
    pub grammar: Option<Grammar>,
    #[serde(default)]
    pub exercises: Vec<Task>,
    /// The level ("a1") and unit title, from where the file is.
    #[serde(skip)]
    pub level: String,
    #[serde(skip)]
    pub unit: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Word {
    pub en: String,
    pub tr: String,
    /// An English sentence with the word in it, for the gap exercise.
    #[serde(default)]
    pub example: String,
    /// Its Turkish, shown as a hint.
    #[serde(default)]
    pub example_tr: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grammar {
    pub title: String,
    /// Plain text; a blank line starts a new paragraph.
    pub text: String,
    #[serde(default)]
    pub examples: Vec<Example>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Example {
    pub en: String,
    pub tr: String,
}

/// An exercise written by hand. Answers are written out, not numbered, so
/// a reviewer reads the right answer and options can move freely.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Task {
    /// Put the words of `answer` in order; `tr` says what it means.
    Order { answer: String, tr: String },
    /// A question with options; `answer` is one of them.
    Choice {
        prompt: String,
        options: Vec<String>,
        answer: String,
    },
    /// `sentence` with [`GAP`] in it; `answer`, one of `options`, fills it.
    Gap {
        sentence: String,
        options: Vec<String>,
        answer: String,
        #[serde(default)]
        tr: String,
    },
    /// Translate `tr` into English; any of `answers` is right.
    Translate { tr: String, answers: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct UnitFile {
    title: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Unit {
    pub level: String,
    pub title: String,
    pub lessons: Vec<Lesson>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Course {
    /// In order: by level, then by file name.
    pub units: Vec<Unit>,
}

/// A problem in one file of the course.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CourseError {
    pub path: String,
    pub message: String,
}

impl std::fmt::Display for CourseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.path, self.message)
    }
}

impl Course {
    /// Reads the course from `(path, text)` pairs, paths relative to the
    /// language pair's folder ("a1/01-hello/02-numbers.toml"). Every
    /// problem found is returned, not just the first.
    pub fn load(files: &[(String, String)]) -> Result<Course, Vec<CourseError>> {
        let mut errors = Vec::new();
        let mut files: Vec<&(String, String)> = files.iter().collect();
        files.sort_by(|a, b| {
            level_order(&a.0)
                .cmp(&level_order(&b.0))
                .then(a.0.cmp(&b.0))
        });

        let mut units: Vec<Unit> = Vec::new();
        // The unit folder each entry of `units` came from.
        let mut folders: Vec<String> = Vec::new();
        for (path, text) in &files {
            let fail = |message: String| CourseError {
                path: path.clone(),
                message,
            };
            let parts: Vec<&str> = path.split('/').collect();
            let [level, folder, name] = parts[..] else {
                errors.push(fail("expected <level>/<unit>/<file>.toml".into()));
                continue;
            };
            if !LEVELS.contains(&level) {
                errors.push(fail(format!("unknown level {level:?}")));
                continue;
            }
            let folder = format!("{level}/{folder}");
            if folders.last() != Some(&folder) {
                folders.push(folder.clone());
                units.push(Unit {
                    level: level.to_owned(),
                    title: String::new(),
                    lessons: Vec::new(),
                });
            }
            let unit = units.last_mut().expect("just pushed");
            if name == "unit.toml" {
                match toml::from_str::<UnitFile>(text) {
                    Ok(file) => unit.title = file.title.trim().to_owned(),
                    Err(e) => errors.push(fail(e.to_string())),
                }
                continue;
            }
            match toml::from_str::<Lesson>(text) {
                Ok(mut lesson) => {
                    lesson.level = level.to_owned();
                    errors.extend(check_lesson(&lesson).into_iter().map(&fail));
                    unit.lessons.push(lesson);
                }
                Err(e) => errors.push(fail(e.to_string())),
            }
        }

        let mut ids = HashSet::new();
        for (unit, folder) in units.iter_mut().zip(&folders) {
            if unit.title.is_empty() {
                errors.push(CourseError {
                    path: format!("{folder}/unit.toml"),
                    message: "missing, or without a title".into(),
                });
            }
            for lesson in &mut unit.lessons {
                lesson.unit = unit.title.clone();
                if !ids.insert(lesson.id.clone()) {
                    errors.push(CourseError {
                        path: folder.clone(),
                        message: format!("lesson id {:?} is used twice", lesson.id),
                    });
                }
            }
        }
        if errors.is_empty() {
            Ok(Course { units })
        } else {
            Err(errors)
        }
    }

    /// Every lesson, in the path's order.
    pub fn lessons(&self) -> impl Iterator<Item = &Lesson> {
        self.units.iter().flat_map(|u| u.lessons.iter())
    }

    pub fn lesson(&self, id: &str) -> Option<&Lesson> {
        self.lessons().find(|l| l.id == id)
    }

    /// The lessons the path lets the user open: the first, every finished
    /// one, and the one after a finished one. (The topic list opens any
    /// lesson; this is only the path's order.)
    pub fn open_on_path(&self, done: impl Fn(&str) -> bool) -> HashSet<&str> {
        let mut open = HashSet::new();
        // The very first lesson is open from the start.
        let mut previous_done = true;
        for lesson in self.lessons() {
            let finished = done(&lesson.id);
            if previous_done || finished {
                open.insert(lesson.id.as_str());
            }
            previous_done = finished;
        }
        open
    }

    /// Where the path goes on: the first lesson not finished yet.
    pub fn next_lesson(&self, done: impl Fn(&str) -> bool) -> Option<&Lesson> {
        self.lessons().find(|l| !done(&l.id))
    }

    /// The lessons of one level, for "I know this level already".
    pub fn level_lessons<'a>(&'a self, level: &'a str) -> impl Iterator<Item = &'a Lesson> + 'a {
        self.lessons().filter(move |l| l.level == level)
    }

    /// Lessons by topic, topics in alphabetical order.
    pub fn topics(&self) -> BTreeMap<&str, Vec<&Lesson>> {
        let mut out: BTreeMap<&str, Vec<&Lesson>> = BTreeMap::new();
        for lesson in self.lessons() {
            for topic in &lesson.topics {
                out.entry(topic.as_str()).or_default().push(lesson);
            }
        }
        out
    }
}

fn level_order(path: &str) -> usize {
    let level = path.split('/').next().unwrap_or_default();
    LEVELS
        .iter()
        .position(|l| *l == level)
        .unwrap_or(LEVELS.len())
}

/// What is wrong with a lesson, as messages.
fn check_lesson(lesson: &Lesson) -> Vec<String> {
    let mut out = Vec::new();
    if lesson.id.trim().is_empty() {
        out.push("the lesson has no id".into());
    }
    if lesson.title.trim().is_empty() {
        out.push("the lesson has no title".into());
    }
    if lesson.words.is_empty() && lesson.exercises.is_empty() {
        out.push("a lesson needs words or exercises".into());
    }
    for word in &lesson.words {
        if word.en.trim().is_empty() || word.tr.trim().is_empty() {
            out.push(format!(
                "word {:?}: en and tr must both be filled in",
                word.en
            ));
        }
        if !word.example.is_empty() && find_word(&word.example, &word.en).is_none() {
            out.push(format!(
                "word {:?}: its example {:?} does not contain it",
                word.en, word.example
            ));
        }
        if word.example.is_empty() && !word.example_tr.is_empty() {
            out.push(format!("word {:?}: example_tr without example", word.en));
        }
    }
    if let Some(g) = &lesson.grammar
        && (g.title.trim().is_empty() || g.text.trim().is_empty())
    {
        out.push("grammar: title and text must both be filled in".into());
    }
    for (i, task) in lesson.exercises.iter().enumerate() {
        let n = i + 1;
        match task {
            Task::Order { answer, tr } => {
                if answer.split_whitespace().count() < 2 {
                    out.push(format!(
                        "exercise {n} (order): the answer needs two words or more"
                    ));
                }
                if tr.trim().is_empty() {
                    out.push(format!("exercise {n} (order): tr is empty"));
                }
            }
            Task::Choice {
                prompt,
                options,
                answer,
            } => {
                if prompt.trim().is_empty() {
                    out.push(format!("exercise {n} (choice): the prompt is empty"));
                }
                check_options(&mut out, n, "choice", options, answer);
            }
            Task::Gap {
                sentence,
                options,
                answer,
                ..
            } => {
                if sentence.matches(GAP).count() != 1 {
                    out.push(format!("exercise {n} (gap): the sentence needs one {GAP}"));
                }
                check_options(&mut out, n, "gap", options, answer);
            }
            Task::Translate { tr, answers } => {
                if tr.trim().is_empty() {
                    out.push(format!("exercise {n} (translate): tr is empty"));
                }
                if answers.iter().all(|a| a.trim().is_empty()) {
                    out.push(format!("exercise {n} (translate): no answers"));
                }
            }
        }
    }
    out
}

fn check_options(out: &mut Vec<String>, n: usize, kind: &str, options: &[String], answer: &str) {
    if options.len() < 2 {
        out.push(format!("exercise {n} ({kind}): needs two options or more"));
    }
    if !options.iter().any(|o| o == answer) {
        out.push(format!(
            "exercise {n} ({kind}): the answer {answer:?} is not one of the options"
        ));
    }
    let unique: HashSet<&String> = options.iter().collect();
    if unique.len() != options.len() {
        out.push(format!("exercise {n} ({kind}): an option is there twice"));
    }
}

/// Where `word` is in `sentence` as a whole word, ignoring case.
fn find_word(sentence: &str, word: &str) -> Option<usize> {
    let lower = sentence.to_lowercase();
    let word = word.to_lowercase();
    let is_letter = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric());
    lower.match_indices(&word).map(|(i, _)| i).find(|&i| {
        !is_letter(lower[..i].chars().next_back())
            && !is_letter(lower[i + word.len()..].chars().next())
    })
}

/// The lesson's words as cards, so practice (D19) can make its exercises
/// from them: multiple choice both ways, matching, gaps, typing. They are
/// never stored as cards themselves.
pub fn word_cards(lesson: &Lesson) -> Vec<Card> {
    lesson
        .words
        .iter()
        .enumerate()
        .map(|(i, w)| Card {
            id: format!("{}#{i}", lesson.id),
            term: w.en.clone(),
            lemma: w.en.clone(),
            meaning: w.tr.clone(),
            context: w.example.clone(),
            source_lang: "en".into(),
            target_lang: "tr".into(),
            tags: Vec::new(),
            created_at: 0,
            updated_at: 0,
        })
        .collect()
}

/// The words of an [`Task::Order`] answer, to be shuffled and put back.
pub fn order_pieces(answer: &str) -> Vec<String> {
    answer.split_whitespace().map(str::to_owned).collect()
}

/// How a typed [`Task::Translate`] answer was: the best match among the
/// right answers, case, punctuation and extra spaces aside, with a letter
/// or two of slack (see [`check_typed`]).
pub fn check_translation(answers: &[String], typed: &str) -> Verdict {
    let typed = plain(typed);
    let mut best = Verdict::Wrong;
    for answer in answers {
        match check_typed(&plain(answer), &typed, "en") {
            Verdict::Correct => return Verdict::Correct,
            Verdict::Almost => best = Verdict::Almost,
            Verdict::Wrong => {}
        }
    }
    best
}

/// Lower case, letters, digits and apostrophes only, single spaces.
fn plain(text: &str) -> String {
    text.to_lowercase()
        .replace('’', "'")
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '\'' {
                c
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, text: &str) -> (String, String) {
        (path.to_owned(), text.to_owned())
    }

    const UNIT: &str = "title = \"Tanışma\"\n";
    const LESSON: &str = r#"
id = "a1.meet.hello"
title = "Selamlaşma"
topics = ["selamlaşma"]
fox = "Merhaba!"

[[words]]
en = "hello"
tr = "merhaba"
example = "Hello, I am Ali."
example_tr = "Merhaba, ben Ali."

[[words]]
en = "goodbye"
tr = "hoşça kal"

[grammar]
title = "Hello ve hi"
text = "Hi daha samimidir."
examples = [{ en = "Hi, Ece!", tr = "Selam Ece!" }]

[[exercises]]
kind = "order"
answer = "Nice to meet you"
tr = "Tanıştığımıza memnun oldum"

[[exercises]]
kind = "gap"
sentence = "Good ___, teacher!"
options = ["morning", "night"]
answer = "morning"

[[exercises]]
kind = "choice"
prompt = "Gece ayrılırken ne denir?"
options = ["Good night", "Good morning"]
answer = "Good night"

[[exercises]]
kind = "translate"
tr = "Teşekkür ederim"
answers = ["Thank you", "Thanks"]
"#;

    #[test]
    fn a_lesson_loads_with_its_unit_and_level() {
        let course = Course::load(&[
            file("a1/01-meet/unit.toml", UNIT),
            file("a1/01-meet/01-hello.toml", LESSON),
        ])
        .unwrap();
        let lesson = course.lesson("a1.meet.hello").unwrap();
        assert_eq!(lesson.level, "a1");
        assert_eq!(lesson.unit, "Tanışma");
        assert_eq!(lesson.words.len(), 2);
        assert_eq!(lesson.exercises.len(), 4);
        assert_eq!(course.topics()["selamlaşma"].len(), 1);
    }

    #[test]
    fn lessons_come_in_level_then_file_order() {
        let lesson =
            |id: &str| format!("id = \"{id}\"\ntitle = \"x\"\n[[words]]\nen = \"a\"\ntr = \"b\"\n");
        let course = Course::load(&[
            file("b1/01-x/unit.toml", UNIT),
            file("b1/01-x/01-a.toml", &lesson("b1.a")),
            file("a2/01-x/unit.toml", UNIT),
            file("a2/01-x/02-b.toml", &lesson("a2.b")),
            file("a2/01-x/01-a.toml", &lesson("a2.a")),
        ])
        .unwrap();
        let ids: Vec<&str> = course.lessons().map(|l| l.id.as_str()).collect();
        assert_eq!(ids, ["a2.a", "a2.b", "b1.a"]);
    }

    #[test]
    fn every_problem_is_reported_with_its_file() {
        let bad = r#"
id = "a1.x"
title = "Bad"

[[words]]
en = "cat"
tr = "kedi"
example = "I have a dog."

[[exercises]]
kind = "gap"
sentence = "No gap here"
options = ["a", "a"]
answer = "b"
"#;
        let errors = Course::load(&[
            file("a1/01-x/01-bad.toml", bad),
            file(
                "a1/01-x/02-same.toml",
                "id = \"a1.x\"\ntitle = \"T\"\n[[words]]\nen = \"a\"\ntr = \"b\"\n",
            ),
            file("x9/01-x/unit.toml", UNIT),
        ])
        .unwrap_err();
        let text: Vec<String> = errors.iter().map(|e| e.to_string()).collect();
        let has = |part: &str| text.iter().any(|t| t.contains(part));
        assert!(has("01-bad.toml: word \"cat\": its example"), "{text:?}");
        assert!(has("needs one ___"), "{text:?}");
        assert!(has("not one of the options"), "{text:?}");
        assert!(has("an option is there twice"), "{text:?}");
        assert!(has("a1/01-x/unit.toml: missing"), "{text:?}");
        assert!(has("used twice"), "{text:?}");
        assert!(has("unknown level"), "{text:?}");
    }

    #[test]
    fn a_misspelt_field_is_an_error_not_ignored() {
        let errors = Course::load(&[
            file("a1/01-x/unit.toml", UNIT),
            file(
                "a1/01-x/01-a.toml",
                "id = \"a\"\ntitle = \"T\"\n[[words]]\nen = \"a\"\ntr = \"b\"\nexmaple = \"a b\"\n",
            ),
        ])
        .unwrap_err();
        assert!(errors[0].message.contains("exmaple"), "{errors:?}");
    }

    #[test]
    fn words_are_found_as_whole_words() {
        assert_eq!(find_word("Hello, I am Ali.", "hello"), Some(0));
        assert_eq!(find_word("I have a cat.", "a"), Some(7));
        assert_eq!(find_word("Category", "cat"), None);
    }

    #[test]
    fn word_cards_feed_practice() {
        let course = Course::load(&[
            file("a1/01-meet/unit.toml", UNIT),
            file("a1/01-meet/01-hello.toml", LESSON),
        ])
        .unwrap();
        let cards = word_cards(course.lesson("a1.meet.hello").unwrap());
        assert_eq!(cards[0].lemma, "hello");
        assert_eq!(cards[0].meaning, "merhaba");
        assert_eq!(cards[0].context, "Hello, I am Ali.");
        assert_ne!(cards[0].id, cards[1].id);
    }

    #[test]
    fn translations_forgive_case_punctuation_and_a_typo() {
        let answers = vec!["Thank you".to_owned(), "Thanks".to_owned()];
        assert_eq!(check_translation(&answers, "thank you!"), Verdict::Correct);
        assert_eq!(check_translation(&answers, "  Thanks. "), Verdict::Correct);
        assert_eq!(check_translation(&answers, "thank yuo"), Verdict::Almost);
        assert_eq!(check_translation(&answers, "good night"), Verdict::Wrong);
        let greeting = vec!["Good morning, Ece".to_owned()];
        assert_eq!(
            check_translation(&greeting, "good morning ece"),
            Verdict::Correct
        );
        assert_eq!(
            check_translation(&greeting, "Good morning , Ece."),
            Verdict::Correct
        );
        assert_eq!(
            order_pieces("Nice to  meet you"),
            ["Nice", "to", "meet", "you"]
        );
    }

    #[test]
    fn the_path_opens_one_lesson_after_another() {
        let lesson =
            |id: &str| format!("id = \"{id}\"\ntitle = \"x\"\n[[words]]\nen = \"a\"\ntr = \"b\"\n");
        let course = Course::load(&[
            file("a1/01-x/unit.toml", UNIT),
            file("a1/01-x/01.toml", &lesson("one")),
            file("a1/01-x/02.toml", &lesson("two")),
            file("a1/01-x/03.toml", &lesson("three")),
            file("a2/01-x/unit.toml", UNIT),
            file("a2/01-x/01.toml", &lesson("four")),
        ])
        .unwrap();
        let open = |done: &[&str]| {
            let mut ids: Vec<&str> = course
                .open_on_path(|id| done.contains(&id))
                .into_iter()
                .collect();
            ids.sort();
            ids
        };
        assert_eq!(open(&[]), ["one"]);
        assert_eq!(open(&["one"]), ["one", "two"]);
        // Finished from the topic list, out of order: it and its next open.
        assert_eq!(open(&["one", "three"]), ["four", "one", "three", "two"]);
        assert_eq!(
            course
                .next_lesson(|id| ["one", "three"].contains(&id))
                .unwrap()
                .id,
            "two"
        );
        assert_eq!(course.level_lessons("a2").count(), 1);
        assert!(course.next_lesson(|_| true).is_none());
    }

    /// The real course in the repository must load without a problem.
    #[test]
    fn the_course_in_the_repository_is_valid() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../course/en-tr");
        let files = read_folder(&root);
        assert!(!files.is_empty(), "no course files in {}", root.display());
        let course = match Course::load(&files) {
            Ok(course) => course,
            Err(errors) => {
                let list: Vec<String> = errors.iter().map(|e| e.to_string()).collect();
                panic!("the course has problems:\n{}", list.join("\n"));
            }
        };
        // Every lesson with words gets exercises made from them.
        let mut rng = crate::practice::Rng::new(1);
        for lesson in course.lessons() {
            if lesson.words.len() >= crate::practice::MIN_CARDS {
                let made = crate::practice::build(
                    &word_cards(lesson),
                    crate::practice::Kind::Mixed,
                    10,
                    &mut rng,
                );
                assert!(
                    !made.is_empty(),
                    "{}: no exercises from its words",
                    lesson.id
                );
            }
        }
    }

    fn read_folder(root: &std::path::Path) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|e| e == "toml") {
                    let rel = path
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/");
                    out.push((rel, std::fs::read_to_string(&path).unwrap()));
                }
            }
        }
        out
    }
}
