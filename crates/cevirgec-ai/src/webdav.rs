//! WebDAV storage for sync (Koofr, Nextcloud, ownCloud and others).
//!
//! Implements `cevirgec_core::sync::Remote` with five requests: PROPFIND
//! (list a folder), GET, PUT, MKCOL and DELETE (only to remove the old
//! unencrypted folder, D17). Sign-in is HTTP Basic with the
//! user name and an app password, so the connection must be HTTPS (or a
//! server on this computer).

use std::io::Read;
use std::sync::OnceLock;
use std::time::Duration;

use cevirgec_core::sync::{MAX_FILE_BYTES, Remote};
use ureq::Agent;
use ureq::http;

use crate::client::tls_config;
use crate::{UrlProblem, check_base_url};

/// A file of a few MB on a slow connection; a stalled request gives up.
const TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Asks only for what listing needs: each entry's name and whether it is a
/// folder.
const PROPFIND_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/></d:prop></d:propfind>"#;

/// The WebDAV client: its own connection pool, longer time limits than an
/// AI request, and the extra methods WebDAV needs.
fn agent() -> &'static Agent {
    static AGENT: OnceLock<Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        Agent::config_builder()
            .tls_config(tls_config())
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .allow_non_standard_methods(true)
            .build()
            .into()
    })
}

/// A WebDAV folder to sync through, e.g.
/// `https://app.koofr.net/dav/Koofr` with a Koofr app password.
pub struct WebDav {
    /// Without a trailing "/".
    base: String,
    /// "Basic ...", built once.
    authorization: String,
}

impl WebDav {
    /// Checks the address: HTTPS, or HTTP to this computer only (the
    /// password would otherwise travel in the clear).
    pub fn new(url: &str, user: &str, password: &str) -> Result<WebDav, UrlProblem> {
        check_base_url(url, true)?;
        use base64::Engine;
        let credentials =
            base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
        Ok(WebDav {
            base: url.trim().trim_end_matches('/').to_owned(),
            authorization: format!("Basic {credentials}"),
        })
    }

    /// The address of a path below the base, each part percent-encoded.
    fn url(&self, path: &str) -> String {
        let mut url = self.base.clone();
        for part in path.split('/').filter(|p| !p.is_empty()) {
            url.push('/');
            url.push_str(&percent_encode(part));
        }
        // A folder's address ends with "/" (some servers redirect otherwise).
        if path.ends_with('/') {
            url.push('/');
        }
        url
    }

    fn send(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Vec<u8>,
    ) -> Result<http::Response<ureq::Body>, String> {
        let mut request = http::Request::builder()
            .method(method)
            .uri(self.url(path))
            .header("Authorization", &self.authorization)
            .header(
                "User-Agent",
                concat!("cevirgec/", env!("CARGO_PKG_VERSION")),
            );
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.body(body).map_err(|e| e.to_string())?;
        agent().run(request).map_err(|e| e.to_string())
    }
}

/// A short description of a refused request. The first word is the status,
/// which the app turns into a sentence (see `status_of`).
fn refused(method: &str, status: u16) -> String {
    format!("{status} {method}")
}

/// The HTTP status at the start of an error from this module, if any.
pub fn status_of(error: &str) -> Option<u16> {
    error.split(' ').next()?.parse().ok()
}

impl Remote for WebDav {
    fn list(&self, dir: &str) -> Result<Vec<String>, String> {
        let mut response = self.send(
            "PROPFIND",
            dir,
            &[("Depth", "1"), ("Content-Type", "application/xml")],
            PROPFIND_BODY.as_bytes().to_vec(),
        )?;
        match response.status().as_u16() {
            207 => {}
            404 => return Ok(Vec::new()),
            status => return Err(refused("PROPFIND", status)),
        }
        let xml = response
            .body_mut()
            .with_config()
            .limit(8 * 1024 * 1024)
            .read_to_string()
            .map_err(|e| e.to_string())?;
        let own = url_path(&self.url(dir));
        Ok(hrefs(&xml)
            .into_iter()
            .filter_map(|href| {
                let path = url_path(&href);
                // The folder itself is listed too.
                if path.trim_end_matches('/') == own.trim_end_matches('/') {
                    return None;
                }
                let name = path.trim_end_matches('/').rsplit('/').next()?;
                (!name.is_empty()).then(|| percent_decode(name))
            })
            .collect())
    }

    fn read(&self, path: &str) -> Result<Vec<u8>, String> {
        let mut response = self.send("GET", path, &[], Vec::new())?;
        let status = response.status().as_u16();
        if status != 200 {
            return Err(refused("GET", status));
        }
        let mut bytes = Vec::new();
        response
            .body_mut()
            .with_config()
            .limit(MAX_FILE_BYTES as u64)
            .reader()
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        Ok(bytes)
    }

    fn write(&self, path: &str, bytes: &[u8]) -> Result<(), String> {
        // "If-None-Match: *": never replace a file that is already there.
        let response = self.send(
            "PUT",
            path,
            &[
                ("If-None-Match", "*"),
                ("Content-Type", "application/octet-stream"),
            ],
            bytes.to_vec(),
        )?;
        match response.status().as_u16() {
            200 | 201 | 204 => Ok(()),
            status => Err(refused("PUT", status)),
        }
    }

    fn make_dir(&self, dir: &str) -> Result<(), String> {
        // One level at a time: MKCOL makes a single folder. 405 means it
        // is already there.
        let mut path = String::new();
        for part in dir.split('/').filter(|p| !p.is_empty()) {
            path.push('/');
            path.push_str(part);
            let response = self.send("MKCOL", &path, &[], Vec::new())?;
            match response.status().as_u16() {
                200 | 201 | 405 => {}
                status => return Err(refused("MKCOL", status)),
            }
        }
        Ok(())
    }

    fn remove_dir(&self, dir: &str) -> Result<(), String> {
        // DELETE on a folder removes everything in it. 207 would mean some
        // of it could not be removed: an error, so the user is told.
        let path = format!("{}/", dir.trim_end_matches('/'));
        let response = self.send("DELETE", &path, &[], Vec::new())?;
        match response.status().as_u16() {
            200 | 202 | 204 | 404 => Ok(()),
            status => Err(refused("DELETE", status)),
        }
    }
}

/// The text of every `href` element, whatever its namespace prefix
/// (`<D:href>`, `<d:href>`, `<href>`), with XML entities decoded.
fn hrefs(xml: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find('<') {
        rest = &rest[start + 1..];
        let end = rest.find('>').unwrap_or(rest.len());
        let tag = &rest[..end];
        let name = tag.split_whitespace().next().unwrap_or_default();
        let local = name.rsplit(':').next().unwrap_or_default();
        if !name.starts_with('/') && local.eq_ignore_ascii_case("href") && !tag.ends_with('/') {
            let text_start = (end + 1).min(rest.len());
            let text = &rest[text_start..];
            let text_end = text.find('<').unwrap_or(text.len());
            found.push(xml_unescape(text[..text_end].trim()));
        }
        rest = &rest[end.min(rest.len())..];
    }
    found
}

fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// "https://host/a/b" or "/a/b" → "/a/b", still percent-encoded.
fn url_path(url: &str) -> String {
    match url.split_once("://") {
        Some((_, rest)) => rest.find('/').map_or("/".into(), |i| rest[i..].to_owned()),
        None => url.to_owned(),
    }
}

/// Everything but unreserved characters is escaped; "/" too, since this
/// encodes one path segment.
fn percent_encode(segment: &str) -> String {
    let mut out = String::new();
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn percent_decode(text: &str) -> String {
    let hex = |b: u8| (b as char).to_digit(16);
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        // Bytes, not string slices: a "%" before "ç" must not cut a
        // character in half.
        if bytes[i] == b'%'
            && let (Some(hi), Some(lo)) = (
                bytes.get(i + 1).and_then(|b| hex(*b)),
                bytes.get(i + 2).and_then(|b| hex(*b)),
            )
        {
            out.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hrefs_with_any_prefix_or_none() {
        let apache = r#"<?xml version="1.0"?><D:multistatus xmlns:D="DAV:">
            <D:response><D:href>/dav/Koofr/cevirgec-sync/v1/</D:href></D:response>
            <D:response><D:href>/dav/Koofr/cevirgec-sync/v1/0193f1d2-7c4e-7a1b-9c3d-2e4f5a6b7c8d/</D:href></D:response>
            </D:multistatus>"#;
        assert_eq!(hrefs(apache).len(), 2);
        let nextcloud = r#"<d:multistatus xmlns:d="DAV:"><d:response>
            <d:href>/remote.php/dav/files/u/a%20b.jsonl.gz</d:href>
            <d:propstat><d:prop><d:resourcetype/></d:prop></d:propstat></d:response></d:multistatus>"#;
        assert_eq!(hrefs(nextcloud), ["/remote.php/dav/files/u/a%20b.jsonl.gz"]);
        let plain = r#"<multistatus xmlns="DAV:"><response>
            <href>https://dav.example.org/x/y?a=1&amp;b=2</href></response></multistatus>"#;
        assert_eq!(hrefs(plain), ["https://dav.example.org/x/y?a=1&b=2"]);
        // Not an href: <hrefs>, a closing tag, an empty element.
        assert!(hrefs("<d:hrefs>x</d:hrefs></d:href><d:href/>").is_empty());
    }

    #[test]
    fn paths_and_names_round_trip() {
        assert_eq!(url_path("https://h.example/a/b/"), "/a/b/");
        assert_eq!(url_path("https://h.example"), "/");
        assert_eq!(url_path("/a/b"), "/a/b");
        assert_eq!(percent_encode("a b/ç"), "a%20b%2F%C3%A7");
        assert_eq!(percent_decode("a%20b%2F%C3%A7"), "a b/ç");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("%çx"), "%çx");
        assert_eq!(percent_decode("a%2"), "a%2");
        let dav = WebDav::new("https://app.koofr.net/dav/Koofr/", "u", "p").unwrap();
        assert_eq!(
            dav.url("cevirgec-sync/v1/x y"),
            "https://app.koofr.net/dav/Koofr/cevirgec-sync/v1/x%20y"
        );
    }

    #[test]
    fn passwords_only_travel_encrypted() {
        assert!(WebDav::new("http://dav.example.org/", "u", "p").is_err());
        assert!(WebDav::new("http://127.0.0.1:8080/dav", "u", "p").is_ok());
        assert!(WebDav::new("https://dav.example.org/", "u", "p").is_ok());
        assert!(WebDav::new("ftp://dav.example.org/", "u", "p").is_err());
        assert_eq!(status_of("401 PROPFIND"), Some(401));
        assert_eq!(status_of("connection refused"), None);
    }
}
