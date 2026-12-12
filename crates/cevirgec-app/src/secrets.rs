//! Where the API keys and the sync password are kept.
//!
//! In the operating system's keychain when there is one. When there is not
//! (a server without a desktop session; Android until its store is wired
//! up), a key is held in memory for this run only and **never written to
//! disk**: a key in a plain file is one backup or sync away from leaking.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::OnceLock;

const SERVICE: &str = "cevirgec";
/// The first provider's key, from before there could be several: kept
/// under its old name so that updating never loses it.
const LEGACY_AI_KEY: &str = "ai-api-key";
const SYNC_PASSWORD: &str = "sync-password";
const SYNC_KEY: &str = "sync-data-key";
/// The id the provider moved over from the old single-provider settings
/// gets; its key stays under `LEGACY_AI_KEY`.
pub const LEGACY_PROVIDER_ID: &str = "default";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyStorage {
    /// The OS keychain: survives restarts.
    Secure,
    /// Memory only: gone when the app closes.
    SessionOnly,
}

impl KeyStorage {
    pub fn code(self) -> &'static str {
        match self {
            KeyStorage::Secure => "secure",
            KeyStorage::SessionOnly => "session",
        }
    }
}

/// Whether there is a keychain: asked once per run.
fn storage() -> KeyStorage {
    static STORAGE: OnceLock<KeyStorage> = OnceLock::new();
    *STORAGE.get_or_init(|| match keyring::Entry::store_status() {
        Ok(()) => KeyStorage::Secure,
        Err(e) => {
            report!("no OS keychain ({e}); keys will be kept in memory only");
            KeyStorage::SessionOnly
        }
    })
}

thread_local! {
    /// Keys the keychain refused or could not take, by account. Only the UI
    /// thread uses secrets, and it lives as long as the app.
    static SESSION: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

/// One secret: one keychain entry. Cheap to make; holds nothing itself.
pub struct Secrets {
    account: String,
}

impl Secrets {
    /// The API key of one AI provider (see `cevirgec_ai::providers`).
    pub fn ai_key(provider_id: &str) -> Secrets {
        let account = if provider_id == LEGACY_PROVIDER_ID {
            LEGACY_AI_KEY.to_owned()
        } else {
            format!("{LEGACY_AI_KEY}:{provider_id}")
        };
        Secrets { account }
    }

    /// The password for the sync storage (a WebDAV app password).
    pub fn sync_password() -> Secrets {
        Secrets {
            account: SYNC_PASSWORD.to_owned(),
        }
    }

    /// The data key of encrypted sync (D17), as "<key id>:<hex>". Not the
    /// passphrase: that is never kept.
    pub fn sync_key() -> Secrets {
        Secrets {
            account: SYNC_KEY.to_owned(),
        }
    }

    pub fn storage(&self) -> KeyStorage {
        storage()
    }

    fn entry(&self) -> Option<keyring::Entry> {
        keyring::Entry::new(SERVICE, &self.account).ok()
    }

    /// The saved key, if any. The in-memory copy wins: it is only set when
    /// the keychain refused or is missing.
    pub fn load(&self) -> Option<String> {
        if let Some(key) = SESSION.with(|s| s.borrow().get(&self.account).cloned()) {
            return Some(key);
        }
        match storage() {
            KeyStorage::Secure => self.entry()?.get_password().ok().filter(|k| !k.is_empty()),
            KeyStorage::SessionOnly => None,
        }
    }

    /// Saves the key. If the keychain refuses (locked, user said no), it is
    /// kept for this session instead and `SessionOnly` is returned.
    pub fn save(&self, key: &str) -> KeyStorage {
        if storage() == KeyStorage::Secure {
            match self.entry().map(|e| e.set_password(key)) {
                Some(Ok(())) => {
                    SESSION.with(|s| s.borrow_mut().remove(&self.account));
                    return KeyStorage::Secure;
                }
                Some(Err(e)) => report!("keychain refused the key ({e}); keeping it in memory"),
                None => report!("keychain unavailable; keeping the key in memory"),
            }
        }
        SESSION.with(|s| s.borrow_mut().insert(self.account.clone(), key.to_owned()));
        KeyStorage::SessionOnly
    }

    /// Removes the key from wherever it is.
    pub fn forget(&self) {
        SESSION.with(|s| s.borrow_mut().remove(&self.account));
        if storage() == KeyStorage::Secure
            && let Some(entry) = self.entry()
        {
            // "No such entry" is fine: the goal is that no key remains.
            let _ = entry.delete_credential();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_provider_keeps_its_old_keychain_entry() {
        assert_eq!(Secrets::ai_key(LEGACY_PROVIDER_ID).account, "ai-api-key");
        assert_eq!(Secrets::ai_key("p2").account, "ai-api-key:p2");
        assert_ne!(Secrets::sync_password().account, "ai-api-key");
    }
}
