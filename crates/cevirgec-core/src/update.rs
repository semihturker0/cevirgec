//! "Is there a newer version?" without the network part.
//!
//! The app asks GitHub for the list of releases (see cevirgec-ai's
//! `update`); this module decides what the answer means. All releases of the
//! 0.x series are marked pre-release, so the list is read whole instead of
//! asking GitHub for its "latest" release, which skips pre-releases.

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
}
