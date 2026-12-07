//! Settings → AI provider: the provider's models, to pick instead of type.
//!
//! The list is fetched in the background when the settings page opens and
//! again shortly after the address or key changes. Typing in the Model
//! field searches it; picking a model also sets the JSON-mode switch when
//! the provider says whether the model supports it.

use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cevirgec_ai::models::{ModelInfo, ModelsError, filter_models, list_models};
use slint::{ComponentHandle, ModelRc, VecModel};

use cevirgec_ai::JsonMode;

use crate::{App, AppWindow, Logic, ModelOption, SET_JSON_MODE, SET_MODEL, check_base_url};

/// Wait after the last keystroke in the address or key field.
const SETTLE: Duration = Duration::from_millis(800);

/// What the background fetch left for the UI thread.
#[derive(Default)]
pub(crate) struct Fetched {
    /// Which request this is: an older answer arriving late is dropped.
    generation: u32,
    models: Vec<ModelInfo>,
}

pub(crate) fn wire(ui: &AppWindow, app: &Rc<App>) {
    let logic = ui.global::<Logic>();

    logic.on_provider_edited({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || {
            let (app2, ui_handle) = (app.clone(), ui_handle.clone());
            app.models_timer
                .start(slint::TimerMode::SingleShot, SETTLE, move || {
                    if let Some(ui) = ui_handle.upgrade() {
                        load(&ui, &app2);
                    }
                });
        }
    });

    logic.on_filter_models({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |query| {
            if let Some(ui) = ui_handle.upgrade() {
                show(&ui, &app, &query);
            }
        }
    });

    logic.on_models_loaded({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |state| {
            if let Some(ui) = ui_handle.upgrade() {
                ui.set_models_state(state);
                // Filter by whichever list is open: the panel's search or
                // the settings page's Model field.
                let query = if ui.get_panel_models_open() {
                    ui.get_panel_model_query()
                } else {
                    ui.get_settings_model()
                };
                show(&ui, &app, &query);
            }
        }
    });

    logic.on_open_model_picker({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || {
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            let has_list = app.models.lock().is_ok_and(|f| !f.models.is_empty());
            if has_list && ui.get_models_state() == "ok" {
                show(&ui, &app, "");
                return;
            }
            let Some(cfg) = app.ai.borrow().clone() else {
                return;
            };
            fetch(&ui, &app, cfg.base_url, cfg.api_key);
        }
    });

    logic.on_use_model({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |id| {
            let json = app
                .models
                .lock()
                .ok()
                .and_then(|f| f.models.iter().find(|m| m.id == id.as_str())?.json);
            let mode = json.map(|supported| {
                if supported {
                    JsonMode::Object
                } else {
                    JsonMode::None
                }
            });
            let saved = {
                let store = app.store.borrow();
                store.set_setting(SET_MODEL, &id).and_then(|()| match mode {
                    Some(mode) => store.set_setting(SET_JSON_MODE, mode.as_str()),
                    None => Ok(()),
                })
            };
            if let Err(e) = saved {
                report!("could not save the model: {e}");
                return;
            }
            if let Some(cfg) = app.ai.borrow_mut().as_mut() {
                cfg.model = id.to_string();
                if let Some(mode) = mode {
                    cfg.json_mode = mode;
                }
            }
            if let Some(ui) = ui_handle.upgrade() {
                ui.set_ai_model(id.clone());
                ui.set_settings_model(id);
                if let Some(supported) = json {
                    ui.set_settings_json_none(!supported);
                }
            }
        }
    });

    logic.on_choose_model({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |id| {
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            let json = app
                .models
                .lock()
                .ok()
                .and_then(|f| f.models.iter().find(|m| m.id == id.as_str())?.json);
            ui.set_settings_model(id);
            // Only when the provider says; otherwise leave the user's choice.
            if let Some(supported) = json {
                ui.set_settings_json_none(!supported);
            }
            ui.set_models_open(false);
        }
    });
}

/// Fetches the list for the address and key on the settings page.
pub(crate) fn load(ui: &AppWindow, app: &App) {
    let base_url = ui.get_settings_base_url().trim().to_owned();
    let typed = ui.get_settings_key().trim().to_owned();
    let key = Some(typed)
        .filter(|k| !k.is_empty())
        .or_else(|| app.secrets.load());
    fetch(ui, app, base_url, key);
}

/// Fetches the list for an address and key in the background.
fn fetch(ui: &AppWindow, app: &App, base_url: String, key: Option<String>) {
    if base_url.is_empty() || check_base_url(&base_url, key.is_some()).is_err() {
        ui.set_models_state("".into());
        return;
    }
    let generation = {
        let Ok(mut fetched) = app.models.lock() else {
            return;
        };
        fetched.generation += 1;
        fetched.generation
    };
    ui.set_models_state("loading".into());
    let (shared, ui_handle) = (app.models.clone(), ui.as_weak());
    std::thread::spawn(move || {
        let (state, models) = match list_models(&base_url, key.as_deref()) {
            Ok(models) if models.is_empty() => ("unavailable", Vec::new()),
            Ok(models) => ("ok", models),
            Err(ModelsError::NeedsKey) => ("needs_key", Vec::new()),
            Err(ModelsError::Unavailable(e)) => {
                report!("no model list at {base_url}: {e}");
                ("unavailable", Vec::new())
            }
        };
        if let Ok(mut fetched) = shared.lock() {
            if fetched.generation != generation {
                return; // the address changed meanwhile
            }
            fetched.models = models;
        }
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_handle.upgrade() {
                ui.global::<Logic>().invoke_models_loaded(state.into());
            }
        });
    });
}

/// Puts the models matching `query` into the list.
fn show(ui: &AppWindow, app: &App, query: &str) {
    let Ok(fetched) = app.models.lock() else {
        return;
    };
    let free_only = ui.get_models_free_only();
    let rows: Vec<ModelOption> = filter_models(&fetched.models, query, free_only)
        .into_iter()
        .map(|m| ModelOption {
            id: m.id.as_str().into(),
            name: m.name.as_str().into(),
            free: m.free == Some(true),
            context: m.context.map(context_text).unwrap_or_default().into(),
        })
        .collect();
    ui.set_models_count(fetched.models.len() as i32);
    ui.set_models_any_free(fetched.models.iter().any(|m| m.free == Some(true)));
    ui.set_model_options(ModelRc::new(VecModel::from(rows)));
}

/// 1048576 → "1M", 262144 → "262K", 8192 → "8K".
fn context_text(tokens: u32) -> String {
    if tokens >= 1_000_000 {
        format!("{}M", (tokens as f64 / 1_048_576.0).round() as u32)
    } else if tokens >= 1000 {
        format!("{}K", tokens / 1000)
    } else {
        tokens.to_string()
    }
}

/// The shared slot for `App`.
pub(crate) fn new_slot() -> Arc<Mutex<Fetched>> {
    Arc::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_sizes_read_like_providers_write_them() {
        assert_eq!(context_text(1_048_576), "1M");
        assert_eq!(context_text(2_000_000), "2M");
        assert_eq!(context_text(262_144), "262K");
        assert_eq!(context_text(8192), "8K");
        assert_eq!(context_text(512), "512");
    }
}
