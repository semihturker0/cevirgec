//! Live check of your AI configuration: sends one real word lookup.
//!
//!   CEVIRGEC_AI_MODEL=<model id> CEVIRGEC_AI_KEY=<your key> cargo run -p cevirgec-ai --bin ai-probe
//!
//! Optional: CEVIRGEC_AI_BASE_URL (default OpenRouter), CEVIRGEC_AI_JSON=none.
//! Prints the answer, the token count and the time taken. Never prints the key.

use std::process::ExitCode;
use std::time::Instant;

use cevirgec_ai::{ProviderConfig, analyze};
use cevirgec_core::analysis::AnalysisRequest;

fn main() -> ExitCode {
    let Some(cfg) = ProviderConfig::from_env() else {
        eprintln!("Set CEVIRGEC_AI_MODEL (and CEVIRGEC_AI_KEY unless the server is local).");
        return ExitCode::FAILURE;
    };
    println!("provider: {}", cfg.base_url);
    println!("model:    {}", cfg.model);
    println!(
        "key:      {}",
        if cfg.api_key.is_some() {
            "set"
        } else {
            "not set"
        }
    );

    let request = AnalysisRequest {
        term: "committed".into(),
        sentence: "Only then is the entry considered committed.".into(),
        source_lang: "en".into(),
        target_lang: "tr".into(),
        domain: "software".into(),
    };

    let started = Instant::now();
    let result = analyze(&cfg, &request);
    let elapsed = started.elapsed();

    match result {
        Ok(r) => {
            println!(
                "\nOK in {:.1} s, tokens: {}",
                elapsed.as_secs_f32(),
                r.tokens.map_or("unknown".into(), |t| t.to_string())
            );
            println!("lemma:          {}", r.analysis.lemma);
            println!("part of speech: {}", r.analysis.part_of_speech);
            println!("pronunciation:  {}", r.analysis.pronunciation);
            println!("meaning:        {}", r.analysis.meaning);
            println!("explanation:    {}", r.analysis.explanation);
            println!("example:        {}", r.analysis.example);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("\nFAILED after {:.1} s: {e}", elapsed.as_secs_f32());
            ExitCode::FAILURE
        }
    }
}
