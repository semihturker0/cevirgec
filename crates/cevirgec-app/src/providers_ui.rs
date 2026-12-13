//! Settings → AI provider, with several providers: the tabs, adding and
//! removing one, which one is in use, and the form that edits one.
//!
//! The list and the one in use are settings (`ai.providers`, `ai.active`);
//! each provider's key is its own keychain entry (`Secrets::ai_key`). The
//! form edits `App::editing`: a provider's id, or "" for one being added.

use std::rc::Rc;

use cevirgec_ai::providers::{
    PRESETS, Preset, Provider, chain, list_json, name_for, new_id, parse_list, preset_for,
    preset_named,
};
use cevirgec_ai::{JsonMode, ProviderConfig, check_base_url};
use cevirgec_core::store::Store;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::secrets::{LEGACY_PROVIDER_ID, Secrets};
use crate::{
    App, AppWindow, DEFAULT_BASE_URL, Logic, ProviderTab, SET_BASE_URL, SET_JSON_MODE, SET_MODEL,
    SET_UI_LANG, SET_UPDATE_CHECK, UI_LANG_CHOICES, models_ui,
};

const SET_PROVIDERS: &str = "ai.providers";
const SET_ACTIVE: &str = "ai.active";

/// The providers the user set up and the one in use.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Providers {
    pub list: Vec<Provider>,
    pub active: String,
}

impl Providers {
    pub fn get(&self, id: &str) -> Option<&Provider> {
        self.list.iter().find(|p| p.id == id)
    }

    /// What requests try, in order, with each provider's key.
    pub fn configs(&self) -> Vec<ProviderConfig> {
        chain(&self.list, &self.active)
            .into_iter()
            .map(|p| p.config(Secrets::ai_key(&p.id).load()))
            .collect()
    }
}

/// Reads the providers from settings. The first time after updating from a
/// version with a single provider, that one becomes the first in the list
/// (its key stays where it was, see `LEGACY_PROVIDER_ID`).
pub(crate) fn load(store: &Store) -> Providers {
    let get = |key| store.setting(key).ok().flatten();
    if let Some(json) = get(SET_PROVIDERS) {
        return Providers {
            list: parse_list(&json),
            active: get(SET_ACTIVE).unwrap_or_default(),
        };
    }
    let Some(model) = get(SET_MODEL) else {
        return Providers::default();
    };
    let base_url = get(SET_BASE_URL).unwrap_or_else(|| DEFAULT_BASE_URL.into());
    let moved = Providers {
        list: vec![Provider {
            id: LEGACY_PROVIDER_ID.into(),
            name: name_for(&base_url),
            base_url,
            model,
            json_none: JsonMode::parse(&get(SET_JSON_MODE).unwrap_or_default()) == JsonMode::None,
        }],
        active: LEGACY_PROVIDER_ID.into(),
    };
    if let Err(e) = save(store, &moved) {
        report!("could not move the provider settings: {e}");
    }
    moved
}

pub(crate) fn save(store: &Store, providers: &Providers) -> Result<(), String> {
    store
        .set_setting(SET_PROVIDERS, &list_json(&providers.list))
        .and_then(|()| store.set_setting(SET_ACTIVE, &providers.active))
        .map_err(|e| e.to_string())
}

/// After any change: save, and rebuild what requests use.
fn commit(app: &App, ui: &AppWindow) -> bool {
    let saved = save(&app.store.borrow(), &app.providers.borrow());
    *app.ai.borrow_mut() = app.providers.borrow().configs();
    show_in_use(ui, app);
    if let Err(e) = saved {
        report!("could not save the providers: {e}");
        return false;
    }
    true
}

/// The provider and model in use, for the reading panel.
pub(crate) fn show_in_use(ui: &AppWindow, app: &App) {
    let first = app.ai.borrow().first().map(|c| c.model.clone());
    ui.set_ai_model(first.unwrap_or_default().into());
    let providers = app.providers.borrow();
    let name = chain(&providers.list, &providers.active)
        .first()
        .map(|p| p.name.clone());
    ui.set_ai_provider(name.unwrap_or_default().into());
    fill_tabs(ui, app);
}

fn fill_tabs(ui: &AppWindow, app: &App) {
    let providers = app.providers.borrow();
    let in_use = chain(&providers.list, &providers.active)
        .first()
        .map(|p| p.id.clone())
        .unwrap_or_default();
    let tabs: Vec<ProviderTab> = providers
        .list
        .iter()
        .map(|p| ProviderTab {
            id: p.id.as_str().into(),
            name: p.name.as_str().into(),
            active: p.id == in_use,
            ready: !p.model.trim().is_empty(),
        })
        .collect();
    ui.set_provider_tabs(ModelRc::new(VecModel::from(tabs)));
    ui.set_provider_in_use(in_use.into());
}

/// Fills the settings page; the form shows the provider in use (or a new
/// one, when there is none yet).
pub(crate) fn fill_settings(ui: &AppWindow, app: &App) {
    let editing = {
        let providers = app.providers.borrow();
        let first = chain(&providers.list, &providers.active)
            .first()
            .map(|p| p.id.clone());
        first
            .or_else(|| providers.list.first().map(|p| p.id.clone()))
            .unwrap_or_default()
    };
    edit(ui, app, &editing);

    let store = app.store.borrow();
    let get = |key| store.setting(key).ok().flatten().unwrap_or_default();
    ui.set_settings_update_check(get(SET_UPDATE_CHECK) == "on");
    let choice = get(SET_UI_LANG);
    let index = UI_LANG_CHOICES
        .iter()
        .position(|c| *c == choice)
        .unwrap_or(0);
    ui.set_settings_ui_lang(index as i32);
    // The page adds "Other" (translated) after these.
    let presets: Vec<SharedString> = PRESETS.iter().map(|p| p.name.into()).collect();
    ui.set_provider_presets(ModelRc::new(VecModel::from(presets)));
}

/// The form for a new provider, filled in from `preset` if there is one.
fn start_new(ui: &AppWindow, app: &App, preset: Option<&Preset>) {
    app.editing.replace(String::new());
    show_form(
        ui,
        app,
        &Provider {
            id: String::new(),
            name: preset.map(|p| p.name.to_owned()).unwrap_or_default(),
            base_url: preset.map(|p| p.base_url.to_owned()).unwrap_or_default(),
            model: String::new(),
            json_none: false,
        },
    );
    models_ui::load(ui, app);
}

/// Shows one provider in the form ("" = a new one, with a default address).
/// The key itself never goes back to the page: only whether one is stored.
fn edit(ui: &AppWindow, app: &App, id: &str) {
    app.editing.replace(id.to_owned());
    let providers = app.providers.borrow();
    let provider = providers.get(id).cloned().unwrap_or_else(|| Provider {
        id: String::new(),
        name: name_for(DEFAULT_BASE_URL),
        base_url: DEFAULT_BASE_URL.into(),
        model: String::new(),
        json_none: false,
    });
    drop(providers);
    show_form(ui, app, &provider);
}

fn show_form(ui: &AppWindow, app: &App, p: &Provider) {
    ui.set_settings_provider(p.id.as_str().into());
    ui.set_settings_name(p.name.as_str().into());
    ui.set_settings_base_url(p.base_url.as_str().into());
    ui.set_settings_model(p.model.as_str().into());
    ui.set_settings_json_none(p.json_none);
    ui.set_settings_key("".into());
    let key = (!p.id.is_empty()).then(|| Secrets::ai_key(&p.id));
    ui.set_settings_has_key(key.as_ref().is_some_and(|k| k.load().is_some()));
    ui.set_key_storage(Secrets::sync_password().storage().code().into());
    ui.set_models_open(false);
    fill_tabs(ui, app);
}

/// The key of the provider in the form: the one typed, else the stored one.
pub(crate) fn form_key(ui: &AppWindow, app: &App) -> Option<String> {
    let typed = ui.get_settings_key().trim().to_owned();
    if !typed.is_empty() {
        return Some(typed);
    }
    let id = app.editing.borrow().clone();
    (!id.is_empty())
        .then(|| Secrets::ai_key(&id).load())
        .flatten()
}

/// Validates and stores the form. Returns "" on success or a problem code
/// the page turns into a sentence. A new provider is added and put in use.
fn save_form(app: &App, ui: &AppWindow) -> &'static str {
    let name = ui.get_settings_name().trim().to_owned();
    let base_url = ui.get_settings_base_url().trim().to_owned();
    let model = ui.get_settings_model().trim().to_owned();
    let key = ui.get_settings_key().trim().to_owned();
    if model.is_empty() {
        return "no_model";
    }
    if let Err(problem) = check_base_url(&base_url, form_key(ui, app).is_some()) {
        return problem.code();
    }

    let id = {
        let mut providers = app.providers.borrow_mut();
        let editing = app.editing.borrow().clone();
        let id = if providers.get(&editing).is_some() {
            editing
        } else {
            let id = new_id(&providers.list);
            providers.list.push(Provider {
                id: id.clone(),
                name: String::new(),
                base_url: String::new(),
                model: String::new(),
                json_none: false,
            });
            providers.active = id.clone();
            id
        };
        let p = providers
            .list
            .iter_mut()
            .find(|p| p.id == id)
            .expect("just found or added");
        p.name = if name.is_empty() {
            name_for(&base_url)
        } else {
            name
        };
        p.base_url = base_url;
        p.model = model;
        p.json_none = ui.get_settings_json_none();
        id
    };
    if !key.is_empty() {
        Secrets::ai_key(&id).save(&key);
    }
    app.editing.replace(id.clone());
    if !commit(app, ui) {
        return "save_failed";
    }
    let p = app.providers.borrow().get(&id).cloned();
    if let Some(p) = p {
        show_form(ui, app, &p);
    }
    ""
}

pub(crate) fn wire(ui: &AppWindow, app: &Rc<App>) {
    let logic = ui.global::<Logic>();

    logic.on_save_settings({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || match ui_handle.upgrade() {
            Some(ui) => save_form(&app, &ui).into(),
            None => "".into(),
        }
    });

    logic.on_edit_provider({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |id| {
            if let Some(ui) = ui_handle.upgrade() {
                edit(&ui, &app, &id);
                models_ui::load(&ui, &app);
            }
        }
    });

    // A preset (index into PRESETS) or, past the end, "Other": an empty
    // form to type any address into. Nothing is saved until Save.
    logic.on_add_provider({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |index| {
            if let Some(ui) = ui_handle.upgrade() {
                let preset = usize::try_from(index).ok().and_then(|i| PRESETS.get(i));
                start_new(&ui, &app, preset);
            }
        }
    });

    // From Settings → Offline translation: a server on this computer.
    logic.on_add_local_provider({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |name| {
            if let Some(ui) = ui_handle.upgrade() {
                start_new(&ui, &app, preset_named(&name));
            }
        }
    });

    logic.on_use_provider({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || {
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            let id = app.editing.borrow().clone();
            if app.providers.borrow().get(&id).is_none() {
                return;
            }
            app.providers.borrow_mut().active = id;
            commit(&app, &ui);
        }
    });

    logic.on_remove_provider({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || {
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            let id = app.editing.borrow().clone();
            {
                let mut providers = app.providers.borrow_mut();
                providers.list.retain(|p| p.id != id);
                if providers.active == id {
                    providers.active = providers
                        .list
                        .first()
                        .map(|p| p.id.clone())
                        .unwrap_or_default();
                }
            }
            if !id.is_empty() {
                Secrets::ai_key(&id).forget();
            }
            commit(&app, &ui);
            fill_settings(&ui, &app);
            models_ui::load(&ui, &app);
        }
    });

    logic.on_forget_key({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || {
            let id = app.editing.borrow().clone();
            if id.is_empty() {
                return;
            }
            Secrets::ai_key(&id).forget();
            if let Some(ui) = ui_handle.upgrade() {
                commit(&app, &ui);
                ui.set_settings_has_key(false);
            }
        }
    });
}

/// The preset at this address wants a key even to list its models.
pub(crate) fn needs_key(base_url: &str) -> bool {
    preset_for(base_url).is_some_and(|p| p.needs_key)
}

/// Sets one provider's model (the reading panel's picker) and puts that
/// provider in use. `json`: whether the model takes JSON mode, if known.
pub(crate) fn use_model(app: &App, ui: &AppWindow, id: &str, model: &str, json: Option<bool>) {
    {
        let mut providers = app.providers.borrow_mut();
        let Some(p) = providers.list.iter_mut().find(|p| p.id == id) else {
            return;
        };
        p.model = model.to_owned();
        if let Some(supported) = json {
            p.json_none = !supported;
        }
        providers.active = id.to_owned();
    }
    commit(app, ui);
    if *app.editing.borrow() == id {
        ui.set_settings_model(model.into());
        if let Some(supported) = json {
            ui.set_settings_json_none(!supported);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Store {
        Store::open_in_memory().unwrap()
    }

    #[test]
    fn the_old_single_provider_moves_into_the_list_once() {
        let store = store();
        store
            .set_setting(SET_BASE_URL, "https://openrouter.ai/api/v1")
            .unwrap();
        store
            .set_setting(SET_MODEL, "nvidia/nemotron:free")
            .unwrap();
        store.set_setting(SET_JSON_MODE, "none").unwrap();

        let moved = load(&store);
        assert_eq!(moved.active, LEGACY_PROVIDER_ID);
        assert_eq!(moved.list.len(), 1);
        let p = &moved.list[0];
        assert_eq!(
            (
                p.id.as_str(),
                p.name.as_str(),
                p.model.as_str(),
                p.json_none
            ),
            (
                LEGACY_PROVIDER_ID,
                "OpenRouter",
                "nvidia/nemotron:free",
                true
            )
        );
        // Saved: a later change to the old settings no longer matters.
        store.set_setting(SET_MODEL, "other").unwrap();
        assert_eq!(load(&store), moved);
    }

    #[test]
    fn nothing_set_up_means_no_providers() {
        assert_eq!(load(&store()), Providers::default());
    }

    #[test]
    fn the_list_and_the_one_in_use_are_saved() {
        let store = store();
        let providers = Providers {
            list: vec![
                Provider {
                    id: "p1".into(),
                    name: "Gemini".into(),
                    base_url: PRESETS[1].base_url.into(),
                    model: "gemini-2.5-flash".into(),
                    json_none: false,
                },
                Provider {
                    id: "p2".into(),
                    name: "Groq".into(),
                    base_url: PRESETS[2].base_url.into(),
                    model: String::new(),
                    json_none: false,
                },
            ],
            active: "p2".into(),
        };
        save(&store, &providers).unwrap();
        assert_eq!(load(&store), providers);
        assert_eq!(providers.get("p2").map(|p| p.name.as_str()), Some("Groq"));
        // Groq has no model yet: requests go to Gemini.
        let configs = providers.configs();
        assert_eq!(configs.len(), 1);
        assert_eq!(configs[0].model, "gemini-2.5-flash");
    }
}
