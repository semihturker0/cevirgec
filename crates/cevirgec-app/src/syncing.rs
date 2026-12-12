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
//!
//! Encryption (decisions.md, D17): a new connection sets it up or joins it
//! with the passphrase; a device that synced unencrypted before is invited
//! once to switch. The data key (never the passphrase) is kept in the
//! keychain; the recovery key is shown once, when encryption is set up.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use cevirgec_ai::webdav::{WebDav, status_of};
use cevirgec_core::crypto::{CryptoError, Key};
use cevirgec_core::store::Store;
use cevirgec_core::sync::{
    Encryption, FolderRemote, Remote, SyncError, has_plain, read_keys, recover, remove_plain,
    set_up_encryption, sync, unlock,
};
use slint::ComponentHandle;

use crate::refresh_due;
use crate::secrets::Secrets;
use crate::{App, AppWindow, Logic, now, refresh_card_count, refresh_cards, refresh_documents};

// Settings (never synced themselves). The password is in the keychain.
const SET_KIND: &str = "sync.kind"; // "webdav" or "folder"; absent = off
const SET_URL: &str = "sync.url";
const SET_USER: &str = "sync.user";
const SET_FOLDER: &str = "sync.folder";
const SET_LAST: &str = "sync.last";
/// "1": the user said "Not now" to encrypting an unencrypted sync.
const SET_DECLINED: &str = "sync.encrypt.declined";

/// Filled in on a fresh form: the storage most people will use (Koofr's free
/// plan includes WebDAV). Any other address can replace it.
const DEFAULT_WEBDAV_URL: &str = "https://app.koofr.net/dav/Koofr";

/// With nothing to upload, look for other devices' changes this often.
const PULL_EVERY_SECS: i64 = 5 * 60;

/// A new passphrase must be at least this long. The recovery key and
/// Argon2 do the rest; a long phrase of plain words is best.
const MIN_PASSPHRASE_CHARS: usize = 8;

/// Where to sync to; everything the sync thread needs, owned.
enum Target {
    WebDav {
        url: String,
        user: String,
        password: String,
    },
    Folder(PathBuf),
}

/// What the sync thread is asked to do before (or instead of) syncing.
enum Job {
    /// Just sync, with the key this device has, if any.
    Sync,
    /// A first sync with a new connection: join its encryption with the
    /// passphrase, or set it up if `encrypt` and there is none.
    Connect {
        encrypt: bool,
        passphrase: String,
        repeat: String,
    },
    /// The storage is encrypted and this device has no key: the passphrase.
    Unlock { passphrase: String },
    /// The passphrase is forgotten: the recovery key, and a new passphrase.
    Recover {
        recovery: String,
        passphrase: String,
        repeat: String,
    },
    /// Encrypt a sync that has been unencrypted.
    Encrypt { passphrase: String, repeat: String },
    /// Delete the unencrypted folder left from before.
    RemovePlain,
}

/// What a sync thread found, for the UI thread.
pub(crate) struct Outcome {
    /// A new data key, to keep in the keychain.
    key: Option<Encryption>,
    /// The recovery key of encryption just set up: shown once.
    recovery: Option<String>,
    /// The unencrypted folder is still on the storage.
    plain_left: bool,
}

/// The data key saved in the keychain, if any.
pub(crate) fn load_key() -> Option<Encryption> {
    let saved = Secrets::sync_key().load()?;
    let (key_id, hex) = saved.split_once(':')?;
    Some(Encryption {
        key_id: key_id.to_owned(),
        key: Key::from_hex(hex)?,
    })
}

fn save_key(app: &App, encryption: Encryption) {
    Secrets::sync_key().save(&format!(
        "{}:{}",
        encryption.key_id,
        encryption.key.to_hex()
    ));
    app.sync_key.replace(Some(encryption));
}

/// Connects the Settings → Sync callbacks and starts the timer.
pub(crate) fn wire(ui: &AppWindow, app: &Rc<App>) {
    let logic = ui.global::<Logic>();

    logic.on_connect_sync({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |kind, url, user, password, folder, encrypt, passphrase, repeat| {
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
            if encrypt && passphrase.is_empty() {
                return "need_passphrase".into();
            }
            let job = Job::Connect {
                encrypt,
                passphrase: passphrase.to_string(),
                repeat: repeat.to_string(),
            };
            start(&ui_handle, &app, target, job, true);
            "syncing".into()
        }
    });

    logic.on_unlock_sync({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |passphrase| {
            let job = Job::Unlock {
                passphrase: passphrase.to_string(),
            };
            sync_saved(&ui_handle, &app, job);
        }
    });

    logic.on_recover_sync({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |recovery, passphrase, repeat| {
            let job = Job::Recover {
                recovery: recovery.to_string(),
                passphrase: passphrase.to_string(),
                repeat: repeat.to_string(),
            };
            sync_saved(&ui_handle, &app, job);
        }
    });

    logic.on_encrypt_sync({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |passphrase, repeat| {
            let job = Job::Encrypt {
                passphrase: passphrase.to_string(),
                repeat: repeat.to_string(),
            };
            sync_saved(&ui_handle, &app, job);
        }
    });

    logic.on_decline_encryption({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || {
            if let Err(e) = app.store.borrow().set_setting(SET_DECLINED, "1") {
                report!("could not save the choice: {e}");
            }
            if let Some(ui) = ui_handle.upgrade() {
                fill(&ui, &app);
            }
        }
    });

    logic.on_remove_plain_sync({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || sync_saved(&ui_handle, &app, Job::RemovePlain)
    });

    logic.on_pick_sync_folder(|| {
        pick_folder().map_or_else(Default::default, |p| p.to_string_lossy().as_ref().into())
    });

    logic.on_sync_now({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || sync_saved(&ui_handle, &app, Job::Sync)
    });

    logic.on_disconnect_sync({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || {
            let store = app.store.borrow();
            for key in [
                SET_KIND,
                SET_URL,
                SET_USER,
                SET_FOLDER,
                SET_LAST,
                SET_DECLINED,
            ] {
                if let Err(e) = store.set_setting(key, "") {
                    report!("could not clear {key}: {e}");
                }
            }
            drop(store);
            app.sync_secret.forget();
            Secrets::sync_key().forget();
            app.sync_key.replace(None);
            if let Some(ui) = ui_handle.upgrade() {
                ui.set_sync_status("".into());
                ui.set_sync_locked(false);
                ui.set_sync_plain_left(false);
                fill(&ui, &app);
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
            let outcome = app
                .sync_outcome
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(outcome) = outcome {
                // Kept whatever the code: a key file on the storage that no
                // device holds the key of would lock everyone out.
                if let Some(key) = outcome.key {
                    save_key(&app, key);
                    ui.set_sync_locked(false);
                }
                if let Some(recovery) = outcome.recovery {
                    ui.set_sync_recovery(two_lines(&recovery).into());
                }
                ui.set_sync_plain_left(outcome.plain_left);
            }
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
                ui.set_sync_passphrase("".into());
                ui.set_sync_repeat("".into());
                ui.set_sync_recovery_input("".into());
            }
            if code == "locked" && !connecting {
                ui.set_sync_locked(true);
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
                // Locked: nothing to do until the passphrase is typed.
                if due(&timer_app) && !ui.get_sync_locked() {
                    sync_saved(&ui_handle, &timer_app, Job::Sync);
                }
            }
        },
    );
    let ui_handle = ui.as_weak();
    let start_app = app.clone();
    slint::Timer::single_shot(Duration::from_secs(3), move || {
        sync_saved(&ui_handle, &start_app, Job::Sync);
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

/// Runs `job` with the saved connection, if there is one.
fn sync_saved(ui: &slint::Weak<AppWindow>, app: &Rc<App>, job: Job) {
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
    start(ui, app, target, job, false);
}

/// Runs one job on a background thread. `connecting`: the settings are
/// saved only if this first sync works.
fn start(ui: &slint::Weak<AppWindow>, app: &Rc<App>, target: Target, job: Job, connecting: bool) {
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
    // A new connection starts without the old storage's key.
    let key = if connecting {
        None
    } else {
        app.sync_key.borrow().clone()
    };
    let (ui, slot) = (ui.clone(), app.sync_outcome.clone());
    std::thread::spawn(move || {
        let mut outcome = Outcome {
            key: None,
            recovery: None,
            plain_left: false,
        };
        let (code, received) = run(&db, &target, key, job, &mut outcome);
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui.upgrade() {
                ui.global::<Logic>()
                    .invoke_sync_finished(code.into(), connecting, received);
            }
        });
    });
}

/// The job itself, on the background thread. Returns a status code for the
/// settings page and how many changes came in; anything else it learns goes
/// into `outcome`.
fn run(
    db: &std::path::Path,
    target: &Target,
    key: Option<Encryption>,
    job: Job,
    outcome: &mut Outcome,
) -> (&'static str, i32) {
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
    let folder = matches!(target, Target::Folder(_));
    let fail = |e: SyncError| {
        report!("sync failed: {e}");
        (error_code(&e, folder), 0)
    };

    // First what the job needs; a new key replaces the one we had.
    let mut key = key;
    let remote = remote.as_ref();
    let prepared = prepare(&mut store, remote, key.as_ref(), job, outcome);
    match prepared {
        Ok(Some(code)) => return (code, 0),
        Ok(None) => {}
        Err(e) => return fail(e),
    }
    if outcome.key.is_some() {
        key.clone_from(&outcome.key);
    }

    match sync(&mut store, remote, key.as_ref()) {
        Ok(report) => {
            report!(
                "synced: {} sent, {} received, {} waiting",
                report.sent,
                report.received,
                report.waiting
            );
            // Still there: the settings page offers to delete it.
            outcome.plain_left = key.is_some() && has_plain(remote).unwrap_or(false);
            ("ok", i32::try_from(report.received).unwrap_or(i32::MAX))
        }
        Err(e) => fail(e),
    }
}

/// Does what `job` needs before the sync. `Ok(Some(code))`: stop there and
/// show `code` (a typo in the passphrase, say).
fn prepare(
    store: &mut Store,
    remote: &dyn Remote,
    key: Option<&Encryption>,
    job: Job,
    outcome: &mut Outcome,
) -> Result<Option<&'static str>, SyncError> {
    match job {
        Job::Sync => {}
        Job::Connect {
            encrypt,
            passphrase,
            repeat,
        } => match read_keys(remote)? {
            // Encrypted already (another device set it up): join.
            Some(_) if passphrase.is_empty() => return Ok(Some("storage_encrypted")),
            Some(_) => match unlock(remote, &passphrase) {
                Ok(encryption) => outcome.key = Some(encryption),
                Err(SyncError::Crypto(CryptoError::WrongSecret)) => {
                    return Ok(Some("wrong_passphrase"));
                }
                Err(e) => return Err(e),
            },
            None if encrypt => {
                if let Some(problem) = new_passphrase_problem(&passphrase, &repeat) {
                    return Ok(Some(problem));
                }
                set_up(remote, &passphrase, outcome)?;
            }
            None => {}
        },
        Job::Unlock { passphrase } => match unlock(remote, &passphrase) {
            Ok(encryption) => outcome.key = Some(encryption),
            Err(SyncError::Crypto(CryptoError::WrongSecret)) => {
                return Ok(Some("wrong_passphrase"));
            }
            Err(e) => return Err(e),
        },
        Job::Recover {
            recovery,
            passphrase,
            repeat,
        } => {
            if let Some(problem) = new_passphrase_problem(&passphrase, &repeat) {
                return Ok(Some(problem));
            }
            match recover(remote, &recovery, &passphrase) {
                Ok(encryption) => outcome.key = Some(encryption),
                Err(SyncError::Crypto(CryptoError::WrongSecret)) => {
                    return Ok(Some("wrong_recovery"));
                }
                Err(e) => return Err(e),
            }
        }
        Job::Encrypt { passphrase, repeat } => {
            if let Some(problem) = new_passphrase_problem(&passphrase, &repeat) {
                return Ok(Some(problem));
            }
            set_up(remote, &passphrase, outcome)?;
        }
        Job::RemovePlain => {
            let key = key.ok_or(SyncError::Locked)?;
            remove_plain(store, remote, key)?;
        }
    }
    Ok(None)
}

/// Sets up encryption; the key and the recovery key go into `outcome` at
/// once, so that they are kept even if the sync after it fails.
fn set_up(remote: &dyn Remote, passphrase: &str, outcome: &mut Outcome) -> Result<(), SyncError> {
    let keys = set_up_encryption(remote, passphrase)?;
    outcome.key = Some(Encryption {
        key_id: keys.file.key_id.clone(),
        key: keys.data_key.clone(),
    });
    outcome.recovery = Some(keys.recovery);
    Ok(())
}

/// The recovery key in two lines of whole groups (7 and 6), so that no
/// group is split where the panel wraps. Line breaks are ignored when it is
/// typed back.
fn two_lines(recovery: &str) -> String {
    let groups: Vec<&str> = recovery.split('-').collect();
    let (first, second) = groups.split_at(groups.len().div_ceil(2));
    format!("{}-\n{}", first.join("-"), second.join("-"))
}

/// Why a new passphrase cannot be used, if it cannot.
fn new_passphrase_problem(passphrase: &str, repeat: &str) -> Option<&'static str> {
    if passphrase.chars().count() < MIN_PASSPHRASE_CHARS {
        Some("short_passphrase")
    } else if passphrase != repeat {
        Some("mismatch")
    } else {
        None
    }
}

/// A failure, as a code the settings page turns into a sentence.
fn error_code(e: &SyncError, folder: bool) -> &'static str {
    match e {
        SyncError::Damaged(_) => "damaged",
        SyncError::Locked => "locked",
        // Two devices set up encryption at the same moment: the other one
        // won; its passphrase opens it.
        SyncError::AlreadyEncrypted => "locked",
        SyncError::Store(_) | SyncError::Crypto(_) => "failed",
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
    ui.set_sync_encrypted(app.sync_key.borrow().is_some());
    ui.set_sync_declined(!get(SET_DECLINED).is_empty());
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

    #[test]
    fn a_new_passphrase_must_be_long_enough_and_typed_twice_the_same() {
        assert_eq!(
            new_passphrase_problem("kısa", "kısa"),
            Some("short_passphrase")
        );
        assert_eq!(
            new_passphrase_problem("uzun bir parola", "uzun bir parol"),
            Some("mismatch")
        );
        assert_eq!(
            new_passphrase_problem("uzun bir parola", "uzun bir parola"),
            None
        );
        // Characters, not bytes: eight Turkish letters are enough.
        assert_eq!(new_passphrase_problem("çğıöşüçğ", "çğıöşüçğ"), None);
        assert_eq!(error_code(&SyncError::Locked, false), "locked");
        assert_eq!(two_lines("AAAA-BBBB-CCCC"), "AAAA-BBBB-\nCCCC");
    }
}
