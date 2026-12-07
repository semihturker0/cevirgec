//! The HTTP side: one blocking request per analysis.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use cevirgec_core::analysis::{AnalysisRequest, WordAnalysis};
use ureq::Agent;
use ureq::tls::{TlsConfig, TlsProvider};

use crate::prompt::{parse_response, request_body};
use crate::{AiError, ProviderConfig};

/// Generous for a word lookup on a slow free model, short enough that a hung
/// request does not leave the panel spinning forever.
const TIMEOUT: Duration = Duration::from_secs(45);

/// A successful answer and what it cost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalysisResult {
    pub analysis: WordAnalysis,
    /// Total tokens, if the provider reported them.
    pub tokens: Option<u32>,
    /// The model that answered.
    pub model: String,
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
    let url = format!("{}/chat/completions", cfg.base_url.trim_end_matches('/'));
    let body = request_body(&cfg.model, cfg.json_mode, req).to_string();

    let mut request = agent()
        .post(&url)
        .header("Content-Type", "application/json");
    if let Some(key) = &cfg.api_key {
        request = request.header("Authorization", format!("Bearer {key}"));
    }

    let mut response = request
        .send(body)
        .map_err(|e| AiError::Network(e.to_string()))?;
    let status = response.status().as_u16();
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|e| AiError::Network(e.to_string()))?;

    match status {
        200..=299 => {
            let (analysis, tokens) = parse_response(&text, &req.term)?;
            Ok(AnalysisResult {
                analysis,
                tokens,
                model: cfg.model.clone(),
            })
        }
        401 | 403 => Err(AiError::Auth),
        429 => Err(AiError::RateLimited),
        500..=599 => Err(AiError::Network(format!("server error HTTP {status}"))),
        other => Err(AiError::Http(other)),
    }
}
