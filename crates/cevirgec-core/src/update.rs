//! "Is there a newer version?" without the network part.
//!
//! The app asks GitHub for the list of releases (see cevirgec-ai's
//! `update`); this module decides what the answer means. All releases of the
//! 0.x series are marked pre-release, so the list is read whole instead of
//! asking GitHub for its "latest" release, which skips pre-releases.

use minisign_verify::{Error as MinisignError, PublicKey, Signature};

use crate::card::Timestamp;

/// How often the app may ask on its own: once a day is plenty for a release
/// every few weeks, and keeps requests to GitHub negligible.
pub const CHECK_EVERY_SECS: Timestamp = 24 * 60 * 60;

/// A version like "0.3.1" or "v1.2.0-rc1". Ordered the way people expect:
/// numbers compare as numbers, and a pre-release ("-rc1") comes before the
/// release it leads to.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
    /// "rc1" in "1.0.0-rc1". A release sorts after its pre-releases;
    /// `Option` would order them the other way round, hence `Pre`.
    pre: Pre,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Pre {
    // Declared first, so it sorts first.
    Some(String),
    None,
}

impl Version {
    /// Reads "1.2.3", "v1.2.3" or "1.2.3-rc1". Anything else is `None`.
    pub fn parse(text: &str) -> Option<Version> {
        let text = text.trim();
        let text = text.strip_prefix('v').unwrap_or(text);
        let (numbers, pre) = match text.split_once('-') {
            Some((n, p)) if !p.is_empty() => (n, Pre::Some(p.to_owned())),
            Some(_) => return None,
            None => (text, Pre::None),
        };
        let mut parts = numbers.split('.').map(|p| p.parse::<u32>().ok());
        let (major, minor, patch) = (parts.next()??, parts.next()??, parts.next()??);
        if parts.next().is_some() {
            return None;
        }
        Some(Version {
            major,
            minor,
            patch,
            pre,
        })
    }
}

/// One release as GitHub lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// The git tag, e.g. "v0.4.0".
    pub tag: String,
    /// The release page, to open in the browser.
    pub url: String,
    /// Drafts are visible only to maintainers; never offered.
    pub draft: bool,
}

/// The newest release that is newer than `current`, if any. Tags that are
/// not versions are skipped.
pub fn newer_release<'a>(releases: &'a [Release], current: &str) -> Option<&'a Release> {
    let current = Version::parse(current)?;
    releases
        .iter()
        .filter(|r| !r.draft)
        .filter_map(|r| Version::parse(&r.tag).map(|v| (v, r)))
        .filter(|(v, _)| *v > current)
        .max_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(_, r)| r)
}

/// True if an automatic check is due: never checked, a day has passed, or
/// the clock went backwards (a fixed clock must not stop checks forever).
pub fn check_due(last_check: Option<Timestamp>, now: Timestamp) -> bool {
    match last_check {
        None => true,
        Some(last) => now < last || now - last >= CHECK_EVERY_SECS,
    }
}

/// The project's minisign public key. Only updates signed with the matching
/// secret key, which never leaves the release workflow's secrets and the
/// maintainer's backup, are ever installed. One copy, in the repository:
/// the release workflow checks every signature against the same file.
pub const UPDATE_PUBLIC_KEY: &str = include_str!("../../../packaging/minisign.pub");

/// The Windows installer of a release, as the release workflow names it.
pub fn windows_installer_name(tag: &str) -> String {
    format!("cevirgec-{tag}-windows-x64-setup.exe")
}

/// Its signature file, published next to it.
pub fn signature_name(file_name: &str) -> String {
    format!("{file_name}.minisig")
}

/// Why a downloaded file was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    /// The signature file is not a minisign signature we accept.
    Unreadable,
    /// Signed, but with another key than ours.
    WrongKey,
    /// The file does not match its signature: changed, or damaged.
    Invalid,
    /// A genuine signature, but for another file: for instance an older
    /// installer offered under a newer name.
    WrongFile,
}

/// Checks that `file` is `expected_name` exactly as the release workflow
/// signed it. Nothing is installed unless this returns `Ok`.
///
/// Only the hashed signature format is accepted (what minisign makes by
/// default); the release workflow puts "file:<name>" in the trusted comment,
/// which is protected by the signature too.
pub fn verify_download(
    public_key: &str,
    file: &[u8],
    signature: &str,
    expected_name: &str,
) -> Result<(), VerifyError> {
    let key = PublicKey::decode(public_key).map_err(|_| VerifyError::Unreadable)?;
    let signature = Signature::decode(signature).map_err(|_| VerifyError::Unreadable)?;
    key.verify(file, &signature, false).map_err(|e| match e {
        MinisignError::UnexpectedKeyId => VerifyError::WrongKey,
        MinisignError::UnexpectedAlgorithm | MinisignError::UnsupportedAlgorithm => {
            VerifyError::Unreadable
        }
        _ => VerifyError::Invalid,
    })?;
    // Read only after the check above: until then the comment proves nothing.
    if signature.trusted_comment() != format!("file:{expected_name}") {
        return Err(VerifyError::WrongFile);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str) -> Release {
        Release {
            tag: tag.into(),
            url: format!("https://example.org/{tag}"),
            draft: false,
        }
    }

    #[test]
    fn versions_compare_as_numbers_and_pre_releases_come_first() {
        let v = |t| Version::parse(t).unwrap();
        assert!(v("0.10.0") > v("0.9.9"));
        assert!(v("v1.0.0") > v("1.0.0-rc2"));
        assert!(v("1.0.0-rc2") > v("1.0.0-rc1"));
        assert_eq!(v("v0.3.1"), v("0.3.1"));
        for bad in ["", "1.2", "1.2.3.4", "1.x.3", "1.2.3-", "latest"] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_newest_newer_release_is_offered() {
        let mut draft = release("v9.0.0");
        draft.draft = true;
        let list = [
            release("v0.3.0"),
            release("v0.4.1"),
            release("nightly"),
            release("v0.4.0"),
            draft,
        ];
        assert_eq!(newer_release(&list, "0.3.1").unwrap().tag, "v0.4.1");
        assert_eq!(newer_release(&list, "0.4.1"), None);
        assert_eq!(newer_release(&list, "not a version"), None);
    }

    #[test]
    fn checks_are_due_once_a_day() {
        let day = CHECK_EVERY_SECS;
        assert!(check_due(None, 1000));
        assert!(!check_due(Some(1000), 1000 + day - 1));
        assert!(check_due(Some(1000), 1000 + day));
        assert!(check_due(Some(1000), 10)); // clock went backwards
    }

    // --- Signatures -------------------------------------------------------
    // A throwaway key makes real minisign signatures here, in the format the
    // release workflow produces: "ED" (hashed), key id, Ed25519 over the
    // file's BLAKE2b-512, then a second signature over that signature plus
    // the trusted comment.

    use base64::{Engine, engine::general_purpose::STANDARD};
    use blake2::{Blake2b512, Digest};
    use ed25519_dalek::{Signer, SigningKey};

    const KEY_ID: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
    const NAME: &str = "cevirgec-v0.5.1-windows-x64-setup.exe";

    fn test_key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn public_key(key: &SigningKey, id: [u8; 8]) -> String {
        let mut bin = b"Ed".to_vec();
        bin.extend(id);
        bin.extend(key.verifying_key().to_bytes());
        format!("untrusted comment: test key\n{}\n", STANDARD.encode(bin))
    }

    fn sign(key: &SigningKey, id: [u8; 8], file: &[u8], comment: &str, hashed: bool) -> String {
        let signed = if hashed {
            Blake2b512::digest(file).to_vec()
        } else {
            file.to_vec()
        };
        let sig = key.sign(&signed).to_bytes();
        let mut line = if hashed {
            b"ED".to_vec()
        } else {
            b"Ed".to_vec()
        };
        line.extend(id);
        line.extend(sig);
        let mut global = sig.to_vec();
        global.extend(comment.as_bytes());
        let global = key.sign(&global).to_bytes();
        format!(
            "untrusted comment: test\n{}\ntrusted comment: {comment}\n{}\n",
            STANDARD.encode(line),
            STANDARD.encode(global)
        )
    }

    #[test]
    fn genuine_downloads_pass() {
        let key = test_key(7);
        let file = b"installer bytes";
        let sig = sign(&key, KEY_ID, file, &format!("file:{NAME}"), true);
        assert_eq!(
            verify_download(&public_key(&key, KEY_ID), file, &sig, NAME),
            Ok(())
        );
    }

    #[test]
    fn changed_files_and_other_keys_fail() {
        let key = test_key(7);
        let ours = public_key(&key, KEY_ID);
        let comment = format!("file:{NAME}");
        let sig = sign(&key, KEY_ID, b"installer bytes", &comment, true);

        // One byte changed on the way.
        let r = verify_download(&ours, b"installer bytez", &sig, NAME);
        assert_eq!(r, Err(VerifyError::Invalid));

        // Someone else's key, with its own id or pretending to have ours.
        let theirs = test_key(9);
        let other_id = [9; 8];
        let forged = sign(&theirs, other_id, b"evil", &comment, true);
        let r = verify_download(&ours, b"evil", &forged, NAME);
        assert_eq!(r, Err(VerifyError::WrongKey));
        let forged = sign(&theirs, KEY_ID, b"evil", &comment, true);
        let r = verify_download(&ours, b"evil", &forged, NAME);
        assert_eq!(r, Err(VerifyError::Invalid));
    }

    #[test]
    fn the_comment_is_protected_and_must_name_the_file() {
        let key = test_key(7);
        let ours = public_key(&key, KEY_ID);
        let file = b"old installer";
        // A genuine old installer offered as the new one.
        let old = sign(
            &key,
            KEY_ID,
            file,
            "file:cevirgec-v0.5.0-windows-x64-setup.exe",
            true,
        );
        let r = verify_download(&ours, file, &old, NAME);
        assert_eq!(r, Err(VerifyError::WrongFile));
        // Editing the comment breaks the signature.
        let edited = old.replace("v0.5.0", "v0.5.1");
        let r = verify_download(&ours, file, &edited, NAME);
        assert_eq!(r, Err(VerifyError::Invalid));
    }

    #[test]
    fn legacy_and_garbage_signatures_are_refused() {
        let key = test_key(7);
        let ours = public_key(&key, KEY_ID);
        let file = b"installer bytes";
        let legacy = sign(&key, KEY_ID, file, &format!("file:{NAME}"), false);
        let r = verify_download(&ours, file, &legacy, NAME);
        assert_eq!(r, Err(VerifyError::Unreadable));
        for garbage in ["", "not a signature", "<html>Not Found</html>"] {
            let r = verify_download(&ours, file, garbage, NAME);
            assert_eq!(r, Err(VerifyError::Unreadable));
        }
    }

    #[test]
    fn the_built_in_key_is_ours() {
        // Ed25519 ("RW..."), not minisign 2's SLH-DSA ("U0..."), which this
        // verifier cannot read.
        assert!(PublicKey::decode(UPDATE_PUBLIC_KEY).is_ok());
        assert!(UPDATE_PUBLIC_KEY.contains("9B9AC308DD37B49B"));
        assert_eq!(
            signature_name(&windows_installer_name("v0.5.1")),
            "cevirgec-v0.5.1-windows-x64-setup.exe.minisig"
        );
    }
}
