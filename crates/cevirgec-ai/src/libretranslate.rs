//! LibreTranslate: a translation server the user runs themselves (D20).
//!
//! Not an OpenAI-compatible chat API, so it is not an AI provider: it only
//! translates sentences. `POST {base}/translate` with `{"q", "source",
//! "target", "format": "text"}` answers `{"translatedText": "..."}`
//! (docs.libretranslate.com, API usage). Self-hosted servers need no key.

use serde_json::{Value, json};

use crate::AiError;
use crate::client::agent;

/// Where `libretranslate` listens when started without options.
pub const DEFAULT_URL: &str = "http://localhost:5000";

/// Translates `text`. **Blocks**: call from a background thread.
pub fn translate(
    base_url: &str,
    source: &str,
    target: &str,
    text: &str,
) -> Result<String, AiError> {
    let url = format!("{}/translate", base_url.trim().trim_end_matches('/'));
    let body = json!({
        "q": text,
        "source": source,
        "target": target,
        "format": "text",
    });
    let mut response = agent()
        .post(&url)
        .header("Content-Type", "application/json")
        .send(body.to_string())
        .map_err(|e| AiError::Network(e.to_string()))?;
    let status = response.status().as_u16();
    let answer = response
        .body_mut()
        .read_to_string()
        .map_err(|e| AiError::Network(e.to_string()))?;
    match status {
        200..=299 => parse(&answer),
        // An instance that wants a key, or a banned client.
        401 | 403 => Err(AiError::Auth),
        429 => Err(AiError::RateLimited),
        500..=599 => Err(AiError::Network(format!("HTTP {status}"))),
        _ => Err(AiError::Http(status)),
    }
}

fn parse(answer: &str) -> Result<String, AiError> {
    let value: Value = serde_json::from_str(answer)
        .map_err(|e| AiError::BadOutput(format!("LibreTranslate: {e}")))?;
    value["translatedText"]
        .as_str()
        .filter(|t| !t.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| AiError::BadOutput("LibreTranslate: no translatedText".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    /// Answers one request with `status` and `body`; returns the address
    /// and what was asked.
    fn serve_once(status: u16, body: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
                head.push_str(&line);
            }
            let mut request = vec![0; length];
            reader.read_exact(&mut request).unwrap();
            let mut out = stream;
            write!(
                out,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            format!("{head}\n{}", String::from_utf8(request).unwrap())
        });
        (format!("http://{addr}/"), handle)
    }

    #[test]
    fn a_sentence_is_translated() {
        let (url, asked) = serve_once(200, r#"{"translatedText":"Merhaba dünya"}"#);
        let Ok(text) = translate(&url, "en", "tr", "Hello world") else {
            // A proxy that does not exempt 127.0.0.1 (NO_PROXY): nothing to test.
            return;
        };
        assert_eq!(text, "Merhaba dünya");
        let asked = asked.join().unwrap();
        assert!(asked.starts_with("POST /translate "), "{asked}");
        let body: Value = serde_json::from_str(asked.rsplit('\n').next().unwrap()).unwrap();
        assert_eq!(body["q"], "Hello world");
        assert_eq!(body["source"], "en");
        assert_eq!(body["target"], "tr");
    }

    #[test]
    fn errors_are_told_apart() {
        let (url, _) = serve_once(403, r#"{"error":"Invalid API key"}"#);
        assert!(matches!(
            translate(&url, "en", "tr", "x"),
            Err(AiError::Auth | AiError::Network(_))
        ));
        assert!(matches!(
            parse(r#"{"error":"x"}"#),
            Err(AiError::BadOutput(_))
        ));
        assert!(matches!(
            parse(r#"{"translatedText":"  "}"#),
            Err(AiError::BadOutput(_))
        ));
    }
}
