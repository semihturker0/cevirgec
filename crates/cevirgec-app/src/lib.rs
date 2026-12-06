//! Glue between the Slint UI and `cevirgec-core`.
//!
//! The `.slint` file declares *what* to show; this file answers the questions
//! the UI asks (`Logic.word-at`, `Logic.analyze`, `Logic.add-card`,
//! `Logic.start-review`, `Logic.rate`). Keep real logic in the core crate:
//! here we only convert types.

slint::include_modules!();

mod demo;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use cevirgec_core::card::{NewCard, Timestamp};
use cevirgec_core::review::{Rating, Scheduler};
use cevirgec_core::store::{AddOutcome, Store};
use cevirgec_core::text::{sentence_at, word_at};

// Fixed for the prototype; becomes a per-document setting later.
const SOURCE_LANG: &str = "en";
const TARGET_LANG: &str = "tr";

/// Builds the main window with every callback connected.
///
/// `lang` picks a bundled translation ("tr", "en", ...). Unknown languages
/// fall back to the English source strings. `store` is where cards are saved.
pub fn build_ui(lang: &str, store: Store) -> Result<AppWindow, slint::PlatformError> {
    let ui = AppWindow::new()?;

    // Must run AFTER the window exists: before that there is no Slint
    // backend yet and the selection is silently lost (found the hard way).
    // A missing translation is not fatal: the UI simply stays in English.
    if let Err(e) = slint::select_bundled_translation(lang) {
        eprintln!("translation '{lang}' not used: {e}");
    }

    // Several callbacks need the store, and Slint wants each callback to own
    // what it uses. `Rc` lets them share one store; `RefCell` lets one of them
    // borrow it mutably at a time. Everything runs on the UI thread, so this
    // cheap single-thread pair is enough (no Mutex needed).
    let store = Rc::new(RefCell::new(store));
    let scheduler = Rc::new(Scheduler::default());
    refresh_card_count(&ui, &store.borrow());
    refresh_due(&ui, &store.borrow(), &scheduler);

    let logic = ui.global::<Logic>();

    logic.on_start_review({
        let (store, scheduler, ui_handle) = (store.clone(), scheduler.clone(), ui.as_weak());
        move || {
            if let Some(ui) = ui_handle.upgrade() {
                refresh_due(&ui, &store.borrow(), &scheduler);
            }
        }
    });

    logic.on_rate({
        let (store, scheduler, ui_handle) = (store.clone(), scheduler.clone(), ui.as_weak());
        move |card_id, rating| {
            let Some(rating) = Rating::from_number(rating.into()) else {
                return;
            };
            if let Err(e) = store.borrow().add_review(&card_id, rating, now()) {
                eprintln!("could not save review: {e}");
            }
            if let Some(ui) = ui_handle.upgrade() {
                refresh_due(&ui, &store.borrow(), &scheduler);
            }
        }
    });

    logic.on_word_at(|text, offset| {
        let found = to_usize(offset).and_then(|o| word_at(&text, o));
        match found {
            Some(range) => Span {
                start: range.start as i32,
                end: range.end as i32,
            },
            None => Span { start: -1, end: -1 },
        }
    });

    logic.on_analyze({
        let store = store.clone();
        move |text, start, end| analyze(&store.borrow(), &text, start, end)
    });

    logic.on_add_card({
        let store = store.clone();
        let scheduler = scheduler.clone();
        // A weak handle: the window owns its callbacks, so a strong one here
        // would keep the window alive forever (a reference cycle).
        let ui_handle = ui.as_weak();
        move |text, start, end| {
            let analysis = analyze(&store.borrow(), &text, start, end);
            if !analysis.found {
                return analysis;
            }
            let context = to_usize(start)
                .and_then(|s| sentence_at(&text, s))
                .unwrap_or_default();
            let new = NewCard {
                term: analysis.word.to_string(),
                lemma: analysis.lemma.to_string(),
                meaning: analysis.meaning.to_string(),
                context: context.to_owned(),
                source_lang: SOURCE_LANG.into(),
                target_lang: TARGET_LANG.into(),
            };
            let result = store.borrow_mut().add_card(&new, now());
            match result {
                Ok(AddOutcome::Created(_) | AddOutcome::AlreadyExists(_)) => {
                    if let Some(ui) = ui_handle.upgrade() {
                        refresh_card_count(&ui, &store.borrow());
                        // A new card is due at once: the review badge grows.
                        refresh_due(&ui, &store.borrow(), &scheduler);
                    }
                    Analysis {
                        saved: true,
                        ..analysis
                    }
                }
                Err(e) => {
                    eprintln!("could not save card: {e}");
                    analysis
                }
            }
        }
    });

    Ok(ui)
}

/// Looks the piece up and marks whether it already has a card.
fn analyze(store: &Store, text: &str, start: i32, end: i32) -> Analysis {
    let piece = to_usize(start)
        .zip(to_usize(end))
        .and_then(|(s, e)| text.get(s..e));
    let Some(piece) = piece else {
        return Analysis::default();
    };
    let mut analysis = demo::analyze(piece);
    if analysis.found {
        analysis.saved = matches!(
            store.find_card(&analysis.lemma, SOURCE_LANG, TARGET_LANG),
            Ok(Some(_))
        );
    }
    analysis
}

fn refresh_card_count(ui: &AppWindow, store: &Store) {
    match store.list_cards() {
        Ok(cards) => ui.set_card_count(cards.len() as i32),
        Err(e) => eprintln!("could not count cards: {e}"),
    }
}

/// Updates the review badge and puts the most overdue card on the review
/// screen (or tells it there is none). Asking the store each time, instead of
/// keeping a queue, means a card answered "Again" simply reappears once it is
/// due again.
fn refresh_due(ui: &AppWindow, store: &Store, scheduler: &Scheduler) {
    let now = now();
    let due = match store.due_cards(scheduler, now) {
        Ok(due) => due,
        Err(e) => {
            eprintln!("could not load due cards: {e}");
            Vec::new()
        }
    };
    ui.set_due_count(due.len() as i32);

    match due.first() {
        Some((card, schedule)) => {
            let [again, hard, good, easy] = scheduler.preview(schedule, now);
            ui.set_review_card(ReviewCard {
                id: card.id.as_str().into(),
                term: card.term.as_str().into(),
                lemma: card.lemma.as_str().into(),
                meaning: card.meaning.as_str().into(),
                context: card.context.as_str().into(),
                again_secs: clamp_i32(again),
                hard_secs: clamp_i32(hard),
                good_secs: clamp_i32(good),
                easy_secs: clamp_i32(easy),
            });
            ui.set_has_review_card(true);
        }
        None => ui.set_has_review_card(false),
    }
}

fn clamp_i32(n: i64) -> i32 {
    n.clamp(0, i64::from(i32::MAX)) as i32
}

fn to_usize(n: i32) -> Option<usize> {
    usize::try_from(n).ok()
}

fn now() -> Timestamp {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as Timestamp)
        .unwrap_or(0)
}

/// The user's language from the environment (`CEVIRGEC_LANG`, then `LANG`),
/// e.g. "tr_TR.UTF-8" -> "tr".
pub fn system_lang() -> String {
    std::env::var("CEVIRGEC_LANG")
        .or_else(|_| std::env::var("LANG"))
        .unwrap_or_default()
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect::<String>()
        .to_lowercase()
}
