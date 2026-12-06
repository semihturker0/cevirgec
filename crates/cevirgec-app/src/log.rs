//! Problems worth knowing about, written to stderr and to a log file.
//!
//! The Windows release has no console window, so stderr goes nowhere there.
//! The log file (next to the database) is what a user can send with a bug
//! report. It never holds secrets: callers log what went wrong, not the
//! request that carried the key.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

/// Past this size the log starts over on the next launch, so it cannot grow
/// without end.
const MAX_BYTES: u64 = 512 * 1024;

static FILE: OnceLock<Mutex<File>> = OnceLock::new();

/// Starts writing to `path` as well as stderr. Without this call (tests,
/// the snapshot tool) messages only go to stderr.
pub fn init(path: &Path) -> std::io::Result<()> {
    let too_big = std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_BYTES);
    let file = OpenOptions::new()
        .create(true)
        .append(!too_big)
        .write(true)
        .truncate(too_big)
        .open(path)?;
    let _ = FILE.set(Mutex::new(file));
    Ok(())
}

/// Writes one line. Use the `report!` macro instead of calling this.
pub fn write(args: std::fmt::Arguments<'_>) {
    eprintln!("{args}");
    if let Some(file) = FILE.get()
        && let Ok(mut file) = file.lock()
    {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        // Seconds since 1970, UTC: no date library just for the log.
        let _ = writeln!(file, "{secs} {args}");
    }
}

/// Like `eprintln!`, but also into the log file once `log::init` has run.
#[macro_export]
macro_rules! report {
    ($($arg:tt)*) => {
        $crate::log::write(format_args!($($arg)*))
    };
}
