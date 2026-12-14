# çevirgeç

Read anything in a foreign language, tap a word, understand it in context,
and keep it with spaced repetition. Written entirely in Rust.

- **Bring your own AI key.** No server, no account. Your key stays in your
  operating system's keychain; you pay your provider directly, or run a
  local model for free.
- **Term packs first, AI second.** Known terms cost zero tokens.
- **Sync through storage you already have** (WebDAV, a synced folder).
- **An English course for Turkish speakers**, A1 to C2: 250 lessons with
  words, grammar and exercises, and a fox for company. Works offline.
- Linux, Windows, macOS and Android; iOS later.

> Status: 1.1 for Windows and Linux. Android builds, but is not released
> yet: it still needs a layout for phones.

## Install

Windows: download `cevirgec-<version>-windows-x64-setup.exe` from
[Releases](https://github.com/semihturker0/cevirgec/releases) and run it. It
installs for your user only, without administrator rights, adds cevirgec to
the Start menu, and can be removed in **Settings → Apps**; it asks before
deleting your cards and settings. For a portable copy, take
`cevirgec-<version>-windows-x64.zip` instead, unzip it and run
`cevirgec.exe`. The app is not Authenticode-signed yet, so Windows
SmartScreen may warn before the first start ("More info" → "Run anyway").

Linux (x86-64, glibc 2.35 or newer: Ubuntu 22.04, Debian 12, Fedora 36 and
later): download `cevirgec-<version>-linux-x64.tar.gz`, unpack it and run
`./install.sh`. It installs for your user only (no root) and adds cevirgec to
the applications menu; `./install.sh --uninstall` removes it again and keeps
your data. You can also start `./cevirgec` straight from the folder. The API
key is kept in the Secret Service (GNOME Keyring, KWallet) when one runs.

Android (8.0 or newer, 64-bit ARM): not in the releases yet, as the app still
lays itself out for a desktop window. To try it anyway, every build on
[Actions](https://github.com/semihturker0/cevirgec/actions/workflows/build.yml)
leaves a `cevirgec-android` APK (signed with a key made for that build, so
remove an earlier one first). API keys and the sync passphrase are not saved
on Android yet: the app keeps them until it is closed, then asks again.

Other systems: build from source (below).

If something goes wrong, the log is next to your data: `%APPDATA%\cevirgec\cevirgec.log`
on Windows, `~/.local/share/cevirgec/cevirgec.log` on Linux. It holds no API
keys; attach it to a bug report. On Android it is in the app's private
storage, which no other app can read; there is no way to share it yet.

## Build

```bash
cargo run -p cevirgec-app                 # desktop window
cargo run -p cevirgec-app --bin snapshot -- --dark --out night.png   # render without a screen
cargo test --workspace
```

Android (an APK for 64-bit ARM phones) needs the Android SDK (build-tools
and platform 36), the NDK (r30), a JDK, the Rust target and
[cargo-apk2](https://crates.io/crates/cargo-apk2):

```bash
rustup target add aarch64-linux-android
cargo install --locked cargo-apk2
export ANDROID_HOME=/path/to/sdk ANDROID_NDK_ROOT=/path/to/sdk/ndk/30.0.16248370 JAVA_HOME=/path/to/jdk
cargo apk2 build -p cevirgec-android            # debug APK, signed with ~/.android/debug.keystore
cargo apk2 run -p cevirgec-android              # the same, installed and started on a phone over adb
```

A release build (`--release`) needs a keystore of your own:
`CARGO_APK_RELEASE_KEYSTORE` and `CARGO_APK_RELEASE_KEYSTORE_PASSWORD`. The
Android part lives in `crates/cevirgec-android`: the entry point, and a small
Java activity for the file picker and sharing.

## First steps

On first start a short tour runs in a bar above the page: tap a word, keep it
as a card, find your cards and reviews, add your own text. It moves on by
itself when you have done what it asks. **Settings → How to use** starts it
again, or the tours on practice, AI and offline translation, sync, and term
packs.

## Texts

Open **Texts** to paste a text or open a file (`.txt`, `.md`, `.srt`,
`.vtt`), and choose its language, the language to explain words in, and its
field: general / academic, software, medicine or law. Subtitles lose their numbers, timestamps and tags and become
paragraphs; lines broken mid-sentence (as when copying from a PDF) are
joined. Files must be UTF-8. The last text you read opens on start.
Picked the wrong language or field? The pencil next to them above the text
changes them; cards already saved from the text keep theirs.

On Android, **Open a file…** shows the phone's file picker, and text can also
come from another app: select it there, choose **Share → çevirgeç**, and it
lands in this form, ready for its languages.

## Cards

**Cards** lists everything you saved, newest first, with when each card is
due. Search by word, meaning or tag. Open a card to change its meaning or
add tags (separated by spaces or commas), or to delete it. The word and its
sentence stay as they were saved. **Share as a term pack** writes your
words and meanings (not the sentences) to a file others can open under
**Term packs**; such packs are CC BY-SA 4.0, credited to the name you give.

## Course

**Course** is an English course for Turkish speakers, from A1 (first words)
to C2 (idioms, irony, academic writing): six levels, 60 units, 250 lessons
and about 2,300 words. Each lesson shows its words with an example
sentence, explains one piece of grammar in Turkish, and ends with exercises:
choose, fill the gap, put the words in order, translate, and practice made
from the lesson's words. Capitals and punctuation do not matter in a
translation, and a small typo still counts, with the right spelling shown.

Lessons open one after another on **Path**; **Topics** opens any lesson
directly (say, *present perfect* or *phrasal verbs*). **I know this level**
skips a level you have already mastered. At the end of a lesson its words
are listed, all ticked: untick the ones you know and add the rest to your
cards, where review takes over. Your progress syncs with the rest (see
*Sync*).

The lessons live in `course/en-tr/` as plain TOML files, one per lesson;
their words are chosen from the New General Service List and the New
Academic Word List (CC BY-SA 4.0, `course/ATTRIBUTION.md`).

## Term packs

A term pack is a dictionary inside the app: words it knows are answered
offline, at once and for free. cevirgec comes with an English → Turkish
pack built from Wiktionary (about 70,000 entries). Tap a word and the panel
shows the best sense for the text's field, with its other senses below;
pick another one before adding the card. Rude senses are marked and never
shown first. A pack cannot read the sentence, so with an AI provider set up
you can still ask about the word in this context.

**Term packs** lists the installed packs with their license, turns them on
and off, removes them, and installs a pack from a `.json` or `.json.gz`
file. The format is in [docs/term-packs.md](docs/term-packs.md).

## AI provider

Words that are not in a term pack go to your own OpenAI-compatible
provider (OpenRouter, Gemini, Groq, or one on your computer: see *Offline
translation*). Set it
up in **Settings**: address, model id and API key, then **Try it**.

You can add several providers, each with its own key (**Add provider**
offers OpenRouter, Gemini, Groq and Ollama with their addresses filled in).
The one marked with a dot is asked first; when it fails (its rate limit, its
network, an unusable answer) the next one answers instead. A rejected key is
reported rather than skipped. The reading panel's **Change** switches
provider and model in one place.

- The key is kept in the operating system's keychain (Windows Credential
  Manager, macOS Keychain, Secret Service on Linux). Where there is none, it
  is held in memory until the app closes and is never written to disk.
- With a key, the address must use `https://` (plain `http://` is allowed
  only for a server on the same computer).
- Answers are cached locally: the same word in the same sentence costs
  nothing the second time.

For development, environment variables override the saved settings:

```bash
export CEVIRGEC_AI_MODEL="<model id from your provider>"
export CEVIRGEC_AI_BASE_URL="https://openrouter.ai/api/v1"   # the default
read -rs CEVIRGEC_AI_KEY && export CEVIRGEC_AI_KEY            # typed, not echoed or kept in history
cargo run -p cevirgec-ai --bin ai-probe                       # one real lookup: answer, tokens, time
```

## Offline translation

**Settings → Offline translation** translates without a cloud service:

- **Built-in:** download a translation model for each direction you need
  (English → Turkish is 16 MB). Sentences are then translated on your
  computer, with no internet and no AI provider; with no AI provider, a word
  no term pack knows is translated in its sentence too, as a rough guess.
  Pairs without English go through English (German → Turkish needs
  German → English and English → Turkish). The models are Mozilla's
  Firefox Translations models (MPL-2.0), run inside çevirgeç; no graphics
  card needed, about 150 MB of memory while translating.
- **Ollama, LM Studio, llama.cpp:** step-by-step setup, then **Add as AI
  provider** fills in its address. These run a language model on your
  computer, which also explains words; they need a stronger computer (about
  8 GB of memory for a 4B model).
- **LibreTranslate:** a translation server you run yourself; enter its
  address and **Use it**. Sentences only.

On a phone, the same section offers the built-in models and a model running
on your computer over the same Wi-Fi.

## Sync

Keep your cards, reviews, texts, AI answers and course progress the same on several devices,
through storage you already have. In **Settings → Sync**:

- **WebDAV**: the address, your user name and an *app password* (one made
  just for cevirgec in the storage's settings, not your main password). For
  [Koofr](https://koofr.eu), whose free plan includes WebDAV, the address is
  `https://app.koofr.net/dav/Koofr`; Nextcloud and ownCloud work too. The
  password is kept in your system's keychain.
- **Folder**: any folder another tool keeps in sync (Syncthing, Dropbox,
  OneDrive, a network drive).

**Connect** tries once and keeps the connection only if that works. After
that cevirgec syncs a few seconds after it starts, every minute while there
are changes to send, every five minutes otherwise, and on **Sync now**.

Each device only adds new files to its own folder in `cevirgec-sync/`, so
devices never overwrite each other. If the same card is edited on two
devices, the later edit wins; a delete wins over edits; a word added as a card
on two devices becomes one card with the answers from both. Settings, term
packs and keys are not synced.

**End-to-end encryption** is on by default when you connect: choose a
passphrase, and everything is encrypted on your device (XChaCha20-Poly1305,
key from the passphrase with Argon2id) before it reaches the storage, which
cannot read it. Type the same passphrase once on each of your devices. When
encryption is set up you are shown a **recovery key** once: keep it, it sets
a new passphrase if you forget yours. A sync that was unencrypted before is
offered the switch; after it, the old unencrypted copy can be deleted from
the storage (update çevirgeç on all your devices first). Details:
[decisions D17](docs/decisions.md).

## Updates

On first start cevirgec asks whether to tell you about new versions. If you
agree, it asks GitHub for the list of releases at most once a day (GitHub
sees your IP address; nothing about you, your cards or your texts is sent)
and shows a notice. Change it, or check at once, in **Settings → Updates**.

On Windows, a copy installed with the setup program updates itself:
**Update** downloads the new installer, checks its signature, and **Restart
and update** installs it and opens the new version. A file whose signature
does not check out is never installed. The portable zip, Linux and
Android show a **Download** button that opens the release page instead.

Every release file has a [minisign](https://jedisct1.github.io/minisign/)
signature next to it (`.minisig`). To check one by hand:

```
minisign -V -P RWSbtDfdCMOamxbbEf6WH8ra4b8KMbyPEJHnyBvzs/UO2Fj0KMGjxV+4 -m <file>
```

The key is also in [packaging/minisign.pub](packaging/minisign.pub).
Windows files are also Authenticode-signed once the project's
[code signing policy](CODE_SIGNING.md) is in effect.

## Privacy

çevirgeç has no server and no account, and collects nothing about you. It
connects to other systems only in these cases, each of which you choose:

- **Your AI providers**, at the addresses you enter in **Settings → AI
  provider**: when you look up a word that no term pack knows, the word, its
  sentence and the two languages are sent to the one in use (and, if it
  fails, to the next one you set up). The provider's own privacy
  policy applies. With no provider set, nothing is sent.
- **GitHub, for translation models**, when you open **Settings** (the list
  of models) and when you press **Download** there: the files come from
  this project's releases. Translating with them sends nothing anywhere.
- **Your own translation server**, if you set one in **Settings → Offline
  translation** (LibreTranslate): sentences you translate are sent to the
  address you entered. A server on your computer keeps them there.
- **GitHub, for new versions**, only if you said yes to the question on first
  start (or turned it on in **Settings → Updates**): at most once a day it
  asks GitHub for the list of releases. GitHub sees your IP address, as with
  any web page; nothing about you, your cards or your texts is sent.
- **GitHub, for an update**, when you press **Update** or **Download**: the
  release files are downloaded from the project's release page.
- **Your sync storage**, only if you connect one in **Settings → Sync**: your
  cards, reviews, texts and AI answers are copied to the WebDAV address or
  folder you chose, encrypted end to end unless you turned that off (see
  *Sync*).

Cards, texts and settings stay on your computer or phone, in the data folder
named in *Install*. The API key stays in your operating system's keychain
(on Android, for now, only in memory while the app runs).

This program will not transfer any information to other networked systems
unless specifically requested by the user or the person installing or
operating it.

## Layout

```
crates/cevirgec-core   UI-independent logic (text, cards, scheduling, cache)
crates/cevirgec-ai     AI providers (prompt, HTTP request, answer checks), offline translation
crates/cevirgec-app    Slint front end; translations in lang/
crates/cevirgec-android Android entry point (cargo-apk2) and its Java activity
crates/cevirgec-packgen Builds term packs from Wiktionary data (docs/term-packs.md)
packs/                 Term packs built into the app (CC BY-SA, see packs/README.md)
course/en-tr/          The English course for Turkish speakers, one TOML file per lesson (CC BY-SA)
packaging/linux/       Desktop entry and user install script for the Linux release
packaging/android/     Setup for building the APK on GitHub's runners
```

## Code signing policy

See [CODE_SIGNING.md](CODE_SIGNING.md). Free code signing provided by
[SignPath.io](https://about.signpath.io/), certificate by
[SignPath Foundation](https://signpath.org/).

## License

AGPL-3.0-or-later. Fonts: Inter and Literata, SIL Open Font License 1.1
(`crates/cevirgec-app/ui/fonts/`). The built-in term pack is content from
Wiktionary under CC BY-SA 4.0, a separate work shipped alongside the app
(`packs/ATTRIBUTION.md`). The course (`course/`) is likewise a separate
work under CC BY-SA 4.0; its words are chosen from the New General Service
List and the New Academic Word List by Browne, Culligan and Phillips (CC BY-SA 4.0, `course/ATTRIBUTION.md`). Offline translation uses `fxtranslate` (MPL-2.0)
and downloads Mozilla's Firefox Translations models (MPL-2.0) on request;
they are not shipped with the app. Contributions are welcome via pull
request; please sign off your commits (`git commit -s`, DCO).
