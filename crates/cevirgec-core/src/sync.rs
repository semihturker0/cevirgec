//! Sync through storage the user already has (decisions.md, D6).
//!
//! The sync folder holds one folder per device, and each device only ever
//! adds new files to its own:
//!
//! ```text
//! cevirgec-sync/v1/<device id>/00000001.jsonl.gz
//!                              00000002.jsonl.gz
//! ```
//!
//! A file is a gzipped list of events (`store::Event`), one JSON object a
//! line. Files are never changed once written, so two devices never write
//! the same file and there are no conflicts at the file level. `v1` is the
//! format: an encrypted format will use other names, which this version
//! leaves alone.
//!
//! A sync uploads this device's new events as the next file, then applies
//! every other device's files it has not applied yet. The store remembers,
//! per device, the last file applied; applying a file twice changes nothing,
//! so a sync cut short is simply run again.
//!
//! [`Remote`] is the storage: a local folder ([`FolderRemote`]) here, WebDAV
//! in cevirgec-ai.

use std::fmt;
use std::io::{Read, Write};
use std::path::PathBuf;

use crate::store::{Event, Store, StoreError, parse_event};

/// The folder in the storage that holds everything (format version 1).
pub const ROOT: &str = "cevirgec-sync/v1";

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
    /// under its final name.
    fn write(&self, path: &str, bytes: &[u8]) -> Result<(), String>;
    /// Makes `dir` and its parents; fine if they exist.
    fn make_dir(&self, dir: &str) -> Result<(), String>;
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
    /// A file in the sync folder could not be read (not gzip, too large).
    /// That device is skipped until the file is fixed; nothing is lost.
    Damaged(String),
}

impl fmt::Display for SyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SyncError::Remote(e) => write!(f, "sync storage: {e}"),
            SyncError::Store(e) => write!(f, "{e}"),
            SyncError::Damaged(file) => write!(f, "damaged sync file: {file}"),
        }
    }
}

impl std::error::Error for SyncError {}

impl From<StoreError> for SyncError {
    fn from(e: StoreError) -> Self {
        SyncError::Store(e)
    }
}

/// The setting holding the last file applied from `device`.
fn seen_key(device: &str) -> String {
    format!("sync.seen.{device}")
}

/// "00000012.jsonl.gz" → 12. Anything else (temporary files, a future
/// encrypted format, files a sync service adds) → None, and is left alone.
fn file_number(name: &str) -> Option<u64> {
    let digits = name.strip_suffix(".jsonl.gz")?;
    if digits.len() != 8 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

fn file_name(number: u64) -> String {
    format!("{number:08}.jsonl.gz")
}

/// A device folder's name is a UUID: letters, digits and "-" only.
fn is_device(name: &str) -> bool {
    name.len() == 36 && name.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

/// One sync: upload, then download. Blocks while it talks to the storage.
pub fn sync(store: &mut Store, remote: &dyn Remote) -> Result<SyncReport, SyncError> {
    let me = store.device_id()?;
    let mine = format!("{ROOT}/{me}");
    remote.make_dir(&mine).map_err(SyncError::Remote)?;
    let mut report = SyncReport::default();

    // Upload. The next number comes from what is in the folder, so a
    // file is never written over, even if this device's settings were
    // restored from an old backup.
    let mut next = remote
        .list(&mine)
        .map_err(SyncError::Remote)?
        .iter()
        .filter_map(|n| file_number(n))
        .max()
        .unwrap_or(0)
        + 1;
    loop {
        let pending = store.pending_events(EVENTS_PER_FILE)?;
        let Some((last_seq, _)) = pending.last() else {
            break;
        };
        let last_seq = *last_seq;
        let events: Vec<&Event> = pending.iter().map(|(_, e)| e).collect();
        remote
            .write(&format!("{mine}/{}", file_name(next)), &encode(&events))
            .map_err(SyncError::Remote)?;
        // Only now: if the upload failed, the events stay in the outbox.
        store.mark_sent(last_seq)?;
        report.sent += events.len();
        next += 1;
    }

    // Download, device by device, file by file, in order.
    let mut damaged = None;
    for device in remote.list(ROOT).map_err(SyncError::Remote)? {
        let device = device.trim_end_matches('/');
        if device == me || !is_device(device) {
            continue;
        }
        let seen: u64 = store
            .setting(&seen_key(device))?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let mut numbers: Vec<u64> = remote
            .list(&format!("{ROOT}/{device}"))
            .map_err(SyncError::Remote)?
            .iter()
            .filter_map(|n| file_number(n))
            .filter(|n| *n > seen)
            .collect();
        numbers.sort_unstable();
        for number in numbers {
            let path = format!("{ROOT}/{device}/{}", file_name(number));
            let bytes = remote.read(&path).map_err(SyncError::Remote)?;
            let Some(events) = decode(&bytes) else {
                // Keep going with the other devices; report it at the end.
                damaged = Some(path);
                break;
            };
            let applied = store.apply_events(&events)?;
            report.received += events.len();
            report.waiting = applied.parked;
            store.set_setting(&seen_key(device), &number.to_string())?;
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

        sync(&mut a, &remote).unwrap();
        sync(&mut b, &remote).unwrap();
        b.add_review(&id, Rating::Good, NOW + 60).unwrap();
        sync(&mut b, &remote).unwrap();
        // C starts from nothing; A catches up last.
        let report = sync(&mut c, &remote).unwrap();
        assert_eq!(report.waiting, 0);
        sync(&mut a, &remote).unwrap();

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
        assert_eq!(sync(&mut a, &remote).unwrap().sent, 1);
        assert_eq!(sync(&mut b, &remote).unwrap().received, 1);
        let quiet = SyncReport::default();
        assert_eq!(sync(&mut a, &remote).unwrap(), quiet);
        assert_eq!(sync(&mut b, &remote).unwrap(), quiet);
    }

    #[test]
    fn many_changes_go_in_several_files() {
        let remote = MemoryRemote::default();
        let mut a = Store::open_in_memory().unwrap();
        for i in 0..1200 {
            add(&mut a, &format!("w{i}"), NOW + i);
        }
        assert_eq!(sync(&mut a, &remote).unwrap().sent, 1200);
        let me = a.device_id().unwrap();
        assert_eq!(remote.list(&format!("{ROOT}/{me}")).unwrap().len(), 3);

        let mut b = Store::open_in_memory().unwrap();
        assert_eq!(sync(&mut b, &remote).unwrap().received, 1200);
        assert_eq!(b.list_cards().unwrap().len(), 1200);
    }

    #[test]
    fn a_failed_upload_keeps_the_changes_for_next_time() {
        let remote = MemoryRemote::default();
        let mut a = Store::open_in_memory().unwrap();
        add(&mut a, "consensus", NOW);
        remote.fail_writes.set(true);
        assert!(matches!(sync(&mut a, &remote), Err(SyncError::Remote(_))));
        remote.fail_writes.set(false);
        assert_eq!(sync(&mut a, &remote).unwrap().sent, 1);
    }

    #[test]
    fn a_damaged_file_stops_that_device_without_losing_anything() {
        let remote = MemoryRemote::default();
        let mut a = Store::open_in_memory().unwrap();
        add(&mut a, "consensus", NOW);
        sync(&mut a, &remote).unwrap();
        let me = a.device_id().unwrap();
        let path = format!("{ROOT}/{me}/00000001.jsonl.gz");
        let good = remote
            .files
            .borrow_mut()
            .insert(path.clone(), b"garbage".to_vec())
            .unwrap();

        let mut b = Store::open_in_memory().unwrap();
        assert!(matches!(sync(&mut b, &remote), Err(SyncError::Damaged(p)) if p == path));
        assert!(b.list_cards().unwrap().is_empty());
        // Once the file is whole again, the next sync picks it up.
        remote.files.borrow_mut().insert(path, good);
        sync(&mut b, &remote).unwrap();
        assert_eq!(lemmas(&b), ["consensus"]);
    }

    #[test]
    fn other_files_in_the_folder_are_left_alone() {
        assert_eq!(file_number("00000012.jsonl.gz"), Some(12));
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
        sync(&mut a, &remote).unwrap();
        sync(&mut b, &remote).unwrap();
        sync(&mut a, &remote).unwrap();
        assert_eq!(lemmas(&a), lemmas(&b));
        assert_eq!(lemmas(&a), ["consensus", "quorum"]);
        // No temporary files left behind.
        let me = a.device_id().unwrap();
        let names = remote.list(&format!("{ROOT}/{me}")).unwrap();
        assert_eq!(names, ["00000001.jsonl.gz"]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
