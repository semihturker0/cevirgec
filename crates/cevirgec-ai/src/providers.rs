//! Several providers, one after another.
//!
//! The user can set up more than one provider (OpenRouter, Gemini, Groq, a
//! local server...), each with its own address, model and key. One is in
//! use; when it fails for a reason another provider would not share (its
//! limit, its network, a bad answer), the next one is tried (D4).
//!
//! The list is kept in settings as JSON. Keys are not in it: they live in
//! the keychain, one entry per provider id.

use serde::{Deserialize, Serialize};

use crate::{AiError, JsonMode, ProviderConfig};

/// One provider as the user set it up. No key here: see the module docs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provider {
    /// Stable, never reused: names the keychain entry.
    pub id: String,
    /// Shown on the tab, e.g. "Gemini".
    pub name: String,
    pub base_url: String,
    /// Empty until a model is chosen; such a provider is skipped.
    #[serde(default)]
    pub model: String,
    /// `true`: send no `response_format` (JsonMode::None).
    #[serde(default)]
    pub json_none: bool,
}

impl Provider {
    pub fn json_mode(&self) -> JsonMode {
        if self.json_none {
            JsonMode::None
        } else {
            JsonMode::Object
        }
    }

    /// What a request needs, with the key from the keychain.
    pub fn config(&self, api_key: Option<String>) -> ProviderConfig {
        ProviderConfig {
            base_url: self.base_url.trim().to_owned(),
            model: self.model.trim().to_owned(),
            api_key,
            json_mode: self.json_mode(),
        }
    }
}

/// A provider the "Add" menu offers, with its address filled in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preset {
    pub name: &'static str,
    pub base_url: &'static str,
    /// It wants a key even for its model list.
    pub needs_key: bool,
}

/// The suggested providers. Any other OpenAI-compatible address can be
/// typed by hand ("Other").
pub const PRESETS: [Preset; 4] = [
    Preset {
        name: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
        needs_key: false,
    },
    Preset {
        name: "Gemini",
        base_url: "https://generativelanguage.googleapis.com/v1beta/openai",
        needs_key: true,
    },
    Preset {
        name: "Groq",
        base_url: "https://api.groq.com/openai/v1",
        needs_key: true,
    },
    Preset {
        name: "Ollama",
        base_url: "http://localhost:11434/v1",
        needs_key: false,
    },
];

/// Servers on this computer, added from Settings → Offline translation
/// rather than the "Add" menu (D20). Default addresses from their docs
/// (lmstudio.ai/docs, llama.cpp tools/server/README.md, December 2026).
pub const LOCAL_PRESETS: [Preset; 2] = [
    Preset {
        name: "LM Studio",
        base_url: "http://localhost:1234/v1",
        needs_key: false,
    },
    Preset {
        name: "llama.cpp",
        base_url: "http://localhost:9931/v1",
        needs_key: false,
    },
];

/// The preset at this address, if it is one.
pub fn preset_for(base_url: &str) -> Option<&'static Preset> {
    let url = base_url.trim().trim_end_matches('/');
    PRESETS
        .iter()
        .chain(&LOCAL_PRESETS)
        .find(|p| p.base_url == url)
}

/// A preset by its name ("Ollama", "LM Studio"...).
pub fn preset_named(name: &str) -> Option<&'static Preset> {
    PRESETS
        .iter()
        .chain(&LOCAL_PRESETS)
        .find(|p| p.name == name)
}

/// A name for an address: the preset's, else the host ("api.example.com").
pub fn name_for(base_url: &str) -> String {
    if let Some(preset) = preset_for(base_url) {
        return preset.name.to_owned();
    }
    let rest = base_url
        .trim()
        .split_once("://")
        .map_or(base_url.trim(), |(_, rest)| rest);
    let host = rest.split('/').next().unwrap_or_default();
    if host.is_empty() {
        "AI".to_owned()
    } else {
        host.to_owned()
    }
}

/// The saved list; an empty list for nothing or anything unreadable.
pub fn parse_list(json: &str) -> Vec<Provider> {
    serde_json::from_str(json).unwrap_or_default()
}

pub fn list_json(list: &[Provider]) -> String {
    // A Vec of plain strings and bools always serializes.
    serde_json::to_string(list).unwrap_or_else(|_| "[]".into())
}

/// An id no provider in `list` has: "p1", "p2", ...
pub fn new_id(list: &[Provider]) -> String {
    (1..)
        .map(|n| format!("p{n}"))
        .find(|id| list.iter().all(|p| &p.id != id))
        .expect("an unused id")
}

/// The order requests try them in: the one in use first, then the rest in
/// list order. Providers without a model are left out.
pub fn chain<'a>(list: &'a [Provider], active: &str) -> Vec<&'a Provider> {
    let ready = |p: &&Provider| !p.model.trim().is_empty();
    let first = list.iter().filter(|p| p.id == active).filter(ready);
    let rest = list.iter().filter(|p| p.id != active).filter(ready);
    first.chain(rest).collect()
}

/// Whether the next provider may help after this error. A rejected key is
/// the user's to fix: they are told instead of their request quietly
/// going elsewhere. Everything else is this provider's problem (its limit,
/// its servers, its model's answer), so another one may well succeed.
pub fn falls_back(error: &AiError) -> bool {
    !matches!(error, AiError::Auth)
}

/// Tries `configs` in order until one answers. Returns the answer, or the
/// error that ended the attempt: the first one that does not fall back,
/// else the last one. `ask` also learns whether another provider is left
/// to try: only then is it worth giving up early on a slow one.
pub fn first_answer<T>(
    configs: &[ProviderConfig],
    mut ask: impl FnMut(&ProviderConfig, bool) -> Result<T, AiError>,
) -> Result<T, AiError> {
    let mut last = None;
    for (i, cfg) in configs.iter().enumerate() {
        match ask(cfg, i + 1 < configs.len()) {
            Ok(answer) => return Ok(answer),
            Err(e) if falls_back(&e) => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| AiError::Network("no provider set up".into())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(id: &str, model: &str) -> Provider {
        Provider {
            id: id.into(),
            name: id.to_uppercase(),
            base_url: format!("https://{id}.example/v1"),
            model: model.into(),
            json_none: false,
        }
    }

    fn cfg(model: &str) -> ProviderConfig {
        provider("x", model).config(None)
    }

    #[test]
    fn the_list_round_trips_and_bad_text_is_an_empty_list() {
        let list = vec![provider("p1", "a"), provider("p2", "")];
        assert_eq!(parse_list(&list_json(&list)), list);
        assert!(parse_list("").is_empty());
        assert!(parse_list("{not json").is_empty());
        // Fields added later must not break older saved lists.
        let old = r#"[{"id":"p1","name":"X","base_url":"https://x/v1"}]"#;
        assert_eq!(parse_list(old)[0].model, "");
    }

    #[test]
    fn new_ids_are_never_taken() {
        assert_eq!(new_id(&[]), "p1");
        let list = [provider("p1", ""), provider("p3", "")];
        assert_eq!(new_id(&list), "p2");
    }

    #[test]
    fn the_one_in_use_goes_first_and_ones_without_a_model_are_skipped() {
        let list = [
            provider("p1", "a"),
            provider("p2", ""),
            provider("p3", "c"),
            provider("p4", "d"),
        ];
        let ids =
            |active| -> Vec<&str> { chain(&list, active).iter().map(|p| p.id.as_str()).collect() };
        assert_eq!(ids("p3"), ["p3", "p1", "p4"]);
        assert_eq!(ids("p1"), ["p1", "p3", "p4"]);
        // The one in use has no model: the others still answer.
        assert_eq!(ids("p2"), ["p1", "p3", "p4"]);
        assert_eq!(ids("gone"), ["p1", "p3", "p4"]);
    }

    #[test]
    fn a_failing_provider_hands_over_to_the_next() {
        let configs = [cfg("slow"), cfg("broken"), cfg("good")];
        let mut asked = Vec::new();
        let answer = first_answer(&configs, |c, _| {
            asked.push(c.model.clone());
            match c.model.as_str() {
                "slow" => Err(AiError::Network("timed out".into())),
                "broken" => Err(AiError::BadOutput("no JSON".into())),
                _ => Ok(c.model.clone()),
            }
        });
        assert_eq!(answer, Ok("good".into()));
        assert_eq!(asked, ["slow", "broken", "good"]);
    }

    #[test]
    fn a_rejected_key_stops_and_is_reported() {
        let configs = [cfg("a"), cfg("b")];
        let mut asked = 0;
        let answer: Result<(), _> = first_answer(&configs, |_, _| {
            asked += 1;
            Err(AiError::Auth)
        });
        assert_eq!(answer, Err(AiError::Auth));
        assert_eq!(asked, 1);
    }

    #[test]
    fn when_all_fail_the_last_error_is_kept() {
        let configs = [cfg("a"), cfg("b")];
        let answer: Result<(), _> = first_answer(&configs, |c, _| {
            if c.model == "a" {
                Err(AiError::Network("down".into()))
            } else {
                Err(AiError::RateLimited)
            }
        });
        assert_eq!(answer, Err(AiError::RateLimited));
        let none: Result<(), _> = first_answer(&[], |_, _| Ok(()));
        assert!(none.is_err());
    }

    #[test]
    fn names_come_from_presets_or_the_host() {
        assert_eq!(name_for("https://openrouter.ai/api/v1/"), "OpenRouter");
        assert_eq!(
            name_for("https://generativelanguage.googleapis.com/v1beta/openai"),
            "Gemini"
        );
        assert_eq!(name_for("https://api.example.com/v1"), "api.example.com");
        assert_eq!(name_for(""), "AI");
        assert_eq!(name_for("http://localhost:9931/v1"), "llama.cpp");
        assert_eq!(
            preset_named("LM Studio").map(|p| p.base_url),
            Some("http://localhost:1234/v1")
        );
        for preset in PRESETS.iter().chain(&LOCAL_PRESETS) {
            assert_eq!(crate::check_base_url(preset.base_url, false), Ok(()));
        }
    }

    #[test]
    fn a_config_carries_the_key_and_json_mode() {
        let mut p = provider("p1", " m ");
        p.json_none = true;
        let c = p.config(Some("k".into()));
        assert_eq!(c.model, "m");
        assert_eq!(c.api_key.as_deref(), Some("k"));
        assert_eq!(c.json_mode, JsonMode::None);
    }
}
