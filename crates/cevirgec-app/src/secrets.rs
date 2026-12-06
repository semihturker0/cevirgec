//! Where the API key is kept.
//!
//! In the operating system's keychain when there is one. When there is not
//! (a server without a desktop session; Android until its store is wired
//! up), the key is held in memory for this run only and **never written to
//! disk**: a key in a plain file is one backup or sync away from leaking.

use std::cell::RefCell;

const SERVICE: &str = "cevirgec";
const ACCOUNT: &str = "ai-api-key";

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

pub struct Secrets {
    storage: KeyStorage,
    /// The key when there is no keychain.
    session_key: RefCell<Option<String>>,
}

impl Secrets {
    /// Checks once whether a keychain is available.
    pub fn new() -> Secrets {
        let storage = match keyring::Entry::store_status() {
            Ok(()) => KeyStorage::Secure,
            Err(e) => {
                eprintln!("no OS keychain ({e}); the API key will be kept in memory only");
                KeyStorage::SessionOnly
            }
        };
        Secrets {
            storage,
            session_key: RefCell::new(None),
        }
    }

    pub fn storage(&self) -> KeyStorage {
        self.storage
    }

    fn entry() -> Option<keyring::Entry> {
        keyring::Entry::new(SERVICE, ACCOUNT).ok()
    }

    /// The saved key, if any. The in-memory copy wins: it is only set when
    /// the keychain refused or is missing.
    pub fn load(&self) -> Option<String> {
        if let Some(key) = self.session_key.borrow().clone() {
            return Some(key);
        }
        match self.storage {
            KeyStorage::Secure => Self::entry()?.get_password().ok().filter(|k| !k.is_empty()),
            KeyStorage::SessionOnly => None,
        }
    }

    /// Saves the key. If the keychain refuses (locked, user said no), it is
    /// kept for this session instead and `SessionOnly` is returned.
    pub fn save(&self, key: &str) -> KeyStorage {
        if self.storage == KeyStorage::Secure {
            match Self::entry().map(|e| e.set_password(key)) {
                Some(Ok(())) => {
                    *self.session_key.borrow_mut() = None;
                    return KeyStorage::Secure;
                }
                Some(Err(e)) => eprintln!("keychain refused the key ({e}); keeping it in memory"),
                None => eprintln!("keychain unavailable; keeping the key in memory"),
            }
        }
        *self.session_key.borrow_mut() = Some(key.to_owned());
        KeyStorage::SessionOnly
    }

    /// Removes the key from wherever it is.
    pub fn forget(&self) {
        *self.session_key.borrow_mut() = None;
        if self.storage == KeyStorage::Secure
            && let Some(entry) = Self::entry()
        {
            // "No such entry" is fine: the goal is that no key remains.
            let _ = entry.delete_credential();
        }
    }
}
