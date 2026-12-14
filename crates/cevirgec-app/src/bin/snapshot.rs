//! Renders the main window to a PNG without a display.
//!
//! cargo run -p cevirgec-app --bin snapshot -- [--dark] [--lang tr] [--update-ask] [--update-found TAG [--self-update] [--install-state S] [--install-progress 0.4] [--install]] [--check-now] [--builtin] [--pack FILE] [--packs [--install FILE] [--disable ID] [--remove ID]] [--word consensus] [--others] [--choose N] [--select TEXT] [--click X,Y] [--clicks "X,Y X,Y"] [--drag X1,Y1,X2,Y2] [--panel-models] [--waiting N [--thinking] [--partial LEMMA|MEANING]] [--translating TEXT] [--ask] [--translate] [--add] [--review [--reveal]] [--cards [--search Q] [--open] [--confirm] [--export [--author NAME] [--export-to FILE]]] [--ai] [--source es] [--target tr] [--domain medicine] [--import FILE]... [--library] [--edit-languages] [--relang es:tr:medicine] [--db FILE [--sync-folder DIR [--passphrase P]]] [--sync-panel form|locked|recover|invite|recovery|plain] [--providers] [--providers-json JSON] [--settings [--edit-provider ID] [--add-provider N|-1] [--ui-lang 0|1|2] [--model-search Q [--free-only]] [--base URL] [--model ID] [--key FAKE] [--save] [--try]] [--practice KIND [--type TEXT]] [--local-install PAIR] [--local-remove PAIR] [--local-tab N [--local-phone]] [--collapsed] [--tour NAME [--tour-step N]] [--fox-gallery] [--course [--course-level N] [--course-topics] [--course-done ID,ID]] [--course-lesson ID [--course-stage S] [--course-step N]] [--height N] [--out file.png]
//!
//! It swaps Slint's normal windowing backend for the software renderer and
//! draws one frame into a pixel buffer. Useful on servers and in CI.
//!
//! `--ai` uses the provider from the CEVIRGEC_AI_* variables and waits (up to
//! 60 s) for its answer before drawing. Without it, no network is used.

use std::error::Error;
use std::fs::File;
use std::io::BufWriter;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{EventLoopProxy, Platform, WindowAdapter};
use slint::{ComponentHandle, EventLoopError, Rgb8Pixel};

/// Default width; `--width N` draws a narrower window (to see the phone layout).
const WIDTH: u32 = 1280;
/// Default height; `--height N` draws a taller window (to see long pages).
const HEIGHT: u32 = 820;

/// Work that background threads hand to the UI thread
/// (`slint::invoke_from_event_loop`). A real event loop runs it; here `main`
/// drains it by hand.
type Queue = Arc<Mutex<Vec<Box<dyn FnOnce() + Send>>>>;

struct Headless {
    window: Rc<MinimalSoftwareWindow>,
    queue: Queue,
}

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(QueueProxy(self.queue.clone())))
    }
}

struct QueueProxy(Queue);

impl EventLoopProxy for QueueProxy {
    fn quit_event_loop(&self) -> Result<(), EventLoopError> {
        Ok(())
    }

    fn invoke_from_event_loop(&self, f: Box<dyn FnOnce() + Send>) -> Result<(), EventLoopError> {
        self.0.lock().expect("queue lock").push(f);
        Ok(())
    }
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    let at = args.iter().position(|a| a == name)?;
    args.get(at + 1).cloned()
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().collect();
    let dark = args.iter().any(|a| a == "--dark");
    let lang = arg_value(&args, "--lang").unwrap_or_else(|| "tr".into());
    let word = arg_value(&args, "--word").unwrap_or_else(|| "consensus".into());
    let waiting_shot = args.iter().any(|a| a == "--waiting");
    let translating_shot = args.iter().any(|a| a == "--translating");
    let out = arg_value(&args, "--out").unwrap_or_else(|| "snapshot.png".into());
    let width: u32 = arg_value(&args, "--width")
        .and_then(|w| w.parse().ok())
        .unwrap_or(WIDTH);
    let height: u32 = arg_value(&args, "--height")
        .and_then(|h| h.parse().ok())
        .unwrap_or(HEIGHT);
    let add = args.iter().any(|a| a == "--add");
    let review = args.iter().any(|a| a == "--review");
    let reveal = args.iter().any(|a| a == "--reveal");
    let use_ai = args.iter().any(|a| a == "--ai");
    let settings = args.iter().any(|a| a == "--settings");

    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let queue: Queue = Arc::default();
    slint::platform::set_platform(Box::new(Headless {
        window: window.clone(),
        queue: queue.clone(),
    }))?;

    // In memory: a snapshot never touches the user's real cards. --db uses
    // a file instead (needed for sync, which opens a second connection).
    let db_path = arg_value(&args, "--db").map(std::path::PathBuf::from);
    let mut store = match &db_path {
        Some(path) => cevirgec_core::store::Store::open(path)?,
        None => cevirgec_core::store::Store::open_in_memory()?,
    };
    // The first-start update question only with --update-ask: otherwise it
    // would sit on top of every snapshot (the in-memory store is always new).
    if !args.iter().any(|a| a == "--update-ask") {
        store.set_setting("update.check", "off")?;
    }
    // Three providers (no keys): Gemini in use, Groq without a model yet.
    if args.iter().any(|a| a == "--providers") {
        store.set_setting(
            "ai.providers",
            r#"[{"id":"p1","name":"OpenRouter","base_url":"https://openrouter.ai/api/v1","model":"nvidia/nemotron-nano-9b-v2:free"},
                {"id":"p2","name":"Gemini","base_url":"https://generativelanguage.googleapis.com/v1beta/openai","model":"gemini-2.5-flash"},
                {"id":"p3","name":"Groq","base_url":"https://api.groq.com/openai/v1"}]"#,
        )?;
        store.set_setting("ai.active", "p2")?;
    }
    // Any provider list (JSON as in settings); the first one is in use.
    if let Some(json) = arg_value(&args, "--providers-json") {
        store.set_setting("ai.providers", &json)?;
        store.set_setting("ai.active", "p1")?;
    }
    // The built-in packs, as on a first start; or another pack file.
    if args.iter().any(|a| a == "--builtin") {
        cevirgec_app::builtin::install_builtin_packs(&mut store, 0);
    }
    if let Some(path) = arg_value(&args, "--pack") {
        let pack = cevirgec_core::pack::TermPack::from_bytes(&std::fs::read(&path)?)?;
        store.install_pack(&pack, 0)?;
    }
    let ai = if use_ai {
        Some(cevirgec_ai::ProviderConfig::from_env().ok_or("--ai needs CEVIRGEC_AI_MODEL")?)
    } else {
        None
    };
    // --course-done ID,ID: course lessons finished before the window opens
    // (with 80 %), to show the path part of the way along.
    if let Some(ids) = arg_value(&args, "--course-done") {
        for id in ids.split(',').filter(|id| !id.is_empty()) {
            store.finish_lesson(id, Some(80), 1_796_500_000)?;
        }
    }
    let ui = cevirgec_app::build_ui(&lang, store, db_path, ai)?;
    ui.global::<cevirgec_app::Theme>().set_dark(dark);
    window.set_size(slint::PhysicalSize::new(width, height));
    ui.show()?;

    // Simulate a click inside a word, then optionally "Add to cards".
    let click = |word: &str, add: bool| {
        if let Some(at) = ui.get_document_text().find(word) {
            ui.invoke_select_word_at((at + 1) as i32);
            if add {
                ui.invoke_add_selection_to_cards();
            }
        }
    };

    // Choices in the "new text" form, as codes.
    use cevirgec_core::analysis::{DOMAINS, LANGUAGES};
    let index =
        |list: &[&str], value: String| list.iter().position(|v| *v == value).map(|i| i as i32);
    if let Some(i) = arg_value(&args, "--source").and_then(|v| index(&LANGUAGES, v)) {
        ui.set_import_source(i);
    }
    if let Some(i) = arg_value(&args, "--target").and_then(|v| index(&LANGUAGES, v)) {
        ui.set_import_target(i);
    }
    if let Some(i) = arg_value(&args, "--domain").and_then(|v| index(&DOMAINS, v)) {
        ui.set_import_domain(i);
    }

    // Import files the way "Open a file…" does (repeat --import for more).
    let mut last_status = String::new();
    for (i, arg) in args.iter().enumerate() {
        if arg == "--import"
            && let Some(path) = args.get(i + 1)
        {
            last_status = ui
                .global::<cevirgec_app::Logic>()
                .invoke_import_path(path.into())
                .into();
            if !last_status.is_empty() {
                eprintln!("import {path}: {last_status}");
            }
        }
    }

    // Fix the open text's languages the way the panel does: --edit-languages
    // opens it, --relang source:target:domain picks new ones and saves.
    if args.iter().any(|a| a == "--edit-languages") {
        ui.global::<cevirgec_app::Logic>().invoke_edit_languages();
    }
    if let Some(spec) = arg_value(&args, "--relang") {
        let parts: Vec<String> = spec.split(':').map(str::to_owned).collect();
        let pick = |list: &[&str], i: usize| {
            parts
                .get(i)
                .and_then(|v| index(list, v.clone()))
                .unwrap_or(0)
        };
        ui.set_lang_source(pick(&LANGUAGES, 0));
        ui.set_lang_target(pick(&LANGUAGES, 1));
        ui.set_lang_domain(pick(&DOMAINS, 2));
        ui.invoke_save_languages();
        let status = ui.get_languages_status();
        if !status.is_empty() {
            eprintln!("relang: {status}");
        }
    }

    if args.iter().any(|a| a == "--library") {
        ui.invoke_open_library();
        ui.set_import_status(last_status.into());
    } else if settings {
        ui.invoke_open_settings();
        // The model list as if Q had been typed in the Model field (the list
        // itself comes from the provider at the address, really).
        if let Some(query) = arg_value(&args, "--model-search") {
            ui.set_settings_model(query.into());
            ui.set_models_open(true);
            ui.set_models_free_only(args.iter().any(|a| a == "--free-only"));
        }
        // Pick a language the way the page does (0 system, 1 tr, 2 en), then
        // reopen the page so it shows the saved choice.
        if let Some(choice) = arg_value(&args, "--ui-lang").and_then(|v| v.parse().ok()) {
            ui.global::<cevirgec_app::Logic>()
                .invoke_set_ui_lang(choice);
            ui.invoke_open_settings();
        }
        let logic = ui.global::<cevirgec_app::Logic>();
        if let Some(id) = arg_value(&args, "--edit-provider") {
            logic.invoke_edit_provider(id.into());
        }
        // "Add provider", then a preset (an index; past the end: Other).
        if let Some(n) = arg_value(&args, "--add-provider").and_then(|n| n.parse().ok()) {
            ui.set_adding_provider(true);
            if n >= 0 {
                ui.set_adding_provider(false);
                logic.invoke_add_provider(n);
            }
        }
        if let Some(base) = arg_value(&args, "--base") {
            ui.set_settings_base_url(base.into());
        }
        if let Some(model) = arg_value(&args, "--model") {
            ui.set_settings_model(model.into());
        }
        // For testing the form only: pass a made-up value, never a real key.
        if let Some(key) = arg_value(&args, "--key") {
            ui.set_settings_key(key.into());
        }
        if args.iter().any(|a| a == "--save") {
            ui.invoke_save_settings();
        }
        if args.iter().any(|a| a == "--try") {
            ui.invoke_test_provider();
        }
    } else if args.iter().any(|a| a == "--cards") {
        // A few cards, one of them tagged and reviewed, then the cards page.
        for word in ["consensus", "committed", "election"] {
            click(word, true);
        }
        let logic = ui.global::<cevirgec_app::Logic>();
        ui.invoke_open_cards();
        let rows = ui.get_cards();
        use slint::Model;
        if let Some(first) = rows.row_data(0) {
            logic.invoke_save_card(first.id, first.meaning, "ielts, #raft week3".into());
        }
        if let Some(query) = arg_value(&args, "--search") {
            ui.set_card_query(query.as_str().into());
            logic.invoke_search_cards(query.into());
        }
        if args.iter().any(|a| a == "--open")
            && let Some(first) = ui.get_cards().row_data(0)
        {
            ui.set_open_card(first.id.clone());
            ui.set_edit_meaning(first.meaning.clone());
            ui.set_edit_tags(first.tags.clone());
            ui.set_confirm_delete(args.iter().any(|a| a == "--confirm"));
        }
        // The export panel; with --export-to, also write the pack there.
        if args.iter().any(|a| a == "--export") {
            ui.invoke_toggle_export();
            if let Some(author) = arg_value(&args, "--author") {
                ui.set_export_author(author.into());
            }
            if let Some(path) = arg_value(&args, "--export-to") {
                let status = logic.invoke_export_cards(
                    ui.get_export_name(),
                    ui.get_export_author(),
                    ui.get_export_pair(),
                    path.into(),
                );
                ui.set_export_status(status);
            }
        }
    } else if args.iter().any(|a| a == "--packs") {
        ui.invoke_open_packs();
        if let Some(path) = arg_value(&args, "--install") {
            let status = ui
                .global::<cevirgec_app::Logic>()
                .invoke_install_pack_path(path.into());
            ui.set_pack_status(status);
        }
        if let Some(id) = arg_value(&args, "--disable") {
            ui.global::<cevirgec_app::Logic>()
                .invoke_set_pack_enabled(id.into(), false);
        }
        if let Some(id) = arg_value(&args, "--remove") {
            ui.set_confirm_pack(id.into());
        }
    } else if review {
        // Collect a few cards the way a user would, then open the review page.
        for word in ["consensus", "committed", "election"] {
            click(word, true);
        }
        ui.invoke_open_review();
        if reveal {
            ui.invoke_reveal();
        }
    } else {
        // With a provider the answer is not there yet: add after waiting.
        let choose = arg_value(&args, "--choose").and_then(|n| n.parse::<i32>().ok());
        // --select "text": a drag over that text instead of a click.
        match arg_value(&args, "--select") {
            Some(text) => {
                if let Some(at) = ui.get_document_text().find(&text) {
                    ui.invoke_select_range(at as i32, (at + text.len()) as i32);
                }
            }
            None => click(&word, false),
        }
        // Waiting for the AI for N seconds, as the panel shows it (no
        // request is made).
        if waiting_shot {
            let mut a = ui.get_analysis();
            a.loading = true;
            a.found = false;
            // --thinking: the model said it is thinking. --partial
            // "lemma|meaning": what it has written so far.
            a.thinking = args.iter().any(|a| a == "--thinking");
            if let Some(partial) = arg_value(&args, "--partial") {
                let (lemma, meaning) = partial.split_once('|').unwrap_or(("", &partial));
                a.lemma = lemma.into();
                a.meaning = meaning.into();
            }
            ui.set_analysis(a);
            if let Some(n) = arg_value(&args, "--waiting").and_then(|n| n.parse().ok()) {
                ui.set_wait_seconds(n);
            }
        }
        // The panel's model picker, open (lists the provider's models).
        if args.iter().any(|a| a == "--panel-models") {
            ui.set_panel_models_open(true);
            ui.global::<cevirgec_app::Logic>()
                .invoke_open_model_picker();
        }
        if let Some(n) = choose {
            ui.invoke_choose_sense(n);
        }
        if args.iter().any(|a| a == "--others") {
            ui.set_others_open(true);
        }
        // "Ask the AI about this sentence" (needs --ai).
        if args.iter().any(|a| a == "--ask") {
            ui.invoke_ask_ai();
        }
        // "Translate sentence" on the selection (needs --ai).
        if args.iter().any(|a| a == "--translate") {
            ui.invoke_translate_selection();
        }
        // --translating TEXT: a translation still being written.
        if let Some(text) = arg_value(&args, "--translating") {
            ui.set_translation_state("loading".into());
            ui.set_translation(text.into());
        }
        if add && !use_ai {
            ui.invoke_add_selection_to_cards();
        }
    }

    // A newer release, as if found; or a real "Check now" (asks GitHub).
    if let Some(tag) = arg_value(&args, "--update-found") {
        ui.set_update_version(tag.into());
    }
    // Updating in place, as an installed Windows copy would: --self-update
    // shows the "Update" button; --install-state/--install-progress set a
    // stage; --install really downloads the tag's installer from GitHub and
    // checks its signature.
    if args.iter().any(|a| a == "--self-update") {
        ui.set_can_self_update(true);
    }
    if let Some(state) = arg_value(&args, "--install-state") {
        ui.set_install_state(state.into());
    }
    if let Some(p) = arg_value(&args, "--install-progress").and_then(|p| p.parse().ok()) {
        ui.set_install_progress(p);
    }
    if args.iter().any(|a| a == "--install") {
        ui.global::<cevirgec_app::Logic>().invoke_install_update();
    }
    // Sync with a folder, as Settings → Sync → Folder → Connect does (needs
    // --db). Shows the settings page with the outcome.
    // --passphrase P: encrypted (set up, or joined with P).
    if let Some(folder) = arg_value(&args, "--sync-folder") {
        ui.invoke_open_settings();
        let passphrase = arg_value(&args, "--passphrase").unwrap_or_default();
        let status = ui.global::<cevirgec_app::Logic>().invoke_connect_sync(
            "folder".into(),
            "".into(),
            "".into(),
            "".into(),
            folder.into(),
            !passphrase.is_empty(),
            passphrase.as_str().into(),
            passphrase.as_str().into(),
        );
        ui.set_sync_status(status);
    }
    // --sync-panel form|locked|recover|invite|recovery|plain: the sync
    // settings in one of their states, without a storage.
    if let Some(panel) = arg_value(&args, "--sync-panel") {
        ui.invoke_open_settings();
        ui.set_sync_available(true);
        if panel != "form" {
            ui.set_sync_kind("folder".into());
            ui.set_sync_folder("/home/ada/Sync".into());
        }
        match panel.as_str() {
            "locked" => {
                ui.set_sync_locked(true);
                ui.set_sync_status("locked".into());
            }
            "recover" => {
                ui.set_sync_locked(true);
                ui.set_sync_recovery_mode(true);
                ui.set_sync_status("wrong_recovery".into());
            }
            "recovery" => {
                ui.set_sync_encrypted(true);
                ui.set_sync_recovery(
                    "7KQ2-M0XA-4D9F-HT3B-Q8WN-2C5E-VR1P-6YJZ-K0GS-9M4X-BE7T-3NQA-W8".into(),
                );
            }
            "plain" => {
                ui.set_sync_encrypted(true);
                ui.set_sync_plain_left(true);
            }
            _ => {}
        }
    }
    if args.iter().any(|a| a == "--check-now") {
        ui.global::<cevirgec_app::Logic>().invoke_check_update_now();
    }

    // Wait for a provider answer, running what its thread sends back.
    // --practice menu|choice|choice_reverse|matching|cloze|typing|mixed:
    // the practice page, and a session of that kind (needs --db with cards).
    if let Some(kind) = arg_value(&args, "--practice") {
        let logic = ui.global::<cevirgec_app::Logic>();
        logic.invoke_open_practice();
        if kind != "menu" {
            logic.invoke_start_practice(kind.as_str().into());
        }
        if let Some(typed) = arg_value(&args, "--type") {
            ui.set_practice_typed(typed.into());
        }
    }
    // The settings page with every section open, to show what is in them;
    // --collapsed shows it as the app opens it.
    if !args.iter().any(|a| a == "--collapsed") {
        ui.set_settings_open_help(true);
        ui.set_settings_open_language(true);
        ui.set_settings_open_ai(true);
        ui.set_settings_open_sync(true);
        ui.set_settings_open_updates(true);
        ui.set_settings_open_local(true);
    }
    // --local-tab N [--local-phone]: a tab of Settings → Offline translation
    // (as on a phone: the phone's tabs).
    if args.iter().any(|a| a == "--local-phone") {
        ui.set_local_phone(true);
    }
    if let Some(tab) = arg_value(&args, "--local-tab").and_then(|t| t.parse().ok()) {
        ui.set_local_tab(tab);
    }
    // --course [--course-level N] [--course-topics]: the course page.
    if args.iter().any(|a| a == "--course") {
        ui.global::<cevirgec_app::Logic>().invoke_open_course();
        if let Some(level) = arg_value(&args, "--course-level").and_then(|l| l.parse().ok()) {
            ui.set_course_level(level);
            ui.global::<cevirgec_app::Logic>()
                .invoke_course_pick_level(level);
        }
        if args.iter().any(|a| a == "--course-topics") {
            ui.set_course_tab(1);
        }
    }
    // --course-lesson ID [--course-stage words|grammar] [--course-step N]:
    // a lesson, at its words, its grammar, or its exercise N (from 0).
    if let Some(id) = arg_value(&args, "--course-lesson") {
        ui.global::<cevirgec_app::Logic>()
            .invoke_course_open_lesson(id.into());
        if let Some(stage) = arg_value(&args, "--course-stage") {
            ui.set_course_stage(stage.into());
        }
        if let Some(step) = arg_value(&args, "--course-step").and_then(|n| n.parse().ok()) {
            ui.set_course_stage("".into());
            ui.set_practice_index(step);
        }
        if let Some(typed) = arg_value(&args, "--type") {
            ui.set_practice_typed(typed.into());
        }
    }
    // --touch: as on a phone (the reading text scrolls under a finger).
    if args.iter().any(|a| a == "--touch") {
        ui.global::<cevirgec_app::Theme>().set_touch(true);
    }
    // --keyboard N: as if a software keyboard N pixels high were up.
    if let Some(h) = arg_value(&args, "--keyboard").and_then(|h| h.parse::<f32>().ok()) {
        ui.set_keyboard_test(h);
    }
    // --more: the phone layout's "More" sheet, open (with --width under 720).
    if args.iter().any(|a| a == "--more") {
        ui.set_more_open(true);
    }
    if args.iter().any(|a| a == "--fox-gallery") {
        ui.set_fox_gallery(true);
    }
    // --tour NAME [--tour-step N]: a tutorial tour, at its step N (from 0),
    // reached with Next as a user would.
    if let Some(name) = arg_value(&args, "--tour") {
        ui.invoke_start_tour(name.into());
        let steps: usize = arg_value(&args, "--tour-step")
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        for _ in 0..steps {
            ui.invoke_tour_next();
        }
    }
    // --click X,Y / --drag X1,Y1,X2,Y2: real pointer events at window
    // coordinates, through the reading text's own hit-testing.
    let mut gestures: Vec<String> = arg_value(&args, "--drag")
        .or_else(|| arg_value(&args, "--click").map(|c| format!("{c},{c}")))
        .into_iter()
        .collect();
    // --clicks "X,Y X,Y ...": several clicks, one after another.
    if let Some(list) = arg_value(&args, "--clicks") {
        gestures.extend(list.split_whitespace().map(|c| format!("{c},{c}")));
    }
    for spec in gestures {
        use slint::LogicalPosition;
        use slint::platform::{PointerEventButton, WindowEvent};
        let n: Vec<f32> = spec
            .split(',')
            .filter_map(|v| v.trim().parse().ok())
            .collect();
        if let [x0, y0, x1, y1] = n[..] {
            let w = ui.window();
            let at = |t: f32| LogicalPosition::new(x0 + (x1 - x0) * t, y0 + (y1 - y0) * t);
            let button = PointerEventButton::Left;
            w.dispatch_event(WindowEvent::PointerMoved { position: at(0.0) });
            w.dispatch_event(WindowEvent::PointerPressed {
                position: at(0.0),
                button,
            });
            for i in 1..=8 {
                w.dispatch_event(WindowEvent::PointerMoved {
                    position: at(i as f32 / 8.0),
                });
            }
            w.dispatch_event(WindowEvent::PointerReleased {
                position: at(1.0),
                button,
            });
        }
    }
    let deadline = Instant::now() + Duration::from_secs(60);
    let busy = |ui: &cevirgec_app::AppWindow| {
        (ui.get_analysis().loading && !waiting_shot)
            || ui.get_test_state() == "running"
            || ui.get_pack_status() == "installing"
            || ui.get_update_status() == "checking"
            || ui.get_install_state() == "downloading"
            || ui.get_sync_status() == "syncing"
            || ui.get_models_state() == "loading"
            || (ui.get_translation_state() == "loading" && !translating_shot)
            || ui.get_local_catalog_state() == "loading"
            || ui.get_local_busy()
    };
    while busy(&ui) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
        let jobs: Vec<_> = std::mem::take(&mut *queue.lock().expect("queue lock"));
        for job in jobs {
            job();
        }
    }
    // --local-install PAIR / --local-remove PAIR: Settings → Offline
    // translation, once the model list is there (CEVIRGEC_MODEL_MIRROR
    // serves it from a folder).
    let local_actions = [("--local-install", true), ("--local-remove", false)];
    for (flag, install) in local_actions {
        let Some(pair) = arg_value(&args, flag) else {
            continue;
        };
        let logic = ui.global::<cevirgec_app::Logic>();
        if install {
            logic.invoke_local_install(pair.into());
        } else {
            logic.invoke_local_remove(pair.into());
        }
        // A removal reports back from another thread.
        let until = Instant::now() + Duration::from_secs(60);
        let mut quiet = 0;
        while Instant::now() < until && (busy(&ui) || quiet < 10) {
            std::thread::sleep(Duration::from_millis(50));
            let jobs: Vec<_> = std::mem::take(&mut *queue.lock().expect("queue lock"));
            quiet = if jobs.is_empty() { quiet + 1 } else { 0 };
            for job in jobs {
                job();
            }
        }
    }
    // An answer that had to be waited for (AI, or a model on this computer).
    if add && (use_ai || ui.get_analysis().origin == "local") {
        ui.invoke_add_selection_to_cards();
    }

    slint::platform::update_timers_and_animations();
    let mut pixels = vec![Rgb8Pixel { r: 0, g: 0, b: 0 }; (width * height) as usize];
    window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, width as usize);
    });

    let mut encoder = png::Encoder::new(BufWriter::new(File::create(&out)?), width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let bytes: Vec<u8> = pixels.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    encoder.write_header()?.write_image_data(&bytes)?;

    println!("{out}");
    Ok(())
}
