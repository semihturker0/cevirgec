//! "Translate sentence" on the reading page: the sentence (or sentences)
//! around the selection, translated by the AI provider in the background.
//!
//! Translations share the AI answer cache with word analyses (their keys
//! start with "t"), so the same sentence is never paid for twice, and they
//! sync like the rest of the cache.

use std::rc::Rc;
use std::time::{Duration, Instant};

use cevirgec_ai::prompt::partial_translation;
use cevirgec_ai::providers::first_answer;
use cevirgec_ai::{Progress, TRANSLATION_PROMPT_VERSION, translate_with};
use cevirgec_core::analysis::{TranslationRequest, WordAnalysis, domain_for_prompt};
use cevirgec_core::text::sentences_around;
use slint::ComponentHandle;

use crate::{App, AppWindow, Logic, now, to_usize};

pub(crate) fn wire(ui: &AppWindow, app: &Rc<App>) {
    let logic = ui.global::<Logic>();

    logic.on_translate({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |text, start, end| {
            if let Some(ui) = ui_handle.upgrade() {
                start_translation(&ui, &app, &text, start, end);
            }
        }
    });

    // "Stop": answers still on their way are no longer shown (they are
    // still cached when they arrive, so nothing paid for is lost).
    logic.on_cancel_ai({
        let app = app.clone();
        move || {
            app.last_request_id
                .set(app.last_request_id.get().wrapping_add(1));
            app.last_translation_id
                .set(app.last_translation_id.get().wrapping_add(1));
        }
    });

    // Part of a translation on its way, while still waiting for it.
    logic.on_translation_progress({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |id, partial| {
            if id == app.last_translation_id.get()
                && let Some(ui) = ui_handle.upgrade()
                && ui.get_translation_state() == "loading"
            {
                ui.set_translation(partial);
            }
        }
    });

    logic.on_translation_finished({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |id, state, translation, tokens, model| {
            // Each request is kept: a late answer to an older one is still
            // cached under the right sentence, and the model that answered.
            let Some(request) = app.pending_translations.borrow_mut().remove(&id) else {
                return;
            };
            if state == "ok" {
                let key = request.cache_key(&model, TRANSLATION_PROMPT_VERSION);
                let saved = app.store.borrow().save_analysis(
                    &key,
                    &WordAnalysis {
                        meaning: translation.to_string(),
                        ..Default::default()
                    },
                    &model,
                    u32::try_from(tokens).ok().filter(|t| *t > 0),
                    now(),
                );
                if let Err(e) = saved {
                    report!("could not cache the translation: {e}");
                }
            }
            // Only if the user has not asked for another one meanwhile.
            if id == app.last_translation_id.get()
                && let Some(ui) = ui_handle.upgrade()
            {
                ui.set_translation(translation);
                ui.set_translation_state(state);
            }
        }
    });
}

fn start_translation(ui: &AppWindow, app: &App, text: &str, start: i32, end: i32) {
    let Some(piece) = to_usize(start)
        .zip(to_usize(end))
        .and_then(|(s, e)| sentences_around(text, s, e))
    else {
        return;
    };
    let configs = app.ai.borrow().clone();
    if configs.is_empty() {
        ui.set_translation_state("no_provider".into());
        return;
    }
    if piece.chars().count() > TranslationRequest::MAX_CHARS {
        ui.set_translation_state("too_long".into());
        return;
    }
    let request = {
        let languages = app.languages.borrow();
        TranslationRequest {
            text: piece.to_owned(),
            source_lang: languages.source.clone(),
            target_lang: languages.target.clone(),
            domain: domain_for_prompt(&languages.domain).to_owned(),
        }
    };
    // Any provider's model that translated it before.
    let cached = configs.iter().find_map(|cfg| {
        let key = request.cache_key(&cfg.model, TRANSLATION_PROMPT_VERSION);
        app.store.borrow().cached_analysis(&key).ok().flatten()
    });
    if let Some(cached) = cached {
        ui.set_translation(cached.analysis.meaning.into());
        ui.set_translation_state("ok".into());
        return;
    }

    let id = app.last_translation_id.get().wrapping_add(1);
    app.last_translation_id.set(id);
    app.pending_translations
        .borrow_mut()
        .insert(id, request.clone());
    ui.set_translation("".into());
    ui.set_translation_state("loading".into());

    let ui = ui.as_weak();
    std::thread::spawn(move || {
        let mut show = translation_reporter(ui.clone(), id);
        // The provider in use, then the next ones if it fails (D4).
        let answer = first_answer(&configs, |cfg, another_waits| {
            translate_with(cfg, &request, another_waits, &mut show)
                .map(|(text, tokens)| (text, tokens, cfg.model.clone()))
                .inspect_err(|e| {
                    report!("translation with {} failed: {e}", cfg.model);
                    // What a failed provider wrote is not the answer.
                    show(Progress::Writing(String::new()));
                })
        });
        let (state, translation, tokens, model) = match answer {
            Ok((text, tokens, model)) => (
                "ok",
                text,
                tokens.map_or(0, |t| t.min(i32::MAX as u32) as i32),
                model,
            ),
            Err(e) => (e.code(), String::new(), 0, String::new()),
        };
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui.upgrade() {
                ui.global::<Logic>().invoke_translation_finished(
                    id,
                    state.into(),
                    translation.into(),
                    tokens,
                    model.into(),
                );
            }
        });
    });
}

/// Passes a translation on its way to the panel (`translation-progress`),
/// at most ten times a second: a long one arrives in hundreds of pieces.
fn translation_reporter(ui: slint::Weak<AppWindow>, id: i32) -> impl FnMut(Progress) {
    const EVERY: Duration = Duration::from_millis(100);
    let mut last: Option<Instant> = None;
    move |progress| {
        let Progress::Writing(text) = progress else {
            return;
        };
        // Empty (a provider failed, the next is asked) always goes through.
        if !text.is_empty() && last.is_some_and(|at| at.elapsed() < EVERY) {
            return;
        }
        last = Some(Instant::now());
        let text = partial_translation(&text);
        let ui = ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui.upgrade() {
                ui.global::<Logic>()
                    .invoke_translation_progress(id, text.into());
            }
        });
    }
}
