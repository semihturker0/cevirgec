//! Talking to the user's own AI provider.
//!
//! - `prompt`: builds the request and checks the answer. Pure, fully tested.
//! - `client`: sends it over HTTP. Blocking: call it from a background
//!   thread, never from the UI thread.
//!
//! Rules (docs/decisions.md, D4):
//! - No model name is written in code; the user's configuration picks it.
//! - The API key is never logged, printed or put in an error message.

pub mod client;
pub mod prompt;

use std::fmt;

pub use client::{AnalysisResult, analyze};
pub use prompt::PROMPT_VERSION;

/// How to ask the model for JSON. Providers differ: some accept a full JSON
/// schema, some only "give me a JSON object", some neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonMode {
    /// `response_format: {"type": "json_object"}`. Widely supported.
    Object,
    /// No `response_format`; the prompt alone asks for JSON.
    None,
}

/// One OpenAI-compatible endpoint: OpenRouter, Groq, Ollama, LM Studio...
#[derive(Clone)]
pub struct ProviderConfig {
    /// e.g. "https://openrouter.ai/api/v1" or "http://localhost:11434/v1".
    pub base_url: String,
    pub model: String,
    /// `None` for local servers that need no key.
    pub api_key: Option<String>,
    pub json_mode: JsonMode,
}

// Hand-written so that `{:?}` can never print the key.
impl fmt::Debug for ProviderConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderConfig")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("api_key", &self.api_key.as_ref().map(|_| "<set>"))
            .field("json_mode", &self.json_mode)
            .finish()
    }
}

impl ProviderConfig {
    /// Reads the provider from environment variables (until there is a
    /// settings screen):
    ///
    /// - `CEVIRGEC_AI_MODEL`: required, e.g. a model id from your provider.
    /// - `CEVIRGEC_AI_BASE_URL`: default OpenRouter.
    /// - `CEVIRGEC_AI_KEY`: the API key; leave unset for local servers.
    /// - `CEVIRGEC_AI_JSON`: "object" (default) or "none".
    ///
    /// Returns `None` when no model is set: AI lookups are then off.
    pub fn from_env() -> Option<ProviderConfig> {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
        let model = var("CEVIRGEC_AI_MODEL")?;
        Some(ProviderConfig {
            base_url: var("CEVIRGEC_AI_BASE_URL")
                .unwrap_or_else(|| "https://openrouter.ai/api/v1".into()),
            model,
            api_key: var("CEVIRGEC_AI_KEY"),
            json_mode: match var("CEVIRGEC_AI_JSON").as_deref() {
                Some("none") => JsonMode::None,
                _ => JsonMode::Object,
            },
        })
    }
}

/// What can go wrong. The UI turns each kind into a sentence the user can
/// act on, so keep the kinds about *what to do*, not about HTTP details.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiError {
    /// 401/403: the key is wrong, missing or not allowed to use the model.
    Auth,
    /// 429: too many requests or out of credit.
    RateLimited,
    /// Could not connect, timed out, or the server failed (5xx).
    Network(String),
    /// Any other HTTP error status.
    Http(u16),
    /// The model answered, but not with usable JSON.
    BadOutput(String),
}

impl AiError {
    /// A short stable code the UI maps to a translated message.
    pub fn code(&self) -> &'static str {
        match self {
            AiError::Auth => "auth",
            AiError::RateLimited => "rate_limited",
            AiError::Network(_) => "network",
            AiError::Http(_) => "http",
            AiError::BadOutput(_) => "bad_output",
        }
    }
}

impl fmt::Display for AiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AiError::Auth => write!(f, "the provider rejected the API key"),
            AiError::RateLimited => write!(f, "rate limited by the provider"),
            AiError::Network(e) => write!(f, "network error: {e}"),
            AiError::Http(status) => write!(f, "provider returned HTTP {status}"),
            AiError::BadOutput(e) => write!(f, "unusable answer: {e}"),
        }
    }
}

impl std::error::Error for AiError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_never_contains_the_key() {
        let cfg = ProviderConfig {
            base_url: "https://example.invalid/v1".into(),
            model: "m".into(),
            api_key: Some("sk-very-secret".into()),
            json_mode: JsonMode::Object,
        };
        let shown = format!("{cfg:?}");
        assert!(!shown.contains("sk-very-secret"), "{shown}");
        assert!(shown.contains("<set>"));
    }
}
