//! Sync through storage the user already has (decisions.md, D6, D16, D17).
//!
//! The sync folder holds one folder per device, and each device only ever
//! adds new files to its own:
//!
//! ```text
//! cevirgec-sync/e1/keys/00000001.json             the locked data key
//! cevirgec-sync/e1/<device id>/00000001.bin       encrypted (D17)
//! cevirgec-sync/v1/<device id>/00000001.jsonl.gz  unencrypted (older)
//! ```
//!
//! A file is a gzipped list of events (`store::Event`), one JSON object a
//! line; in `e1` it is then encrypted with the data key (`crypto::seal`),
//! bound to its own path. Files are never changed once written, so two
//! devices never write the same file and there are no conflicts at the file
//! level.
//!
//! A sync uploads this device's new events as the next file, then applies
//! every other device's files it has not applied yet. The store remembers,
//! per device, the last file applied; applying a file twice changes nothing,
//! so a sync cut short is simply run again.
//!
//! Switching to encryption ([`set_up_encryption`], then [`sync`] with the
//! key on every device, then [`remove_plain`]) uploads everything again
//! encrypted and deletes the unencrypted copy.
//!
//! [`Remote`] is the storage: a local folder ([`FolderRemote`]) here, WebDAV
//! in cevirgec-ai.

use std::fmt;
use std::io::{Read, Write};
use std::path::PathBuf;

use crate::crypto::{CryptoError, Key, KeyFile, NewKeys, open, seal};
use crate::store::{Event, Store, StoreError, parse_event};

/// The folder of the unencrypted format (version 1).
pub const ROOT: &str = "cevirgec-sync/v1";

/// The folder of the encrypted format (D17).
pub const E1_ROOT: &str = "cevirgec-sync/e1";

/// Where the key files are: numbered, the highest is current.
const KEYS: &str = "cevirgec-sync/e1/keys";

/// The setting that says which data key this device has uploaded all its
/// data with ("e1:<key id>"). Another key id (the sync was set up again)
/// means everything goes up again.
const SET_FORMAT: &str = "sync.format";

/// Events per file: small enough to upload quickly on a slow connection.
const EVENTS_PER_FILE: usize = 500;

/// A file larger than this is refused: a text is at most a few MB.
pub const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;

/// Storage that can hold the sync folder. Paths use "/" and are relative to
/// the storage's base (e.g. "cevirgec-sync/v1/<device>/00000001.jsonl.gz").
pub trait Remote {
    /// Names directly inside `dir` (files and folders, without the path).
    /// A folder that does not exist yet is empty, not an error.
    fn list(&self, dir: &str) -> Result<Vec<String>, String>;
    /// A whole file.
    fn read(&self, path: &str) -> Result<Vec<u8>, String>;
    /// Writes a new file; `dir` exists. Must not leave a half-written file
    /// under its final name, and must not replace a file already there.
    fn write(&self, path: &str, bytes: &[u8]) -> Result<(), String>;
    /// Makes `dir` and its parents; fine if they exist.
    fn make_dir(&self, dir: &str) -> Result<(), String>;
    /// Deletes a folder and everything in it; fine if it is not there.
    fn remove_dir(&self, dir: &str) -> Result<(), String>;
}

/// The data key a device syncs with, and the id of the key file it came
/// from: a different id on the storage means the sync was set up again.
#[derive(Debug, Clone)]
pub struct Encryption {
    pub key_id: String,
    pub key: Key,
}

/// What a sync did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SyncReport {
    /// This device's events uploaded.
    pub sent: usize,
    /// Other devices' events applied.
    pub received: usize,
    /// Changes still waiting for a card or text that has not arrived.
    pub waiting: usize,
}

#[derive(Debug)]
pub enum SyncError {
    /// The storage refused or could not be reached.
    Remote(String),
    /// The local database failed.
    Store(StoreError),
    /// A file in the sync folder could not be read (not gzip, too large,
    /// does not decrypt). That device is skipped until the file is fixed;
    /// nothing is lost.
    Damaged(String),
    /// The storage is encrypted and this device has no key for it, or an
    /// old one (the sync was set up again): ask for the passphrase.
    Locked,
    /// Encryption is already set up on this storage: unlock it instead.
    AlreadyEncrypted,
    /// Setting up or opening the keys failed.
    Crypto(CryptoError),
}

impl fmt::Display for SyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SyncError::Remote(e) => write!(f, "sync storage: {e}"),
            SyncError::Store(e) => write!(f, "{e}"),
            SyncError::Damaged(file) => write!(f, "damaged sync file: {file}"),
            SyncError::Locked => f.write_str("the sync storage is encrypted: passphrase needed"),
            SyncError::AlreadyEncrypted => f.write_str("encryption is already set up there"),
            SyncError::Crypto(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for SyncError {}

impl From<StoreError> for SyncError {
    fn from(e: StoreError) -> Self {
        SyncError::Store(e)
    }
}

impl From<CryptoError> for SyncError {
    fn from(e: CryptoError) -> Self {
        SyncError::Crypto(e)
    }
}

/// How one format names and packs its files.
enum Format<'a> {
    Plain,
    Encrypted(&'a Key),
}

impl Format<'_> {
    fn root(&self) -> &'static str {
        match self {
            Format::Plain => ROOT,
            Format::Encrypted(_) => E1_ROOT,
        }
    }

    fn extension(&self) -> &'static str {
        match self {
            Format::Plain => ".jsonl.gz",
            Format::Encrypted(_) => ".bin",
        }
    }

    /// The setting holding the last file applied from `device`.
    fn seen_key(&self, device: &str) -> String {
        match self {
            Format::Plain => format!("sync.seen.{device}"),
            Format::Encrypted(_) => format!("sync.e1.seen.{device}"),
        }
    }

    /// "00000012.jsonl.gz" → 12. Anything else (temporary files, the other
    /// format, files a sync service adds) → None, and is left alone.
    fn file_number(&self, name: &str) -> Option<u64> {
        number_before(name, self.extension())
    }

    fn file_name(&self, number: u64) -> String {
        format!("{number:08}{}", self.extension())
    }

    fn pack(&self, events: &[&Event], path: &str) -> Result<Vec<u8>, SyncError> {
        let gz = encode(events);
        match self {
            Format::Plain => Ok(gz),
            Format::Encrypted(key) => Ok(seal(key, &gz, path.as_bytes())?),
        }
    }

    fn unpack(&self, bytes: &[u8], path: &str) -> Option<Vec<Event>> {
        match self {
            Format::Plain => decode(bytes),
            Format::Encrypted(key) => decode(&open(key, bytes, path.as_bytes()).ok()?),
        }
    }
}

fn number_before(name: &str, extension: &str) -> Option<u64> {
    let digits = name.strip_suffix(extension)?;
    if digits.len() != 8 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// A device folder's name is a UUID: letters, digits and "-" only.
fn is_device(name: &str) -> bool {
    name.len() == 36 && name.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

/// The current key file, if encryption is set up on this storage.
pub fn read_keys(remote: &dyn Remote) -> Result<Option<KeyFile>, SyncError> {
    let Some(number) = remote
        .list(KEYS)
        .map_err(SyncError::Remote)?
        .iter()
        .filter_map(|n| number_before(n, ".json"))
        .max()
    else {
        return Ok(None);
    };
    let path = format!("{KEYS}/{number:08}.json");
    let bytes = remote.read(&path).map_err(SyncError::Remote)?;
    let file = serde_json::from_slice(&bytes).map_err(|_| SyncError::Damaged(path))?;
    Ok(Some(file))
}

/// Adds `file` as the next key file. Refused by the storage if another
/// device wrote that number first: nothing is written over.
fn write_keys(remote: &dyn Remote, file: &KeyFile) -> Result<(), SyncError> {
    let next = remote
        .list(KEYS)
        .map_err(SyncError::Remote)?
        .iter()
        .filter_map(|n| number_before(n, ".json"))
        .max()
        .unwrap_or(0)
        + 1;
    let json = serde_json::to_vec_pretty(file).expect("key files always serialise");
    remote.make_dir(KEYS).map_err(SyncError::Remote)?;
    remote
        .write(&format!("{KEYS}/{next:08}.json"), &json)
        .map_err(SyncError::Remote)
}

/// Sets up encryption on a storage that has none: a new data key, locked by
/// `passphrase` and a recovery key. Then [`sync`] with the returned key.
/// The recovery key is to be shown to the user, once.
pub fn set_up_encryption(remote: &dyn Remote, passphrase: &str) -> Result<NewKeys, SyncError> {
    if read_keys(remote)?.is_some() {
        return Err(SyncError::AlreadyEncrypted);
    }
    let keys = KeyFile::create(passphrase)?;
    write_keys(remote, &keys.file)?;
    Ok(keys)
}

/// The data key, from the passphrase, for a device joining an encrypted
/// storage.
pub fn unlock(remote: &dyn Remote, passphrase: &str) -> Result<Encryption, SyncError> {
    let file = read_keys(remote)?.ok_or(SyncError::Locked)?;
    Ok(Encryption {
        key: file.unlock(passphrase)?,
        key_id: file.key_id,
    })
}

/// The data key from the recovery key, and a new passphrase set with it.
pub fn recover(
    remote: &dyn Remote,
    recovery: &str,
    new_passphrase: &str,
) -> Result<Encryption, SyncError> {
    let file = read_keys(remote)?.ok_or(SyncError::Locked)?;
    let key = file.recover(recovery)?;
    write_keys(remote, &file.with_passphrase(&key, new_passphrase)?)?;
    Ok(Encryption {
        key,
        key_id: file.key_id,
    })
}

/// A new passphrase, for a device that has the key. Other devices keep
/// syncing: their key does not change.
pub fn change_passphrase(
    remote: &dyn Remote,
    encryption: &Encryption,
    new_passphrase: &str,
) -> Result<(), SyncError> {
    let file = read_keys(remote)?.ok_or(SyncError::Locked)?;
    if file.key_id != encryption.key_id {
        return Err(SyncError::Locked);
    }
    write_keys(
        remote,
        &file.with_passphrase(&encryption.key, new_passphrase)?,
    )
}

/// Whether the unencrypted folder is still on the storage (any device's).
pub fn has_plain(remote: &dyn Remote) -> Result<bool, SyncError> {
    Ok(remote
        .list(ROOT)
        .map_err(SyncError::Remote)?
        .iter()
        .any(|d| is_device(d.trim_end_matches('/'))))
}

/// One sync: upload, then download. Blocks while it talks to the storage.
///
/// `encryption: None` syncs unencrypted, unless the storage is encrypted:
/// then [`SyncError::Locked`], so that no device writes in the clear once
/// encryption is set up. With a key, a device that synced unencrypted before
/// switches first: it reads the unencrypted files once more and uploads
/// everything it has again, encrypted.
pub fn sync(
    store: &mut Store,
    remote: &dyn Remote,
    encryption: Option<&Encryption>,
) -> Result<SyncReport, SyncError> {
    let keys = read_keys(remote)?;
    let Some(encryption) = encryption else {
        if keys.is_some() {
            return Err(SyncError::Locked);
        }
        return run(store, remote, &Format::Plain);
    };
    if keys.is_none_or(|k| k.key_id != encryption.key_id) {
        return Err(SyncError::Locked);
    }
    let switched = format!("e1:{}", encryption.key_id);
    if store.setting(SET_FORMAT)?.as_deref() != Some(switched.as_str()) {
        // What other devices wrote unencrypted, before it is deleted.
        download(store, remote, &Format::Plain)?;
        store.refill_outbox()?;
        store.set_setting(SET_FORMAT, &switched)?;
    }
    run(store, remote, &Format::Encrypted(&encryption.key))
}

/// Deletes the unencrypted folder, once this device syncs encrypted. Reads
/// it one last time first: what another device wrote there since is
/// uploaded again, encrypted, before the folder goes.
pub fn remove_plain(
    store: &mut Store,
    remote: &dyn Remote,
    encryption: &Encryption,
) -> Result<(), SyncError> {
    // Only once switched: otherwise this device's own data may exist
    // nowhere but in the folder about to go.
    sync(store, remote, Some(encryption))?;
    let late = download(store, remote, &Format::Plain)?;
    if late.received > 0 {
        store.refill_outbox()?;
        sync(store, remote, Some(encryption))?;
    }
    remote.remove_dir(ROOT).map_err(SyncError::Remote)
}

fn run(store: &mut Store, remote: &dyn Remote, format: &Format) -> Result<SyncReport, SyncError> {
    let sent = upload(store, remote, format)?;
    let mut report = download(store, remote, format)?;
    report.sent = sent;
    Ok(report)
}

/// Sends this device's new events as numbered files; returns how many.
fn upload(store: &mut Store, remote: &dyn Remote, format: &Format) -> Result<usize, SyncError> {
    let me = store.device_id()?;
    let mine = format!("{}/{me}", format.root());
    remote.make_dir(&mine).map_err(SyncError::Remote)?;
    // The next number comes from what is in the folder, so a file is never
    // written over, even if this device's settings were restored from an
    // old backup.
    let mut next = remote
        .list(&mine)
        .map_err(SyncError::Remote)?
        .iter()
        .filter_map(|n| format.file_number(n))
        .max()
        .unwrap_or(0)
        + 1;
    let mut sent = 0;
    loop {
        let pending = store.pending_events(EVENTS_PER_FILE)?;
        let Some((last_seq, _)) = pending.last() else {
            break;
        };
        let last_seq = *last_seq;
        let events: Vec<&Event> = pending.iter().map(|(_, e)| e).collect();
        let path = format!("{mine}/{}", format.file_name(next));
        remote
            .write(&path, &format.pack(&events, &path)?)
            .map_err(SyncError::Remote)?;
        // Only now: if the upload failed, the events stay in the outbox.
        store.mark_sent(last_seq)?;
        sent += events.len();
        next += 1;
    }
    Ok(sent)
}

/// Applies other devices' files not applied yet: device by device, file by
/// file, in order.
fn download(
    store: &mut Store,
    remote: &dyn Remote,
    format: &Format,
) -> Result<SyncReport, SyncError> {
    let me = store.device_id()?;
    let root = format.root();
    let mut report = SyncReport::default();
    let mut damaged = None;
    for device in remote.list(root).map_err(SyncError::Remote)? {
        let device = device.trim_end_matches('/');
        if device == me || !is_device(device) {
            continue;
        }
        let seen: u64 = store
            .setting(&format.seen_key(device))?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let mut numbers: Vec<u64> = remote
            .list(&format!("{root}/{device}"))
            .map_err(SyncError::Remote)?
            .iter()
            .filter_map(|n| format.file_number(n))
            .filter(|n| *n > seen)
            .collect();
        numbers.sort_unstable();
        for number in numbers {
            let path = format!("{root}/{device}/{}", format.file_name(number));
            let bytes = remote.read(&path).map_err(SyncError::Remote)?;
            let Some(events) = format.unpack(&bytes, &path) else {
                // Keep going with the other devices; report it at the end.
                damaged = Some(path);
                break;
            };
            let applied = store.apply_events(&events)?;
            report.received += events.len();
            report.waiting = applied.parked;
            store.set_setting(&format.seen_key(device), &number.to_string())?;
        }
    }
    match damaged {
        Some(path) => Err(SyncError::Damaged(path)),
        None => Ok(report),
    }
}

/// Events → one gzipped JSON-lines file.
fn encode(events: &[&Event]) -> Vec<u8> {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    for event in events {
        let line = serde_json::to_string(event).expect("events always serialise");
        // Writing to a Vec cannot fail.
        let _ = gz.write_all(line.as_bytes());
        let _ = gz.write_all(b"\n");
    }
    gz.finish().unwrap_or_default()
}

/// A file → its events. Lines of a kind this version does not know are
/// skipped. `None` if the file is not gzip or too large.
fn decode(bytes: &[u8]) -> Option<Vec<Event>> {
    if bytes.len() > MAX_FILE_BYTES {
        return None;
    }
    let mut text = String::new();
    flate2::read::GzDecoder::new(bytes)
        .take(MAX_FILE_BYTES as u64 + 1)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() > MAX_FILE_BYTES {
        return None;
    }
    Some(text.lines().filter_map(parse_event).collect())
}

/// A folder on this computer, for Syncthing, Dropbox, a USB stick, or a
/// network share.
pub struct FolderRemote {
    base: PathBuf,
}

impl FolderRemote {
    pub fn new(base: impl Into<PathBuf>) -> Self {
        FolderRemote { base: base.into() }
    }

    fn path(&self, relative: &str) -> PathBuf {
        relative
            .split('/')
            .filter(|p| !p.is_empty())
            .fold(self.base.clone(), |path, part| path.join(part))
    }
}

impl Remote for FolderRemote {
    fn list(&self, dir: &str) -> Result<Vec<String>, String> {
        match std::fs::read_dir(self.path(dir)) {
            Ok(entries) => Ok(entries
                .filter_map(|e| e.ok())
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e.to_string()),
        }
    }

    fn read(&self, path: &str) -> Result<Vec<u8>, String> {
        std::fs::read(self.path(path)).map_err(|e| e.to_string())
    }

    fn write(&self, path: &str, bytes: &[u8]) -> Result<(), String> {
        // Written under a temporary name, then renamed: a sync tool or
        // another device never sees half a file under the final name.
        let target = self.path(path);
        let temp = target.with_extension("part");
        std::fs::write(&temp, bytes).map_err(|e| e.to_string())?;
        std::fs::rename(&temp, &target).map_err(|e| e.to_string())
    }

    fn make_dir(&self, dir: &str) -> Result<(), String> {
        std::fs::create_dir_all(self.path(dir)).map_err(|e| e.to_string())
    }

    fn remove_dir(&self, dir: &str) -> Result<(), String> {
        match std::fs::remove_dir_all(self.path(dir)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::{NewCard, Timestamp};
    use crate::review::Rating;
    use crate::store::AddOutcome;
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    const NOW: Timestamp = 1_796_500_000;

    /// Storage in memory, counting writes.
    #[derive(Default)]
    struct MemoryRemote {
        files: RefCell<BTreeMap<String, Vec<u8>>>,
        fail_writes: std::cell::Cell<bool>,
    }

    impl Remote for MemoryRemote {
        fn list(&self, dir: &str) -> Result<Vec<String>, String> {
            let prefix = format!("{dir}/");
            let mut names: Vec<String> = self
                .files
                .borrow()
                .keys()
                .filter_map(|k| k.strip_prefix(&prefix))
                .map(|rest| rest.split('/').next().unwrap_or_default().to_owned())
                .collect();
            names.dedup();
            Ok(names)
        }
        fn read(&self, path: &str) -> Result<Vec<u8>, String> {
            self.files
                .borrow()
                .get(path)
                .cloned()
                .ok_or_else(|| "not found".into())
        }
        fn write(&self, path: &str, bytes: &[u8]) -> Result<(), String> {
            if self.fail_writes.get() {
                return Err("offline".into());
            }
            let mut files = self.files.borrow_mut();
            assert!(!files.contains_key(path), "{path} written twice");
            files.insert(path.to_owned(), bytes.to_vec());
            Ok(())
        }
        fn make_dir(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn remove_dir(&self, dir: &str) -> Result<(), String> {
            let prefix = format!("{dir}/");
            self.files
                .borrow_mut()
                .retain(|k, _| !k.starts_with(&prefix));
            Ok(())
        }
    }

    fn add(store: &mut Store, term: &str, at: Timestamp) -> String {
        let new = NewCard {
            term: term.into(),
            lemma: term.into(),
            meaning: "anlam".into(),
            context: "s".into(),
            source_lang: "en".into(),
            target_lang: "tr".into(),
        };
        match store.add_card(&new, at).unwrap() {
            AddOutcome::Created(c) => c.id,
            other => panic!("{other:?}"),
        }
    }

    fn lemmas(store: &Store) -> Vec<String> {
        let mut l: Vec<String> = store
            .list_cards()
            .unwrap()
            .into_iter()
            .map(|c| c.lemma)
            .collect();
        l.sort();
        l
    }

    #[test]
    fn three_devices_end_up_with_the_same_cards() {
        let remote = MemoryRemote::default();
        let mut a = Store::open_in_memory().unwrap();
        let mut b = Store::open_in_memory().unwrap();
        let mut c = Store::open_in_memory().unwrap();
        let id = add(&mut a, "consensus", NOW);
        add(&mut b, "quorum", NOW + 1);

        sync(&mut a, &remote, None).unwrap();
        sync(&mut b, &remote, None).unwrap();
        b.add_review(&id, Rating::Good, NOW + 60).unwrap();
        sync(&mut b, &remote, None).unwrap();
        // C starts from nothing; A catches up last.
        let report = sync(&mut c, &remote, None).unwrap();
        assert_eq!(report.waiting, 0);
        sync(&mut a, &remote, None).unwrap();

        for store in [&a, &b, &c] {
            assert_eq!(lemmas(store), ["consensus", "quorum"]);
            assert_eq!(store.reviews_for(&id).unwrap().len(), 1);
        }
    }

    #[test]
    fn syncing_again_sends_and_applies_nothing_new() {
        let remote = MemoryRemote::default();
        let mut a = Store::open_in_memory().unwrap();
        let mut b = Store::open_in_memory().unwrap();
        add(&mut a, "consensus", NOW);
        assert_eq!(sync(&mut a, &remote, None).unwrap().sent, 1);
        assert_eq!(sync(&mut b, &remote, None).unwrap().received, 1);
        let quiet = SyncReport::default();
        assert_eq!(sync(&mut a, &remote, None).unwrap(), quiet);
        assert_eq!(sync(&mut b, &remote, None).unwrap(), quiet);
    }

    #[test]
    fn many_changes_go_in_several_files() {
        let remote = MemoryRemote::default();
        let mut a = Store::open_in_memory().unwrap();
        for i in 0..1200 {
            add(&mut a, &format!("w{i}"), NOW + i);
        }
        assert_eq!(sync(&mut a, &remote, None).unwrap().sent, 1200);
        let me = a.device_id().unwrap();
        assert_eq!(remote.list(&format!("{ROOT}/{me}")).unwrap().len(), 3);

        let mut b = Store::open_in_memory().unwrap();
        assert_eq!(sync(&mut b, &remote, None).unwrap().received, 1200);
        assert_eq!(b.list_cards().unwrap().len(), 1200);
    }

    #[test]
    fn a_failed_upload_keeps_the_changes_for_next_time() {
        let remote = MemoryRemote::default();
        let mut a = Store::open_in_memory().unwrap();
        add(&mut a, "consensus", NOW);
        remote.fail_writes.set(true);
        assert!(matches!(
            sync(&mut a, &remote, None),
            Err(SyncError::Remote(_))
        ));
        remote.fail_writes.set(false);
        assert_eq!(sync(&mut a, &remote, None).unwrap().sent, 1);
    }

    #[test]
    fn a_damaged_file_stops_that_device_without_losing_anything() {
        let remote = MemoryRemote::default();
        let mut a = Store::open_in_memory().unwrap();
        add(&mut a, "consensus", NOW);
        sync(&mut a, &remote, None).unwrap();
        let me = a.device_id().unwrap();
        let path = format!("{ROOT}/{me}/00000001.jsonl.gz");
        let good = remote
            .files
            .borrow_mut()
            .insert(path.clone(), b"garbage".to_vec())
            .unwrap();

        let mut b = Store::open_in_memory().unwrap();
        assert!(matches!(sync(&mut b, &remote, None), Err(SyncError::Damaged(p)) if p == path));
        assert!(b.list_cards().unwrap().is_empty());
        // Once the file is whole again, the next sync picks it up.
        remote.files.borrow_mut().insert(path, good);
        sync(&mut b, &remote, None).unwrap();
        assert_eq!(lemmas(&b), ["consensus"]);
    }

    #[test]
    fn other_files_in_the_folder_are_left_alone() {
        let file_number = |name| Format::Plain.file_number(name);
        assert_eq!(file_number("00000012.jsonl.gz"), Some(12));
        assert_eq!(
            Format::Encrypted(&Key::random().unwrap()).file_number("00000012.bin"),
            Some(12)
        );
        for name in [
            "00000012.jsonl.gz.part",
            "12.jsonl.gz",
            "00000012.jsonl.gz.enc",
            ".syncthing.00000012.jsonl.gz.tmp",
            "desktop.ini",
            "0000001x.jsonl.gz",
        ] {
            assert_eq!(file_number(name), None, "{name}");
        }
        assert!(is_device("0193f1d2-7c4e-7a1b-9c3d-2e4f5a6b7c8d"));
        assert!(!is_device(".stfolder"));
        assert!(!is_device("../../etc"));
    }

    #[test]
    fn a_shared_folder_works_like_any_storage() {
        let dir = std::env::temp_dir().join(format!("cevirgec-sync-test-{}", uuid::Uuid::now_v7()));
        let remote = FolderRemote::new(&dir);
        let mut a = Store::open_in_memory().unwrap();
        let mut b = Store::open_in_memory().unwrap();
        add(&mut a, "consensus", NOW);
        add(&mut b, "quorum", NOW);
        sync(&mut a, &remote, None).unwrap();
        sync(&mut b, &remote, None).unwrap();
        sync(&mut a, &remote, None).unwrap();
        assert_eq!(lemmas(&a), lemmas(&b));
        assert_eq!(lemmas(&a), ["consensus", "quorum"]);
        // No temporary files left behind.
        let me = a.device_id().unwrap();
        let names = remote.list(&format!("{ROOT}/{me}")).unwrap();
        assert_eq!(names, ["00000001.jsonl.gz"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Every file under `dir`, as stored.
    fn files_under(remote: &MemoryRemote, dir: &str) -> Vec<(String, Vec<u8>)> {
        remote
            .files
            .borrow()
            .iter()
            .filter(|(k, _)| k.starts_with(&format!("{dir}/")))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    #[test]
    fn switching_to_encryption_keeps_everything_and_leaves_nothing_readable() {
        let remote = MemoryRemote::default();
        let mut a = Store::open_in_memory().unwrap();
        let mut b = Store::open_in_memory().unwrap();
        add(&mut a, "consensus", NOW);
        add(&mut b, "quorum", NOW + 1);
        sync(&mut a, &remote, None).unwrap();
        sync(&mut b, &remote, None).unwrap();

        // A switches: B's unencrypted sync stops at once.
        let keys = set_up_encryption(&remote, "uzun bir parola").unwrap();
        let a_key = Encryption {
            key_id: keys.file.key_id.clone(),
            key: keys.data_key.clone(),
        };
        add(&mut a, "leader", NOW + 2);
        sync(&mut a, &remote, Some(&a_key)).unwrap();
        assert!(matches!(
            sync(&mut b, &remote, None),
            Err(SyncError::Locked)
        ));
        assert!(matches!(
            unlock(&remote, "yanlış"),
            Err(SyncError::Crypto(CryptoError::WrongSecret))
        ));

        // B joins with the passphrase and sends all it has again.
        let b_key = unlock(&remote, "uzun bir parola").unwrap();
        let report = sync(&mut b, &remote, Some(&b_key)).unwrap();
        assert!(report.sent >= 2, "{report:?}");
        sync(&mut a, &remote, Some(&a_key)).unwrap();
        assert!(has_plain(&remote).unwrap());
        remove_plain(&mut a, &remote, &a_key).unwrap();
        assert!(!has_plain(&remote).unwrap());
        assert!(files_under(&remote, ROOT).is_empty());

        // A new device needs only the encrypted copy.
        let mut c = Store::open_in_memory().unwrap();
        let c_key = unlock(&remote, "uzun bir parola").unwrap();
        sync(&mut c, &remote, Some(&c_key)).unwrap();
        for store in [&a, &b, &c] {
            assert_eq!(lemmas(store), ["consensus", "leader", "quorum"]);
        }

        // Nothing on the storage says what the cards are.
        for (path, bytes) in files_under(&remote, E1_ROOT) {
            for word in [&b"consensus"[..], b"quorum", b"leader", b"anlam"] {
                assert!(!bytes.windows(word.len()).any(|w| w == word), "{path}");
            }
            // Not even a gzip header: the whole file is ciphertext.
            if path.ends_with(".bin") {
                assert_ne!(&bytes[..2], &[0x1f, 0x8b], "{path}");
            }
        }
    }

    #[test]
    fn a_late_unencrypted_change_is_carried_over_before_the_folder_goes() {
        let remote = MemoryRemote::default();
        let mut a = Store::open_in_memory().unwrap();
        let mut old = Store::open_in_memory().unwrap();
        add(&mut a, "consensus", NOW);
        sync(&mut a, &remote, None).unwrap();
        let keys = set_up_encryption(&remote, "parola").unwrap();
        let a_key = Encryption {
            key_id: keys.file.key_id,
            key: keys.data_key,
        };
        sync(&mut a, &remote, Some(&a_key)).unwrap();

        // A device on an older version knows nothing of `e1` and keeps
        // writing unencrypted.
        add(&mut old, "straggler", NOW + 5);
        run(&mut old, &remote, &Format::Plain).unwrap();

        remove_plain(&mut a, &remote, &a_key).unwrap();
        let mut c = Store::open_in_memory().unwrap();
        let c_key = unlock(&remote, "parola").unwrap();
        sync(&mut c, &remote, Some(&c_key)).unwrap();
        assert_eq!(lemmas(&c), ["consensus", "straggler"]);
    }

    #[test]
    fn an_encrypted_file_under_another_name_is_damaged() {
        let remote = MemoryRemote::default();
        let mut a = Store::open_in_memory().unwrap();
        let keys = set_up_encryption(&remote, "parola").unwrap();
        let key = Encryption {
            key_id: keys.file.key_id,
            key: keys.data_key,
        };
        add(&mut a, "consensus", NOW);
        sync(&mut a, &remote, Some(&key)).unwrap();
        // Someone with access to the storage replays file 1 as file 2.
        let me = a.device_id().unwrap();
        let first = remote
            .read(&format!("{E1_ROOT}/{me}/00000001.bin"))
            .unwrap();
        let replay = format!("{E1_ROOT}/{me}/00000002.bin");
        remote.write(&replay, &first).unwrap();

        let mut b = Store::open_in_memory().unwrap();
        assert!(matches!(
            sync(&mut b, &remote, Some(&key)),
            Err(SyncError::Damaged(p)) if p == replay
        ));
        // File 1 was applied; the replay was not.
        assert_eq!(lemmas(&b), ["consensus"]);
    }

    #[test]
    fn passphrases_change_and_the_recovery_key_sets_a_new_one() {
        let remote = MemoryRemote::default();
        let keys = set_up_encryption(&remote, "birinci").unwrap();
        assert!(matches!(
            set_up_encryption(&remote, "ikinci"),
            Err(SyncError::AlreadyEncrypted)
        ));
        let key = unlock(&remote, "birinci").unwrap();
        change_passphrase(&remote, &key, "ikinci").unwrap();
        assert!(unlock(&remote, "birinci").is_err());
        assert_eq!(unlock(&remote, "ikinci").unwrap().key, keys.data_key);

        // Forgotten: the recovery key sets a third one.
        let recovered = recover(&remote, &keys.recovery, "üçüncü").unwrap();
        assert_eq!(recovered.key, keys.data_key);
        assert!(unlock(&remote, "ikinci").is_err());
        assert!(unlock(&remote, "üçüncü").is_ok());
        assert!(recover(&remote, "0000-0000", "x").is_err());
        // Three key files, none written over.
        assert_eq!(remote.list(KEYS).unwrap().len(), 3);
    }

    #[test]
    fn a_sync_set_up_again_asks_for_the_passphrase_and_uploads_again() {
        let remote = MemoryRemote::default();
        let mut a = Store::open_in_memory().unwrap();
        add(&mut a, "consensus", NOW);
        let first = set_up_encryption(&remote, "eski").unwrap();
        let old_key = Encryption {
            key_id: first.file.key_id,
            key: first.data_key,
        };
        sync(&mut a, &remote, Some(&old_key)).unwrap();

        // The encrypted folder is deleted and set up again elsewhere.
        remote.remove_dir(E1_ROOT).unwrap();
        set_up_encryption(&remote, "yeni").unwrap();
        assert!(matches!(
            sync(&mut a, &remote, Some(&old_key)),
            Err(SyncError::Locked)
        ));
        let new_key = unlock(&remote, "yeni").unwrap();
        let report = sync(&mut a, &remote, Some(&new_key)).unwrap();
        assert_eq!(report.sent, 1, "everything again under the new key");
    }
}
