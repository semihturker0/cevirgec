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

## Layout

```
crates/cevirgec-core   UI-independent logic (text, cards, scheduling)
crates/cevirgec-app    Slint front end; translations in lang/
```

## License

AGPL-3.0-or-later. Fonts: Inter and Literata, SIL Open Font License 1.1
(`crates/cevirgec-app/ui/fonts/`). Contributions are welcome via pull
request; please sign off your commits (`git commit -s`, DCO).
