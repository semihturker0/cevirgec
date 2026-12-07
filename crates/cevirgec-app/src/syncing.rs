//! Settings → Sync, and syncing in the background.
//!
//! A sync runs on its own thread with its own database connection (SQLite
//! lets two connections take turns writing; see `busy_timeout` in the
//! store). The UI thread only starts it and, when it is done, shows the
//! outcome and refreshes the pages if other devices' changes came in.
//!
//! Sync starts: when the user connects, shortly after start, every minute
//! while this device has changes not uploaded, every few minutes otherwise,
//! and on "Sync now".

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use cevirgec_ai::webdav::{WebDav, status_of};
use cevirgec_core::store::Store;
use cevirgec_core::sync::{FolderRemote, Remote, SyncError, sync};
use slint::ComponentHandle;

use crate::refresh_due;
use crate::{App, AppWindow, Logic, now, refresh_card_count, refresh_cards, refresh_documents};

// Settings (never synced themselves). The password is in the keychain.
const SET_KIND: &str = "sync.kind"; // "webdav" or "folder"; absent = off
const SET_URL: &str = "sync.url";
const SET_USER: &str = "sync.user";
const SET_FOLDER: &str = "sync.folder";
const SET_LAST: &str = "sync.last";

/// Filled in on a fresh form: the storage most people will use (Koofr's free
/// plan includes WebDAV). Any other address can replace it.
const DEFAULT_WEBDAV_URL: &str = "https://app.koofr.net/dav/Koofr";

/// With nothing to upload, look for other devices' changes this often.
const PULL_EVERY_SECS: i64 = 5 * 60;

/// Where to sync to; everything the sync thread needs, owned.
enum Target {
    WebDav {
        url: String,
        user: String,
        password: String,
    },
    Folder(PathBuf),
}

/// Connects the Settings → Sync callbacks and starts the timer.
pub(crate) fn wire(ui: &AppWindow, app: &Rc<App>) {
    let logic = ui.global::<Logic>();

    logic.on_connect_sync({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |kind, url, user, password, folder| {
            let target = match kind.as_str() {
                "webdav" => Target::WebDav {
                    url: url.trim().to_owned(),
                    user: user.trim().to_owned(),
                    password: password.to_string(),
                },
                _ if folder.is_empty() => return "no_folder".into(),
                _ => Target::Folder(PathBuf::from(folder.as_str())),
            };
            if let Target::WebDav {
                url,
                user,
                password,
            } = &target
            {
                if url.is_empty() || user.is_empty() || password.is_empty() {
                    return "missing".into();
                }
                if let Err(e) = WebDav::new(url, user, password) {
                    return match e {
                        cevirgec_ai::UrlProblem::Insecure => "insecure",
                        cevirgec_ai::UrlProblem::Invalid => "invalid",
                    }
                    .into();
                }
            }
            start(&ui_handle, &app, target, true);
            "syncing".into()
        }
    });

    logic.on_pick_sync_folder(|| {
        pick_folder().map_or_else(Default::default, |p| p.to_string_lossy().as_ref().into())
    });

    logic.on_sync_now({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || sync_saved(&ui_handle, &app)
    });

    logic.on_disconnect_sync({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || {
            let store = app.store.borrow();
            for key in [SET_KIND, SET_URL, SET_USER, SET_FOLDER, SET_LAST] {
                if let Err(e) = store.set_setting(key, "") {
                    report!("could not clear {key}: {e}");
                }
            }
            drop(store);
            app.sync_secret.forget();
            if let Some(ui) = ui_handle.upgrade() {
                fill(&ui, &app);
                ui.set_sync_status("".into());
            }
        }
    });

    logic.on_sync_finished({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |code, connecting, received| {
            app.syncing.set(false);
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            if code == "ok" {
                if connecting {
                    save_connection(&ui, &app);
                }
                if let Err(e) = app.store.borrow().set_setting(SET_LAST, &now().to_string()) {
                    report!("could not save the sync time: {e}");
                }
                if received > 0 {
                    refresh_after_sync(&ui, &app);
                }
            }
            ui.set_sync_status(code);
            fill(&ui, &app);
        }
    });

    fill(ui, app);

    // A first sync a few seconds after start, then a check every minute.
    let ui_handle = ui.as_weak();
    let timer_app = app.clone();
    app.sync_timer.start(
        slint::TimerMode::Repeated,
        Duration::from_secs(60),
        move || {
            if let Some(ui) = ui_handle.upgrade() {
                fill(&ui, &timer_app);
                if due(&timer_app) {
                    sync_saved(&ui_handle, &timer_app);
                }
            }
        },
    );
    let ui_handle = ui.as_weak();
    let start_app = app.clone();
    slint::Timer::single_shot(Duration::from_secs(3), move || {
        sync_saved(&ui_handle, &start_app);
    });
}

/// True if a sync is set up and worth running now: changes to upload, or
/// a while since the last one.
fn due(app: &App) -> bool {
    let store = app.store.borrow();
    if store.setting(SET_KIND).ok().flatten().is_none() {
        return false;
    }
    let pending = store
        .pending_events(1)
        .map(|p| !p.is_empty())
        .unwrap_or(false);
    let last: i64 = store
        .setting(SET_LAST)
        .ok()
        .flatten()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    pending || now() - last >= PULL_EVERY_SECS
}

/// Syncs with the saved connection, if there is one.
fn sync_saved(ui: &slint::Weak<AppWindow>, app: &Rc<App>) {
    let store = app.store.borrow();
    let get = |key| store.setting(key).ok().flatten().unwrap_or_default();
    let target = match get(SET_KIND).as_str() {
        "webdav" => {
            let Some(password) = app.sync_secret.load() else {
                drop(store);
                if let Some(ui) = ui.upgrade() {
                    ui.set_sync_status("need_password".into());
                }
                return;
            };
            Target::WebDav {
                url: get(SET_URL),
                user: get(SET_USER),
                password,
            }
        }
        "folder" => Target::Folder(PathBuf::from(get(SET_FOLDER))),
        _ => return,
    };
    drop(store);
    start(ui, app, target, false);
}

/// Runs one sync on a background thread. `connecting`: the settings are
/// saved only if this first sync works.
fn start(ui: &slint::Weak<AppWindow>, app: &Rc<App>, target: Target, connecting: bool) {
    if app.syncing.replace(true) {
        return; // one at a time
    }
    let Some(db) = app.db_path.clone() else {
        app.syncing.set(false);
        report!("sync needs a database file");
        return;
    };
    if connecting {
        // Keep what was typed until we know it works.
        app.pending_connection.replace(Some(match &target {
            Target::WebDav {
                url,
                user,
                password,
            } => (
                String::from("webdav"),
                url.clone(),
                user.clone(),
                password.clone(),
            ),
            Target::Folder(path) => (
                String::from("folder"),
                path.to_string_lossy().into_owned(),
                String::new(),
                String::new(),
            ),
        }));
    }
    if let Some(ui) = ui.upgrade() {
        ui.set_sync_status("syncing".into());
    }
    let ui = ui.clone();
    std::thread::spawn(move || {
        let (code, received) = run(&db, &target);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui.upgrade() {
                ui.global::<Logic>()
                    .invoke_sync_finished(code.into(), connecting, received);
            }
        });
    });
}

/// The sync itself, on the background thread. Returns a status code for
/// the settings page and how many changes came in.
fn run(db: &std::path::Path, target: &Target) -> (&'static str, i32) {
    let mut store = match Store::open(db) {
        Ok(store) => store,
        Err(e) => {
            report!("sync could not open the database: {e}");
            return ("failed", 0);
        }
    };
    let remote: Box<dyn Remote> = match target {
        Target::WebDav {
            url,
            user,
            password,
        } => match WebDav::new(url, user, password) {
            Ok(dav) => Box::new(dav),
            Err(_) => return ("invalid", 0),
        },
        Target::Folder(path) => {
            if !path.is_dir() {
                return ("folder_missing", 0);
            }
            Box::new(FolderRemote::new(path))
        }
    };
    match sync(&mut store, remote.as_ref()) {
        Ok(report) => {
            report!(
                "synced: {} sent, {} received, {} waiting",
                report.sent,
                report.received,
                report.waiting
            );
            ("ok", i32::try_from(report.received).unwrap_or(i32::MAX))
        }
        Err(e) => {
            report!("sync failed: {e}");
            (error_code(&e, matches!(target, Target::Folder(_))), 0)
        }
    }
}

/// A failure, as a code the settings page turns into a sentence.
fn error_code(e: &SyncError, folder: bool) -> &'static str {
    match e {
        SyncError::Damaged(_) => "damaged",
        SyncError::Store(_) => "failed",
        SyncError::Remote(_) if folder => "folder_error",
        SyncError::Remote(text) => match status_of(text) {
            Some(401) => "auth",
            Some(403) => "forbidden",
            Some(507) => "full",
            Some(404 | 405 | 409) => "address",
            Some(_) => "server",
            None => "offline",
        },
    }
}

/// After a successful first sync: keep the connection.
fn save_connection(ui: &AppWindow, app: &App) {
    let Some((kind, place, user, password)) = app.pending_connection.take() else {
        return;
    };
    let store = app.store.borrow();
    let saved = store.set_setting(SET_KIND, &kind).and_then(|()| {
        if kind == "webdav" {
            store
                .set_setting(SET_URL, &place)
                .and_then(|()| store.set_setting(SET_USER, &user))
        } else {
            store.set_setting(SET_FOLDER, &place)
        }
    });
    if let Err(e) = saved {
        report!("could not save the sync connection: {e}");
    }
    drop(store);
    if kind == "webdav" {
        app.sync_secret.save(&password);
    }
    ui.set_sync_password("".into());
}

/// Puts the saved connection on the settings page.
pub(crate) fn fill(ui: &AppWindow, app: &App) {
    let store = app.store.borrow();
    let get = |key| store.setting(key).ok().flatten().unwrap_or_default();
    let kind = get(SET_KIND);
    ui.set_sync_kind(kind.as_str().into());
    match kind.as_str() {
        "webdav" => {
            ui.set_sync_url(get(SET_URL).into());
            ui.set_sync_user(get(SET_USER).into());
        }
        "folder" => ui.set_sync_folder(get(SET_FOLDER).into()),
        _ => {
            if ui.get_sync_url().is_empty() {
                ui.set_sync_url(DEFAULT_WEBDAV_URL.into());
            }
        }
    }
    let last: Option<i64> = get(SET_LAST).parse().ok();
    ui.set_sync_minutes_ago(last.map_or(-1, |t| {
        i32::try_from((now() - t).max(0) / 60).unwrap_or(i32::MAX)
    }));
    ui.set_sync_available(app.db_path.is_some());
}

/// Other devices' changes came in: show them.
fn refresh_after_sync(ui: &AppWindow, app: &App) {
    refresh_card_count(ui, app);
    refresh_cards(ui, app, &ui.get_card_query());
    refresh_documents(ui, app);
    // Not under the user's eyes in the middle of a review: the badge only.
    if ui.get_page() == 1 {
        let due = app.store.borrow().due_cards(&app.scheduler, now());
        if let Ok(due) = due {
            ui.set_due_count(due.len() as i32);
        }
    } else {
        refresh_due(ui, app);
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn pick_folder() -> Option<PathBuf> {
    rfd::FileDialog::new().pick_folder()
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn pick_folder() -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_become_sentences_the_user_can_act_on() {
        let remote = |s: &str| SyncError::Remote(s.into());
        assert_eq!(error_code(&remote("401 PROPFIND"), false), "auth");
        assert_eq!(error_code(&remote("507 PUT"), false), "full");
        assert_eq!(error_code(&remote("409 MKCOL"), false), "address");
        assert_eq!(error_code(&remote("500 GET"), false), "server");
        assert_eq!(error_code(&remote("io: timed out"), false), "offline");
        assert_eq!(
            error_code(&remote("permission denied"), true),
            "folder_error"
        );
        assert_eq!(
            error_code(&SyncError::Damaged("x".into()), false),
            "damaged"
        );
    }
}
