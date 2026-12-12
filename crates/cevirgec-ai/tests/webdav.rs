//! Sync through a real HTTP connection: a small WebDAV server in this test
//! (enough of PROPFIND, GET, PUT and MKCOL), shaped like Koofr's
//! (`/dav/Koofr/...`), and two devices syncing through it.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use cevirgec_ai::webdav::{WebDav, status_of};
use cevirgec_core::card::NewCard;
use cevirgec_core::store::{AddOutcome, Store};
use cevirgec_core::sync::{Remote, SyncError, remove_plain, set_up_encryption, sync, unlock};

const PREFIX: &str = "/dav/Koofr";
const USER: &str = "reader@example.org";
const PASSWORD: &str = "app-password-1";

/// Path (decoded, without PREFIX) → file bytes; folders end with "/".
type Files = Arc<Mutex<BTreeMap<String, Option<Vec<u8>>>>>;

/// Starts the server; returns its base address and its files.
fn serve() -> (String, Files) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let files: Files = Arc::default();
    files.lock().unwrap().insert("/".into(), None);
    let shared = files.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let files = shared.clone();
            std::thread::spawn(move || handle(stream, files));
        }
    });
    (format!("http://{addr}{PREFIX}"), files)
}

fn decode(path: &str) -> String {
    let mut out = Vec::new();
    let b = path.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() + 1 {
            out.push(u8::from_str_radix(&path[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

fn handle(stream: TcpStream, files: Files) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut out = stream;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let mut parts = line.split_whitespace();
        let (method, target) = (
            parts.next().unwrap().to_owned(),
            parts.next().unwrap().to_owned(),
        );
        let mut headers = BTreeMap::new();
        loop {
            let mut h = String::new();
            reader.read_line(&mut h).unwrap();
            let h = h.trim_end();
            if h.is_empty() {
                break;
            }
            let (k, v) = h.split_once(':').unwrap();
            headers.insert(k.to_ascii_lowercase(), v.trim().to_owned());
        }
        let len: usize = headers
            .get("content-length")
            .map_or(0, |v| v.parse().unwrap());
        let mut body = vec![0; len];
        reader.read_exact(&mut body).unwrap();

        use base64::Engine;
        let expected = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("{USER}:{PASSWORD}"))
        );
        let (status, reply) = if headers.get("authorization") != Some(&expected) {
            (401, Vec::new())
        } else {
            let path = decode(target.strip_prefix(PREFIX).unwrap());
            respond(&method, &path, &headers, body, &files)
        };
        let head = format!(
            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nContent-Type: application/xml\r\n\r\n",
            reply.len()
        );
        out.write_all(head.as_bytes()).unwrap();
        out.write_all(&reply).unwrap();
    }
}

fn respond(
    method: &str,
    path: &str,
    headers: &BTreeMap<String, String>,
    body: Vec<u8>,
    files: &Files,
) -> (u16, Vec<u8>) {
    let mut files = files.lock().unwrap();
    let dir = format!("{}/", path.trim_end_matches('/'));
    let parent = |p: &str| format!("{}/", p.trim_end_matches('/').rsplit_once('/').unwrap().0);
    match method {
        "PROPFIND" => {
            if !files.contains_key(&dir) {
                return (404, Vec::new());
            }
            let mut xml = String::from(r#"<?xml version="1.0"?><D:multistatus xmlns:D="DAV:">"#);
            for key in files.keys() {
                let child = key.strip_prefix(&dir).map(|r| r.trim_end_matches('/'));
                let direct =
                    key == &dir || child.is_some_and(|c| !c.is_empty() && !c.contains('/'));
                if direct {
                    let encoded = key.replace(' ', "%20");
                    xml += &format!("<D:response><D:href>{PREFIX}{encoded}</D:href></D:response>");
                }
            }
            xml += "</D:multistatus>";
            (207, xml.into_bytes())
        }
        "GET" => match files.get(path) {
            Some(Some(bytes)) => (200, bytes.clone()),
            _ => (404, Vec::new()),
        },
        "PUT" => {
            if !files.contains_key(&parent(path)) {
                return (409, Vec::new());
            }
            if files.contains_key(path)
                && headers.get("if-none-match").map(String::as_str) == Some("*")
            {
                return (412, Vec::new());
            }
            files.insert(path.to_owned(), Some(body));
            (201, Vec::new())
        }
        "MKCOL" => {
            if files.contains_key(&dir) {
                (405, Vec::new())
            } else if !files.contains_key(&parent(path)) {
                (409, Vec::new())
            } else {
                files.insert(dir, None);
                (201, Vec::new())
            }
        }
        "DELETE" => {
            if !files.contains_key(&dir) {
                return (404, Vec::new());
            }
            files.retain(|k, _| !k.starts_with(&dir));
            (204, Vec::new())
        }
        _ => (405, Vec::new()),
    }
}

fn add(store: &mut Store, term: &str) {
    let new = NewCard {
        term: term.into(),
        lemma: term.into(),
        meaning: "anlam".into(),
        context: "s".into(),
        source_lang: "en".into(),
        target_lang: "tr".into(),
    };
    assert!(matches!(
        store.add_card(&new, 1_796_500_000).unwrap(),
        AddOutcome::Created(_)
    ));
}

fn lemmas(store: &Store) -> Vec<String> {
    let mut l: Vec<_> = store
        .list_cards()
        .unwrap()
        .into_iter()
        .map(|c| c.lemma)
        .collect();
    l.sort();
    l
}

#[test]
fn two_devices_sync_through_webdav() {
    let (url, files) = serve();
    let dav = WebDav::new(&url, USER, PASSWORD).unwrap();
    let mut a = Store::open_in_memory().unwrap();
    let mut b = Store::open_in_memory().unwrap();
    add(&mut a, "consensus");
    add(&mut b, "quorum");

    assert_eq!(sync(&mut a, &dav, None).unwrap().sent, 1);
    let report = sync(&mut b, &dav, None).unwrap();
    assert_eq!((report.sent, report.received), (1, 1));
    assert_eq!(sync(&mut a, &dav, None).unwrap().received, 1);
    assert_eq!(lemmas(&a), ["consensus", "quorum"]);
    assert_eq!(lemmas(&a), lemmas(&b));

    // On the server: one folder per device, one file each.
    let names: Vec<String> = files.lock().unwrap().keys().cloned().collect();
    assert_eq!(names.iter().filter(|n| n.ends_with(".jsonl.gz")).count(), 2);
}

#[test]
fn a_file_is_never_written_over() {
    let (url, _) = serve();
    let dav = WebDav::new(&url, USER, PASSWORD).unwrap();
    dav.make_dir("x/y").unwrap();
    dav.make_dir("x/y").unwrap(); // already there: fine
    dav.write("x/y/f", b"one").unwrap();
    let err = dav.write("x/y/f", b"two").unwrap_err();
    assert_eq!(status_of(&err), Some(412));
    assert_eq!(dav.read("x/y/f").unwrap(), b"one");
    assert_eq!(dav.list("x/y").unwrap(), ["f"]);
    assert!(dav.list("nothing/here").unwrap().is_empty());
}

#[test]
fn a_wrong_password_is_reported() {
    let (url, _) = serve();
    let dav = WebDav::new(&url, USER, "wrong").unwrap();
    let mut a = Store::open_in_memory().unwrap();
    add(&mut a, "consensus");
    match sync(&mut a, &dav, None) {
        Err(SyncError::Remote(e)) => assert_eq!(status_of(&e), Some(401)),
        other => panic!("{other:?}"),
    }
    // Nothing was lost: the change waits for the next, successful sync.
    let dav = WebDav::new(&url, USER, PASSWORD).unwrap();
    assert_eq!(sync(&mut a, &dav, None).unwrap().sent, 1);
}

#[test]
fn an_encrypted_switch_through_webdav_deletes_the_old_folder() {
    let (url, files) = serve();
    let dav = WebDav::new(&url, USER, PASSWORD).unwrap();
    let mut a = Store::open_in_memory().unwrap();
    let mut b = Store::open_in_memory().unwrap();
    add(&mut a, "consensus");
    add(&mut b, "quorum");
    sync(&mut a, &dav, None).unwrap();
    sync(&mut b, &dav, None).unwrap();

    set_up_encryption(&dav, "parola").unwrap();
    let a_key = unlock(&dav, "parola").unwrap();
    let b_key = unlock(&dav, "parola").unwrap();
    sync(&mut a, &dav, Some(&a_key)).unwrap();
    sync(&mut b, &dav, Some(&b_key)).unwrap();
    remove_plain(&mut a, &dav, &a_key).unwrap();
    sync(&mut a, &dav, Some(&a_key)).unwrap();
    assert_eq!(lemmas(&a), ["consensus", "quorum"]);
    assert_eq!(lemmas(&a), lemmas(&b));

    let names: Vec<String> = files.lock().unwrap().keys().cloned().collect();
    assert!(!names.iter().any(|n| n.contains("/v1/")), "{names:?}");
    assert!(names.iter().any(|n| n.ends_with(".bin")));
    // Deleting a folder that is gone is fine.
    dav.remove_dir("cevirgec-sync/v1").unwrap();
}
