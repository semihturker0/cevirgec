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

/// Fetches the release list. **Blocks**: call it from a background thread.
/// The error is a short description for the log.
pub fn fetch_releases(app_version: &str) -> Result<Vec<Release>, String> {
    let mut response = agent()
        .get(RELEASES_API)
        // GitHub refuses requests without a User-Agent.
        .header("User-Agent", format!("cevirgec/{app_version}"))
        .header("Accept", "application/vnd.github+json")
        .config()
        .timeout_global(Some(TIMEOUT))
        .build()
        .call()
        .map_err(|e| e.to_string())?;
    let status = response.status().as_u16();
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    if !(200..300).contains(&status) {
        return Err(format!("GitHub answered HTTP {status}"));
    }
    parse_releases(&text)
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
}
