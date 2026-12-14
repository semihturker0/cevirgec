//! Glue between the Slint UI and the core and AI crates.
//!
//! The `.slint` file declares *what* to show; this file answers the questions
//! the UI asks through the `Logic` global. Keep real logic in the core crate:
//! here we only convert types and decide which thread does what.

slint::include_modules!();

// First, so `report!` can be used in the modules below.
#[macro_use]
pub mod log;
#[cfg(target_os = "android")]
pub mod android;
pub mod builtin;
mod course_ui;
mod local_ui;
mod models_ui;
mod practice_ui;
mod providers_ui;
mod reader_layout;
mod reading;
mod secrets;
mod syncing;
mod translating;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use cevirgec_ai::providers::first_answer;
use cevirgec_ai::{JsonMode, PROMPT_VERSION, ProviderConfig, check_base_url};
use cevirgec_core::analysis::{
    AnalysisRequest, DOMAINS, LANGUAGES, TranslationRequest, WordAnalysis, domain_for_prompt,
};
use cevirgec_core::card::{NewCard, Timestamp, parse_tags};
use cevirgec_core::import::{self, ImportError, MAX_TEXT_BYTES};
use cevirgec_core::pack::{
    Entry, PackError, PackMatch, Sense, TermPack, date_version, is_rude, pack_from_cards,
};
use cevirgec_core::review::{Rating, Scheduler};
use cevirgec_core::store::{AddOutcome, CachedAnalysis, Document, NewDocument, Store};
use cevirgec_core::text::{is_phrase, sentence_at, word_at};
use cevirgec_core::update::{
    UPDATE_PUBLIC_KEY, VerifyError, check_due, newer_release, signature_name, verify_download,
    windows_installer_name,
};
use slint::{ModelRc, SharedString, VecModel};

use crate::providers_ui::Providers;
use crate::secrets::Secrets;

// The built-in sample text (shown until the first text is imported) and the
// provider test are an English software lecture explained in Turkish.
const DEFAULT_SOURCE_LANG: &str = "en";
const DEFAULT_TARGET_LANG: &str = "tr";
const DEFAULT_DOMAIN: &str = "software";

// The choices last used for a new text, so the next one starts from them.
const SET_IMPORT_SOURCE: &str = "import.source_lang";
const SET_IMPORT_TARGET: &str = "import.target_lang";
const SET_IMPORT_DOMAIN: &str = "import.domain";

// Setting names in the store. The API key is not one of them: it lives in
// the OS keychain (see secrets.rs).
const SET_BASE_URL: &str = "ai.base_url";
const SET_MODEL: &str = "ai.model";
const SET_JSON_MODE: &str = "ai.json_mode";
// The new-version notice: "on" or "off" once the user has answered the
// first-start question (absent until then), when the last check ran, and the
// release the user said "later" to.
const SET_UPDATE_CHECK: &str = "update.check";
// The interface language: "tr", "en", or absent / "system" to follow the
// operating system.
const SET_UI_LANG: &str = "ui.lang";
const SET_UPDATE_LAST: &str = "update.last_check";
const SET_UPDATE_DISMISSED: &str = "update.dismissed";
/// This build's version, compared with the releases on GitHub.
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Suggested for new users; any OpenAI-compatible address works.
const DEFAULT_BASE_URL: &str = "https://openrouter.ai/api/v1";

/// Everything the callbacks share. It lives on the UI thread only, so plain
/// `Cell`/`RefCell` are enough; background threads never touch it.
struct App {
    store: RefCell<Store>,
    scheduler: Scheduler,
    /// What AI requests try, in order: the provider in use first, then the
    /// others (D4). Empty = term packs only. Rebuilt whenever the providers
    /// change, hence the `RefCell`.
    ai: RefCell<Vec<ProviderConfig>>,
    /// The providers the user set up (Settings → AI provider).
    providers: RefCell<Providers>,
    /// The provider the settings form edits: an id, or "" for a new one.
    editing: RefCell<String>,
    /// The text on the reading page: its id (`None` for the built-in sample)
    /// and the languages and field its words are looked up in.
    current_doc: RefCell<Option<String>>,
    languages: RefCell<Languages>,
    /// Ids for provider requests, so a late answer for a word the user has
    /// already left can be recognised.
    last_request_id: Cell<i32>,
    /// Request id -> the request, for requests still on their way. Its
    /// cache key needs the model that answers, known only at the end.
    pending: RefCell<HashMap<i32, AnalysisRequest>>,
    /// A term pack file read on a background thread, until it is installed.
    pack_slot: PackSlot,
    /// The language pairs offered for exporting cards, in the order of
    /// AppWindow.export-pairs.
    export_pairs: RefCell<Vec<(String, String)>>,
    /// A downloaded installer whose signature checked out, waiting for
    /// "Restart and update".
    ready_installer: RefCell<Option<std::path::PathBuf>>,
    /// The database file, for the sync thread's own connection; `None` for
    /// an in-memory store (previews), where sync is off.
    db_path: Option<std::path::PathBuf>,
    /// The sync storage's password (keychain).
    sync_secret: Secrets,
    /// The data key for encrypted sync (D17), from the keychain; `None`
    /// until this device has one.
    sync_key: RefCell<Option<cevirgec_core::sync::Encryption>>,
    /// What the sync thread found, beyond its status code (a new key to keep,
    /// a recovery key to show). Taken on the UI thread in `sync-finished`.
    sync_outcome: std::sync::Arc<std::sync::Mutex<Option<syncing::Outcome>>>,
    /// A sync is running (only one at a time).
    syncing: Cell<bool>,
    /// What the user typed to connect, kept until the first sync works:
    /// (kind, address or folder, user, password).
    pending_connection: RefCell<Option<(String, String, String, String)>>,
    /// Checks every minute whether to sync.
    sync_timer: slint::Timer,
    /// The provider's model list, filled by a background thread.
    models: std::sync::Arc<std::sync::Mutex<models_ui::Fetched>>,
    /// Waits for typing in the address or key field to stop.
    models_timer: slint::Timer,
    /// "Translate sentence": ids like `last_request_id`, and each request
    /// still on its way (its cache key needs the model that answers).
    last_translation_id: Cell<i32>,
    pending_translations: RefCell<HashMap<i32, TranslationRequest>>,
    /// Translation with the models on this computer (D20).
    local: translating::Local,
    /// Settings → Offline translation.
    local_ui: RefCell<local_ui::State>,
}

#[derive(Debug, Clone)]
struct Languages {
    source: String,
    target: String,
    domain: String,
}

impl Default for Languages {
    fn default() -> Self {
        Languages {
            source: DEFAULT_SOURCE_LANG.into(),
            target: DEFAULT_TARGET_LANG.into(),
            domain: DEFAULT_DOMAIN.into(),
        }
    }
}

/// Opens the app on the data in `dir`: the database (made on first start),
/// the built-in packs, then the window. Shared by the desktop binary and the
/// Android library, which only differ in where `dir` is.
pub fn open_app(dir: &std::path::Path) -> Result<AppWindow, Box<dyn std::error::Error>> {
    let db = dir.join("cevirgec.db");
    let mut store = Store::open(&db)?;
    // First start, or a new pack version in this release: under a second.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    builtin::install_builtin_packs(&mut store, now);

    // Developers can override the saved provider with CEVIRGEC_AI_*
    // variables; see cevirgec_ai::ProviderConfig::from_env.
    let ai = ProviderConfig::from_env();
    if let Some(cfg) = &ai {
        report!(
            "AI provider from the environment: {} ({})",
            cfg.base_url,
            cfg.model
        );
    }

    // The basics tour opens by itself only for someone new: no cards yet,
    // and never closed it before (an update must not show it again).
    let basics_unseen = store
        .setting(&tour_setting("basics"))
        .ok()
        .flatten()
        .is_none();
    let ui = build_ui(&system_lang(), store, Some(db), ai)?;
    if basics_unseen && ui.get_card_count() == 0 {
        ui.invoke_start_tour("basics".into());
    }
    Ok(ui)
}

/// The setting that remembers a finished or closed tutorial tour.
fn tour_setting(name: &str) -> String {
    format!("tutorial.{name}")
}

/// Builds the main window with every callback connected.
///
/// `db_path` is the database file behind `store` (sync opens a second
/// connection to it); `None` for an in-memory store turns sync off.
/// `system_lang` is the operating system's language (see [`system_lang`]):
/// the interface follows it unless the user picked one in Settings. `store` is where cards and settings are kept.
/// `ai_override` replaces the saved provider settings for this run (used by
/// developers through CEVIRGEC_AI_* variables, and by tests).
pub fn build_ui(
    system_lang: &str,
    store: Store,
    db_path: Option<std::path::PathBuf>,
    ai_override: Option<ProviderConfig>,
) -> Result<AppWindow, slint::PlatformError> {
    let ui = AppWindow::new()?;
    // On a phone a finger scrolls the reading text instead of selecting.
    ui.global::<Theme>().set_touch(cfg!(target_os = "android"));

    // Must run AFTER the window exists: before that there is no Slint
    // backend yet and the selection is silently lost (found the hard way).
    let choice = store
        .setting(SET_UI_LANG)
        .ok()
        .flatten()
        .unwrap_or_default();
    apply_ui_lang(ui_lang(&choice, system_lang));

    // `Rc`: every callback below holds a handle to the same `App`.
    let providers = providers_ui::load(&store);
    let ai = match ai_override {
        Some(cfg) => vec![cfg],
        None => providers.configs(),
    };
    // Downloaded translation models live beside the database.
    let models_root = db_path
        .as_deref()
        .and_then(|db| db.parent())
        .map(|dir| dir.join("models"));
    let app = Rc::new(App {
        store: RefCell::new(store),
        scheduler: Scheduler::default(),
        ai: RefCell::new(ai),
        providers: RefCell::new(providers),
        editing: RefCell::new(String::new()),
        current_doc: RefCell::new(None),
        languages: RefCell::new(Languages::default()),
        last_request_id: Cell::new(0),
        pending: RefCell::new(HashMap::new()),
        pack_slot: PackSlot::default(),
        export_pairs: RefCell::new(Vec::new()),
        ready_installer: RefCell::new(None),
        db_path,
        sync_secret: Secrets::sync_password(),
        sync_key: RefCell::new(syncing::load_key()),
        sync_outcome: std::sync::Arc::default(),
        syncing: Cell::new(false),
        pending_connection: RefCell::new(None),
        sync_timer: slint::Timer::default(),
        models: models_ui::new_slot(),
        models_timer: slint::Timer::default(),
        last_translation_id: Cell::new(0),
        pending_translations: RefCell::new(HashMap::new()),
        local: translating::Local::new(models_root),
        local_ui: local_ui::new_state(),
    });
    refresh_card_count(&ui, &app);
    refresh_due(&ui, &app);
    ui.set_can_open_files(cfg!(not(any(target_os = "android", target_os = "ios"))));
    // Texts, also on Android (its own picker, see `pick_file`).
    ui.set_can_open_texts(cfg!(not(target_os = "ios")));
    fill_import_choices(&ui, &app);
    show_languages(&ui, &app.languages.borrow());
    // Reopen the last text; with none yet, the built-in sample stays.
    let last = app.store.borrow().last_opened_document();
    match last {
        Ok(Some(doc)) => open_document(&ui, &app, doc),
        Ok(None) => refresh_documents(&ui, &app),
        Err(e) => report!("could not load the last text: {e}"),
    }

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
        move |text, start, end| match lookup(&app, &text, start, end, true) {
            Lookup::Ready(analysis) => analysis,
            Lookup::AskProvider(request) => start_request(&app, &ui_handle, request),
            Lookup::AskLocal(s, e) => translating::start_word(&app, &ui_handle, &text, s, e),
        }
    });

    // "Ask the AI about this sentence": a pack answers without the
    // sentence, so it may not have the sense meant here.
    logic.on_ask_ai({
        let app = app.clone();
        let ui_handle = ui.as_weak();
        move |text, start, end| match lookup(&app, &text, start, end, false) {
            Lookup::Ready(analysis) => analysis,
            Lookup::AskProvider(request) => start_request(&app, &ui_handle, request),
            Lookup::AskLocal(s, e) => translating::start_word(&app, &ui_handle, &text, s, e),
        }
    });

    logic.on_ai_finished({
        let app = app.clone();
        let ui_handle = ui.as_weak();
        move |request_id, mut result| {
            let request = app.pending.borrow_mut().remove(&request_id);
            // Cached under the model that answered: with fallback, maybe
            // not the one in use.
            let key = request.map(|r| r.cache_key(&result.model, PROMPT_VERSION));
            // Words translated on this computer are not cached (they are
            // quick to make again, and the cache syncs).
            let local = result.origin == translating::LOCAL_MODEL;
            if local && result.found {
                result.saved = has_card(&app, &result.lemma);
            }
            if let (true, false, Some(key)) = (result.found, local, key) {
                let saved = app.store.borrow().save_analysis(
                    &key,
                    &word_analysis(&result),
                    &result.model,
                    u32::try_from(result.tokens).ok().filter(|t| *t > 0),
                    now(),
                );
                if let Err(e) = saved {
                    report!("could not cache analysis: {e}");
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

    // Part of an answer on its way: shown only while the panel is still
    // waiting for that same request (not after "Stop" or another word).
    logic.on_ai_progress({
        let app = app.clone();
        let ui_handle = ui.as_weak();
        move |request_id, partial| {
            if request_id == app.last_request_id.get()
                && let Some(ui) = ui_handle.upgrade()
                && ui.get_analysis().loading
            {
                ui.set_analysis(partial);
            }
        }
    });

    logic.on_add_card({
        let app = app.clone();
        let ui_handle = ui.as_weak();
        move |text, start, end, lemma, meaning| {
            // The button is only enabled once an answer is shown, so the
            // answer is in the pack or the cache: no provider call here.
            // `lemma` and `meaning` are the sense shown, which the user may
            // have picked from the other senses; empty = the best one.
            let analysis = match lookup(&app, &text, start, end, true) {
                Lookup::Ready(analysis) if analysis.found => analysis,
                Lookup::Ready(other) => return other,
                // Translated on this computer: not cached, so the card is
                // made from what the panel shows.
                Lookup::AskLocal(..) => match ui_handle.upgrade().map(|ui| ui.get_analysis()) {
                    Some(shown) if shown.found && shown.origin == translating::LOCAL_MODEL => shown,
                    shown => return shown.unwrap_or_default(),
                },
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
            let or = |chosen: SharedString, best: &SharedString| {
                if chosen.is_empty() {
                    best.to_string()
                } else {
                    chosen.to_string()
                }
            };
            let new = NewCard {
                term: analysis.word.to_string(),
                lemma: or(lemma, &analysis.lemma),
                meaning: or(meaning, &analysis.meaning),
                context: context.to_owned(),
                source_lang: app.languages.borrow().source.clone(),
                target_lang: app.languages.borrow().target.clone(),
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
                    let base = if shown.found && shown.word == analysis.word && !shown.loading {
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
                    report!("could not save card: {e}");
                    analysis
                }
            }
        }
    });

    logic.on_import_text({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |title, text| {
            let Some(ui) = ui_handle.upgrade() else {
                return "".into();
            };
            let result = import::import(None, &text).map(|mut imported| {
                if !title.trim().is_empty() {
                    imported.title = title.trim().to_owned();
                }
                imported
            });
            finish_import(&ui, &app, result).into()
        }
    });

    logic.on_import_path({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |path| {
            let Some(ui) = ui_handle.upgrade() else {
                return "".into();
            };
            import_path(&ui, &app, std::path::Path::new(path.as_str())).into()
        }
    });

    logic.on_open_file({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || {
            let Some(ui) = ui_handle.upgrade() else {
                return "cancelled".into();
            };
            match pick_file() {
                Some(path) => import_path(&ui, &app, &path).into(),
                None => "cancelled".into(),
            }
        }
    });

    logic.on_tour_seen({
        let app = app.clone();
        move |name| {
            if let Err(e) = app.store.borrow().set_setting(&tour_setting(&name), "seen") {
                report!("could not remember the tour: {e}");
            }
        }
    });

    logic.on_open_packs({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || {
            if let Some(ui) = ui_handle.upgrade() {
                refresh_packs(&ui, &app);
            }
        }
    });

    logic.on_set_pack_enabled({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |id, enabled| {
            if let Err(e) = app.store.borrow().set_pack_enabled(&id, enabled) {
                report!("could not switch the term pack: {e}");
            }
            if let Some(ui) = ui_handle.upgrade() {
                refresh_packs(&ui, &app);
            }
        }
    });

    logic.on_delete_pack({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |id| {
            if let Err(e) = app.store.borrow_mut().delete_pack(&id) {
                report!("could not delete the term pack: {e}");
            }
            if let Some(ui) = ui_handle.upgrade() {
                refresh_packs(&ui, &app);
            }
        }
    });

    logic.on_open_pack_file({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || match pick_pack_file() {
            Some(path) => install_pack_file(&app, &ui_handle, path).into(),
            None => "cancelled".into(),
        }
    });

    logic.on_pack_read({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || {
            let status = finish_pack_install(&app);
            if let Some(ui) = ui_handle.upgrade() {
                ui.set_pack_status(status.into());
                refresh_packs(&ui, &app);
            }
        }
    });

    logic.on_install_pack_path({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |path| install_pack_file(&app, &ui_handle, path.as_str().into()).into()
    });

    logic.on_open_document({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |id| {
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            let doc = app.store.borrow().document(&id);
            match doc {
                Ok(Some(doc)) => open_document(&ui, &app, doc),
                Ok(None) => refresh_documents(&ui, &app),
                Err(e) => report!("could not open the text: {e}"),
            }
        }
    });

    logic.on_delete_document({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |id| {
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            if let Err(e) = app.store.borrow().delete_document(&id, now()) {
                report!("could not delete the text: {e}");
            }
            // Deleted the open text: show the next most recent one.
            if app.current_doc.borrow().as_deref() == Some(id.as_str()) {
                app.current_doc.replace(None);
                let next = app.store.borrow().last_opened_document();
                if let Ok(Some(doc)) = next {
                    open_document(&ui, &app, doc);
                    ui.invoke_open_library(); // stay on the list
                    return;
                }
                // Nothing left to open: the text stays on screen, but it is
                // no longer saved anywhere to change.
                ui.set_document_saved(false);
            }
            refresh_documents(&ui, &app);
        }
    });

    logic.on_edit_languages({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || {
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            let languages = app.languages.borrow();
            let index = |list: &[&str], value: &str| {
                list.iter().position(|v| *v == value).unwrap_or(0) as i32
            };
            ui.set_lang_source(index(&LANGUAGES, &languages.source));
            ui.set_lang_target(index(&LANGUAGES, &languages.target));
            ui.set_lang_domain(index(&DOMAINS, &languages.domain));
            ui.set_editing_languages(true);
        }
    });

    logic.on_save_languages({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |source, target, domain| {
            let Some(ui) = ui_handle.upgrade() else {
                return SharedString::new();
            };
            save_languages(&ui, &app, source, target, domain).into()
        }
    });

    logic.on_search_cards({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |query| {
            if let Some(ui) = ui_handle.upgrade() {
                refresh_cards(&ui, &app, &query);
            }
        }
    });

    logic.on_open_export({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || {
            if let Some(ui) = ui_handle.upgrade() {
                fill_export_pairs(&ui, &app);
            }
        }
    });

    logic.on_export_cards({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |name, author, pair, path| {
            let Some(ui) = ui_handle.upgrade() else {
                return "cancelled".into();
            };
            export_cards(&ui, &app, &name, &author, pair, &path).into()
        }
    });

    logic.on_save_card({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |id, meaning, tags| {
            let Some(ui) = ui_handle.upgrade() else {
                return false;
            };
            let saved = app
                .store
                .borrow()
                .update_card(&id, &meaning, &parse_tags(&tags), now());
            let ok = match saved {
                Ok(found) => found, // false: deleted meanwhile
                Err(e) => {
                    report!("could not save the card: {e}");
                    false
                }
            };
            refresh_cards(&ui, &app, &ui.get_card_query());
            refresh_due(&ui, &app); // the review screen may show this card
            ok
        }
    });

    logic.on_delete_card({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |id| {
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            if let Err(e) = app.store.borrow().delete_card(&id, now()) {
                report!("could not delete the card: {e}");
            }
            refresh_card_count(&ui, &app);
            refresh_due(&ui, &app);
            refresh_cards(&ui, &app, &ui.get_card_query());
        }
    });

    logic.on_open_settings({
        let app = app.clone();
        let ui_handle = ui.as_weak();
        move || {
            if let Some(ui) = ui_handle.upgrade() {
                providers_ui::fill_settings(&ui, &app);
                models_ui::load(&ui, &app);
                local_ui::load(&ui, &app);
            }
        }
    });

    logic.on_answer_update_question({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |yes| {
            let value = if yes { "on" } else { "off" };
            if let Err(e) = app.store.borrow().set_setting(SET_UPDATE_CHECK, value) {
                report!("could not save the update setting: {e}");
            }
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            ui.set_update_ask(false);
            ui.set_settings_update_check(yes);
            if yes {
                start_update_check(&ui_handle, false);
            }
        }
    });

    logic.on_set_update_check({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |on| {
            let value = if on { "on" } else { "off" };
            if let Err(e) = app.store.borrow().set_setting(SET_UPDATE_CHECK, value) {
                report!("could not save the update setting: {e}");
            }
            if let Some(ui) = ui_handle.upgrade() {
                ui.set_settings_update_check(on);
                ui.set_update_ask(false);
            }
        }
    });

    logic.on_set_ui_lang({
        let (app, system_lang) = (app.clone(), system_lang.to_owned());
        move |choice| {
            let value = UI_LANG_CHOICES
                .get(choice as usize)
                .copied()
                .unwrap_or("system");
            if let Err(e) = app.store.borrow().set_setting(SET_UI_LANG, value) {
                report!("could not save the interface language: {e}");
            }
            apply_ui_lang(ui_lang(value, &system_lang));
        }
    });

    logic.on_check_update_now({
        let ui_handle = ui.as_weak();
        move || {
            if let Some(ui) = ui_handle.upgrade() {
                ui.set_update_status("checking".into());
            }
            start_update_check(&ui_handle, true);
        }
    });

    logic.on_update_checked({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |manual, outcome, tag, url| {
            let store = app.store.borrow();
            if let Err(e) = store.set_setting(SET_UPDATE_LAST, &now().to_string()) {
                report!("could not save the update check time: {e}");
            }
            let dismissed = store.setting(SET_UPDATE_DISMISSED).ok().flatten();
            drop(store);
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            let status = if outcome != "ok" {
                // "failed" or "limited"
                outcome.as_str()
            } else if tag.is_empty() {
                "latest"
            } else {
                // Asked for: always show it. On its own: not the release the
                // user already said "later" to.
                if manual || dismissed.as_deref() != Some(tag.as_str()) {
                    ui.set_update_version(tag);
                    ui.set_update_url(url);
                }
                "found"
            };
            if manual {
                ui.set_update_status(status.into());
            }
        }
    });

    logic.on_dismiss_update({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || {
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            let tag = ui.get_update_version();
            if let Err(e) = app.store.borrow().set_setting(SET_UPDATE_DISMISSED, &tag) {
                report!("could not save the dismissed version: {e}");
            }
            ui.set_update_version("".into());
        }
    });

    logic.on_install_update({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || {
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            if ui.get_install_state() == "downloading" {
                return;
            }
            app.ready_installer.replace(None);
            ui.set_install_progress(0.0);
            ui.set_install_state("downloading".into());
            start_update_download(&ui_handle, ui.get_update_version().to_string());
        }
    });

    logic.on_update_downloaded({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |state, path| {
            if state == "ready" {
                app.ready_installer.replace(Some(path.as_str().into()));
            }
            if let Some(ui) = ui_handle.upgrade() {
                ui.set_install_state(state);
            }
        }
    });

    logic.on_restart_to_update({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || {
            let Some(path) = app.ready_installer.borrow().clone() else {
                return;
            };
            match run_installer(&path) {
                // The installer closes nothing we still need: quit now, and
                // it opens the new version when it is done.
                Ok(()) => {
                    let _ = slint::quit_event_loop();
                }
                Err(e) => {
                    report!("could not start the installer: {e}");
                    if let Some(ui) = ui_handle.upgrade() {
                        ui.set_install_state("failed_start".into());
                    }
                }
            }
        }
    });

    logic.on_open_update({
        let ui_handle = ui.as_weak();
        move || {
            if let Some(ui) = ui_handle.upgrade() {
                open_release_page(&ui.get_update_url());
            }
        }
    });

    logic.on_test_provider({
        let app = app.clone();
        let ui_handle = ui.as_weak();
        move |base_url, model, key, json_none| {
            test_provider(&app, &ui_handle, &base_url, &model, &key, json_none);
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
                report!("could not save review: {e}");
            }
            if let Some(ui) = ui_handle.upgrade() {
                refresh_due(&ui, &app);
            }
        }
    });

    // The new-version notice: ask once, then check at most once a day.
    ui.set_app_version(APP_VERSION.into());
    ui.set_can_self_update(installed_copy());
    let update_setting = app.store.borrow().setting(SET_UPDATE_CHECK).ok().flatten();
    match update_setting.as_deref() {
        None => ui.set_update_ask(true),
        Some("on") => {
            let last = app
                .store
                .borrow()
                .setting(SET_UPDATE_LAST)
                .ok()
                .flatten()
                .and_then(|t| t.parse().ok());
            if check_due(last, now()) {
                start_update_check(&ui.as_weak(), false);
            }
        }
        Some(_) => {}
    }

    providers_ui::show_in_use(&ui, &app);
    syncing::wire(&ui, &app);
    reading::wire(&ui, &app);
    practice_ui::wire(&ui, &app);
    course_ui::wire(&ui, &app);
    models_ui::wire(&ui, &app);
    providers_ui::wire(&ui, &app);
    translating::wire(&ui, &app);
    local_ui::wire(&ui, &app);
    #[cfg(target_os = "android")]
    take_from_android(&ui);

    Ok(ui)
}

/// Files picked in Android's file picker and texts shared to the app arrive
/// on Java's threads; they are handled on the UI thread, through the same
/// callbacks the import form uses.
#[cfg(target_os = "android")]
fn take_from_android(ui: &AppWindow) {
    let ui_handle = ui.as_weak();
    android::on_incoming(move |item| {
        let ui_handle = ui_handle.clone();
        let queued = slint::invoke_from_event_loop(move || {
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            match item {
                android::Incoming::TextFile(Some(path)) => {
                    let path = path.to_string_lossy().to_string();
                    let status = ui.global::<Logic>().invoke_import_path(path.into());
                    ui.invoke_finish_import(status);
                }
                android::Incoming::TextFile(None) => ui.invoke_finish_import("unreadable".into()),
                android::Incoming::SharedText { title, text } => {
                    // Into the form, not saved yet: the languages may need
                    // choosing first.
                    ui.invoke_open_library();
                    ui.set_import_title(title.into());
                    ui.set_import_body(text.into());
                }
            }
        });
        if let Err(e) = queued {
            report!("could not hand over what Android sent: {e}");
        }
    });
}

/// True for the project's own release pages, the only addresses the update
/// notice opens. No spaces or quotes: the address is passed to a program.
fn is_release_page(url: &str) -> bool {
    url.starts_with(cevirgec_ai::update::RELEASES_PAGE)
        && url.len() < 200
        && url
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/:.-_".contains(c))
}

/// True when this copy was put here by the Windows installer, which leaves
/// its uninstaller next to the exe; only such a copy updates itself. The
/// portable zip, Linux and macOS keep the "Download" button.
fn installed_copy() -> bool {
    cfg!(windows)
        && std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join("unins000.exe").exists()))
            .unwrap_or(false)
}

/// Downloads the release's installer and its signature on a background
/// thread and checks one against the other. Reports progress through
/// `install-progress`, and the outcome through `update-downloaded`:
/// "ready" (with the file's path), "failed_download" or "failed_verify".
/// A file that fails the check is never written to disk.
fn start_update_download(ui: &slint::Weak<AppWindow>, tag: String) {
    let ui = ui.clone();
    std::thread::spawn(move || {
        let name = windows_installer_name(&tag);
        let mut shown = -1;
        let progress_ui = ui.clone();
        let installer =
            cevirgec_ai::update::download_release_file(&tag, &name, APP_VERSION, |done, total| {
                // Only when the percentage changes: a redraw per chunk would
                // flood the UI thread.
                let Some(total) = total.filter(|t| *t > 0) else {
                    return;
                };
                let percent = (done * 100 / total) as i32;
                if percent != shown {
                    shown = percent;
                    let ui = progress_ui.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = ui.upgrade() {
                            ui.set_install_progress(percent as f32 / 100.0);
                        }
                    });
                }
            });
        let signature = cevirgec_ai::update::download_release_file(
            &tag,
            &signature_name(&name),
            APP_VERSION,
            |_, _| {},
        );
        let (state, path) = match (installer, signature) {
            (Ok(bytes), Ok(sig)) => {
                let sig = String::from_utf8_lossy(&sig);
                match verify_download(UPDATE_PUBLIC_KEY, &bytes, &sig, &name) {
                    Ok(()) => match save_installer(&name, &bytes) {
                        Ok(path) => ("ready", path.to_string_lossy().into_owned()),
                        Err(e) => {
                            report!("could not save the installer: {e}");
                            ("failed_download", String::new())
                        }
                    },
                    Err(e) => {
                        report!("update {tag} refused: {}", verify_error_text(e));
                        ("failed_verify", String::new())
                    }
                }
            }
            (Err(e), _) | (_, Err(e)) => {
                report!("update download failed: {e}");
                ("failed_download", String::new())
            }
        };
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui.upgrade() {
                ui.global::<Logic>()
                    .invoke_update_downloaded(state.into(), path.into());
            }
        });
    });
}

/// For the log: why a download was refused.
fn verify_error_text(e: VerifyError) -> &'static str {
    match e {
        VerifyError::Unreadable => "unreadable signature",
        VerifyError::WrongKey => "signed with another key",
        VerifyError::Invalid => "file does not match its signature",
        VerifyError::WrongFile => "signature is for another file",
    }
}

/// Writes a checked installer to a folder of its own under the temp folder.
fn save_installer(name: &str, bytes: &[u8]) -> std::io::Result<std::path::PathBuf> {
    let dir = std::env::temp_dir().join("cevirgec-update");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(name);
    std::fs::write(&path, bytes)?;
    Ok(path)
}

/// Starts the installer without its wizard. It closes çevirgeç if it is
/// still running, replaces the files, and opens the new version
/// (`/RELAUNCH`, see packaging/windows/cevirgec.iss).
fn run_installer(path: &std::path::Path) -> std::io::Result<()> {
    std::process::Command::new(path)
        .args([
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/CLOSEAPPLICATIONS",
            "/RELAUNCH",
        ])
        .spawn()
        .map(|_| ())
}

/// Asks GitHub for the releases on a background thread; the answer comes
/// back through `update-checked`. `manual`: the user pressed "Check now".
fn start_update_check(ui: &slint::Weak<AppWindow>, manual: bool) {
    let ui = ui.clone();
    std::thread::spawn(move || {
        use cevirgec_ai::update::FetchError;
        let (outcome, tag, url) = match cevirgec_ai::update::fetch_releases(APP_VERSION) {
            Ok(list) => match newer_release(&list, APP_VERSION) {
                Some(r) => ("ok", r.tag.clone(), r.url.clone()),
                None => ("ok", String::new(), String::new()),
            },
            Err(e) => {
                // Offline is normal; tomorrow's check will try again.
                report!("update check failed: {e}");
                let outcome = match e {
                    FetchError::Limited => "limited",
                    FetchError::Failed(_) => "failed",
                };
                (outcome, String::new(), String::new())
            }
        };
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui.upgrade() {
                ui.global::<Logic>().invoke_update_checked(
                    manual,
                    outcome.into(),
                    tag.into(),
                    url.into(),
                );
            }
        });
    });
}

/// Opens a release page in the browser. Only the project's own release pages:
/// the address comes from the network, and must not be able to open anything
/// else.
fn open_release_page(url: &str) {
    if !is_release_page(url) {
        report!("refused to open {url:?}: not a cevirgec release page");
        return;
    }
    open_in_browser(url);
}

/// Opens `url` in the browser. Only for addresses checked by the caller
/// (no spaces or quotes: the address is passed to a program).
fn open_in_browser(url: &str) {
    #[cfg(windows)]
    let result = std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn();
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
    let result = std::process::Command::new("xdg-open").arg(url).spawn();
    #[cfg(target_os = "android")]
    let result = android::open_url(url);
    if let Err(e) = result {
        report!("could not open the browser: {e}");
    }
}

enum Lookup {
    /// Something to show now: an answer, or why there is none.
    Ready(Analysis),
    /// Not known locally; the provider has to be asked.
    AskProvider(AnalysisRequest),
    /// No provider, but a model on this computer translates the word in
    /// its sentence (D20): the byte range of the word in the text.
    AskLocal(usize, usize),
}

/// Term pack first, then the cache, then (if configured) the provider:
/// the cheapest source that knows the answer wins (docs/decisions.md, D5).
/// `packs: false` skips the packs, for "ask the AI about this sentence".
fn lookup(app: &App, text: &str, start: i32, end: i32, packs: bool) -> Lookup {
    let piece = to_usize(start)
        .zip(to_usize(end))
        .and_then(|(s, e)| text.get(s..e));
    let Some(piece) = piece else {
        return Lookup::Ready(Analysis::default());
    };
    // A sentence or more: the panel translates it instead (see the UI).
    if !is_phrase(piece) {
        return Lookup::Ready(Analysis {
            word: piece.into(),
            error: "long_selection".into(),
            ..Default::default()
        });
    }

    if packs {
        let found = {
            let l = app.languages.borrow();
            app.store
                .borrow()
                .lookup_term(piece, &l.source, &l.target, &l.domain)
        };
        match found {
            Ok(matches) if !matches.is_empty() => {
                let mut analysis = from_pack(piece, &matches);
                analysis.saved = has_card(app, &analysis.lemma);
                analysis.can_ask_ai = !app.ai.borrow().is_empty();
                return Lookup::Ready(analysis);
            }
            Ok(_) => {}
            Err(e) => report!("could not search the term packs: {e}"),
        }
    }

    let ai = app.ai.borrow();
    let local = {
        let l = app.languages.borrow();
        app.local.can_translate(&l.source, &l.target)
    };
    if ai.is_empty()
        && local
        && let Some((s, e)) = to_usize(start).zip(to_usize(end))
    {
        return Lookup::AskLocal(s, e);
    }
    if ai.is_empty() {
        return Lookup::Ready(Analysis {
            word: piece.into(),
            error: "no_provider".into(),
            ..Default::default()
        });
    }

    let request = AnalysisRequest {
        term: piece.to_owned(),
        sentence: to_usize(start)
            .and_then(|s| sentence_at(text, s))
            .unwrap_or(piece)
            .to_owned(),
        source_lang: app.languages.borrow().source.clone(),
        target_lang: app.languages.borrow().target.clone(),
        domain: domain_for_prompt(&app.languages.borrow().domain).to_owned(),
    };
    // Any provider's model that answered before: no need to ask again.
    let cached = ai.iter().find_map(|cfg| {
        let key = request.cache_key(&cfg.model, PROMPT_VERSION);
        app.store.borrow().cached_analysis(&key).transpose()
    });
    match cached.transpose() {
        Ok(Some(cached)) => {
            let mut analysis = from_cached(piece, &cached);
            analysis.saved = has_card(app, &analysis.lemma);
            Lookup::Ready(analysis)
        }
        Ok(None) => Lookup::AskProvider(request),
        Err(e) => {
            report!("could not read the analysis cache: {e}");
            Lookup::AskProvider(request)
        }
    }
}

/// Sends the request on a background thread and returns the "loading"
/// state to show meanwhile. The answer comes back through `ai-finished`.
fn start_request(app: &App, ui: &slint::Weak<AppWindow>, request: AnalysisRequest) -> Analysis {
    let configs = app.ai.borrow().clone();
    if configs.is_empty() {
        return Analysis::default();
    }
    let id = app.last_request_id.get().wrapping_add(1);
    app.last_request_id.set(id);
    app.pending.borrow_mut().insert(id, request.clone());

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
        // Plain data only: `Analysis` holds a UI model, which must not leave
        // the UI thread, so it is built there.
        let mut show = progress_reporter(ui.clone(), id, request.term.clone());
        // The provider in use, then the next ones if it fails (D4).
        let result = first_answer(&configs, |cfg, another_waits| {
            cevirgec_ai::analyze_with(cfg, &request, another_waits, &mut show).inspect_err(|e| {
                report!("AI lookup with {} failed: {e}", cfg.model);
                // What a failed provider wrote is not the answer.
                show(cevirgec_ai::Progress::Writing(String::new()));
            })
        })
        // Errors are logged above: they say what failed, never the key or
        // the text that was sent.
        .map_err(|e| e.code());
        // Back to the UI thread, where `App` and the window live.
        let _ = slint::invoke_from_event_loop(move || {
            let result = match result {
                Ok(answer) => Analysis {
                    found: true,
                    word: request.term.as_str().into(),
                    origin: "ai".into(),
                    model: answer.model.as_str().into(),
                    tokens: answer.tokens.map_or(0, |t| t.min(i32::MAX as u32) as i32),
                    ..to_analysis(&answer.analysis)
                },
                Err(code) => Analysis {
                    word: request.term.as_str().into(),
                    error: code.into(),
                    ..Default::default()
                },
            };
            if let Some(ui) = ui.upgrade() {
                ui.global::<Logic>().invoke_ai_finished(id, result);
            }
        });
    });

    loading
}

/// Passes an analysis on its way to the panel (`ai-progress`): "thinking",
/// then the lemma and meaning as soon as the model has written them. Only
/// changes are sent, so the UI thread is not flooded.
fn progress_reporter(
    ui: slint::Weak<AppWindow>,
    id: i32,
    term: String,
) -> impl FnMut(cevirgec_ai::Progress) {
    let mut shown = None;
    move |progress| {
        let (thinking, partial) = match &progress {
            cevirgec_ai::Progress::Thinking => (true, WordAnalysis::default()),
            cevirgec_ai::Progress::Writing(text) => {
                (false, cevirgec_ai::prompt::partial_analysis(text))
            }
        };
        let now = (thinking, partial.lemma, partial.meaning);
        if shown.as_ref() == Some(&now) {
            return;
        }
        shown = Some(now.clone());
        let (ui, term) = (ui.clone(), term.clone());
        let _ = slint::invoke_from_event_loop(move || {
            let (thinking, lemma, meaning) = now;
            if let Some(ui) = ui.upgrade() {
                ui.global::<Logic>().invoke_ai_progress(
                    id,
                    Analysis {
                        word: term.as_str().into(),
                        loading: true,
                        thinking,
                        lemma: lemma.as_str().into(),
                        meaning: meaning.as_str().into(),
                        ..Default::default()
                    },
                );
            }
        });
    }
}

/// Sends one real lookup with the values in the form (saved or not) and
/// reports the outcome on the settings page.
fn test_provider(
    app: &App,
    ui: &slint::Weak<AppWindow>,
    base_url: &str,
    model: &str,
    key: &str,
    json_none: bool,
) {
    let Some(window) = ui.upgrade() else {
        return;
    };
    let key = Some(key.trim().to_owned())
        .filter(|k| !k.is_empty())
        .or_else(|| {
            let id = app.editing.borrow().clone();
            (!id.is_empty())
                .then(|| secrets::Secrets::ai_key(&id).load())
                .flatten()
        });
    let model = model.trim();
    let problem = if model.is_empty() {
        Some("no_model")
    } else {
        check_base_url(base_url, key.is_some())
            .err()
            .map(|p| p.code())
    };
    if let Some(code) = problem {
        window.set_test_state(code.into());
        return;
    }
    window.set_test_state("running".into());

    let cfg = ProviderConfig {
        base_url: base_url.trim().to_owned(),
        model: model.to_owned(),
        api_key: key,
        json_mode: if json_none {
            JsonMode::None
        } else {
            JsonMode::Object
        },
    };
    let ui = ui.clone();
    std::thread::spawn(move || {
        let request = AnalysisRequest {
            term: "committed".into(),
            sentence: "Only then is the entry considered committed.".into(),
            source_lang: DEFAULT_SOURCE_LANG.into(),
            target_lang: DEFAULT_TARGET_LANG.into(),
            domain: domain_for_prompt(DEFAULT_DOMAIN).into(),
        };
        let started = Instant::now();
        let result = cevirgec_ai::analyze(&cfg, &request);
        let millis = started.elapsed().as_millis().min(i32::MAX as u128) as i32;
        let (state, tokens) = match result {
            Ok(answer) => (
                "ok".to_owned(),
                answer.tokens.map_or(0, |t| t.min(i32::MAX as u32) as i32),
            ),
            Err(e) => {
                report!("provider test failed: {e}");
                (e.code().to_owned(), 0)
            }
        };
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui.upgrade() {
                ui.set_test_millis(millis);
                ui.set_test_tokens(tokens);
                ui.set_test_state(state.into());
            }
        });
    });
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

/// At most this many senses per lookup, and per entry: a common verb has
/// dozens, and the noun and adjective should still get a turn.
const MAX_SENSES: usize = 16;
const MAX_SENSES_PER_ENTRY: usize = 6;

/// An answer from the term packs: the best sense on top, every sense in
/// `senses` so the user can pick another. `matches` come ranked
/// (`rank_matches`), so the first sense of the first entry is the best.
fn from_pack(word: &str, matches: &[PackMatch]) -> Analysis {
    let rows: Vec<SenseRow> = matches
        .iter()
        .flat_map(|m| {
            m.entry
                .senses
                .iter()
                .enumerate()
                .take(MAX_SENSES_PER_ENTRY)
                .map(move |(i, s)| sense_row(&m.entry, s, i == 0))
        })
        .take(MAX_SENSES)
        .collect();
    let best = &matches[0];
    let mut analysis = Analysis {
        found: true,
        word: word.into(),
        origin: "pack".into(),
        pack_name: best.pack_name.as_str().into(),
        license: best.license.as_str().into(),
        attribution: best.attribution.as_str().into(),
        ..Default::default()
    };
    if let Some(first) = rows.first() {
        show_sense(&mut analysis, first);
    }
    analysis.senses = ModelRc::new(VecModel::from(rows));
    analysis
}

/// Puts one sense on top of the panel. Mirrors `choose-sense` in the UI.
fn show_sense(a: &mut Analysis, s: &SenseRow) {
    a.lemma = s.lemma.clone();
    a.pronunciation = s.pronunciation.clone();
    a.pos_code = s.pos.clone();
    a.meaning = s.meaning.clone();
    a.explanation = s.detail.clone();
    a.equivalents = s.equivalents.clone();
    a.example = s.example.clone();
    a.example_translation = s.example_translation.clone();
    a.rude = s.rude;
}

/// Equivalents shown next to a sense: the entry's most common ones.
const SHOWN_EQUIVALENTS: usize = 5;

/// What one sense says, in a few words (`meaning`) and in more (`detail`).
/// Packs fill different fields: Turkish Wiktionary writes a gloss, English
/// translation tables a meaning with an English hint.
fn sense_row(entry: &Entry, sense: &Sense, first_of_entry: bool) -> SenseRow {
    let gloss = sense.gloss.trim();
    let short_gloss = !gloss.is_empty() && gloss.chars().count() <= 40;
    let equivalents: Vec<&str> = entry
        .equivalents
        .iter()
        .take(SHOWN_EQUIVALENTS)
        .map(String::as_str)
        .collect();
    let (meaning, detail, used_equivalents) = if !sense.meaning.is_empty() {
        let detail = if gloss.is_empty() { &sense.hint } else { gloss };
        (sense.meaning.clone(), detail.to_owned(), false)
    } else if short_gloss || !first_of_entry || equivalents.is_empty() {
        (gloss.to_owned(), sense.hint.clone(), false)
    } else {
        // A long definition reads badly as the headline: the equivalents
        // say it shorter, the definition goes under them.
        (
            equivalents[..equivalents.len().min(3)].join(", "),
            gloss.to_owned(),
            true,
        )
    };
    SenseRow {
        lemma: entry.term.as_str().into(),
        pronunciation: entry.pronunciation.as_str().into(),
        pos: entry.pos.as_str().into(),
        meaning: meaning.as_str().into(),
        detail: detail.into(),
        // Not repeated when they already are the headline, nor next to a
        // rude sense, whose label they would not carry.
        equivalents: if used_equivalents || is_rude(&sense.tags) {
            SharedString::new()
        } else {
            equivalents
                .iter()
                .filter(|e| !meaning.split(", ").any(|m| m == **e))
                .copied()
                .collect::<Vec<_>>()
                .join(", ")
                .into()
        },
        example: sense.example.as_str().into(),
        example_translation: sense.example_translation.as_str().into(),
        rude: is_rude(&sense.tags),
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
    let languages = app.languages.borrow();
    matches!(
        app.store
            .borrow()
            .find_card(lemma, &languages.source, &languages.target),
        Ok(Some(_))
    )
}

/// Reads a file from disk and imports it.
fn import_path(ui: &AppWindow, app: &App, path: &std::path::Path) -> &'static str {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) => {
            report!("could not read {}: {e}", path.display());
            return "unreadable";
        }
    };
    // Check the size before decoding: no point validating 50 MB of UTF-8.
    if bytes.len() > MAX_TEXT_BYTES + 3 {
        return ImportError::TooLarge.code();
    }
    let name = path.file_name().and_then(|n| n.to_str());
    let result = import::decode(&bytes).and_then(|text| import::import(name, text));
    finish_import(ui, app, result)
}

/// Saves an imported text and opens it. Returns "" or a problem code.
fn finish_import(
    ui: &AppWindow,
    app: &App,
    result: Result<import::Imported, ImportError>,
) -> &'static str {
    let imported = match result {
        Ok(imported) => imported,
        Err(e) => return e.code(),
    };
    let pick = |list: &[&str], index: i32| {
        usize::try_from(index)
            .ok()
            .and_then(|i| list.get(i))
            .unwrap_or(&list[0])
            .to_string()
    };
    let source = pick(&LANGUAGES, ui.get_import_source());
    let target = pick(&LANGUAGES, ui.get_import_target());
    let domain = pick(&DOMAINS, ui.get_import_domain());
    if source == target {
        return "same_language";
    }
    {
        // Remember the choice for the next text. Not worth failing over.
        let store = app.store.borrow();
        for (key, value) in [
            (SET_IMPORT_SOURCE, &source),
            (SET_IMPORT_TARGET, &target),
            (SET_IMPORT_DOMAIN, &domain),
        ] {
            if let Err(e) = store.set_setting(key, value) {
                report!("could not remember the import choice: {e}");
            }
        }
    }
    let new = NewDocument {
        title: imported.title,
        text: imported.text,
        source_lang: source,
        target_lang: target,
        domain,
    };
    let saved = app.store.borrow().add_document(&new, now());
    match saved {
        Ok(doc) => {
            open_document(ui, app, doc);
            ""
        }
        Err(e) => {
            report!("could not save the text: {e}");
            "save_failed"
        }
    }
}

/// Changes the open text's languages and field; returns "" or a problem code.
fn save_languages(
    ui: &AppWindow,
    app: &App,
    source: i32,
    target: i32,
    domain: i32,
) -> &'static str {
    let (Some(source), Some(target), Some(domain)) = (
        to_usize(source).and_then(|i| LANGUAGES.get(i)),
        to_usize(target).and_then(|i| LANGUAGES.get(i)),
        to_usize(domain).and_then(|i| DOMAINS.get(i)),
    ) else {
        return "save_failed";
    };
    if source == target {
        return "same_language";
    }
    let Some(id) = app.current_doc.borrow().clone() else {
        return "save_failed"; // the built-in sample is not saved anywhere
    };
    let saved = app
        .store
        .borrow()
        .set_document_languages(&id, source, target, domain, now());
    match saved {
        Ok(true) => {
            app.languages.replace(Languages {
                source: source.to_string(),
                target: target.to_string(),
                domain: domain.to_string(),
            });
            show_languages(ui, &app.languages.borrow());
            // The answer on screen was for the old languages.
            ui.set_analysis(Analysis::default());
            ui.invoke_languages_changed();
            ""
        }
        Ok(false) => "save_failed",
        Err(e) => {
            report!("could not change the text's languages: {e}");
            "save_failed"
        }
    }
}

/// Puts a text on the reading page and makes it the current one.
fn open_document(ui: &AppWindow, app: &App, doc: Document) {
    if let Err(e) = app.store.borrow().mark_opened(&doc.id, now()) {
        report!("could not update the library: {e}");
    }
    app.languages.replace(Languages {
        source: doc.source_lang,
        target: doc.target_lang,
        domain: doc.domain,
    });
    app.current_doc.replace(Some(doc.id));
    ui.set_document_saved(true);
    show_languages(ui, &app.languages.borrow());
    ui.set_document_eyebrow("".into());
    ui.set_document_title(doc.title.into());
    ui.set_document_text(doc.text.into());
    ui.set_analysis(Analysis::default());
    ui.invoke_document_changed();
    refresh_documents(ui, app);
}

/// The open text's field and language pair, shown above it.
fn show_languages(ui: &AppWindow, languages: &Languages) {
    ui.set_document_domain(languages.domain.as_str().into());
    ui.set_document_pair(
        format!(
            "{} → {}",
            languages.source.to_uppercase(),
            languages.target.to_uppercase()
        )
        .into(),
    );
}

/// Starts the "new text" form from the choices used last time (English,
/// Turkish, general the very first time).
fn fill_import_choices(ui: &AppWindow, app: &App) {
    let store = app.store.borrow();
    let index_of = |list: &[&str], key: &str, default: &str| {
        let value = store.setting(key).ok().flatten();
        let value = value.as_deref().unwrap_or(default);
        list.iter().position(|v| *v == value).unwrap_or(0) as i32
    };
    ui.set_import_source(index_of(&LANGUAGES, SET_IMPORT_SOURCE, "en"));
    ui.set_import_target(index_of(&LANGUAGES, SET_IMPORT_TARGET, "tr"));
    ui.set_import_domain(index_of(&DOMAINS, SET_IMPORT_DOMAIN, "general"));
}

/// Rebuilds the library list.
fn refresh_documents(ui: &AppWindow, app: &App) {
    let current = app.current_doc.borrow().clone();
    let rows: Vec<DocumentRow> = match app.store.borrow().list_documents() {
        Ok(docs) => docs
            .into_iter()
            .map(|d| DocumentRow {
                current: current.as_deref() == Some(d.id.as_str()),
                id: d.id.into(),
                title: d.title.into(),
                words: d.words.min(i32::MAX as u32) as i32,
            })
            .collect(),
        Err(e) => {
            report!("could not list texts: {e}");
            Vec::new()
        }
    };
    ui.set_documents(ModelRc::new(VecModel::from(rows)));
}

/// Offers the language pairs the user has cards in, most cards first.
fn fill_export_pairs(ui: &AppWindow, app: &App) {
    let cards = app.store.borrow().list_cards().unwrap_or_else(|e| {
        report!("could not list cards: {e}");
        Vec::new()
    });
    let mut counts: Vec<((String, String), usize)> = Vec::new();
    for card in cards {
        let pair = (card.source_lang, card.target_lang);
        match counts.iter_mut().find(|(p, _)| *p == pair) {
            Some((_, n)) => *n += 1,
            None => counts.push((pair, 1)),
        }
    }
    // Stable: equal counts keep the order of the newest cards.
    counts.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    let labels: Vec<SharedString> = counts
        .iter()
        .map(|((s, t), _)| format!("{} → {}", s.to_uppercase(), t.to_uppercase()).into())
        .collect();
    app.export_pairs
        .replace(counts.into_iter().map(|(pair, _)| pair).collect());
    ui.set_export_pairs(ModelRc::new(VecModel::from(labels)));
    ui.set_export_pair(0);
}

/// Writes the cards of one language pair as a term pack. `path` empty: ask
/// with the save dialog. Returns "exported" (with AppWindow.export-count
/// set to the number of words written), "cancelled", "no_name", "no_author", "no_cards" or "write_failed".
fn export_cards(
    ui: &AppWindow,
    app: &App,
    name: &str,
    author: &str,
    pair: i32,
    path: &str,
) -> &'static str {
    if name.trim().is_empty() {
        return "no_name";
    }
    // The license asks for credit; the pack is refused without it.
    if author.trim().is_empty() {
        return "no_author";
    }
    let Some((source, target)) =
        to_usize(pair).and_then(|i| app.export_pairs.borrow().get(i).cloned())
    else {
        return "no_cards";
    };
    let cards = match app.store.borrow().list_cards() {
        Ok(cards) => cards,
        Err(e) => {
            report!("could not list cards: {e}");
            return "no_cards";
        }
    };
    let pack = pack_from_cards(&cards, name, author, &source, &target, &date_version(now()));
    if pack.entries.is_empty() {
        return "no_cards";
    }
    let path = if path.is_empty() {
        match pick_export_file(&format!("{}.json.gz", pack.id)) {
            Some(path) => path,
            None => return "cancelled",
        }
    } else {
        path.into()
    };
    if let Err(e) = std::fs::write(&path, pack.to_gzip()) {
        report!("could not write the term pack: {e}");
        return "write_failed";
    }
    ui.set_export_count(pack.entries.len().min(i32::MAX as usize) as i32);
    "exported"
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn pick_export_file(name: &str) -> Option<std::path::PathBuf> {
    rfd::FileDialog::new()
        .set_file_name(name)
        .add_filter("Term pack", &["gz"])
        .save_file()
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn pick_export_file(_name: &str) -> Option<std::path::PathBuf> {
    None
}

/// Fills the term packs page.
fn refresh_packs(ui: &AppWindow, app: &App) {
    let packs = match app.store.borrow().list_packs() {
        Ok(packs) => packs,
        Err(e) => {
            report!("could not list term packs: {e}");
            Vec::new()
        }
    };
    let rows: Vec<PackRow> = packs
        .into_iter()
        .map(|p| PackRow {
            languages: format!("{} → {}", p.source.to_uppercase(), p.target.to_uppercase()).into(),
            // 0 ("general") for packs that serve every text.
            domain: DOMAINS.iter().position(|d| *d == p.domain).unwrap_or(0) as i32,
            entries: p.entries.min(i32::MAX as u32) as i32,
            id: p.id.into(),
            name: p.name.into(),
            version: p.version.into(),
            license: p.license.into(),
            attribution: p.attribution.into(),
            url: p.url.into(),
            enabled: p.enabled,
        })
        .collect();
    ui.set_packs(ModelRc::new(VecModel::from(rows)));
}

/// A pack file read on a background thread, waiting for the UI thread to
/// install it.
type PackSlot = Arc<Mutex<Option<Result<TermPack, PackError>>>>;

/// Reads and checks a pack file on a background thread (a large pack takes
/// seconds), then has the UI thread, where the store lives, install it (see
/// `on_pack_read`). Returns "installing"; the outcome arrives later in
/// AppWindow.pack-status.
fn install_pack_file(
    app: &App,
    ui: &slint::Weak<AppWindow>,
    path: std::path::PathBuf,
) -> &'static str {
    // `App` cannot cross threads (`Rc`, `RefCell`); the slot can (`Arc`).
    let slot = app.pack_slot.clone();
    let ui = ui.clone();
    std::thread::spawn(move || {
        let pack = std::fs::read(&path)
            .map_err(PackError::Io)
            .and_then(|bytes| TermPack::from_bytes(&bytes));
        *slot.lock().expect("pack slot lock") = Some(pack);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui.upgrade() {
                ui.global::<Logic>().invoke_pack_read();
            }
        });
    });
    "installing"
}

/// Installs the pack the background thread left in the slot. Returns
/// "installed", a `PackError` code, or "save_failed".
fn finish_pack_install(app: &App) -> &'static str {
    let Some(read) = app.pack_slot.lock().expect("pack slot lock").take() else {
        return "unreadable";
    };
    let pack = match read {
        Ok(pack) => pack,
        Err(e) => {
            report!("term pack not installed: {e}");
            return e.code();
        }
    };
    match app.store.borrow_mut().install_pack(&pack, now()) {
        Ok(_) => "installed",
        Err(e) => {
            report!("could not install the term pack: {e}");
            "save_failed"
        }
    }
}

/// The picker for term pack files.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn pick_pack_file() -> Option<std::path::PathBuf> {
    rfd::FileDialog::new()
        .add_filter("Term pack", &["gz", "json"])
        .pick_file()
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn pick_pack_file() -> Option<std::path::PathBuf> {
    None
}

/// The system file picker. Runs on the UI thread: the dialog is modal, and
/// macOS only allows it there.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn pick_file() -> Option<std::path::PathBuf> {
    rfd::FileDialog::new()
        .add_filter("Text, subtitles", &["txt", "md", "srt", "vtt"])
        .pick_file()
}

/// Android's picker answers later, as `android::Incoming::TextFile`; until
/// then the form stays as it is ("cancelled").
#[cfg(target_os = "android")]
fn pick_file() -> Option<std::path::PathBuf> {
    if let Err(e) = android::pick_text_file() {
        report!("could not open the file picker: {e}");
        android::deliver(android::Incoming::TextFile(None));
    }
    None
}

#[cfg(target_os = "ios")]
fn pick_file() -> Option<std::path::PathBuf> {
    None
}

/// Fills the cards page with the cards matching `query`, newest first.
fn refresh_cards(ui: &AppWindow, app: &App, query: &str) {
    let now = now();
    let cards = match app.store.borrow().scheduled_cards(&app.scheduler) {
        Ok(cards) => cards,
        Err(e) => {
            report!("could not list cards: {e}");
            Vec::new()
        }
    };
    let rows: Vec<CardRow> = cards
        .into_iter()
        .filter(|(card, _)| card.matches(query))
        .map(|(card, schedule)| {
            let tag_list: Vec<SharedString> = card.tags.iter().map(SharedString::from).collect();
            CardRow {
                id: card.id.into(),
                term: card.term.into(),
                lemma: card.lemma.into(),
                meaning: card.meaning.into(),
                context: card.context.into(),
                tags: card.tags.join(" ").into(),
                tag_list: ModelRc::new(VecModel::from(tag_list)),
                new: schedule.is_new(),
                due_secs: clamp_i32(schedule.due - now),
            }
        })
        .collect();
    ui.set_cards(ModelRc::new(VecModel::from(rows)));
}

fn refresh_card_count(ui: &AppWindow, app: &App) {
    match app.store.borrow().list_cards() {
        Ok(cards) => ui.set_card_count(cards.len() as i32),
        Err(e) => report!("could not count cards: {e}"),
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
            report!("could not load due cards: {e}");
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
        .ok()
        .or_else(sys_locale::get_locale)
        .map(|locale| language_part(&locale))
        .unwrap_or_default()
}

/// "tr-TR" (Windows, macOS) or "tr_TR.UTF-8" (Linux) → "tr".
fn language_part(locale: &str) -> String {
    locale
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect::<String>()
        .to_lowercase()
}

/// The choices in Settings → Language, in the order the page shows them.
const UI_LANG_CHOICES: [&str; 3] = ["system", "tr", "en"];

/// The interface language: the user's choice ("tr" or "en"), otherwise the
/// system's language if we have it, otherwise English. More languages are
/// added by adding their `.po` file and a branch here.
pub fn ui_lang(choice: &str, system: &str) -> &'static str {
    let wanted = match choice {
        "tr" | "en" => choice,
        _ => system,
    };
    if wanted == "tr" { "tr" } else { "en" }
}

/// Switches every @tr() text at once, also while the window is open.
/// "en" means the English source text, which needs no translation file.
fn apply_ui_lang(lang: &str) {
    if let Err(e) = slint::select_bundled_translation(lang) {
        report!("translation '{lang}' not used: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_locales_become_language_codes() {
        assert_eq!(language_part("tr-TR"), "tr");
        assert_eq!(language_part("tr_TR.UTF-8"), "tr");
        assert_eq!(language_part("en-US"), "en");
        assert_eq!(language_part("C.UTF-8"), "c");
        assert_eq!(language_part(""), "");
    }

    #[test]
    fn interface_language_follows_choice_then_system() {
        // A choice wins over the system.
        assert_eq!(ui_lang("tr", "en"), "tr");
        assert_eq!(ui_lang("en", "tr"), "en");
        // No choice, or "system": the system's language if we have it.
        assert_eq!(ui_lang("", "tr"), "tr");
        assert_eq!(ui_lang("system", "tr"), "tr");
        assert_eq!(ui_lang("system", "en"), "en");
        // Languages without a translation, and unknown values: English.
        assert_eq!(ui_lang("system", "de"), "en");
        assert_eq!(ui_lang("", ""), "en");
        assert_eq!(ui_lang("xx", "c"), "en");
    }

    #[test]
    fn only_release_pages_are_opened() {
        assert!(is_release_page(
            "https://github.com/semihturker0/cevirgec/releases/tag/v0.4.0"
        ));
        for bad in [
            "https://github.com/someone-else/cevirgec/releases/tag/v1.0.0",
            "https://github.com/semihturker0/cevirgec/releases/tag/v1 && calc",
            "https://github.com/semihturker0/cevirgec/releases/tag/\"x",
            "file:///etc/passwd",
            "http://github.com/semihturker0/cevirgec/releases/",
        ] {
            assert!(!is_release_page(bad), "{bad}");
        }
    }
}
