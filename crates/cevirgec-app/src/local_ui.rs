//! Settings → Offline translation: the models on this computer (D20).
//!
//! The list of models (models.json of the models release) is fetched in the
//! background when the settings page opens, once per run. Only pairs between
//! the app's languages are shown, the ones the current text needs first.
//! One download at a time; a model is checked and moved into place only
//! when whole (see `cevirgec_ai::local::install`).

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use cevirgec_ai::local::{self, Catalog, FolderModels, GitHubModels, MODELS_RELEASE, ModelSource};
use cevirgec_core::analysis::LANGUAGES;
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::translating::{SET_LIBRETRANSLATE, libretranslate_url};
use crate::{APP_VERSION, App, AppWindow, LocalModelRow, Logic, open_in_browser};

/// The websites the setup guides link to, by the name the page uses. Fixed
/// here: the page cannot open any other address.
const WEBSITES: [(&str, &str); 4] = [
    ("ollama", "https://ollama.com"),
    ("lmstudio", "https://lmstudio.ai"),
    ("llamacpp", "https://github.com/ggml-org/llama.cpp"),
    ("libretranslate", "https://libretranslate.com"),
];

/// What the section shows besides the files on disk.
#[derive(Default)]
pub(crate) struct State {
    /// "" not asked yet, "loading", "ok", "failed".
    catalog_state: String,
    catalog: Option<Catalog>,
    /// The pair being downloaded, and how far (0..1).
    downloading: Option<(String, f32)>,
    /// The pair whose download or deletion failed last.
    failed: Option<String>,
}

/// Where models come from: the models release, or for developers a folder
/// made by mirror_models.py (CEVIRGEC_MODEL_MIRROR).
fn source() -> Box<dyn ModelSource + Send> {
    match std::env::var_os("CEVIRGEC_MODEL_MIRROR") {
        Some(dir) => Box::new(FolderModels {
            dir: PathBuf::from(dir),
        }),
        None => Box::new(GitHubModels {
            app_version: APP_VERSION.to_owned(),
        }),
    }
}

pub(crate) fn wire(ui: &AppWindow, app: &Rc<App>) {
    let logic = ui.global::<Logic>();
    ui.set_local_phone(cfg!(target_os = "android"));

    logic.on_open_website(
        |site| match WEBSITES.iter().find(|(name, _)| *name == site.as_str()) {
            Some((_, url)) => open_in_browser(url),
            None => report!("no website called {site:?}"),
        },
    );

    logic.on_try_libretranslate({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |url| {
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            let url = url.trim().to_owned();
            if let Err(problem) = cevirgec_ai::check_base_url(&url, false) {
                ui.set_libretranslate_state(problem.code().into());
                return;
            }
            ui.set_libretranslate_state("trying".into());
            let target = {
                let target = app.languages.borrow().target.clone();
                if target == "en" {
                    "tr".to_owned()
                } else {
                    target
                }
            };
            let ui = ui.as_weak();
            std::thread::spawn(move || {
                let state =
                    match cevirgec_ai::libretranslate::translate(&url, "en", &target, "Hello") {
                        Ok(_) => "ok",
                        Err(e) => {
                            report!("LibreTranslate at {url}: {e}");
                            e.code()
                        }
                    };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui.upgrade() {
                        ui.global::<Logic>()
                            .invoke_libretranslate_tried(state.into());
                    }
                });
            });
        }
    });

    logic.on_libretranslate_tried({
        let ui_handle = ui.as_weak();
        move |state| {
            if let Some(ui) = ui_handle.upgrade() {
                ui.set_libretranslate_state(state);
            }
        }
    });

    logic.on_use_libretranslate({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |url| {
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            let url = url.trim();
            if !url.is_empty()
                && let Err(problem) = cevirgec_ai::check_base_url(url, false)
            {
                ui.set_libretranslate_state(problem.code().into());
                return;
            }
            if let Err(e) = app.store.borrow().set_setting(SET_LIBRETRANSLATE, url) {
                report!("could not save the LibreTranslate address: {e}");
            }
            ui.set_libretranslate_state("".into());
            show_libretranslate(&ui, &app);
        }
    });

    logic.on_local_reload({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || {
            if let Some(ui) = ui_handle.upgrade() {
                app.local_ui.borrow_mut().catalog_state.clear();
                load(&ui, &app);
            }
        }
    });

    logic.on_local_catalog_loaded({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |json, error| {
            let mut state = app.local_ui.borrow_mut();
            match Catalog::parse(json.as_bytes()) {
                Ok(catalog) if error.is_empty() => {
                    state.catalog = Some(catalog);
                    state.catalog_state = "ok".into();
                }
                Ok(_) => {
                    report!("could not get the model list: {error}");
                    state.catalog_state = "failed".into();
                }
                Err(e) => {
                    report!("could not read the model list: {e}");
                    state.catalog_state = "failed".into();
                }
            }
            drop(state);
            if let Some(ui) = ui_handle.upgrade() {
                show(&ui, &app);
            }
        }
    });

    logic.on_local_install({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |pair| {
            if let Some(ui) = ui_handle.upgrade() {
                install(&ui, &app, pair.to_string());
            }
        }
    });

    logic.on_local_progress({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |pair, done| {
            if let Some((busy, progress)) = &mut app.local_ui.borrow_mut().downloading
                && *busy == pair.as_str()
            {
                *progress = done;
            }
            if let Some(ui) = ui_handle.upgrade() {
                show(&ui, &app);
            }
        }
    });

    logic.on_local_remove({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |pair| {
            let Some(root) = app.local.root().map(PathBuf::from) else {
                return;
            };
            let pair = pair.to_string();
            let ui_handle = ui_handle.clone();
            // On the translating thread, with no model open.
            app.local.unload_then(move || {
                let error = local::remove(&root, &pair).err().unwrap_or_default();
                finished(ui_handle, pair, error);
            });
        }
    });

    logic.on_local_finished({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |pair, error| {
            let mut state = app.local_ui.borrow_mut();
            if state
                .downloading
                .as_ref()
                .is_some_and(|(busy, _)| *busy == pair.as_str())
            {
                state.downloading = None;
            }
            if error.is_empty() {
                state.failed = None;
            } else {
                report!("model {pair}: {error}");
                state.failed = Some(pair.to_string());
            }
            drop(state);
            if let Some(ui) = ui_handle.upgrade() {
                show(&ui, &app);
            }
        }
    });
}

/// The LibreTranslate tab: the saved address, or the default to start from.
fn show_libretranslate(ui: &AppWindow, app: &App) {
    let saved = libretranslate_url(app);
    ui.set_libretranslate_on(saved.is_some());
    ui.set_libretranslate_url(
        saved
            .unwrap_or_else(|| cevirgec_ai::libretranslate::DEFAULT_URL.to_owned())
            .into(),
    );
}

/// Fills the section, and fetches the model list if not done yet.
pub(crate) fn load(ui: &AppWindow, app: &App) {
    show_libretranslate(ui, app);
    if app.local.root().is_none() {
        return;
    }
    let ask = {
        let mut state = app.local_ui.borrow_mut();
        let ask = state.catalog_state.is_empty() || state.catalog_state == "failed";
        if ask {
            state.catalog_state = "loading".into();
        }
        ask
    };
    show(ui, app);
    if !ask {
        return;
    }
    let ui = ui.as_weak();
    std::thread::spawn(move || {
        let (json, error) = match source().get("models.json", &mut |_| {}) {
            Ok(bytes) => (String::from_utf8_lossy(&bytes).into_owned(), String::new()),
            Err(e) => (String::new(), format!("{MODELS_RELEASE}: {e}")),
        };
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui.upgrade() {
                ui.global::<Logic>()
                    .invoke_local_catalog_loaded(json.into(), error.into());
            }
        });
    });
}

fn install(ui: &AppWindow, app: &App, pair: String) {
    let Some(root) = app.local.root().map(PathBuf::from) else {
        return;
    };
    let catalog = {
        let mut state = app.local_ui.borrow_mut();
        if state.downloading.is_some() {
            return;
        }
        let Some(catalog) = state.catalog.clone() else {
            return;
        };
        state.downloading = Some((pair.clone(), 0.0));
        state.failed = None;
        catalog
    };
    show(ui, app);
    let ui = ui.as_weak();
    std::thread::spawn(move || {
        let mut last: Option<Instant> = None;
        let mut progress = |done: u64, total: u64| {
            // At most ten times a second.
            if last.is_some_and(|at| at.elapsed() < Duration::from_millis(100)) {
                return;
            }
            last = Some(Instant::now());
            let fraction = if total == 0 {
                0.0
            } else {
                (done as f64 / total as f64).min(1.0) as f32
            };
            let (ui, pair) = (ui.clone(), pair.clone());
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui.upgrade() {
                    ui.global::<Logic>()
                        .invoke_local_progress(pair.into(), fraction);
                }
            });
        };
        let error = local::install(&*source(), &catalog, &root, &pair, &mut progress)
            .err()
            .unwrap_or_default();
        finished(ui, pair, error);
    });
}

/// Reports a finished download or deletion to the UI thread.
fn finished(ui: slint::Weak<AppWindow>, pair: String, error: String) {
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui.upgrade() {
            ui.global::<Logic>()
                .invoke_local_finished(pair.into(), error.into());
        }
    });
}

/// The rows: pairs between the app's languages that the list offers or
/// that are on disk; what the current text needs first.
fn show(ui: &AppWindow, app: &App) {
    let Some(root) = app.local.root() else {
        ui.set_local_available(false);
        return;
    };
    ui.set_local_available(true);
    let state = app.local_ui.borrow();
    let installed = local::installed(root);
    let (source, target) = {
        let languages = app.languages.borrow();
        (languages.source.clone(), languages.target.clone())
    };

    let mut pairs: Vec<String> = installed.clone();
    if let Some(catalog) = &state.catalog {
        pairs.extend(catalog.pairs.keys().cloned());
    }
    pairs.retain(|pair| {
        pair.split_once('-')
            .is_some_and(|(a, b)| LANGUAGES.contains(&a) && LANGUAGES.contains(&b))
    });
    pairs.sort();
    pairs.dedup();

    let needed: Vec<String> = match &state.catalog {
        Some(catalog) => catalog.route(&source, &target),
        None => Vec::new(),
    };
    ui.set_local_from(source.as_str().into());
    ui.set_local_to(target.as_str().into());
    let ready = local::can_translate(root, &source, &target);
    ui.set_local_route(
        if source == target {
            ""
        } else if ready {
            "ready"
        } else if state.catalog.is_some() && needed.is_empty() {
            "unavailable"
        } else if state.catalog.is_some() {
            "missing"
        } else {
            ""
        }
        .into(),
    );

    let mut rows: Vec<LocalModelRow> = pairs
        .iter()
        .map(|pair| {
            let (from, to) = pair.split_once('-').unwrap_or((pair, ""));
            let size = state
                .catalog
                .as_ref()
                .and_then(|c| c.pairs.get(pair))
                .map(|info| megabytes(info.download_size()))
                .unwrap_or_default();
            let row_state = match &state.downloading {
                Some((busy, _)) if busy == pair => "downloading",
                _ if state.failed.as_deref() == Some(pair) => "failed",
                _ => "",
            };
            LocalModelRow {
                pair: pair.into(),
                from: from.into(),
                to: to.into(),
                size: size.into(),
                installed: installed.contains(pair),
                needed: needed.contains(pair),
                state: row_state.into(),
                progress: match &state.downloading {
                    Some((busy, p)) if busy == pair => *p,
                    _ => 0.0,
                },
            }
        })
        .collect();
    // Needed first, then those on disk, then the rest (stable: by pair).
    rows.sort_by_key(|row| (!row.needed, !row.installed));
    ui.set_local_models(ModelRc::new(VecModel::from(rows)));
    ui.set_local_catalog_state(state.catalog_state.as_str().into());
    ui.set_local_busy(state.downloading.is_some());
}

/// "13 MB", rounded up: a download is never bigger than it says.
fn megabytes(bytes: u64) -> String {
    format!("{} MB", bytes.div_ceil(1_000_000))
}

/// A model's state, kept for the run (see `State`).
pub(crate) fn new_state() -> RefCell<State> {
    RefCell::new(State::default())
}

#[cfg(test)]
mod tests {
    use super::megabytes;

    #[test]
    fn sizes_are_rounded_up() {
        assert_eq!(megabytes(13_159_314 + 395_473 + 1_546_258), "16 MB");
        assert_eq!(megabytes(1_000_000), "1 MB");
    }
}
