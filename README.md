# cevirgec (working name)

Read anything in a foreign language, tap a word, understand it in context,
and keep it with spaced repetition. Written entirely in Rust.

- **Bring your own AI key.** No server, no account. Your key stays in your
  operating system's keychain; you pay your provider directly, or run a
  local model for free.
- **Term packs first, AI second.** Known terms cost zero tokens.
- **Sync through storage you already have** (WebDAV, a synced folder).
- Linux, Windows, macOS and Android; iOS later.

> Status: early prototype. Nothing is stable yet.

## Build

```bash
cargo run -p cevirgec-app                 # desktop window
cargo run -p cevirgec-app --bin snapshot -- --dark --out night.png   # render without a screen
cargo test --workspace
```

## AI provider

Words that are not in a term pack go to your own OpenAI-compatible
provider (OpenRouter, Groq, a local Ollama or LM Studio...). Until there is a
settings screen, configure it with environment variables:

```bash
export CEVIRGEC_AI_MODEL="<model id from your provider>"
export CEVIRGEC_AI_BASE_URL="https://openrouter.ai/api/v1"   # the default
read -rs CEVIRGEC_AI_KEY && export CEVIRGEC_AI_KEY            # typed, not echoed or kept in history

cargo run -p cevirgec-ai --bin ai-probe   # one real lookup: answer, tokens, time
cargo run -p cevirgec-app
```

For a local server, leave `CEVIRGEC_AI_KEY` unset and point
`CEVIRGEC_AI_BASE_URL` at it (e.g. `http://localhost:11434/v1`). If your
model rejects `response_format`, set `CEVIRGEC_AI_JSON=none`.

Answers are cached locally, so asking about the same word in the same
sentence again costs nothing.

## Layout

```
crates/cevirgec-core   UI-independent logic (text, cards, scheduling, cache)
crates/cevirgec-ai     AI providers: prompt, HTTP request, answer checks
crates/cevirgec-app    Slint front end; translations in lang/
```

## License

AGPL-3.0-or-later. Fonts: Inter and Literata, SIL Open Font License 1.1
(`crates/cevirgec-app/ui/fonts/`). Contributions are welcome via pull
request; please sign off your commits (`git commit -s`, DCO).
