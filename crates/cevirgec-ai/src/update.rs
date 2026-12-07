//! Asks GitHub which releases exist, for the "new version" notice.
//!
//! One GET to the public API, without an account or anything about the user:
//! GitHub sees the IP address and the User-Agent ("cevirgec/0.3.1"), as for
//! any web request. The app only calls this when the user has agreed to it.

use std::io::Read;
use std::time::Duration;

use cevirgec_core::update::Release;
use serde::Deserialize;

use crate::client::agent;

/// The project's releases, newest first. Twenty reach back far enough.
pub const RELEASES_API: &str =
    "https://api.github.com/repos/semihturker0/cevirgec/releases?per_page=20";

/// Release pages the app is willing to open in the browser.
pub const RELEASES_PAGE: &str = "https://github.com/semihturker0/cevirgec/releases/";

/// A check runs in the background; if GitHub is slow, try again tomorrow.
const TIMEOUT: Duration = Duration::from_secs(15);

/// Where a release's files are downloaded from. GitHub answers with a
/// redirect to its file storage, which the client follows.
pub const DOWNLOADS: &str = "https://github.com/semihturker0/cevirgec/releases/download/";

/// Far above the installer's ~15 MB; a server sending more is refused.
const MAX_DOWNLOAD: u64 = 100 * 1024 * 1024;

/// Slow connections may take a while for 15 MB; a stalled one gives up.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
}

/// Why the release list could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// GitHub refused: too many requests from this IP address (its limit
    /// without an account is 60 an hour, shared by everyone behind the
    /// same address). Not a connection problem.
    Limited,
    /// Offline, timed out, or an unexpected answer; a description for the log.
    Failed(String),
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FetchError::Limited => write!(f, "GitHub's request limit reached"),
            FetchError::Failed(e) => write!(f, "{e}"),
        }
    }
}

/// GitHub answers 403 (with x-ratelimit-remaining: 0) or 429 when the
/// limit is reached.
fn status_error(status: u16) -> FetchError {
    match status {
        403 | 429 => FetchError::Limited,
        _ => FetchError::Failed(format!("GitHub answered HTTP {status}")),
    }
}

/// Fetches the release list. **Blocks**: call it from a background thread.
pub fn fetch_releases(app_version: &str) -> Result<Vec<Release>, FetchError> {
    let mut response = agent()
        .get(RELEASES_API)
        // GitHub refuses requests without a User-Agent.
        .header("User-Agent", format!("cevirgec/{app_version}"))
        .header("Accept", "application/vnd.github+json")
        .config()
        .timeout_global(Some(TIMEOUT))
        .build()
        .call()
        .map_err(|e| FetchError::Failed(e.to_string()))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(status_error(status));
    }
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|e| FetchError::Failed(e.to_string()))?;
    parse_releases(&text).map_err(FetchError::Failed)
}

/// Downloads one file of one of the project's releases, e.g. tag "v0.5.1"
/// and name "cevirgec-v0.5.1-windows-x64-setup.exe". **Blocks**: call it
/// from a background thread. `progress(bytes so far, total if known)` is
/// called as the file comes in. The bytes are not trusted: check them with
/// `cevirgec_core::update::verify_download` before using them.
pub fn download_release_file(
    tag: &str,
    name: &str,
    app_version: &str,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<Vec<u8>, String> {
    let url = release_file_url(tag, name).ok_or("not a release file name")?;
    let mut response = agent()
        .get(&url)
        .header("User-Agent", format!("cevirgec/{app_version}"))
        .config()
        .timeout_global(Some(DOWNLOAD_TIMEOUT))
        .build()
        .call()
        .map_err(|e| e.to_string())?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(format!("GitHub answered HTTP {status}"));
    }
    let total = response.body().content_length();
    if total.is_some_and(|t| t > MAX_DOWNLOAD) {
        return Err("file too large".into());
    }
    let mut reader = response
        .body_mut()
        .with_config()
        .limit(MAX_DOWNLOAD)
        .reader();
    let mut bytes = Vec::with_capacity(total.unwrap_or(0) as usize);
    let mut chunk = vec![0; 64 * 1024];
    loop {
        let n = reader.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
        progress(bytes.len() as u64, total);
    }
    Ok(bytes)
}

/// The download address of a release file, if tag and name are plain names
/// (letters, digits, ".", "-", "_"): nothing in them can point elsewhere.
fn release_file_url(tag: &str, name: &str) -> Option<String> {
    let plain = |s: &str| {
        !s.is_empty()
            && !s.starts_with('.')
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    };
    (plain(tag) && plain(name)).then(|| format!("{DOWNLOADS}{tag}/{name}"))
}

fn parse_releases(json: &str) -> Result<Vec<Release>, String> {
    let list: Vec<GitHubRelease> = serde_json::from_str(json).map_err(|e| e.to_string())?;
    Ok(list
        .into_iter()
        .map(|r| Release {
            tag: r.tag_name,
            url: r.html_url,
            draft: r.draft,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_github_release_lists() {
        // Trimmed from a real answer: unknown fields are ignored.
        let json = r#"[
            {"tag_name": "v0.3.1", "html_url": "https://github.com/semihturker0/cevirgec/releases/tag/v0.3.1",
             "draft": false, "prerelease": true, "assets": []},
            {"tag_name": "v0.3.0", "html_url": "https://github.com/semihturker0/cevirgec/releases/tag/v0.3.0"}
        ]"#;
        let list = parse_releases(json).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].tag, "v0.3.1");
        assert!(list[0].url.starts_with(RELEASES_PAGE));
        assert!(!list[1].draft);
        assert!(parse_releases(r#"{"message": "API rate limit exceeded"}"#).is_err());
    }

    #[test]
    fn the_request_limit_is_told_apart() {
        assert_eq!(status_error(403), FetchError::Limited);
        assert_eq!(status_error(429), FetchError::Limited);
        assert!(matches!(status_error(500), FetchError::Failed(_)));
        assert!(matches!(status_error(404), FetchError::Failed(_)));
    }

    #[test]
    fn downloads_come_only_from_our_releases() {
        assert_eq!(
            release_file_url("v0.5.1", "cevirgec-v0.5.1-windows-x64-setup.exe").as_deref(),
            Some(
                "https://github.com/semihturker0/cevirgec/releases/download/v0.5.1/cevirgec-v0.5.1-windows-x64-setup.exe"
            )
        );
        for (tag, name) in [
            ("..", "x.exe"),
            ("v1/../../evil", "x.exe"),
            ("v1", "../x.exe"),
            ("v1", "x.exe?y=1"),
            ("v1", "x.exe#"),
            ("v1", "@evil.example/x"),
            ("", "x.exe"),
            ("v1", ""),
        ] {
            assert_eq!(release_file_url(tag, name), None, "{tag} {name}");
        }
    }

    /// Talks to GitHub: run by hand with `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn downloads_a_real_release_file() {
        let name = "cevirgec-v0.4.1-linux-x64.tar.gz";
        let mut calls = 0;
        let bytes = download_release_file("v0.4.1", name, "test", |_, total| {
            calls += 1;
            assert!(total.is_some());
        })
        .unwrap();
        assert_eq!(bytes.len(), 17_290_704);
        assert!(calls > 1);
        assert!(download_release_file("v0.4.1", "missing.exe", "test", |_, _| {}).is_err());
    }

    /// The real thing: a published installer and its signature pass the
    /// check the app runs before installing. Talks to GitHub; run by hand
    /// with `cargo test -- --ignored` after a release.
    #[test]
    #[ignore]
    fn a_published_installer_passes_the_apps_check() {
        use cevirgec_core::update::{
            UPDATE_PUBLIC_KEY, VerifyError, signature_name, verify_download, windows_installer_name,
        };
        let tag = "v0.5.0";
        let name = windows_installer_name(tag);
        let file = download_release_file(tag, &name, "test", |_, _| {}).unwrap();
        let sig = download_release_file(tag, &signature_name(&name), "test", |_, _| {}).unwrap();
        let sig = String::from_utf8(sig).unwrap();
        assert_eq!(
            verify_download(UPDATE_PUBLIC_KEY, &file, &sig, &name),
            Ok(())
        );
        // The same genuine file under another release's name is refused.
        let other = windows_installer_name("v0.5.1");
        assert_eq!(
            verify_download(UPDATE_PUBLIC_KEY, &file, &sig, &other),
            Err(VerifyError::WrongFile)
        );
    }
}
