//! End-to-end encryption for sync (decisions.md, D17). No I/O here: keys
//! and bytes in, keys and bytes out, so every rule is unit-tested.
//!
//! - A random **data key** encrypts the sync files ([`seal`], [`open`]).
//! - The user's **passphrase** (through Argon2id) and a **recovery key**
//!   each lock a copy of the data key in a [`KeyFile`], which is stored
//!   next to the sync files. Neither the passphrase nor the data key is
//!   ever stored there in the clear.
//! - Each device keeps the data key itself (in the keychain), so the
//!   passphrase is typed once per device.

use std::fmt;

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop};

const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 24;
const SALT_LEN: usize = 16;
const ID_LEN: usize = 16;

/// Argon2id cost for new key files: 64 MiB of memory, 3 passes. A tenth of
/// a second on a desktop (measured), more on a phone; every guess at the
/// passphrase costs an attacker the same. Tests use the smallest cost, or they would take minutes.
const MEMORY_KIB: u32 = if cfg!(test) { 8 } else { 64 * 1024 };
const PASSES: u32 = if cfg!(test) { 1 } else { 3 };
/// Upper limits for a key file read from the storage, which anybody with
/// access to it could have written: no device should be made to spend
/// gigabytes or minutes on it.
const MAX_MEMORY_KIB: u32 = 512 * 1024;
const MAX_PASSES: u32 = 16;
const MAX_LANES: u32 = 8;

/// A 256-bit key. Wiped from memory when dropped, never printed.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct Key([u8; KEY_LEN]);

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(<hidden>)")
    }
}

impl Key {
    /// A new random key.
    pub fn random() -> Result<Key, CryptoError> {
        let mut bytes = [0; KEY_LEN];
        fill_random(&mut bytes)?;
        Ok(Key(bytes))
    }

    /// For the keychain: hex, 64 characters.
    pub fn to_hex(&self) -> String {
        to_hex(&self.0)
    }

    pub fn from_hex(text: &str) -> Option<Key> {
        let bytes = from_hex(text.trim())?;
        Some(Key(bytes.try_into().ok()?))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CryptoError {
    /// The passphrase or recovery key does not open this key file.
    WrongSecret,
    /// Data that is damaged, was changed, or belongs somewhere else (another
    /// key, another file name).
    Damaged,
    /// A key file this version cannot use (unknown format, or costs over
    /// the limits).
    Unsupported(String),
    /// The operating system gave no random numbers.
    NoRandom,
}

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CryptoError::WrongSecret => f.write_str("wrong passphrase or recovery key"),
            CryptoError::Damaged => f.write_str("encrypted data is damaged or was changed"),
            CryptoError::Unsupported(why) => write!(f, "unsupported key file: {why}"),
            CryptoError::NoRandom => f.write_str("no random numbers from the system"),
        }
    }
}

impl std::error::Error for CryptoError {}

fn fill_random(bytes: &mut [u8]) -> Result<(), CryptoError> {
    getrandom::fill(bytes).map_err(|_| CryptoError::NoRandom)
}

/// Encrypts `plain` with `key`. `context` is not stored, but the result
/// opens only with the same one: the sync passes the file's path, so a
/// file moved to another name no longer opens.
///
/// Layout: 24-byte random nonce, then the ciphertext with its 16-byte tag.
pub fn seal(key: &Key, plain: &[u8], context: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let mut nonce = [0; NONCE_LEN];
    fill_random(&mut nonce)?;
    let cipher = XChaCha20Poly1305::new((&key.0).into());
    let sealed = cipher
        .encrypt(
            &XNonce::from(nonce),
            Payload {
                msg: plain,
                aad: context,
            },
        )
        .map_err(|_| CryptoError::Damaged)?;
    let mut out = Vec::with_capacity(NONCE_LEN + sealed.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    Ok(out)
}

/// The other way round from [`seal`].
pub fn open(key: &Key, sealed: &[u8], context: &[u8]) -> Result<Vec<u8>, CryptoError> {
    if sealed.len() < NONCE_LEN {
        return Err(CryptoError::Damaged);
    }
    let (nonce, body) = sealed.split_at(NONCE_LEN);
    let nonce = XNonce::try_from(nonce).map_err(|_| CryptoError::Damaged)?;
    let cipher = XChaCha20Poly1305::new((&key.0).into());
    cipher
        .decrypt(
            &nonce,
            Payload {
                msg: body,
                aad: context,
            },
        )
        .map_err(|_| CryptoError::Damaged)
}

/// How the passphrase is turned into a key. Stored in the key file; the
/// salt makes the same passphrase give a different key in every file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KdfParams {
    /// Always "argon2id" for now.
    pub alg: String,
    pub memory_kib: u32,
    pub passes: u32,
    pub lanes: u32,
    /// Hex.
    pub salt: String,
}

impl KdfParams {
    fn new() -> Result<KdfParams, CryptoError> {
        let mut salt = [0; SALT_LEN];
        fill_random(&mut salt)?;
        Ok(KdfParams {
            alg: "argon2id".into(),
            memory_kib: MEMORY_KIB,
            passes: PASSES,
            lanes: 1,
            salt: to_hex(&salt),
        })
    }

    /// The key for `passphrase`. Slow on purpose (see `MEMORY_KIB`).
    fn derive(&self, passphrase: &str) -> Result<Key, CryptoError> {
        let unsupported = |why: &str| CryptoError::Unsupported(why.into());
        if self.alg != "argon2id" {
            return Err(unsupported("unknown key derivation"));
        }
        if self.memory_kib > MAX_MEMORY_KIB || self.passes > MAX_PASSES || self.lanes > MAX_LANES {
            return Err(unsupported("key derivation costs too much"));
        }
        let salt = from_hex(&self.salt).ok_or_else(|| unsupported("bad salt"))?;
        let params = Params::new(self.memory_kib, self.passes, self.lanes, Some(KEY_LEN))
            .map_err(|e| unsupported(&e.to_string()))?;
        let mut key = Key([0; KEY_LEN]);
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(passphrase.as_bytes(), &salt, &mut key.0)
            .map_err(|e| unsupported(&e.to_string()))?;
        Ok(key)
    }
}

/// The key file on the storage: the data key, locked once by the passphrase
/// and once by the recovery key. Its id lets a device notice that the sync
/// was reset with a new data key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyFile {
    /// 1 for now.
    pub format: u32,
    /// Hex; the same for every key file of one data key.
    pub key_id: String,
    pub kdf: KdfParams,
    /// Hex: the data key, sealed with the passphrase's key.
    pub by_passphrase: String,
    /// Hex: the data key, sealed with the recovery key.
    pub by_recovery: String,
}

/// What setting up encryption gives: the file to store, the data key to
/// keep on this device, and the recovery key to show the user once.
pub struct NewKeys {
    pub file: KeyFile,
    pub data_key: Key,
    pub recovery: String,
}

impl KeyFile {
    /// A new data key and recovery key, locked by `passphrase`.
    pub fn create(passphrase: &str) -> Result<NewKeys, CryptoError> {
        let data_key = Key::random()?;
        let recovery_key = Key::random()?;
        let mut id = [0; ID_LEN];
        fill_random(&mut id)?;
        let key_id = to_hex(&id);
        let kdf = KdfParams::new()?;
        let file = KeyFile {
            format: 1,
            by_passphrase: to_hex(&seal(
                &kdf.derive(passphrase)?,
                &data_key.0,
                &lock_context("passphrase", &key_id),
            )?),
            by_recovery: to_hex(&seal(
                &recovery_key,
                &data_key.0,
                &lock_context("recovery", &key_id),
            )?),
            key_id,
            kdf,
        };
        Ok(NewKeys {
            file,
            data_key,
            recovery: recovery_text(&recovery_key),
        })
    }

    /// The data key, if `passphrase` is right.
    pub fn unlock(&self, passphrase: &str) -> Result<Key, CryptoError> {
        self.check_format()?;
        let key = self.kdf.derive(passphrase)?;
        self.open_copy(&key, &self.by_passphrase, "passphrase")
    }

    /// The data key, if `recovery` (as the user typed it) is right.
    pub fn recover(&self, recovery: &str) -> Result<Key, CryptoError> {
        self.check_format()?;
        let key = parse_recovery(recovery).ok_or(CryptoError::WrongSecret)?;
        self.open_copy(&key, &self.by_recovery, "recovery")
    }

    /// The next key file after a passphrase change: same data key, same
    /// recovery key, a new salt for the new passphrase.
    pub fn with_passphrase(
        &self,
        data_key: &Key,
        passphrase: &str,
    ) -> Result<KeyFile, CryptoError> {
        let kdf = KdfParams::new()?;
        Ok(KeyFile {
            by_passphrase: to_hex(&seal(
                &kdf.derive(passphrase)?,
                &data_key.0,
                &lock_context("passphrase", &self.key_id),
            )?),
            kdf,
            ..self.clone()
        })
    }

    fn check_format(&self) -> Result<(), CryptoError> {
        if self.format != 1 {
            return Err(CryptoError::Unsupported(format!(
                "key file format {}",
                self.format
            )));
        }
        Ok(())
    }

    fn open_copy(&self, key: &Key, copy: &str, which: &str) -> Result<Key, CryptoError> {
        let sealed = from_hex(copy).ok_or(CryptoError::Damaged)?;
        // A wrong passphrase and a changed file look the same to the
        // cipher; the user can only act on the first.
        let plain = open(key, &sealed, &lock_context(which, &self.key_id))
            .map_err(|_| CryptoError::WrongSecret)?;
        Ok(Key(plain.try_into().map_err(|_| CryptoError::Damaged)?))
    }
}

/// What a copy of the data key is bound to: which secret locked it, and
/// which data key it is.
fn lock_context(which: &str, key_id: &str) -> Vec<u8> {
    format!("cevirgec e1 data key, by {which}, id {key_id}").into_bytes()
}

/// Letters and digits that cannot be mistaken for each other when copied
/// by hand (Crockford's base 32: no I, L, O, U).
const RECOVERY_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// The recovery key as the user writes it down: 52 characters in groups of
/// four, e.g. "7KQ2-M0XA-...".
fn recovery_text(key: &Key) -> String {
    let mut chars = Vec::new();
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for byte in key.0 {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            chars.push(RECOVERY_ALPHABET[((buffer >> bits) & 31) as usize]);
        }
    }
    if bits > 0 {
        chars.push(RECOVERY_ALPHABET[((buffer << (5 - bits)) & 31) as usize]);
    }
    let text: Vec<String> = chars
        .chunks(4)
        .map(|group| String::from_utf8_lossy(group).into_owned())
        .collect();
    text.join("-")
}

/// The recovery key back from what the user typed: case, spaces, line breaks
/// and dashes do not matter, and O, I, L read as 0, 1, 1.
fn parse_recovery(text: &str) -> Option<Key> {
    let mut bytes = Vec::with_capacity(KEY_LEN);
    let mut buffer: u32 = 0;
    let mut bits = 0;
    let mut count = 0;
    for c in text.chars() {
        if c.is_whitespace() || c == '-' {
            continue;
        }
        let c = match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            other => other,
        };
        let value = RECOVERY_ALPHABET.iter().position(|&a| char::from(a) == c)? as u32;
        count += 1;
        buffer = (buffer << 5) | value;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
        }
    }
    // 256 bits are 52 characters, the last one carrying 1 bit and 4 zeros.
    if count != 52 || bytes.len() != KEY_LEN || buffer & ((1 << bits) - 1) != 0 {
        return None;
    }
    Some(Key(bytes.try_into().ok()?))
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_data_opens_only_with_its_key_and_context() {
        let key = Key::random().unwrap();
        let sealed = seal(&key, b"kartlar", b"e1/dev/00000001").unwrap();
        assert_eq!(open(&key, &sealed, b"e1/dev/00000001").unwrap(), b"kartlar");
        // Same bytes under another name: refused.
        assert_eq!(
            open(&key, &sealed, b"e1/dev/00000002"),
            Err(CryptoError::Damaged)
        );
        // Another key: refused.
        let other = Key::random().unwrap();
        assert_eq!(
            open(&other, &sealed, b"e1/dev/00000001"),
            Err(CryptoError::Damaged)
        );
        // One bit changed: refused.
        let mut changed = sealed.clone();
        *changed.last_mut().unwrap() ^= 1;
        assert_eq!(
            open(&key, &changed, b"e1/dev/00000001"),
            Err(CryptoError::Damaged)
        );
        assert_eq!(open(&key, b"short", b""), Err(CryptoError::Damaged));
        // A fresh nonce each time: the same text never looks the same.
        assert_ne!(
            seal(&key, b"x", b"").unwrap(),
            seal(&key, b"x", b"").unwrap()
        );
    }

    #[test]
    fn the_passphrase_and_the_recovery_key_both_open_the_data_key() {
        let new = KeyFile::create("doğru at pil zımba").unwrap();
        let file = new.file;

        assert_eq!(file.unlock("doğru at pil zımba").unwrap(), new.data_key);
        assert_eq!(file.unlock("yanlış"), Err(CryptoError::WrongSecret));
        assert_eq!(file.recover(&new.recovery).unwrap(), new.data_key);
        // Typed sloppily: lower case, no dashes, O for 0.
        let sloppy = new
            .recovery
            .to_lowercase()
            .replacen('-', "\n", 1)
            .replace('-', " ")
            .replace('0', "o");
        assert_eq!(file.recover(&sloppy).unwrap(), new.data_key);
        assert_eq!(file.recover("7KQ2-M0XA"), Err(CryptoError::WrongSecret));
    }

    #[test]
    fn a_new_passphrase_keeps_the_data_key_and_the_recovery_key() {
        let new = KeyFile::create("eski").unwrap();
        let file = new.file;
        let changed = file.with_passphrase(&new.data_key, "yeni").unwrap();
        assert_eq!(changed.key_id, file.key_id);
        assert_ne!(changed.kdf.salt, file.kdf.salt);
        assert_eq!(changed.unlock("yeni").unwrap(), new.data_key);
        assert_eq!(changed.unlock("eski"), Err(CryptoError::WrongSecret));
        assert_eq!(changed.recover(&new.recovery).unwrap(), new.data_key);
    }

    #[test]
    fn a_copied_lock_from_another_key_file_does_not_open() {
        // Both files are for the same passphrase, but the locked copy is
        // bound to its key id.
        let a = KeyFile::create("aynı").unwrap();
        let b = KeyFile::create("aynı").unwrap();
        let mut mixed = b.file;
        mixed.by_recovery = a.file.by_recovery.clone();
        assert_eq!(mixed.recover(&a.recovery), Err(CryptoError::WrongSecret));
    }

    #[test]
    fn key_files_over_the_limits_are_refused_before_any_work() {
        let new = KeyFile::create("p").unwrap();
        let mut file = new.file;
        file.kdf.memory_kib = 4 * 1024 * 1024; // 4 GiB
        assert!(matches!(file.unlock("p"), Err(CryptoError::Unsupported(_))));
        file.kdf.memory_kib = 8;
        file.format = 2;
        assert!(matches!(file.unlock("p"), Err(CryptoError::Unsupported(_))));
    }

    #[test]
    fn recovery_keys_round_trip_and_reject_typos() {
        let key = Key::random().unwrap();
        let text = recovery_text(&key);
        assert_eq!(text.len(), 52 + 12);
        assert_eq!(parse_recovery(&text), Some(key.clone()));
        // One character off is caught by the length or the cipher; a
        // character outside the alphabet right away.
        assert_eq!(parse_recovery(&format!("U{}", &text[1..])), None);
        assert_eq!(parse_recovery(&text[..text.len() - 1]), None);
    }

    /// The real cost, timed: `cargo test -p cevirgec-core real_passphrase -- --ignored --nocapture`.
    #[test]
    #[ignore = "slow on purpose"]
    fn the_real_passphrase_cost_is_timed() {
        let params = KdfParams {
            memory_kib: 64 * 1024,
            passes: 3,
            ..KdfParams::new().unwrap()
        };
        let started = std::time::Instant::now();
        params.derive("parola").unwrap();
        eprintln!("argon2id 64 MiB x3: {:?}", started.elapsed());
    }

    #[test]
    fn keys_go_through_the_keychain_as_hex_and_never_print() {
        let key = Key::random().unwrap();
        assert_eq!(Key::from_hex(&key.to_hex()), Some(key.clone()));
        assert_eq!(Key::from_hex("zz"), None);
        assert_eq!(format!("{key:?}"), "Key(<hidden>)");
    }
}
