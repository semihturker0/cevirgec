//! Asks GitHub which releases exist, for the "new version" notice.
//!
//! One GET to the public API, without an account or anything about the user:
//! GitHub sees the IP address and the User-Agent ("cevirgec/0.3.1"), as for
//! any web request. The app only calls this when the user has agreed to it.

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
}
