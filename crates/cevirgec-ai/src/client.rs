//! The HTTP side: one blocking request per analysis or translation.
//!
//! Answers are streamed (`"stream": true`): the panel can show what the
//! model writes while it writes, and a provider that does not even start
//! answering is given up on quickly instead of after the full timeout.

use std::io::{BufRead, BufReader, Read};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use cevirgec_core::analysis::{AnalysisRequest, TranslationRequest, WordAnalysis};
use serde_json::{Value, json};
use ureq::Agent;
use ureq::tls::{TlsConfig, TlsProvider};

use crate::prompt::{
    Thinking, parse_response, parse_translation, request_body, set_thinking, strip_thinking,
    translation_body,
};
use crate::{AiError, ProviderConfig};

/// The longest a whole answer may take. Long enough for a paragraph's
/// translation from a slow model; "Stop" in the panel is there for the rest.
const TIMEOUT: Duration = Duration::from_secs(90);

/// How long a provider on the internet has to start answering when another
/// provider is waiting to be asked. A streamed answer starts within a second
/// or two; silence this long means the provider is stuck (overloaded,
/// queued), and the next one is tried (D4). With no other provider left,
/// waiting longer beats failing. Not for local servers either: loading a
/// model into memory can take longer.
const FIRST_SIGN: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 15 });

/// More than any answer we accept; a stream past it went off the rails.
const MAX_STREAM_CHARS: usize = 100_000;

/// A successful answer and what it cost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalysisResult {
    pub analysis: WordAnalysis,
    /// Total tokens, if the provider reported them.
    pub tokens: Option<u32>,
    /// The model that answered.
    pub model: String,
}

/// How an answer on its way is doing, for the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    /// The model is thinking: nothing to show yet.
    Thinking,
    /// The visible answer so far, thinking removed. Raw: for an analysis
    /// it is unfinished JSON (see `prompt::partial_analysis`).
    Writing(String),
}

/// TLS for every request: rustls with the `ring` crypto provider.
pub(crate) fn tls_config() -> TlsConfig {
    // `ring` builds everywhere with only a C compiler (Windows, Android
    // included). rustls flags it because it lacks post-quantum key
    // exchange; aws-lc has that but needs more build tooling. Revisit
    // once cross-platform builds are set up (docs/decisions.md).
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(Arc::new(provider))
        .build()
}

/// One shared HTTP client: it keeps connections open between lookups.
pub(crate) fn agent() -> &'static Agent {
    static AGENT: OnceLock<Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        Agent::config_builder()
            .tls_config(tls_config())
            .timeout_global(Some(TIMEOUT))
            // We read error bodies ourselves to tell "bad key" from "server down".
            .http_status_as_error(false)
            .build()
            .into()
    })
}

/// Asks the provider about one word. **Blocks** until the answer arrives:
/// call it from a background thread.
///
/// Proxy settings come from the usual `HTTPS_PROXY` / `NO_PROXY` variables.
pub fn analyze(cfg: &ProviderConfig, req: &AnalysisRequest) -> Result<AnalysisResult, AiError> {
    analyze_with(cfg, req, false, &mut |_| {})
}

/// `analyze`, telling `progress` how the answer is coming along.
/// `another_waits`: another provider is left to ask (see `FIRST_SIGN`).
pub fn analyze_with(
    cfg: &ProviderConfig,
    req: &AnalysisRequest,
    another_waits: bool,
    progress: &mut dyn FnMut(Progress),
) -> Result<AnalysisResult, AiError> {
    let body = request_body(&cfg.model, cfg.json_mode, req);
    let text = post_thinking_less(cfg, &body, another_waits, progress)?;
    let (analysis, tokens) = parse_response(&text, &req.term)?;
    Ok(AnalysisResult {
        analysis,
        tokens,
        model: cfg.model.clone(),
    })
}

/// Translates a sentence or a few ("Translate sentence"). **Blocks**: call
/// it from a background thread. Returns the translation and the tokens
/// used, if the provider said.
pub fn translate(
    cfg: &ProviderConfig,
    req: &TranslationRequest,
) -> Result<(String, Option<u32>), AiError> {
    translate_with(cfg, req, false, &mut |_| {})
}

/// `translate`, telling `progress` how the answer is coming along.
/// `another_waits`: as in `analyze_with`.
pub fn translate_with(
    cfg: &ProviderConfig,
    req: &TranslationRequest,
    another_waits: bool,
    progress: &mut dyn FnMut(Progress),
) -> Result<(String, Option<u32>), AiError> {
    let body = translation_body(&cfg.model, req);
    parse_translation(&post_thinking_less(cfg, &body, another_waits, progress)?)
}

/// What a model accepted: how little thinking, and whether streamed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Accepted {
    thinking: Thinking,
    stream: bool,
}

/// What each model accepted, by (address, model). Learned while the app
/// runs, so a refusal costs extra requests only once.
static ACCEPTED: Mutex<Vec<(String, String, Accepted)>> = Mutex::new(Vec::new());

fn accepted(cfg: &ProviderConfig) -> Accepted {
    let list = ACCEPTED.lock().unwrap_or_else(|e| e.into_inner());
    list.iter()
        .find(|(url, model, _)| *url == cfg.base_url && *model == cfg.model)
        .map_or(
            Accepted {
                thinking: Thinking::Off,
                stream: true,
            },
            |(_, _, a)| *a,
        )
}

fn remember(cfg: &ProviderConfig, accepted: Accepted) {
    let mut list = ACCEPTED.lock().unwrap_or_else(|e| e.into_inner());
    list.retain(|(url, model, _)| !(*url == cfg.base_url && *model == cfg.model));
    list.push((cfg.base_url.clone(), cfg.model.clone(), accepted));
}

/// Sends `body` streamed and asking the model not to think (see `Thinking`).
/// A 400/422 means the model refuses one of those: if the refusal names
/// streaming, it is turned off; otherwise thinking steps down a level, and
/// at the bottom streaming goes too. The last try is the plain request.
fn post_thinking_less(
    cfg: &ProviderConfig,
    body: &Value,
    another_waits: bool,
    progress: &mut dyn FnMut(Progress),
) -> Result<String, AiError> {
    let hurry = another_waits && !is_local(&cfg.base_url);
    let mut now = accepted(cfg);
    loop {
        let mut attempt = body.clone();
        set_thinking(&mut attempt, &cfg.base_url, now.thinking);
        if now.stream {
            attempt["stream"] = json!(true);
        }
        match post_chat(cfg, attempt.to_string(), hurry, progress) {
            Ok(text) => {
                remember(cfg, now);
                return Ok(text);
            }
            Err(Failure::Refused(status, message)) => {
                let about_streaming = message.to_ascii_lowercase().contains("stream");
                now = match (now.stream && about_streaming, now.thinking.next()) {
                    (true, _) => Accepted {
                        stream: false,
                        ..now
                    },
                    (false, Some(thinking)) => Accepted { thinking, ..now },
                    (false, None) if now.stream => Accepted {
                        stream: false,
                        ..now
                    },
                    (false, None) => return Err(AiError::Http(status)),
                };
            }
            Err(Failure::Other(e)) => return Err(e),
        }
    }
}

/// Why `post_chat` got no answer.
enum Failure {
    /// 400/422: the provider refused something in the request. The body
    /// says what, in the provider's words.
    Refused(u16, String),
    Other(AiError),
}

impl From<AiError> for Failure {
    fn from(e: AiError) -> Self {
        Failure::Other(e)
    }
}

/// Sends one chat-completions request; returns the body of a successful
/// answer, put back together into the unstreamed shape if it was streamed.
/// `hurry`: give up if the answer has not started within `FIRST_SIGN`.
fn post_chat(
    cfg: &ProviderConfig,
    body: String,
    hurry: bool,
    progress: &mut dyn FnMut(Progress),
) -> Result<String, Failure> {
    let give_up = hurry.then(|| Instant::now() + FIRST_SIGN);
    let url = format!("{}/chat/completions", cfg.base_url.trim_end_matches('/'));
    let mut request = agent()
        .post(&url)
        .header("Content-Type", "application/json");
    if let Some(key) = &cfg.api_key {
        request = request.header("Authorization", format!("Bearer {key}"));
    }
    if hurry {
        request = request
            .config()
            .timeout_recv_response(Some(FIRST_SIGN))
            .build();
    }

    let mut response = request
        .send(body)
        .map_err(|e| AiError::Network(e.to_string()))?;
    let status = response.status().as_u16();
    let streamed = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t.contains("text/event-stream"));
    if streamed && (200..=299).contains(&status) {
        return Ok(read_stream(
            response.body_mut().as_reader(),
            give_up,
            progress,
        )?);
    }
    // Not streamed: an error, or a server that ignores "stream".
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|e| AiError::Network(e.to_string()))?;

    match status {
        200..=299 => Ok(text),
        401 | 403 => Err(AiError::Auth.into()),
        // Gemini answers a missing or wrong key with 400, not 401.
        400 if names_the_key(&text) => Err(AiError::Auth.into()),
        400 | 422 => Err(Failure::Refused(status, text)),
        429 => Err(AiError::RateLimited.into()),
        500..=599 => Err(AiError::Network(format!("server error HTTP {status}")).into()),
        other => Err(AiError::Http(other).into()),
    }
}

/// Reads a streamed answer (server-sent events, one `data: {json}` line per
/// piece), telling `progress` as it grows, and returns it in the shape of
/// an unstreamed answer, for `parse_response` / `parse_translation`.
/// `give_up`: when to stop if not a word (nor a thought) has come yet. Some
/// providers (OpenRouter) answer at once and then hold a queued request
/// open with ": PROCESSING" comments, so the headers alone prove nothing.
fn read_stream(
    reader: impl Read,
    give_up: Option<Instant>,
    progress: &mut dyn FnMut(Progress),
) -> Result<String, AiError> {
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut finish = Value::Null;
    let mut usage = Value::Null;
    let mut shown: Option<Progress> = None;

    for line in BufReader::new(reader).lines() {
        let line = line.map_err(|e| AiError::Network(e.to_string()))?;
        // Not a word (nor a thought) yet, and time is up. Checked on the
        // lines that carry nothing, so a piece of answer is never dropped.
        if content.is_empty()
            && reasoning.is_empty()
            && !line.starts_with("data:")
            && give_up.is_some_and(|at| Instant::now() >= at)
        {
            return Err(AiError::Network(
                "the provider has not started answering".into(),
            ));
        }
        // Other lines are blank separators or ": keep-alive" comments.
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data == "[DONE]" {
            break;
        }
        let Ok(chunk) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        // A provider that fails mid-answer (OpenRouter sends this).
        if let Some(error) = chunk.get("error").filter(|e| !e.is_null()) {
            return Err(match error["code"].as_u64() {
                Some(401 | 403) => AiError::Auth,
                Some(429) => AiError::RateLimited,
                _ => AiError::Network(format!(
                    "the provider stopped: {}",
                    error["message"].as_str().unwrap_or("no reason given")
                )),
            });
        }
        let choice = &chunk["choices"][0];
        if let Some(piece) = choice["delta"]["content"].as_str() {
            content.push_str(piece);
        }
        // OpenRouter and Groq say "reasoning", DeepSeek-style servers
        // "reasoning_content".
        for field in ["reasoning", "reasoning_content"] {
            if let Some(piece) = choice["delta"][field].as_str() {
                reasoning.push_str(piece);
            }
        }
        if !choice["finish_reason"].is_null() {
            finish = choice["finish_reason"].clone();
        }
        if chunk["usage"].is_object() {
            usage = chunk["usage"].clone();
        }
        if content.len() + reasoning.len() > MAX_STREAM_CHARS {
            return Err(AiError::BadOutput("the answer is far too long".into()));
        }

        let visible = strip_thinking(&content);
        let now = if !visible.trim().is_empty() {
            Some(Progress::Writing(visible))
        } else if !content.is_empty() || !reasoning.is_empty() {
            Some(Progress::Thinking)
        } else {
            None
        };
        if now.is_some() && now != shown {
            progress(now.clone().unwrap_or(Progress::Thinking));
            shown = now;
        }
    }

    Ok(json!({
        "choices": [{
            "message": { "content": content, "reasoning": reasoning },
            "finish_reason": finish,
        }],
        "usage": usage,
    })
    .to_string())
}

/// A server on this machine (Ollama, LM Studio...).
fn is_local(base_url: &str) -> bool {
    let rest = base_url
        .trim()
        .trim_start_matches("http://")
        .trim_start_matches("https://");
    ["localhost", "127.0.0.1", "[::1]"]
        .iter()
        .any(|host| rest.starts_with(host))
}

/// A 400 that is about the key ("Please pass a valid API key", "Missing or
/// invalid Authorization header"), as Gemini sends instead of 401.
fn names_the_key(body: &str) -> bool {
    let body = body.to_ascii_lowercase();
    body.contains("api key") || body.contains("authorization header")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::JsonMode;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    /// A server that refuses `"none"` with 400, like a model that always
    /// thinks, and answers anything else. Returns its address and, at the
    /// end, the thinking hint of each request it saw.
    fn always_thinking_server(requests: usize) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for stream in listener.incoming().take(requests) {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let body: Value = serde_json::from_slice(&body).unwrap();
                let effort = body["reasoning_effort"].as_str().unwrap_or("-").to_owned();
                let (status, reply) = if effort == "none" {
                    (
                        "400 Bad Request",
                        r#"{"error":{"message":"thinking cannot be turned off"}}"#,
                    )
                } else {
                    ("200 OK", "ok")
                };
                seen.push(effort);
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
            }
            seen
        });
        (url, handle)
    }

    #[test]
    fn a_model_that_must_think_is_asked_for_little_and_remembered() {
        let (base_url, server) = always_thinking_server(3);
        let cfg = ProviderConfig {
            base_url,
            model: "always-thinks".into(),
            api_key: None,
            json_mode: JsonMode::None,
        };
        let body = json!({ "model": "always-thinks" });
        let ask = || post_thinking_less(&cfg, &body, false, &mut |_| {});
        assert_eq!(ask(), Ok("ok".into()));
        // The second lookup goes straight to the level that worked.
        assert_eq!(ask(), Ok("ok".into()));
        assert_eq!(server.join().unwrap(), ["none", "low", "low"]);
    }

    #[test]
    fn a_streamed_answer_is_shown_as_it_grows_and_put_back_together() {
        let events = [
            r#": OPENROUTER PROCESSING"#,
            r#"data: {"choices":[{"delta":{"reasoning":"Hmm"}}]}"#,
            r#"data: {"choices":[{"delta":{"content":"{\"lemma\":\"commit\","}}]}"#,
            r#"data: {"choices":[{"delta":{"content":"\"meaning\":\"işlemek\"}"},"finish_reason":"stop"}]}"#,
            r#"data: {"choices":[],"usage":{"total_tokens":42}}"#,
            "data: [DONE]",
        ]
        .join("\n\n");
        let mut seen = Vec::new();
        let body = read_stream(events.as_bytes(), None, &mut |p| seen.push(p)).unwrap();
        assert_eq!(seen[0], Progress::Thinking);
        assert_eq!(
            seen.last(),
            Some(&Progress::Writing(
                r#"{"lemma":"commit","meaning":"işlemek"}"#.into()
            ))
        );
        let (analysis, tokens) = parse_response(&body, "commit").unwrap();
        assert_eq!(analysis.meaning, "işlemek");
        assert_eq!(tokens, Some(42));
    }

    #[test]
    fn a_provider_that_never_starts_answering_is_given_up_on() {
        let listener = TcpListener::bind("127.0.0.2:0").unwrap();
        let address = listener.local_addr().unwrap();
        // Takes the request, never answers.
        std::thread::spawn(move || {
            let held: Vec<_> = listener.incoming().take(1).collect();
            std::thread::sleep(Duration::from_secs(10));
            drop(held);
        });
        let cfg = ProviderConfig {
            // 127.0.0.2 is this machine too, but not written as "local".
            base_url: format!("http://{address}/v1"),
            model: "stuck".into(),
            api_key: None,
            json_mode: JsonMode::None,
        };
        let started = std::time::Instant::now();
        let result = post_thinking_less(&cfg, &json!({}), true, &mut |_| {});
        let Err(AiError::Network(message)) = result else {
            panic!("expected a network error, got {result:?}");
        };
        // Behind an HTTP proxy that refuses this address the test proves
        // nothing: add 127.0.0.2 to NO_PROXY to run it there.
        if message.contains("proxy") {
            eprintln!("skipped: {message}");
            return;
        }
        assert!(message.contains("timeout"), "{message}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_queued_request_is_given_up_on_only_when_another_provider_waits() {
        let queued = ": OPENROUTER PROCESSING\n\n: OPENROUTER PROCESSING\n\ndata: [DONE]";
        let past = Some(Instant::now());
        let result = read_stream(queued.as_bytes(), past, &mut |_| {});
        assert!(matches!(result, Err(AiError::Network(m)) if m.contains("not started")));
        // Nobody else to ask: it waits (and here gets an empty answer).
        assert!(read_stream(queued.as_bytes(), None, &mut |_| {}).is_ok());
        // Started answering in time: a late line is no reason to stop.
        let answering = "data: {\"choices\":[{\"delta\":{\"content\":\"Bu\"}}]}\n\n: keep-alive";
        assert!(read_stream(answering.as_bytes(), past, &mut |_| {}).is_ok());
    }

    #[test]
    fn a_provider_failing_mid_stream_is_an_error_to_fall_back_on() {
        let events = r#"data: {"error":{"code":502,"message":"upstream died"},"choices":[]}"#;
        let result = read_stream(events.as_bytes(), None, &mut |_| {});
        assert!(matches!(result, Err(AiError::Network(m)) if m.contains("upstream died")));
    }

    #[test]
    fn a_400_about_the_key_is_recognised() {
        assert!(names_the_key(
            r#"{"error":{"code":400,"message":"Please pass a valid API key","status":"INVALID_ARGUMENT"}}"#
        ));
        assert!(names_the_key(
            r#"[{"error":{"code":400,"message":"Missing or invalid Authorization header."}}]"#
        ));
        assert!(!names_the_key(
            r#"{"error":{"message":"max_tokens too large"}}"#
        ));
    }
}
