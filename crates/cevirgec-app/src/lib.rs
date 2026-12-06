//! Glue between the Slint UI and the core and AI crates.
//!
//! The `.slint` file declares *what* to show; this file answers the questions
//! the UI asks through the `Logic` global. Keep real logic in the core crate:
//! here we only convert types and decide which thread does what.

slint::include_modules!();

mod demo;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use cevirgec_ai::{PROMPT_VERSION, ProviderConfig};
use cevirgec_core::analysis::{AnalysisRequest, WordAnalysis};
use cevirgec_core::card::{NewCard, Timestamp};
use cevirgec_core::review::{Rating, Scheduler};
use cevirgec_core::store::{AddOutcome, CachedAnalysis, Store};
use cevirgec_core::text::{sentence_at, word_at};

// Fixed for the prototype; become per-document settings later.
const SOURCE_LANG: &str = "en";
const TARGET_LANG: &str = "tr";
const DOMAIN: &str = "software";

/// Everything the callbacks share. It lives on the UI thread only, so plain
/// `Cell`/`RefCell` are enough; background threads never touch it.
struct App {
    store: RefCell<Store>,
    scheduler: Scheduler,
    ai: Option<ProviderConfig>,
    /// Ids for provider requests, so a late answer for a word the user has
    /// already left can be recognised.
    last_request_id: Cell<i32>,
    /// Request id -> cache key, for requests still on their way.
    pending: RefCell<HashMap<i32, String>>,
}

/// Builds the main window with every callback connected.
///
/// `lang` picks a bundled translation ("tr", "en", ...); unknown languages
/// fall back to English. `store` is where cards are saved. `ai` is the
/// user's provider, or `None` to use the term pack only.
pub fn build_ui(
    lang: &str,
    store: Store,
    ai: Option<ProviderConfig>,
) -> Result<AppWindow, slint::PlatformError> {
    let ui = AppWindow::new()?;

    // Must run AFTER the window exists: before that there is no Slint
    // backend yet and the selection is silently lost (found the hard way).
    if let Err(e) = slint::select_bundled_translation(lang) {
        eprintln!("translation '{lang}' not used: {e}");
    }

    // `Rc`: every callback below holds a handle to the same `App`.
    let app = Rc::new(App {
        store: RefCell::new(store),
        scheduler: Scheduler::default(),
        ai,
        last_request_id: Cell::new(0),
        pending: RefCell::new(HashMap::new()),
    });
    refresh_card_count(&ui, &app);
    refresh_due(&ui, &app);

    let logic = ui.global::<Logic>();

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
        let app = app.clone();
        // A weak handle: the window owns its callbacks, so a strong one here
        // would keep the window alive forever (a reference cycle).
        let ui_handle = ui.as_weak();
        move |text, start, end| match lookup(&app, &text, start, end) {
            Lookup::Ready(analysis) => analysis,
            Lookup::AskProvider(request) => start_request(&app, &ui_handle, request),
        }
    });

    logic.on_ai_finished({
        let app = app.clone();
        let ui_handle = ui.as_weak();
        move |request_id, mut result| {
            let key = app.pending.borrow_mut().remove(&request_id);
            if let (true, Some(key)) = (result.found, key) {
                let saved = app.store.borrow().save_analysis(
                    &key,
                    &word_analysis(&result),
                    &result.model,
                    u32::try_from(result.tokens).ok().filter(|t| *t > 0),
                    now(),
                );
                if let Err(e) = saved {
                    eprintln!("could not cache analysis: {e}");
                }
                result.saved = has_card(&app, &result.lemma);
            }
            // Only show it if the user is still looking at that word.
            if request_id == app.last_request_id.get()
                && let Some(ui) = ui_handle.upgrade()
            {
                ui.set_analysis(result);
            }
        }
    });

    logic.on_add_card({
        let app = app.clone();
        let ui_handle = ui.as_weak();
        move |text, start, end| {
            // The button is only enabled once an answer is shown, so the
            // answer is in the pack or the cache: no provider call here.
            let analysis = match lookup(&app, &text, start, end) {
                Lookup::Ready(analysis) if analysis.found => analysis,
                Lookup::Ready(other) => return other,
                // Not answered yet (the button should be disabled): leave
                // the panel as it is.
                Lookup::AskProvider(_) => {
                    return ui_handle
                        .upgrade()
                        .map(|ui| ui.get_analysis())
                        .unwrap_or_default();
                }
            };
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
            let result = app.store.borrow_mut().add_card(&new, now());
            match result {
                Ok(AddOutcome::Created(_) | AddOutcome::AlreadyExists(_)) => {
                    let Some(ui) = ui_handle.upgrade() else {
                        return analysis;
                    };
                    refresh_card_count(&ui, &app);
                    // A new card is due at once: the review badge grows.
                    refresh_due(&ui, &app);
                    // Keep the panel as shown (with its "AI · 244 tokens"
                    // line), not the cache copy we just read back.
                    let shown = ui.get_analysis();
                    let base = if shown.found && shown.word == analysis.word {
                        shown
                    } else {
                        analysis
                    };
                    Analysis {
                        saved: true,
                        ..base
                    }
                }
                Err(e) => {
                    eprintln!("could not save card: {e}");
                    analysis
                }
            }
        }
    });

    logic.on_start_review({
        let app = app.clone();
        let ui_handle = ui.as_weak();
        move || {
            if let Some(ui) = ui_handle.upgrade() {
                refresh_due(&ui, &app);
            }
        }
    });

    logic.on_rate({
        let app = app.clone();
        let ui_handle = ui.as_weak();
        move |card_id, rating| {
            let Some(rating) = Rating::from_number(rating.into()) else {
                return;
            };
            if let Err(e) = app.store.borrow().add_review(&card_id, rating, now()) {
                eprintln!("could not save review: {e}");
            }
            if let Some(ui) = ui_handle.upgrade() {
                refresh_due(&ui, &app);
            }
        }
    });

    Ok(ui)
}

enum Lookup {
    /// Something to show now: an answer, or why there is none.
    Ready(Analysis),
    /// Not known locally; the provider has to be asked.
    AskProvider(AnalysisRequest),
}

/// Term pack first, then the cache, then (if configured) the provider:
/// the cheapest source that knows the answer wins (docs/decisions.md, D5).
fn lookup(app: &App, text: &str, start: i32, end: i32) -> Lookup {
    let piece = to_usize(start)
        .zip(to_usize(end))
        .and_then(|(s, e)| text.get(s..e));
    let Some(piece) = piece else {
        return Lookup::Ready(Analysis::default());
    };

    if let Some(mut analysis) = demo::analyze(piece) {
        analysis.saved = has_card(app, &analysis.lemma);
        return Lookup::Ready(analysis);
    }

    let Some(cfg) = &app.ai else {
        return Lookup::Ready(Analysis {
            word: piece.into(),
            error: "no_provider".into(),
            ..Default::default()
        });
    };

    let request = AnalysisRequest {
        term: piece.to_owned(),
        sentence: to_usize(start)
            .and_then(|s| sentence_at(text, s))
            .unwrap_or(piece)
            .to_owned(),
        source_lang: SOURCE_LANG.into(),
        target_lang: TARGET_LANG.into(),
        domain: DOMAIN.into(),
    };
    let key = request.cache_key(&cfg.model, PROMPT_VERSION);
    match app.store.borrow().cached_analysis(&key) {
        Ok(Some(cached)) => {
            let mut analysis = from_cached(piece, &cached);
            analysis.saved = has_card(app, &analysis.lemma);
            Lookup::Ready(analysis)
        }
        Ok(None) => Lookup::AskProvider(request),
        Err(e) => {
            eprintln!("could not read the analysis cache: {e}");
            Lookup::AskProvider(request)
        }
    }
}

/// Sends the request on a background thread and returns the "loading"
/// state to show meanwhile. The answer comes back through `ai-finished`.
fn start_request(app: &App, ui: &slint::Weak<AppWindow>, request: AnalysisRequest) -> Analysis {
    let Some(cfg) = app.ai.clone() else {
        return Analysis::default();
    };
    let id = app.last_request_id.get().wrapping_add(1);
    app.last_request_id.set(id);
    app.pending
        .borrow_mut()
        .insert(id, request.cache_key(&cfg.model, PROMPT_VERSION));

    let loading = Analysis {
        word: request.term.as_str().into(),
        loading: true,
        ..Default::default()
    };

    // The network call blocks for seconds; on the UI thread it would freeze
    // the window. The thread gets only plain, thread-safe data: the config,
    // the request and a weak handle to the window.
    let ui = ui.clone();
    std::thread::spawn(move || {
        let result = match cevirgec_ai::analyze(&cfg, &request) {
            Ok(answer) => Analysis {
                found: true,
                word: request.term.as_str().into(),
                origin: "ai".into(),
                model: answer.model.as_str().into(),
                tokens: answer.tokens.map_or(0, |t| t.min(i32::MAX as u32) as i32),
                ..to_analysis(&answer.analysis)
            },
            Err(e) => {
                // The error says what failed; it never contains the key or
                // the text that was sent.
                eprintln!("AI lookup failed: {e}");
                Analysis {
                    word: request.term.as_str().into(),
                    error: e.code().into(),
                    ..Default::default()
                }
            }
        };
        // Back to the UI thread, where `App` and the window live.
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui.upgrade() {
                ui.global::<Logic>().invoke_ai_finished(id, result);
            }
        });
    });

    loading
}

fn to_analysis(a: &WordAnalysis) -> Analysis {
    Analysis {
        lemma: a.lemma.as_str().into(),
        pronunciation: a.pronunciation.as_str().into(),
        part_of_speech: a.part_of_speech.as_str().into(),
        meaning: a.meaning.as_str().into(),
        explanation: a.explanation.as_str().into(),
        example: a.example.as_str().into(),
        ..Default::default()
    }
}

fn from_cached(word: &str, cached: &CachedAnalysis) -> Analysis {
    Analysis {
        found: true,
        word: word.into(),
        origin: "cache".into(),
        model: cached.model.as_str().into(),
        ..to_analysis(&cached.analysis)
    }
}

fn word_analysis(a: &Analysis) -> WordAnalysis {
    WordAnalysis {
        lemma: a.lemma.to_string(),
        part_of_speech: a.part_of_speech.to_string(),
        pronunciation: a.pronunciation.to_string(),
        meaning: a.meaning.to_string(),
        explanation: a.explanation.to_string(),
        example: a.example.to_string(),
    }
}

fn has_card(app: &App, lemma: &str) -> bool {
    matches!(
        app.store
            .borrow()
            .find_card(lemma, SOURCE_LANG, TARGET_LANG),
        Ok(Some(_))
    )
}

fn refresh_card_count(ui: &AppWindow, app: &App) {
    match app.store.borrow().list_cards() {
        Ok(cards) => ui.set_card_count(cards.len() as i32),
        Err(e) => eprintln!("could not count cards: {e}"),
    }
}

/// Updates the review badge and puts the most overdue card on the review
/// screen (or tells it there is none). Asking the store each time, instead of
/// keeping a queue, means a card answered "Again" simply reappears once it is
/// due again.
fn refresh_due(ui: &AppWindow, app: &App) {
    let now = now();
    let due = match app.store.borrow().due_cards(&app.scheduler, now) {
        Ok(due) => due,
        Err(e) => {
            eprintln!("could not load due cards: {e}");
            Vec::new()
        }
    };
    ui.set_due_count(due.len() as i32);

    match due.first() {
        Some((card, schedule)) => {
            let [again, hard, good, easy] = app.scheduler.preview(schedule, now);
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
