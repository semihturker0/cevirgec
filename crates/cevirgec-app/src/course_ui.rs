//! The course page (D22): the path from A1 to C2, the topic list, and the
//! next lesson. The course itself is built into the app by build.rs and read
//! once; progress comes from the store, so it follows sync.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::OnceLock;

use cevirgec_core::card::NewCard;
use cevirgec_core::course::{
    Course, GAP, LEVELS, Lesson, Task, check_translation, order_pieces, word_cards,
};
use cevirgec_core::practice::{Kind, MIN_CARDS, PAIRS, Rng, Verdict, build};
use cevirgec_core::store::{AddOutcome, LessonProgress};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use crate::practice_ui::{item, strings};
use crate::{
    App, AppWindow, CourseExample, CourseLevel, CourseRow, CourseTopic, CourseTopicLesson,
    CourseWord, Logic, PracticeItem, now,
};

include!(concat!(env!("OUT_DIR"), "/course_files.rs"));

/// The page index of the course in AppWindow.
const PAGE: i32 = 7;

/// The course, read from the files built into the app, once. A problem in
/// them cannot pass CI (a core test loads the same files); should one
/// still come through, the course is empty rather than the app broken.
pub(crate) fn course() -> &'static Course {
    static COURSE: OnceLock<Course> = OnceLock::new();
    COURSE.get_or_init(|| {
        let files: Vec<(String, String)> = COURSE_FILES
            .iter()
            .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
            .collect();
        Course::load(&files).unwrap_or_else(|errors| {
            for e in errors {
                report!("course: {e}");
            }
            Course::default()
        })
    })
}

pub(crate) fn wire(ui: &AppWindow, app: &Rc<App>) {
    let logic = ui.global::<Logic>();

    logic.on_open_course({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || {
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            ui.set_page(PAGE);
            ui.set_course_confirm_skip(false);
            // Opens on the level of the next lesson.
            let progress = progress(&app);
            let level = course()
                .next_lesson(|id| progress.contains_key(id))
                .and_then(|l| LEVELS.iter().position(|v| *v == l.level))
                .unwrap_or(0);
            ui.set_course_level(level as i32);
            show(&ui, &progress);
        }
    });

    logic.on_course_pick_level({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |_| {
            if let Some(ui) = ui_handle.upgrade() {
                show(&ui, &progress(&app));
            }
        }
    });

    logic.on_course_skip_level({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || {
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            let Some(level) = LEVELS.get(ui.get_course_level() as usize) else {
                return;
            };
            let at = now();
            let store = app.store.borrow();
            let known = progress(&app);
            for lesson in course().level_lessons(level) {
                // Lessons already done keep their score: only the rest.
                if !known.contains_key(&lesson.id)
                    && let Err(e) = store.finish_lesson(&lesson.id, None, at)
                {
                    report!("could not mark {} as known: {e}", lesson.id);
                }
            }
            drop(store);
            show(&ui, &progress(&app));
        }
    });

    // A lesson plays on the practice page, in course mode: its words, its
    // grammar note, then its exercises.
    logic.on_course_open_lesson({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |id| {
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            let Some(lesson) = course().lesson(&id) else {
                report!("course: no lesson {id}");
                return;
            };
            play(&ui, &app, lesson);
        }
    });

    logic.on_check_translation(|answers, typed| {
        let answers: Vec<String> = answers.iter().map(|a| a.to_string()).collect();
        match check_translation(&answers, &typed) {
            Verdict::Correct => "correct",
            Verdict::Almost => "almost",
            Verdict::Wrong => "wrong",
        }
        .into()
    });

    logic.on_course_finished({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |score| {
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            let id = ui.get_course_lesson_id();
            let score = score.clamp(0, 100) as u8;
            if let Err(e) = app.store.borrow().finish_lesson(&id, Some(score), now()) {
                report!("could not save the lesson {id}: {e}");
            }
        }
    });

    logic.on_course_add_words({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |unpicked| {
            let Some(ui) = ui_handle.upgrade() else {
                return 0;
            };
            let Some(lesson) = course().lesson(&ui.get_course_lesson_id()) else {
                return 0;
            };
            let added = add_words(&app, lesson, unpicked);
            crate::refresh_card_count(&ui, &app);
            crate::refresh_due(&ui, &app);
            ui.set_course_words(words(&app, lesson));
            added
        }
    });
}

/// Word exercises of each kind in a lesson (when it has enough words).
const PER_KIND: usize = 2;

fn play(ui: &AppWindow, app: &App, lesson: &Lesson) {
    // CEVIRGEC_PRACTICE_SEED: the same questions every time (previews).
    let mut rng = std::env::var("CEVIRGEC_PRACTICE_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .map_or_else(Rng::from_entropy, Rng::new);
    let items = exercises(lesson, &mut rng);

    ui.set_course_lesson_id(lesson.id.as_str().into());
    ui.set_course_lesson_title(lesson.title.as_str().into());
    ui.set_course_lesson_where(format!("{} · {}", lesson.level.to_uppercase(), lesson.unit).into());
    ui.set_course_lesson_fox(lesson.fox.as_str().into());
    let words = words(app, lesson);
    // Every word not yet a card starts ticked.
    let unsaved = words.iter().filter(|w| !w.saved).count();
    ui.set_course_words(words);
    ui.set_course_unpicked(0);
    ui.set_course_pick_count(unsaved as i32);
    ui.set_course_added(-1);
    let (title, paragraphs, examples) = match &lesson.grammar {
        Some(g) => (
            g.title.clone(),
            paragraphs(&g.text),
            g.examples
                .iter()
                .map(|e| CourseExample {
                    en: e.en.as_str().into(),
                    tr: e.tr.as_str().into(),
                })
                .collect(),
        ),
        None => (String::new(), Vec::new(), Vec::new()),
    };
    ui.set_course_grammar_title(title.as_str().into());
    ui.set_course_grammar_text(strings(paragraphs));
    ui.set_course_grammar_examples(ModelRc::new(VecModel::from(examples)));

    let stage = if !lesson.words.is_empty() {
        "words"
    } else if !title.is_empty() {
        "grammar"
    } else {
        ""
    };
    let empty = items.is_empty();
    ui.set_practice_items(ModelRc::new(VecModel::from(items)));
    ui.set_practice_kind("course".into());
    ui.set_practice_index(0);
    ui.set_practice_score(0);
    ui.invoke_practice_reset();
    ui.set_practice_course(true);
    ui.set_course_stage(stage.into());
    ui.set_practice_state(if empty { "done" } else { "running" }.into());
    ui.set_page(6);
}

/// The lesson's words as the page shows them, marked if already a card.
fn words(app: &App, lesson: &Lesson) -> ModelRc<CourseWord> {
    let store = app.store.borrow();
    let words: Vec<CourseWord> = lesson
        .words
        .iter()
        .map(|w| CourseWord {
            en: w.en.as_str().into(),
            tr: w.tr.as_str().into(),
            example: w.example.as_str().into(),
            example_tr: w.example_tr.as_str().into(),
            saved: matches!(store.find_card(&w.en, "en", "tr"), Ok(Some(_))),
        })
        .collect();
    ModelRc::new(VecModel::from(words))
}

/// Adds the lesson's words as cards, except the ones whose bit is set in
/// `unpicked`, tagged "kurs" and the level, so they can be found together.
/// Returns how many were added (words already cards are left alone).
fn add_words(app: &App, lesson: &Lesson, unpicked: i32) -> i32 {
    let at = now();
    let tags = vec!["kurs".to_owned(), lesson.level.clone()];
    let mut store = app.store.borrow_mut();
    let mut added = 0;
    for (i, word) in lesson.words.iter().enumerate() {
        if i < 31 && unpicked & (1 << i) != 0 {
            continue;
        }
        let card = NewCard {
            term: word.en.clone(),
            lemma: word.en.clone(),
            meaning: word.tr.clone(),
            context: word.example.clone(),
            source_lang: "en".into(),
            target_lang: "tr".into(),
        };
        match store.add_card(&card, at) {
            Ok(AddOutcome::Created(c)) => {
                added += 1;
                if let Err(e) = store.update_card(&c.id, &c.meaning, &tags, at) {
                    report!("could not tag the card {}: {e}", c.lemma);
                }
            }
            Ok(AddOutcome::AlreadyExists(_)) => {}
            Err(e) => report!("could not add {} as a card: {e}", word.en),
        }
    }
    added
}

/// The grammar text's paragraphs: separated by blank lines, each one line.
fn paragraphs(text: &str) -> Vec<String> {
    text.split("\n\n")
        .map(|p| p.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|p| !p.is_empty())
        .collect()
}

/// A lesson's exercises: some of each kind from its words, then the ones
/// written by hand, in their order.
fn exercises(lesson: &Lesson, rng: &mut Rng) -> Vec<PracticeItem> {
    let cards = word_cards(lesson);
    let mut items = Vec::new();
    if cards.len() >= MIN_CARDS {
        for kind in [Kind::Choice, Kind::ChoiceReverse, Kind::Cloze, Kind::Typing] {
            items.extend(build(&cards, kind, PER_KIND, rng).into_iter().map(item));
        }
        if cards.len() >= PAIRS {
            items.extend(build(&cards, Kind::Matching, 1, rng).into_iter().map(item));
        }
    }
    items.extend(lesson.exercises.iter().map(|t| task(t, rng)));
    items
}

/// A written exercise as the page shows it, its options shuffled.
fn task(task: &Task, rng: &mut Rng) -> PracticeItem {
    match task {
        Task::Order { answer, tr } => {
            let pieces = order_pieces(answer);
            let mut shuffled = pieces.clone();
            // Never already in order (with two pieces or more).
            for _ in 0..8 {
                rng.shuffle(&mut shuffled);
                if shuffled != pieces {
                    break;
                }
            }
            PracticeItem {
                kind: "order".into(),
                prompt: tr.as_str().into(),
                options: strings(shuffled),
                solution: pieces.join(" ").into(),
                ..Default::default()
            }
        }
        Task::Choice {
            prompt,
            options,
            answer,
        } => {
            let (options, answer) = shuffled(options, answer, rng);
            PracticeItem {
                kind: "question".into(),
                prompt: prompt.as_str().into(),
                options,
                answer,
                ..Default::default()
            }
        }
        Task::Gap {
            sentence,
            options,
            answer,
            tr,
        } => {
            let (before, after) = sentence.split_once(GAP).unwrap_or((sentence, ""));
            let (options, answer) = shuffled(options, answer, rng);
            PracticeItem {
                kind: "gap".into(),
                before: before.into(),
                after: after.into(),
                hint: tr.as_str().into(),
                options,
                answer,
                ..Default::default()
            }
        }
        Task::Translate { tr, answers } => PracticeItem {
            kind: "translate".into(),
            prompt: tr.as_str().into(),
            solution: answers
                .first()
                .map(String::as_str)
                .unwrap_or_default()
                .into(),
            words: strings(answers.clone()),
            lang: "en".into(),
            ..Default::default()
        },
    }
}

/// The options in a random order, and where the right one ended up.
fn shuffled(
    options: &[String],
    answer: &str,
    rng: &mut Rng,
) -> (ModelRc<slint::SharedString>, i32) {
    let mut options = options.to_vec();
    rng.shuffle(&mut options);
    let answer = options.iter().position(|o| o == answer).unwrap_or(0) as i32;
    (strings(options), answer)
}

fn progress(app: &App) -> HashMap<String, LessonProgress> {
    app.store.borrow().course_progress().unwrap_or_else(|e| {
        report!("could not read the course progress: {e}");
        HashMap::new()
    })
}

/// Fills the page: level tabs, the shown level's path, topics, and the
/// next lesson.
fn show(ui: &AppWindow, progress: &HashMap<String, LessonProgress>) {
    let course = course();
    let done = |id: &str| progress.contains_key(id);

    let levels: Vec<CourseLevel> = LEVELS
        .iter()
        .map(|level| {
            let lessons: Vec<_> = course.level_lessons(level).collect();
            CourseLevel {
                code: level.to_uppercase().into(),
                lessons: lessons.len() as i32,
                done: lessons.iter().filter(|l| done(&l.id)).count() as i32,
            }
        })
        .collect();
    ui.set_course_levels(ModelRc::new(VecModel::from(levels)));

    let open = course.open_on_path(done);
    let level = LEVELS
        .get(ui.get_course_level() as usize)
        .copied()
        .unwrap_or(LEVELS[0]);
    let mut rows = Vec::new();
    let mut unit = "";
    for lesson in course.level_lessons(level) {
        let state = if done(&lesson.id) {
            "done"
        } else if open.contains(lesson.id.as_str()) {
            "open"
        } else {
            "locked"
        };
        rows.push(CourseRow {
            id: lesson.id.as_str().into(),
            title: lesson.title.as_str().into(),
            unit: if lesson.unit != unit {
                lesson.unit.as_str().into()
            } else {
                "".into()
            },
            words: lesson.words.len() as i32,
            questions: if lesson.words.is_empty() && lesson.grammar.is_none() {
                lesson.exercises.len() as i32
            } else {
                0
            },
            state: state.into(),
            score: progress
                .get(&lesson.id)
                .and_then(|p| p.best_score)
                .map_or(-1, i32::from),
        });
        unit = &lesson.unit;
    }
    ui.set_course_rows(ModelRc::new(VecModel::from(rows)));

    let topics: Vec<CourseTopic> = course
        .topics()
        .into_iter()
        .map(|(name, lessons)| CourseTopic {
            name: name.into(),
            lessons: ModelRc::new(VecModel::from(
                lessons
                    .into_iter()
                    .map(|l| CourseTopicLesson {
                        id: l.id.as_str().into(),
                        title: l.title.as_str().into(),
                        level: l.level.to_uppercase().into(),
                        done: done(&l.id),
                    })
                    .collect::<Vec<_>>(),
            )),
        })
        .collect();
    ui.set_course_topics(ModelRc::new(VecModel::from(topics)));

    match course.next_lesson(done) {
        Some(next) => {
            ui.set_course_next_id(next.id.as_str().into());
            ui.set_course_next_title(next.title.as_str().into());
            ui.set_course_next_where(
                format!("{} · {}", next.level.to_uppercase(), next.unit).into(),
            );
        }
        None => ui.set_course_next_id("".into()),
    }
    ui.set_course_all_done(course.lessons().next().is_some() && course.next_lesson(done).is_none());
    ui.set_course_started(!progress.is_empty());
}
