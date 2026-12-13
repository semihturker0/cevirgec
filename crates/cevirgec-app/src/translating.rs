//! "Translate sentence" on the reading page: the sentence (or sentences)
//! around the selection, translated in the background: by a model on this
//! computer if one is installed for the languages (D20), else by the AI
//! provider. A local translation that fails goes to the AI provider.
//!
//! AI translations share the AI answer cache with word analyses (their keys
//! start with "t"), so the same sentence is never paid for twice, and they
//! sync like the rest of the cache.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use cevirgec_ai::local::{self, InSentence, LocalTranslator};

use cevirgec_ai::prompt::partial_translation;
use cevirgec_ai::providers::first_answer;
use cevirgec_ai::{Progress, ProviderConfig, TRANSLATION_PROMPT_VERSION, translate_with};
use cevirgec_core::analysis::{TranslationRequest, WordAnalysis, domain_for_prompt};
use cevirgec_core::text::{sentence_range_at, sentences_around};
use slint::ComponentHandle;

use crate::{Analysis, App, AppWindow, Logic, now, to_usize};

/// The `model` of a translation made on this computer: not cached (it is
/// quick to make again, and the AI cache syncs to the user's other devices).
pub(crate) const LOCAL_MODEL: &str = "local";
/// The `model` of a translation by the user's LibreTranslate server: not
/// cached either.
const LIBRETRANSLATE_MODEL: &str = "libretranslate";

/// Setting: the user's LibreTranslate server ("" or none: not used).
pub(crate) const SET_LIBRETRANSLATE: &str = "local.libretranslate";

/// The user's LibreTranslate address, if set.
pub(crate) fn libretranslate_url(app: &App) -> Option<String> {
    app.store
        .borrow()
        .setting(SET_LIBRETRANSLATE)
        .ok()
        .flatten()
        .filter(|url| !url.trim().is_empty())
}

/// The thread that translates with the models on this computer. One for the
/// whole run, started at the first local translation, so each model is
/// loaded once: the engine cannot move between threads, so the models stay
/// on that thread and the jobs come to it.
pub(crate) struct Local {
    /// The models folder (beside the database); `None` for an in-memory
    /// store (previews).
    root: Option<PathBuf>,
    jobs: std::cell::OnceCell<mpsc::Sender<LocalJob>>,
}

enum LocalJob {
    Translate {
        id: i32,
        request: TranslationRequest,
        /// Asked if the local translation fails (may be empty).
        libretranslate: Option<String>,
        fallback: Vec<ProviderConfig>,
        ui: slint::Weak<AppWindow>,
    },
    /// A word in its sentence (the word analysis, with no AI provider).
    Word {
        id: i32,
        term: String,
        source: String,
        target: String,
        sentence: String,
        /// The word's byte range in `sentence`.
        word: std::ops::Range<usize>,
        ui: slint::Weak<AppWindow>,
    },
    /// Forget the loaded models, then run `then` (with no model file open:
    /// Windows cannot delete a file in use).
    Unload(Box<dyn FnOnce() + Send>),
}

impl Local {
    pub(crate) fn new(root: Option<PathBuf>) -> Local {
        Local {
            root,
            jobs: std::cell::OnceCell::new(),
        }
    }

    /// Whether the installed models translate `source` → `target`.
    pub(crate) fn can_translate(&self, source: &str, target: &str) -> bool {
        self.root
            .as_deref()
            .is_some_and(|root| local::can_translate(root, source, target))
    }

    fn send(&self, job: LocalJob) {
        let Some(root) = &self.root else { return };
        let jobs = self.jobs.get_or_init(|| {
            let (tx, rx) = mpsc::channel();
            let translator = root.clone();
            std::thread::spawn(move || run_local(LocalTranslator::new(translator), rx));
            tx
        });
        if jobs.send(job).is_err() {
            report!("the local translation thread has stopped");
        }
    }

    /// The models folder; `None` for an in-memory store.
    pub(crate) fn root(&self) -> Option<&std::path::Path> {
        self.root.as_deref()
    }

    /// Runs `then` once no model is loaded (models are loaded again when
    /// next needed). Before deleting or replacing a model.
    pub(crate) fn unload_then(&self, then: impl FnOnce() + Send + 'static) {
        if self.jobs.get().is_some() {
            self.send(LocalJob::Unload(Box::new(then)));
        } else {
            std::thread::spawn(then);
        }
    }
}

fn run_local(translator: LocalTranslator, jobs: mpsc::Receiver<LocalJob>) {
    for job in jobs {
        let (id, request, libretranslate, fallback, ui) = match job {
            LocalJob::Unload(then) => {
                translator.unload();
                then();
                continue;
            }
            LocalJob::Word {
                id,
                term,
                source,
                target,
                sentence,
                word,
                ui,
            } => {
                let found = translator.translate_word(&source, &target, &sentence, word);
                if let Err(e) = &found {
                    report!("local word translation failed: {e:?}");
                }
                word_finished(ui, id, term, found.ok().flatten());
                continue;
            }
            LocalJob::Translate {
                id,
                request,
                libretranslate,
                fallback,
                ui,
            } => (id, request, libretranslate, fallback, ui),
        };
        let started = Instant::now();
        let result =
            translator.translate(&request.source_lang, &request.target_lang, &request.text);
        match result {
            Ok(text) => {
                report!(
                    "translated {} characters on this computer in {} ms",
                    request.text.chars().count(),
                    started.elapsed().as_millis()
                );
                finish(ui, id, "ok", text, 0, LOCAL_MODEL.to_owned());
            }
            Err(e) => {
                report!("local translation failed: {e:?}");
                if fallback.is_empty() && libretranslate.is_none() {
                    finish(ui, id, "local_failed", String::new(), 0, String::new());
                } else {
                    // Not on this thread: the next local job need not wait.
                    std::thread::spawn(move || {
                        ask_rest(ui, id, libretranslate.as_deref(), &fallback, &request)
                    });
                }
            }
        }
    }
}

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
            let not_cached = [LOCAL_MODEL, LIBRETRANSLATE_MODEL];
            if state == "ok" && !not_cached.contains(&model.as_str()) {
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
                let by = if state == "ok" && not_cached.contains(&model.as_str()) {
                    model.clone()
                } else {
                    "".into()
                };
                ui.set_translation_state(state);
                ui.set_translation_by(by);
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
    let local = {
        let languages = app.languages.borrow();
        app.local
            .can_translate(&languages.source, &languages.target)
    };
    let libretranslate = libretranslate_url(app);
    if configs.is_empty() && !local && libretranslate.is_none() {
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
    // Any provider's model that translated it before: free, and better than
    // the small local models.
    let cached = configs.iter().find_map(|cfg| {
        let key = request.cache_key(&cfg.model, TRANSLATION_PROMPT_VERSION);
        app.store.borrow().cached_analysis(&key).ok().flatten()
    });
    if let Some(cached) = cached {
        ui.set_translation(cached.analysis.meaning.into());
        ui.set_translation_state("ok".into());
        ui.set_translation_by("".into());
        return;
    }

    let id = app.last_translation_id.get().wrapping_add(1);
    app.last_translation_id.set(id);
    app.pending_translations
        .borrow_mut()
        .insert(id, request.clone());
    ui.set_translation("".into());
    ui.set_translation_state("loading".into());
    ui.set_translation_by("".into());

    let ui = ui.as_weak();
    if local {
        app.local.send(LocalJob::Translate {
            id,
            request,
            libretranslate,
            fallback: configs,
            ui,
        });
    } else {
        std::thread::spawn(move || ask_rest(ui, id, libretranslate.as_deref(), &configs, &request));
    }
}

/// The user's LibreTranslate server if set, then the AI providers; **blocks**.
fn ask_rest(
    ui: slint::Weak<AppWindow>,
    id: i32,
    libretranslate: Option<&str>,
    configs: &[ProviderConfig],
    request: &TranslationRequest,
) {
    if let Some(url) = libretranslate {
        let answer = cevirgec_ai::libretranslate::translate(
            url,
            &request.source_lang,
            &request.target_lang,
            &request.text,
        );
        match answer {
            Ok(text) => {
                return finish(ui, id, "ok", text, 0, LIBRETRANSLATE_MODEL.to_owned());
            }
            Err(e) if configs.is_empty() => {
                report!("LibreTranslate failed: {e}");
                return finish(
                    ui,
                    id,
                    "libretranslate_failed",
                    String::new(),
                    0,
                    String::new(),
                );
            }
            Err(e) => report!("LibreTranslate failed, asking the AI provider: {e}"),
        }
    }
    ask_ai(ui, id, configs, request);
}

/// Starts translating the word `start..end` of `text` in its sentence with
/// the models on this computer; returns the "loading" panel. The answer
/// comes through `ai-finished`, like an AI answer, but is not cached.
pub(crate) fn start_word(
    app: &App,
    ui: &slint::Weak<AppWindow>,
    text: &str,
    start: usize,
    end: usize,
) -> Analysis {
    let term = text.get(start..end).unwrap_or_default().to_owned();
    let Some(range) = sentence_range_at(text, start).filter(|r| r.start <= start && end <= r.end)
    else {
        return Analysis {
            word: term.as_str().into(),
            error: "no_provider".into(),
            ..Default::default()
        };
    };
    let id = app.last_request_id.get().wrapping_add(1);
    app.last_request_id.set(id);
    let (source, target) = {
        let languages = app.languages.borrow();
        (languages.source.clone(), languages.target.clone())
    };
    app.local.send(LocalJob::Word {
        id,
        term: term.clone(),
        source,
        target,
        sentence: text[range.clone()].to_owned(),
        word: start - range.start..end - range.start,
        ui: ui.clone(),
    });
    Analysis {
        word: term.as_str().into(),
        loading: true,
        ..Default::default()
    }
}

/// Hands a word translated on this computer to the panel (`ai-finished`).
fn word_finished(ui: slint::Weak<AppWindow>, id: i32, term: String, found: Option<InSentence>) {
    let _ = slint::invoke_from_event_loop(move || {
        let Some(ui) = ui.upgrade() else {
            return;
        };
        let analysis = match found {
            Some(found) => Analysis {
                found: true,
                word: term.as_str().into(),
                lemma: term.to_lowercase().into(),
                meaning: found.word().into(),
                // The whole sentence, to see the word's part in it.
                explanation: found.sentence.as_str().into(),
                origin: LOCAL_MODEL.into(),
                ..Default::default()
            },
            None => Analysis {
                word: term.as_str().into(),
                error: "local_no_word".into(),
                ..Default::default()
            },
        };
        ui.global::<Logic>().invoke_ai_finished(id, analysis);
    });
}

/// Asks the AI providers in turn; **blocks**. The answer goes to
/// `translation-finished`.
fn ask_ai(
    ui: slint::Weak<AppWindow>,
    id: i32,
    configs: &[ProviderConfig],
    request: &TranslationRequest,
) {
    let mut show = translation_reporter(ui.clone(), id);
    // The provider in use, then the next ones if it fails (D4).
    let answer = first_answer(configs, |cfg, another_waits| {
        translate_with(cfg, request, another_waits, &mut show)
            .map(|(text, tokens)| (text, tokens, cfg.model.clone()))
            .inspect_err(|e| {
                report!("translation with {} failed: {e}", cfg.model);
                // What a failed provider wrote is not the answer.
                show(Progress::Writing(String::new()));
            })
    });
    match answer {
        Ok((text, tokens, model)) => {
            let tokens = tokens.map_or(0, |t| t.min(i32::MAX as u32) as i32);
            finish(ui, id, "ok", text, tokens, model);
        }
        Err(e) => finish(ui, id, e.code(), String::new(), 0, String::new()),
    }
}

/// Hands a finished translation to the UI thread (`translation-finished`).
fn finish(
    ui: slint::Weak<AppWindow>,
    id: i32,
    state: &'static str,
    translation: String,
    tokens: i32,
    model: String,
) {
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
