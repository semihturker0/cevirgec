//! The provider's model list, so the model can be picked instead of typed.
//!
//! OpenAI-compatible providers answer `GET {base}/models` with
//! `{"data": [{"id": ...}, ...]}`. OpenRouter adds a name, prices, the
//! context length and the request parameters each model accepts; those are
//! used when present and ignored when not (OpenAI, Groq, Ollama).

use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

use crate::client::agent;

/// A list of a few hundred models is quick; a stalled provider is not
/// waited for.
const TIMEOUT: Duration = Duration::from_secs(20);

/// One model as the settings page shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    /// What goes into the Model field.
    pub id: String,
    /// A readable name; the id when the provider gives none.
    pub name: String,
    /// Costs nothing to use (both prices are zero). `None`: not said.
    pub free: Option<bool>,
    /// Accepts JSON mode (`response_format`). `None`: not said.
    pub json: Option<bool>,
    /// Tokens of context, if said.
    pub context: Option<u32>,
}

/// Why the list could not be had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelsError {
    /// The provider wants a key for its list (OpenAI, Groq) or refused it.
    NeedsKey,
    /// No list at this address, offline, or an answer we cannot read. The
    /// model is then typed by hand, as before.
    Unavailable(String),
}

#[derive(Deserialize)]
struct Answer {
    data: Vec<Value>,
}

/// Asks the provider for its models. **Blocks**: call it from a background
/// thread. The key, if any, goes only to `base_url`, like every request.
pub fn list_models(base_url: &str, api_key: Option<&str>) -> Result<Vec<ModelInfo>, ModelsError> {
    let url = format!("{}/models", base_url.trim().trim_end_matches('/'));
    let mut request = agent().get(&url).header(
        "User-Agent",
        concat!("cevirgec/", env!("CARGO_PKG_VERSION")),
    );
    if let Some(key) = api_key.filter(|k| !k.is_empty()) {
        request = request.header("Authorization", format!("Bearer {key}"));
    }
    let mut response = request
        .config()
        .timeout_global(Some(TIMEOUT))
        .build()
        .call()
        .map_err(|e| ModelsError::Unavailable(e.to_string()))?;
    match response.status().as_u16() {
        200..=299 => {}
        401 | 403 => return Err(ModelsError::NeedsKey),
        status => return Err(ModelsError::Unavailable(format!("HTTP {status}"))),
    }
    let text = response
        .body_mut()
        .with_config()
        .limit(16 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| ModelsError::Unavailable(e.to_string()))?;
    parse_models(&text).ok_or_else(|| ModelsError::Unavailable("not a model list".into()))
}

/// Reads a model list; free models first, then by name. `None` if the text
/// is not a model list at all.
pub fn parse_models(json: &str) -> Option<Vec<ModelInfo>> {
    let answer: Answer = serde_json::from_str(json).ok()?;
    let mut models: Vec<ModelInfo> = answer.data.iter().filter_map(model).collect();
    models.sort_by(|a, b| {
        let free = |m: &ModelInfo| m.free != Some(true);
        (free(a), a.name.to_lowercase()).cmp(&(free(b), b.name.to_lowercase()))
    });
    models.dedup_by(|a, b| a.id == b.id);
    Some(models)
}

fn model(v: &Value) -> Option<ModelInfo> {
    let id = v.get("id")?.as_str()?.trim();
    // Gemini lists "models/gemini-2.5-flash"; requests take the bare id.
    let id = id.strip_prefix("models/").unwrap_or(id);
    if id.is_empty() || !writes_text(v, id) {
        return None;
    }
    let name = v
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or(id);
    // Prices come as strings ("0", "0.0000005"), sometimes as numbers.
    let price = |field: &str| -> Option<f64> {
        let p = v.get("pricing")?.get(field)?;
        p.as_f64().or_else(|| p.as_str()?.parse().ok())
    };
    let free = match (price("prompt"), price("completion")) {
        (Some(a), Some(b)) => Some(a == 0.0 && b == 0.0),
        _ => None,
    };
    let json = v
        .get("supported_parameters")
        .and_then(Value::as_array)
        .map(|params| {
            params
                .iter()
                .any(|p| matches!(p.as_str(), Some("response_format" | "structured_outputs")))
        });
    let context = v
        .get("context_length")
        .and_then(Value::as_u64)
        .and_then(|c| u32::try_from(c).ok());
    Some(ModelInfo {
        id: id.to_owned(),
        name: name.to_owned(),
        free,
        json,
        context,
    })
}

/// False for models made to produce images, audio or video (OpenRouter says
/// so in `architecture.output_modalities`): no use for looking up a word.
/// OpenRouter's own routers ("openrouter/auto") stay: they pass a text
/// request on to a text model. Without the field, the model is kept.
fn writes_text(v: &Value, id: &str) -> bool {
    // Lists without modalities (Gemini) still name their non-text models.
    let lower = id.to_lowercase();
    if ["embed", "imagen", "veo-", "-tts", "image-generation", "aqa"]
        .iter()
        .any(|w| lower.contains(w))
    {
        return false;
    }
    let Some(outputs) = v
        .get("architecture")
        .and_then(|a| a.get("output_modalities"))
        .and_then(Value::as_array)
    else {
        return true;
    };
    let media = outputs
        .iter()
        .any(|o| matches!(o.as_str(), Some("image" | "audio" | "video")));
    !media || id.starts_with("openrouter/")
}

/// The models whose id or name contains every word of `query` (any case).
pub fn filter_models<'a>(
    models: &'a [ModelInfo],
    query: &str,
    free_only: bool,
) -> Vec<&'a ModelInfo> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    models
        .iter()
        .filter(|m| !free_only || m.free == Some(true))
        .filter(|m| {
            let text = format!("{} {}", m.id, m.name).to_lowercase();
            words.iter().all(|w| text.contains(w))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three entries from OpenRouter's real answer (December 2026),
    /// trimmed to the fields that matter.
    const OPENROUTER: &str = r#"{"data": [
        {"id": "inclusionai/ling-3.2-air", "name": "inclusionAI: Ling 3.2 Air",
         "pricing": {"prompt": "0.0000005", "completion": "0.000001", "input_cache_read": "0.00000005"},
         "context_length": 262144,
         "supported_parameters": ["max_tokens", "temperature", "tools", "top_p"]},
        {"id": "stealth/tinsel-alpha", "name": "Tinsel Alpha",
         "pricing": {"prompt": "0", "completion": "0"}, "context_length": 1048576,
         "supported_parameters": ["max_tokens", "response_format", "structured_outputs"]},
        {"id": "qwen/qwen4-35b-a3b", "name": "Qwen: Qwen4 35B A3B",
         "pricing": {"prompt": "0.00000006", "completion": "0.00000036"},
         "context_length": 1048576, "supported_parameters": ["response_format", "seed"]},
        {"id": "google/lyria-3-clip-preview", "name": "Google: Lyria 3 Clip Preview",
         "pricing": {"prompt": "0", "completion": "0"},
         "architecture": {"input_modalities": ["text", "image"], "output_modalities": ["text", "audio"]}},
        {"id": "google/gemini-3-pro-image", "name": "Google: Gemini 3 Pro Image",
         "architecture": {"output_modalities": ["image", "text"]}},
        {"id": "openrouter/auto", "name": "Auto Router",
         "architecture": {"output_modalities": ["text", "image"]}}
    ]}"#;

    #[test]
    fn openrouter_lists_free_models_first_with_their_details() {
        let models = parse_models(OPENROUTER).unwrap();
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "stealth/tinsel-alpha",
                "openrouter/auto",
                "inclusionai/ling-3.2-air",
                "qwen/qwen4-35b-a3b"
            ],
            "music and image makers left out, the router kept"
        );
        assert_eq!(models[0].free, Some(true));
        assert_eq!(models[0].json, Some(true));
        assert_eq!(models[0].context, Some(1_048_576));
        assert_eq!(models[2].free, Some(false));
        assert_eq!(
            models[2].json,
            Some(false),
            "no response_format: JSON mode off"
        );
        assert_eq!(models[3].name, "Qwen: Qwen4 35B A3B");
    }

    #[test]
    fn plain_openai_style_lists_work_too() {
        // OpenAI, Groq, Ollama: ids only (plus fields we do not use).
        let openai = r#"{"object": "list", "data": [
            {"id": "gpt-x", "object": "model", "owned_by": "openai"},
            {"id": "llama3.2:3b", "object": "model"},
            {"id": ""}, {"object": "model"}
        ]}"#;
        let models = parse_models(openai).unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "gpt-x");
        assert_eq!(models[0].name, "gpt-x");
        assert_eq!(
            (models[0].free, models[0].json, models[0].context),
            (None, None, None)
        );
        // Not a list: typed by hand instead.
        assert!(parse_models(r#"{"error": "nope"}"#).is_none());
        assert!(parse_models("<html>").is_none());
    }

    #[test]
    fn gemini_ids_lose_their_prefix_and_non_text_models_are_left_out() {
        let gemini = r#"{"object": "list", "data": [
            {"id": "models/gemini-2.5-flash", "object": "model", "owned_by": "google"},
            {"id": "models/text-embedding-004", "object": "model"},
            {"id": "models/imagen-4.0-generate-001", "object": "model"},
            {"id": "models/gemini-2.5-flash-preview-tts", "object": "model"},
            {"id": "models/veo-3.0-generate-001", "object": "model"}
        ]}"#;
        let models = parse_models(gemini).unwrap();
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["gemini-2.5-flash"]);
    }

    #[test]
    fn searching_matches_every_word_in_id_or_name() {
        let models = parse_models(OPENROUTER).unwrap();
        let ids = |q: &str, free: bool| -> Vec<String> {
            filter_models(&models, q, free)
                .iter()
                .map(|m| m.id.clone())
                .collect()
        };
        assert_eq!(ids("QWEN 35b", false), ["qwen/qwen4-35b-a3b"]);
        assert_eq!(ids("air", false), ["inclusionai/ling-3.2-air"]);
        assert_eq!(ids("", true), ["stealth/tinsel-alpha"]);
        assert_eq!(ids("", false).len(), 4);
        assert!(ids("nothing", false).is_empty());
    }

    /// Talks to OpenRouter: run by hand with `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn openrouter_answers_without_a_key() {
        let models = list_models("https://openrouter.ai/api/v1", None).unwrap();
        assert!(models.len() > 50);
        assert!(models.iter().any(|m| m.free == Some(true)));
    }
}
