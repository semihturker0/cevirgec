# Decisions

What has been decided, and why. Read this before proposing an architectural
change; if a decision here is wrong, change this file in the same pull
request as the code.

Status: early prototype (December 2026). The name `cevirgec` is a working
name; the final name is chosen before the first public release.

## What the app is

A reading and vocabulary tool for any language pair. You open a text, tap a
word or phrase, get its meaning *in this context*, and keep it as a card
reviewed with spaced repetition.

One engine, two uses:

- **General / academic**: everyday and academic reading.
- **Professional term packs**: field-specific vocabulary (software, medicine,
  law, ...), where a precise, consistent translation matters more than prose.

A use (a *domain*) is a configuration, not a separate app: a prompt, a term
pack and tokenizer rules (for example, code identifiers in software texts
are not clickable).

Each text has a language, an explanation language and a domain, chosen when
it is added. Domains today: **general / academic** (the default; no
terminology hint to the AI), **software**, **medicine** and **law**.

## Principles

- **Stability and speed first.** This kind of app has been built many times;
  ours earns its place by being fast, reliable and open.
- **No server of ours.** The project runs no backend and holds no user data.
- **The user brings their own AI key** and pays their provider directly, or
  runs a local model for free.
- **Spend as few tokens as possible**, and show the user what each lookup
  cost.
- **Serious but soft UI.** No mascots, confetti or streak pressure; not cold
  and bureaucratic either. The app icon is the exception: a geometric fox
  reading a book (crates/cevirgec-app/ui/icon/), a logo that never appears
  inside the UI as a character.

## Decisions

### D1. Rust everywhere, including the UI

The whole application is Rust. No WebView, HTML or JavaScript at run time.

The UI uses **Slint**: native rendering, a declarative `.slint` language that
is compiled to Rust at build time, and support for desktop, Android and iOS.
Slint is available under GPLv3, which fits our license.

### D2. A UI-independent core

`crates/cevirgec-core` holds all logic (text, cards, scheduling, sync) and
knows nothing about windows or threads. Front ends are thin. This keeps the
logic fast to test and shared by every platform.

### D3. Languages

First: **Turkish, English, Spanish, Italian, Russian, Chinese, Japanese,
German**. More languages are added gradually.

- Word segmentation is generic from day one: Unicode UAX #29 for languages
  that separate words with spaces, and a dictionary segmenter (ICU4X) for
  Chinese and Japanese.
- **Lemmas.** The AI analysis also returns the word's lemma, and dictionary
  lookup and duplicate-card checks use it. Turkish is agglutinative, so this
  is required in the first release; German and Russian can follow.
- UI strings are English in the source, wrapped in `@tr()`, and translated
  through gettext `.po` files embedded in the binary.
- **Interface languages: Turkish and English, both complete.** The app opens
  in the operating system's language (read with `sys-locale`, since `LANG`
  does not exist on Windows), English when that is neither; Settings →
  Language overrides it and switches at once. More languages come later, each
  only when its `.po` file is complete.
- Fonts must be OFL-licensed and cover CJK. Until a CJK font is bundled,
  language names in the UI are written in the UI language ("Chinese"), not
  natively ("中文"), so they never show as empty boxes.
- Imported files must be UTF-8 (a BOM is fine). Guessing an 8-bit encoding
  wrongly would silently turn every "ş" into garbage; a clear "save it as
  UTF-8" message is better.

### D4. AI: bring your own key

- Providers: one OpenAI-compatible adapter (covers OpenRouter, Groq and local
  servers such as Ollama or LM Studio), plus Anthropic and Gemini.
- Several providers can be set up, each with its own address, model and
  key. The one in use is asked first; if it fails for a reason another
  provider would not share (rate limit, network, server error, an unusable
  answer), the next one in the list is asked. A rejected key stops there and
  is reported: the user fixes it rather than having requests quietly go
  elsewhere. Answers are cached under the model that actually answered.
- Speed: a lookup asks the model not to think (`reasoning_effort: none`,
  OpenRouter's `reasoning.effort`), stepping down to "low" and then to no
  parameter for models that refuse; what each model accepted is remembered
  for the session. Answers are streamed, so the panel shows them as they are
  written. When another provider is left to ask, one on the internet that
  has not started answering within 15 s (queued, overloaded) counts as
  failed and the next one is asked. With no other provider it is waited
  for: slow beats failed. Local servers get no such limit: loading a model
  can take longer.
- Keys are stored in the operating system's keychain and are never synced.
  Where no keychain exists (a server without a desktop session; Android until
  its store is wired up), the key lives in memory for the session only. It is
  never written to a file: a key in a plain file is one backup or sync away
  from leaking.
- With a key set, only `https://` provider addresses are accepted; plain
  `http://` only for the same computer (local servers).
- Model names live in configuration, never in code: providers rename and
  retire models often.
- The model that checks an answer must differ from the model that produced
  it.
- A saved analysis is frozen. Reviewing a card never calls the AI again, so
  what the user memorised is what they review.

### D5. Token economy

In order:

1. Term packs and dictionary data: zero tokens.
2. Cache keyed by the word and a digest of its context.
3. Batched requests, structured (schema-validated) JSON output.
4. A cheap model first; a larger one only when needed.
5. Prompt caching where the provider supports it.

Term packs are versioned open data, and a natural place for community
contributions.

### D6. Storage and sync without a server

- Each device keeps a local SQLite database.
- Each device appends its changes to its own log file. Sync means reading the
  other devices' logs and merging. Nobody overwrites anybody else's file, so
  sync conflicts cannot happen at the file level.
- Review history is append-only by nature, so a card's schedule is recomputed
  from its review log. Card edits use last-writer-wins.
- Backends: **WebDAV** first (works on every platform), and a **local folder**
  (for Syncthing, Dropbox and similar). Cloud APIs that need OAuth app
  registration come later.
- Optional end-to-end encryption, since data sits on third-party storage.
- How it was built: D16.

### D7. Spaced repetition

FSRS. Card modes (flashcard, cloze, typing) are a presentation layer only:
they never change which cards are due or when.

### D8. Platforms and distribution

Linux, Windows, macOS and Android, with installers (AppImage/Flatpak,
exe/msi, dmg, apk) on GitHub Releases, plus Flathub and F-Droid. iOS builds
are supported but not distributed for now: App Store terms conflict with
the GPL.

### D9. License and contributions

**AGPL-3.0-or-later.** The app runs locally, so for users this is the same as
the GPL. It also covers network use: anyone who offers a modified version as
a service must publish its source. An optional web sharing service may come
later, and the license has to be right before the first outside contribution.

Contributions come through pull requests with a DCO sign-off
(`git commit -s`).

### D10. Visual direction

Two themes that share one layout:

| | Paper (light) | Night (dark) |
|---|---|---|
| Background | `#F7F5F0` | `#15171C` |
| Surface | `#FFFFFF` | `#1E2128` |
| Text | `#1F2328` | `#E7E5E0` |
| Accent | `#2F6F6A` | `#E2A85B` |

Reading text uses Literata (serif); the UI uses Inter. On wide screens the
analysis sits in a side panel. On narrow screens and in focus mode it opens
inside the text, under the tapped sentence.

### D11. Not in the first release

- Exam simulation (timed tests, band scores). It may return later as a
  generic reading-practice mode.
- Any hosted service.

### D12. Term packs from Wiktionary

- Format: one JSON file per language pair, gzip-compressed, described in
  [term-packs.md](term-packs.md). Several senses per entry, with subject
  topics, so one general pack also serves software, medicine and law texts:
  senses matching the text's field come first.
- Content: built from Wiktionary with `cevirgec-packgen`, from Wiktextract
  data (kaikki.org). English → Turkish combines Turkish Wiktionary
  (definitions and examples in Turkish) with English Wiktionary
  (pronunciations, inflected forms, translation tables). Reproducible: the
  same dump gives the same pack.
- License: Wiktionary content is CC BY-SA 4.0, so the packs are too, with
  attribution in the pack, in the app next to every answer, and in the
  release zip. The app's code stays AGPL; a pack is data shipped alongside
  it, under its own license.
- Every word answers, rude ones included: a reader who meets one needs its
  meaning most. Rude senses keep their labels and are shown with a warning,
  never first. Personal names are left out (tens of thousands of surnames
  would bury real words).
- Only English → Turkish ships inside the app. Other pairs become optional,
  downloadable packs later; until then a pack file can be opened by hand.
- A pack answers without the sentence, so it cannot pick the sense in
  context the way the AI does. With a provider set up, the user can still
  ask the AI for this sentence.

### D13. Sharing cards as term packs

- A user's cards of one language pair can be written as a term pack, in the
  same format as any other pack, so sharing needs no new file type.
- Words and meanings only. The sentence a card was saved with is left out:
  it comes from a text the user read, often someone else's copyrighted work.
  Personal tags and review history stay private too.
- Always CC BY-SA 4.0, credited to a name the user types. A meaning may have
  come from the Wiktionary pack, and the app does not record which, so a
  more permissive license could not be offered honestly.

### D14. New-version notice

- The app can tell the user that a newer release is out. It asks GitHub's
  public API for the list of releases (all 0.x releases are pre-releases,
  which GitHub's "latest release" leaves out), at most once a day, in the
  background; failures are silent and retried the next day.
- Asked on first start, never assumed: GitHub is not our server, but the app
  would still reach out on its own, and GitHub sees the user's IP address.
  The answer can be changed in Settings, next to a plain description of what
  is sent (nothing about the user, their cards or their texts).
- "Later" hides that release until the next one. "Download" opens the
  release page in the browser; the app opens only the project's own release
  pages. Installed Windows copies update themselves instead (D15).

### D15. Signed releases and updating in place

- Windows gets a per-user installer (Inno Setup, `%LOCALAPPDATA%\Programs`,
  no administrator rights) and a portable zip. Uninstalling asks before it
  deletes the user's data; the default answer keeps it.
- Every release file is signed with minisign (Ed25519, not minisign 2's
  SLH-DSA, which verifiers do not read yet). The secret key exists only in
  the repository's Actions secrets and the maintainer's offline backup; the
  public key is `packaging/minisign.pub`, built into the app. A release
  without the secret fails instead of going out unsigned.
- The trusted comment of each signature is `file:<file name>`, and the app
  checks it: a genuine but older installer cannot be offered as a newer one.
- Only an installed Windows copy (one with the uninstaller next to it)
  updates itself, and only after the user presses "Update": it downloads the
  installer and its signature from the project's own release URLs, checks
  them, keeps nothing that fails, and runs the installer silently when the
  user presses "Restart and update". The portable zip and Linux keep the
  "Download" button; Linux will update in place once there is an AppImage.
- minisign is about the file's origin; Windows SmartScreen wants an
  Authenticode signature, a separate matter (planned: SignPath Foundation's
  free certificate for open-source projects).

### D16. Sync, as built

D6 in practice (v0.6.0):

- The sync folder is `cevirgec-sync/v1/<device id>/NNNNNNNN.jsonl.gz`: each
  device adds numbered, never-changed files to its own folder, at most 500
  events each. `v1` is the format; an encrypted format will use other names,
  which v1 readers leave alone.
- Every local change is written, in the same transaction, to an outbox
  table; uploaded events are removed from it. Data from before sync is copied
  to the outbox once, on upgrade.
- Applying is order-independent and idempotent: adds by id, edits
  last-writer-wins by (time, event id), deletes are permanent, and a change
  whose card or text has not arrived waits. Two cards for the same word (added
  on two devices) are both kept; reading shows the one added first and counts
  the answers of both, and deleting removes both.
- Synced: cards, reviews, texts, cached AI answers, course progress (D22).
  Not synced: settings, term packs, keys. A kind of event an older version
  does not know is skipped, not an error.
- Storage: WebDAV (PROPFIND/GET/PUT/MKCOL, `If-None-Match: *` so nothing is
  overwritten, HTTPS only except to this computer, app password in the
  keychain) and a local folder (written under a temporary name, then
  renamed). Connecting keeps the settings only after a first sync works.
- A damaged file stops that device's sync without advancing past it, so
  nothing is skipped silently.
- End-to-end encryption: D17.

### D17. End-to-end encrypted sync

Decided 13 Dec 2026 (format `e1`):

- On by default for a new connection: connecting asks for a passphrase. An
  unencrypted sync stays possible (a folder of one's own), but has to be
  chosen. A device already syncing unencrypted is invited once to switch.
- A random data key encrypts the data. The passphrase (Argon2id, 64 MiB,
  3 passes) and a recovery key each lock a copy of it in
  `cevirgec-sync/e1/keys/NNNNNNNN.json`; the highest number is current. So a
  new passphrase only writes a new keys file: nothing is re-encrypted, and
  files are still never written over.
- The recovery key (52 characters, shown once when encryption is set up)
  resets a forgotten passphrase. Without either, the copy on the storage is
  lost, but every device still has its own data and can upload it again.
- Files: `cevirgec-sync/e1/<device>/NNNNNNNN.bin`, gzip as in v1, then
  XChaCha20-Poly1305 with a random nonce. The file's own path is
  authenticated with it, so files cannot be swapped or replayed under
  another name.
- Each device keeps the data key (not the passphrase) in the keychain, with
  the key's id; a different id on the storage (sync reset) asks again.
- Switching: everything is uploaded again encrypted, other devices' last
  unencrypted files are read once more, and then, after the user says yes,
  the unencrypted `cevirgec-sync/v1` folder is deleted. Devices still on an
  older version keep writing v1: update all of them.
- Crates: RustCrypto `argon2` and `chacha20poly1305`, pure Rust, so they do
  not depend on the ring / aws-lc choice of the TLS stack.

### D18. The reading text lays itself out

Built 13 Dec 2026 (replaces the reading page's `TextInput`):

- Slint's `TextInput` cannot set the line height, style single words or say
  which word the mouse is over; its `StyledText` cannot report a mouse
  selection. So the text is laid out in Rust with **parley**, the engine,
  version (0.12) and settings Slint itself uses, with the same font file:
  a line Slint draws as a plain `Text` (its own line box, centred) lands
  where the layout put it. Checked on screen: selection and underlines sit
  exactly under their letters.
- The UI asks through pure callbacks inside its bindings (lines in view,
  rectangles of a range, bars under words, the offset at a point), so it
  asks again by itself when the text, width, scroll or selection change.
  Only the lines in view are drawn; the layout is cached per text and width.
- Selection is ours: press, drag, release. A click selects the word; a drag
  is widened to whole words. Ctrl+C copies through a hidden field.
- Words that already have a card (by term or lemma, same language pair) are
  underlined. Inflected forms are not found yet (needs a lemmatiser), nor
  multi-word cards.
- Line height 1.65 × 19 px.
- Now possible, not done: looking a word up when the mouse rests on it.

### D19. Practice

Built 13 Dec 2026:

- A practice page beside review, with exercises made from the cards of the
  open text's language pair: meaning (word → pick the meaning), word
  (meaning → pick the word), matching (five pairs), fill the gap (the card's
  own sentence, the word in the form it has there) and spelling (type the
  word). Mixed takes turns. Ten questions a session.
- **Separate from review:** nothing is saved and the FSRS schedule never
  changes. FSRS is tuned for one kind of answer; an easy four-option
  question would make cards look learnt too early.
- Wrong options come from the user's other cards, so it is offline and
  free. At least 4 usable cards (one per word, with a meaning). Each card
  is asked once before any comes again.
- Typed answers ignore case, spaces and punctuation (Turkish casing rules
  for Turkish); a letter off (5-9 letters) or two (10+) counts as right,
  and the right spelling is shown.
- Later: listening and speaking exercises (to be researched).

### D20. Offline translation

Built 13 Dec 2026. Translating without a cloud service, in two ways:

- **Built in:** Firefox's translation models (Mozilla, MPL-2.0), run inside
  the app by `fxtranslate` 0.5 (MPL-2.0), a Rust port of Firefox's engine. No
  server, no key, no GPU; one small model per direction (en→tr is 17 MB,
  about 150 MB of memory while translating, a sentence in 15-35 ms on one
  core). Every model translates to or from English; other pairs go through
  English (de→tr = de→en, then en→tr). `fxtranslate` is young (since July
  2026, one maintainer) but checked against the C++ engine by its author;
  its `fast` feature builds a small C++ shim, so a C++ compiler is needed to
  build çevirgeç (as `ring` already needs a C one).
- **Run by the user:** Ollama, LM Studio and llama.cpp are OpenAI-compatible,
  so they are AI providers with their addresses filled in (LM Studio
  `localhost:1234/v1`, llama.cpp `localhost:9931/v1`, from their docs in
  December 2026; Ollama was already a preset). LibreTranslate is not: it has
  its own small client (`POST /translate`) and translates sentences only.

Why both: the built-in models need nothing from the user but only
translate; the user's own LLM also explains words, but needs installing and
a stronger computer (about 8 GB of memory for a 4B model). The user asked
for no extra setup where it can be avoided, and step-by-step guides where it
cannot.

- **Downloads:** models come from this repository's `models-v1` release, not
  from Mozilla's CDN (the engine's author asks users to host them).
  `.github/workflows/models.yml` mirrors Mozilla's registry there (the
  smallest model of each pair, gzipped, with `models.json`: sizes and
  SHA-256). The app downloads a pair, checks every file, and moves it into
  place only when whole. A published release is never changed: new models
  go into a new release. `CEVIRGEC_MODEL_MIRROR=<folder>` serves the same
  files from a folder, for development.
- **Order for "Translate sentence":** a cached AI translation (free, and
  better), then the built-in models, then LibreTranslate if set, then the AI
  providers. A local translation that fails goes on to the next.
- **Words:** with no AI provider, a word no term pack knows is translated
  in its sentence and found in the translation through the model's
  attention (`translate_aligned`): the target pieces that look most at the
  word, or give it at least 30% of their attention, in the run that gives it
  the most. Shown as "a rough guess" with the whole sentence's translation.
  Tried on en→tr: right or close for most words (consensus → fikir
  birliğine, silent → sessiz); none for phrasal verbs (took off).
- **Not cached:** local translations are quick to make again, and the AI
  cache syncs to the user's other devices.
- **One thread** owns the loaded models (the engine cannot move between
  threads) and takes jobs from a channel; deleting a model waits until it
  has let go of the files (Windows cannot delete a file in use).
- **Phones:** only the built-in models and "a model on your computer" (an
  Ollama on the same Wi-Fi). Builds for Android since D21; not tried on a
  phone yet.
- Rejected: CTranslate2 (C++ and CMake), Helsinki OPUS-MT through candle
  (470 MB per direction, few converted pairs), NLLB-200 (CC-BY-NC), MADLAD
  (3B parameters, too heavy for this use).

### D21. Android

Built 13 Dec 2026. The same app as on the desktop, as an APK.

- **One code base:** `crates/cevirgec-android` is only the entry point, a
  `cdylib` that Android loads and starts at `android_main`; it opens the
  same window as the desktop (`cevirgec_app::open_app`) on the app's private
  folder. Slint draws with its Android backend (android-activity), with the
  same software renderer as on the desktop. Everything Android-only is
  behind `cfg(target_os = "android")`, so desktop builds are unchanged.
- **Packaged with cargo-apk2**, without Gradle: Cargo.toml carries the
  manifest (package `io.github.semihturker0.cevirgec`, Android 8.0 / API 26
  and newer, 64-bit ARM only, INTERNET the only permission).
- **A small Java activity** (`MainActivity`, extends NativeActivity) for
  what Android hands to an activity and not to native code: the system file
  picker's answer and text shared from other apps. It copies the picked
  file into the app's cache and passes the path to Rust, so a text goes
  through the same import checks as on the desktop. The other way, Rust
  calls Java through JNI (`jni` 0.22, the version Slint uses), for example
  to open links in the browser.
- **One window:** the activity is `singleTask`, and redraws instead of
  restarting on rotation, keyboard or theme changes: the Rust app is not
  made to start twice.
- **Signing:** every release APK with one key, kept in the repository's
  secrets and in the maintainer's backup; Android installs an update only
  with the key it was first installed with. The release fails without it.
  The APK also gets a minisign signature, like the other files. Builds on
  every push are signed with a key made for that run, for trying only.
- **Not in releases until the phone layout:** the window is laid out for a
  desktop (at least 960 px wide), so 1.0 ships Windows and Linux only; the
  release job comes back (commit ef53be7) once phones have their layout.
- **Not yet:** saving API keys and the sync key (keyring's Android store is
  not turned on, so they are kept for the session only, as on a desktop
  without a keychain); term packs from files and exporting cards (no save
  dialog); showing the log; Google Play and F-Droid (D8).

### D22. The course

Shipped in 1.1 (Dec 2026): an English course for Turkish speakers, A1 to
C2 (six levels, 60 units, 250 lessons, about 2,300 words), with the fox from the app icon keeping the learner company. Written by
the project, not generated at run time, so it works offline and every user
sees the same lessons.

- **Content:** one TOML file per lesson under `course/en-tr/<level>/<unit>/`,
  a `unit.toml` naming each unit; file names give the order. A lesson has
  words (English, Turkish, an example sentence), a short grammar note, and
  exercises written by hand: put words in order, choose, fill a gap,
  translate. Answers are written out, not numbered, so a reviewer reads them
  and options can move. Words come from openly licensed sources (no Oxford
  3000/5000 or English Vocabulary Profile, which are not): the New General
  Service List (NGSL 1.2, CC BY-SA 4.0) and, from C1, the New Academic Word
  List by the same authors (NAWL 1.2, CC BY-SA 4.0), with a few words a lesson needs
  that it lacks (country names, goodbye, zero...) and, at C2, words derived
  from list words (misunderstand, well-known). Drafts are written with
  help and reviewed by the maintainer.
- **Shape:** each unit has three or four lessons and ends with a review
  lesson of exercises only. A lesson's example sentence must contain its
  word as written (checked), so words are listed in their base form; grammar
  not yet taught is kept out of a lesson's examples. British spelling.
- **License:** the course is CC BY-SA 4.0, a separate work shipped with the
  app like the term pack, so taking words from the NGSL and NAWL raises no question
  of mixing licenses (`course/ATTRIBUTION.md`).
- **Checked like code:** `course::Course::load` reports every problem with
  its file (unknown fields included, so a misspelt one is never ignored); a
  test loads the real course, so a broken lesson fails CI.
- **Exercises from words** reuse practice (D19): the lesson's words become
  cards for the moment, never stored.
- **Progress** is kept per lesson id (each file carries a stable `id`, so
  renaming a file keeps progress): when it was first finished and the best
  score. It syncs as `LessonDone`; merging takes the earliest time and the
  best score, so devices agree in any order. "I know this level" marks its
  lessons done without a score; a skip never hides a real score.
- **Order:** on the path a lesson opens after the one before it; from the
  topic list every lesson opens.
- **Words to cards:** at the end of a lesson its words are listed, all
  ticked; the user unticks what they do not want and adds the rest.
- **The fox** (`ui/fox.slint`) is generated from `ui/icon/fox-mascot.svg`
  by `ui/icon/make_fox.py`. Slint's software renderer cannot rotate
  elements, so the script turns each part corner by corner (sin/cos) in
  Slint; positions are written as whole numbers, since Slint formats
  fractions in the user's language ("202,4"). Animations run on events (a
  blink every few seconds, joy on a right answer), never every frame.

## First release (MVP)

1. Linux and Windows desktop.
2. Paste or import text → tap a word → AI analysis with your own key → card →
   FSRS review.
3. SQLite and one term-pack format.
4. Then WebDAV sync, then Android.

## Open questions

- The Android app (D21) builds and is packaged by CI, but has not been
  opened on a phone yet.
- TLS crypto provider: `ring` today (builds everywhere with only a C
  compiler). rustls now marks it deprecated because it has no post-quantum
  key exchange. Move to aws-lc once Windows and Android builds are set up and
  it is known to build there.
- Words Wiktionary has no Turkish for (for example "commit") are not in
  the pack; hand-made field packs could fill such gaps.
