//! Offline translation on this computer (decisions.md, D20).
//!
//! Firefox's translation models (Mozilla, MPL-2.0): one small model per
//! direction, to or from English (en→tr is 17 MB), run on the CPU by
//! `fxtranslate`, a Rust port of Firefox's engine. No server, no key, no
//! network once a model is on disk. Pairs without English go through it:
//! de→tr is de→en, then en→tr.
//!
//! A model is a folder with three files, as Mozilla exports them:
//! `model.<pair>.intgemm.alphas.bin`, `vocab.<pair>.spm` (or `srcvocab` and
//! `trgvocab` for pairs with two scripts) and `lex.*.s2t.bin` (the lexical
//! shortlist: faster, and needed for the reference output).

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use fxtranslate::engine::Engine;
use fxtranslate::shortlist::Shortlist;
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// The release of this repository that holds the models (see
/// .github/workflows/models.yml). Never changed once published: new models
/// go into a new release, and the app is pointed at it.
pub const MODELS_RELEASE: &str = "models-v1";

/// The language every model translates to or from.
const PIVOT: &str = "en";

/// What models-v1 offers (its models.json, written by
/// .github/scripts/mirror_models.py).
#[derive(Debug, Clone, Deserialize)]
pub struct Catalog {
    pub pairs: BTreeMap<String, PairInfo>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PairInfo {
    pub architecture: String,
    pub files: Vec<FileInfo>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FileInfo {
    /// "model", "vocab", "srcvocab", "trgvocab" or "lex".
    pub kind: String,
    /// The file in the release (gzipped).
    pub name: String,
    /// Unzipped size and SHA-256, checked after download.
    pub size: u64,
    pub sha256: String,
    pub download_size: u64,
}

impl PairInfo {
    /// Bytes to download.
    pub fn download_size(&self) -> u64 {
        self.files.iter().map(|f| f.download_size).sum()
    }
}

impl Catalog {
    pub fn parse(json: &[u8]) -> Result<Catalog, String> {
        serde_json::from_slice(json).map_err(|e| format!("model list: {e}"))
    }

    /// The models needed for `source` → `target`: the pair itself, or both
    /// halves through English. Empty if there is no way.
    pub fn route(&self, source: &str, target: &str) -> Vec<String> {
        route(source, target, |pair| self.pairs.contains_key(pair))
    }
}

/// Where model files come from: the models release, or a folder in tests.
pub trait ModelSource {
    /// A whole file of the release; `progress(bytes so far)` as it comes.
    fn get(&self, name: &str, progress: &mut dyn FnMut(u64)) -> Result<Vec<u8>, String>;
}

/// The models release on GitHub.
pub struct GitHubModels {
    pub app_version: String,
}

impl ModelSource for GitHubModels {
    fn get(&self, name: &str, progress: &mut dyn FnMut(u64)) -> Result<Vec<u8>, String> {
        crate::update::download_release_file(MODELS_RELEASE, name, &self.app_version, |n, _| {
            progress(n)
        })
    }
}

/// A folder laid out like the models release (made by mirror_models.py):
/// for developers and tests, through CEVIRGEC_MODEL_MIRROR.
pub struct FolderModels {
    pub dir: PathBuf,
}

impl ModelSource for FolderModels {
    fn get(&self, name: &str, progress: &mut dyn FnMut(u64)) -> Result<Vec<u8>, String> {
        // Release file names only: nothing outside the folder.
        if name.contains(['/', '\\']) || name.starts_with('.') {
            return Err(format!("not a model file name: {name}"));
        }
        let bytes = std::fs::read(self.dir.join(name)).map_err(|e| format!("{name}: {e}"))?;
        progress(bytes.len() as u64);
        Ok(bytes)
    }
}

/// The models for `source` → `target`, given which pairs exist.
fn route(source: &str, target: &str, exists: impl Fn(&str) -> bool) -> Vec<String> {
    let direct = format!("{source}-{target}");
    if source == target {
        return Vec::new();
    }
    if exists(&direct) {
        return vec![direct];
    }
    let (first, second) = (format!("{source}-{PIVOT}"), format!("{PIVOT}-{target}"));
    if source != PIVOT && target != PIVOT && exists(&first) && exists(&second) {
        return vec![first, second];
    }
    Vec::new()
}

/// The models on this computer, in folders named by pair under `root`.
pub fn installed(root: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut pairs: Vec<String> = entries
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|name| is_pair(name) && ModelFiles::find(&root.join(name)).is_ok())
        .collect();
    pairs.sort();
    pairs
}

/// Whether the models under `root` can translate `source` → `target`
/// (directly or through English). Reads the folder: cheap, but not free.
pub fn can_translate(root: &Path, source: &str, target: &str) -> bool {
    let have = installed(root);
    !route(source, target, |p| have.iter().any(|h| h == p)).is_empty()
}

/// "en-tr", "zh_hant-en": letters, "_" and one "-". Nothing that could
/// leave the models folder.
fn is_pair(name: &str) -> bool {
    let mut parts = name.split('-');
    let ok = |p: Option<&str>| {
        p.is_some_and(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_lowercase() || c == '_'))
    };
    ok(parts.next()) && ok(parts.next()) && parts.next().is_none()
}

/// Downloads `pair`'s model into `root/pair`, checking every file against
/// the catalog. Written to a temporary folder first and moved into place
/// only when complete, so a model on disk is always whole. `progress(done,
/// total)` in downloaded bytes. **Blocks**: call from a background thread.
pub fn install(
    source: &dyn ModelSource,
    catalog: &Catalog,
    root: &Path,
    pair: &str,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(), String> {
    if !is_pair(pair) {
        return Err(format!("not a language pair: {pair}"));
    }
    let info = catalog
        .pairs
        .get(pair)
        .ok_or_else(|| format!("no model for {pair}"))?;
    let total = info.download_size();
    let temp = root.join(format!(".{pair}.part"));
    let _ = std::fs::remove_dir_all(&temp);
    std::fs::create_dir_all(&temp).map_err(|e| format!("{}: {e}", temp.display()))?;
    let mut done = 0;
    for file in &info.files {
        let gz = source.get(&file.name, &mut |n| progress(done + n, total))?;
        done += gz.len() as u64;
        let plain = unzip_checked(&gz, file)?;
        let name = disk_name(&file.kind, pair)
            .ok_or_else(|| format!("unknown model file kind {}", file.kind))?;
        std::fs::write(temp.join(name), plain).map_err(|e| e.to_string())?;
    }
    let target = root.join(pair);
    let _ = std::fs::remove_dir_all(&target);
    std::fs::rename(&temp, &target).map_err(|e| format!("{}: {e}", target.display()))
}

/// Deletes an installed model.
pub fn remove(root: &Path, pair: &str) -> Result<(), String> {
    if !is_pair(pair) {
        return Err(format!("not a language pair: {pair}"));
    }
    match std::fs::remove_dir_all(root.join(pair)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

/// Unzips a downloaded file and checks it is the one the catalog names.
fn unzip_checked(gz: &[u8], file: &FileInfo) -> Result<Vec<u8>, String> {
    let mut plain = Vec::with_capacity(file.size as usize);
    flate2::read::GzDecoder::new(gz)
        .take(file.size + 1)
        .read_to_end(&mut plain)
        .map_err(|e| format!("{}: {e}", file.name))?;
    let hash: String = Sha256::digest(&plain)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if plain.len() as u64 != file.size || hash != file.sha256 {
        return Err(format!(
            "{} is damaged (size or checksum differs)",
            file.name
        ));
    }
    Ok(plain)
}

/// The file's name on disk, as Mozilla exports it (see ModelFiles::find).
fn disk_name(kind: &str, pair: &str) -> Option<String> {
    let compact = pair.replace('-', "");
    Some(match kind {
        "model" => format!("model.{compact}.intgemm.alphas.bin"),
        "vocab" => format!("vocab.{compact}.spm"),
        "srcvocab" => format!("srcvocab.{compact}.spm"),
        "trgvocab" => format!("trgvocab.{compact}.spm"),
        "lex" => format!("lex.50.50.{compact}.s2t.bin"),
        _ => return None,
    })
}

/// Why a local translation could not be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalError {
    /// These models are needed and not installed (empty: no model exists
    /// for the pair).
    NotInstalled(Vec<String>),
    Failed(String),
}

/// Translates with the installed models, loading each once. Lives on one
/// thread (the engine cannot be shared between threads): make one where the
/// translating happens. Loading a model takes some tens of milliseconds.
pub struct LocalTranslator {
    root: PathBuf,
    loaded: RefCell<HashMap<String, Rc<LocalModel>>>,
}

impl LocalTranslator {
    pub fn new(root: PathBuf) -> LocalTranslator {
        LocalTranslator {
            root,
            loaded: RefCell::new(HashMap::new()),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The models `source` → `target` needs, with what is installed.
    pub fn needs(&self, source: &str, target: &str) -> Vec<String> {
        let have = installed(&self.root);
        let route = route(source, target, |p| have.iter().any(|h| h == p));
        if route.is_empty() {
            // Not installed: what would be needed, assuming every pair to or
            // from English exists (the catalog says for sure).
            return self::route(source, target, |p| p.contains(PIVOT));
        }
        Vec::new()
    }

    /// Translates `text`; through English if there is no direct model.
    /// **Blocks**: call from a background thread.
    pub fn translate(&self, source: &str, target: &str, text: &str) -> Result<String, LocalError> {
        let have = installed(&self.root);
        let steps = route(source, target, |p| have.iter().any(|h| h == p));
        if steps.is_empty() {
            return Err(LocalError::NotInstalled(self.needs(source, target)));
        }
        let mut text = text.to_owned();
        for pair in steps {
            text = self.model(&pair)?.translate(&text);
        }
        Ok(text)
    }

    /// Translates `sentence` and finds `word` (a byte range of it) in the
    /// translation; through English if there is no direct model (the word
    /// is found in the English sentence first). `Ok(None)`: the models
    /// translated, but no part of the translation comes from the word.
    /// **Blocks**: call from a background thread.
    pub fn translate_word(
        &self,
        source: &str,
        target: &str,
        sentence: &str,
        word: Range<usize>,
    ) -> Result<Option<InSentence>, LocalError> {
        let have = installed(&self.root);
        let steps = route(source, target, |p| have.iter().any(|h| h == p));
        if steps.is_empty() {
            return Err(LocalError::NotInstalled(self.needs(source, target)));
        }
        let mut found = InSentence {
            sentence: sentence.to_owned(),
            word,
        };
        for pair in steps {
            let model = self.model(&pair)?;
            match model.translate_word_in(&found.sentence, found.word.clone()) {
                Some(next) => found = next,
                None => return Ok(None),
            }
        }
        Ok(Some(found))
    }

    /// Forgets loaded models (after one was deleted or replaced).
    pub fn unload(&self) {
        self.loaded.borrow_mut().clear();
    }

    fn model(&self, pair: &str) -> Result<Rc<LocalModel>, LocalError> {
        if let Some(model) = self.loaded.borrow().get(pair) {
            return Ok(model.clone());
        }
        let model = Rc::new(LocalModel::load(&self.root.join(pair)).map_err(LocalError::Failed)?);
        self.loaded
            .borrow_mut()
            .insert(pair.to_owned(), model.clone());
        Ok(model)
    }
}

/// One direction's model, loaded.
pub struct LocalModel {
    engine: Engine,
}

impl LocalModel {
    /// Loads the model in `dir` (see the module docs for the files).
    pub fn load(dir: &Path) -> Result<LocalModel, String> {
        let files = ModelFiles::find(dir)?;
        let mut engine = Engine::load_mmapped(&files.model, &files.src_vocab, &files.trg_vocab)?;
        if let Some(lex) = &files.shortlist {
            let bytes = std::fs::read(lex).map_err(|e| format!("{}: {e}", lex.display()))?;
            engine = engine.with_shortlist(Shortlist::from_bytes(&bytes));
        }
        Ok(LocalModel { engine })
    }

    /// Translates `text`: a word, a sentence or a few paragraphs (it is
    /// split into sentences). Blocks: call from a background thread.
    pub fn translate(&self, text: &str) -> String {
        self.engine.translate_long(text)
    }

    /// Translates `sentence` and finds the part of the translation that
    /// came from `word` (a byte range of `sentence`), through the model's
    /// attention: each translated piece looks mostly at one source piece.
    /// `None` if no translated piece looks at the word. Blocks.
    pub fn translate_word_in(&self, sentence: &str, word: Range<usize>) -> Option<InSentence> {
        let aligned = self.engine.translate_aligned(sentence);
        let wanted = word_in_normalized(sentence, word, &aligned.source_normalized)?;
        let (b16, e16) = (
            utf16_at(&aligned.source_normalized, wanted.start),
            utf16_at(&aligned.source_normalized, wanted.end),
        );
        // Source pieces of the word (not the end-of-sentence column).
        let last = aligned.source_tokens.len().saturating_sub(1);
        let of_word: Vec<usize> = (0..last)
            .filter(|&i| {
                let t = &aligned.source_tokens[i];
                t.begin < e16 && t.end > b16
            })
            .collect();
        if of_word.is_empty() {
            return None;
        }
        // Translated pieces that look mostly at the word, or give it a good
        // share of their attention: the attention of these models is often
        // one piece late ("calls an election" → "seçim çağırır": "seçim"
        // looks most at the full stop, but 40% at "election").
        // Runs of such pieces, next to each other; the run that gives the
        // word the most attention wins. A model sometimes says a thing twice
        // ("... fikir birliğine vardığında fikir birliğine ulaşır"): the
        // span must not reach from one to the other.
        let mut best: Option<(f32, usize, usize)> = None;
        let mut run: Option<(f32, usize, usize)> = None;
        let pieces = aligned.target_tokens.len().saturating_sub(1);
        let text = &aligned.target_text;
        for (t, row) in aligned.alignments.iter().enumerate().take(pieces) {
            let token = &aligned.target_tokens[t];
            // Spaces and punctuation are no one's translation: they neither
            // join a run nor end one.
            let piece = &text[byte_at(text, token.begin)..byte_at(text, token.end)];
            if !piece.chars().any(char::is_alphanumeric) {
                continue;
            }
            let strongest = row
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .map(|(i, _)| i);
            let share: f32 = of_word.iter().filter_map(|&i| row.get(i)).sum();
            let chosen = strongest.is_some_and(|i| of_word.contains(&i)) || share >= SHARE;
            if chosen {
                run = Some(match run {
                    Some((score, from, _)) => (score + share, from, token.end),
                    None => (share, token.begin, token.end),
                });
            } else if let Some(done) = run.take()
                && best.is_none_or(|b| done.0 > b.0)
            {
                best = Some(done);
            }
        }
        if let Some(done) = run
            && best.is_none_or(|b| done.0 > b.0)
        {
            best = Some(done);
        }
        let (_, from, to) = best?;
        let span = whole_words(text, byte_at(text, from)..byte_at(text, to));
        if span.is_empty() {
            return None;
        }
        Some(InSentence {
            sentence: aligned.target_text,
            word: span,
        })
    }
}

/// The share of a translated piece's attention on a word that makes the
/// piece part of the word's translation (tried on en→tr; see
/// `words_in_sentences`).
const SHARE: f32 = 0.3;

/// A word translated in its sentence: the sentence's translation and where
/// the word's translation is in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InSentence {
    pub sentence: String,
    /// Byte range of `sentence`.
    pub word: Range<usize>,
}

impl InSentence {
    pub fn word(&self) -> &str {
        &self.sentence[self.word.clone()]
    }
}

/// The same word in the model's normalized copy of the sentence: the same
/// occurrence (the third "the" stays the third), found by its text, as the
/// normalization only changes spaces and unusual characters.
fn word_in_normalized(
    sentence: &str,
    word: Range<usize>,
    normalized: &str,
) -> Option<Range<usize>> {
    let text = sentence.get(word.clone())?;
    if text.is_empty() {
        return None;
    }
    let nth = sentence[..word.start].matches(text).count();
    let start = normalized
        .match_indices(text)
        .nth(nth)
        .or_else(|| normalized.match_indices(text).next())?
        .0;
    Some(start..start + text.len())
}

/// The UTF-16 offset of byte `at` of `text`.
fn utf16_at(text: &str, at: usize) -> usize {
    text[..at.min(text.len())].encode_utf16().count()
}

/// The byte offset of UTF-16 offset `at` of `text`.
fn byte_at(text: &str, at: usize) -> usize {
    let mut units = 0;
    for (i, c) in text.char_indices() {
        if units >= at {
            return i;
        }
        units += c.len_utf16();
    }
    text.len()
}

/// `range` grown to whole words and trimmed of spaces and punctuation at
/// its ends ("Konsensüs" from "onsensüs", not "Konsensüs,").
fn whole_words(text: &str, range: Range<usize>) -> Range<usize> {
    let is_word = |c: char| c.is_alphanumeric() || c == '\'' || c == '’' || c == '-';
    let mut start = range.start.min(text.len());
    let mut end = range.end.min(text.len()).max(start);
    // Trim first: a piece often starts with the space before its word, and
    // growing from there would take in the word before.
    while let Some(c) = text[start..end]
        .chars()
        .next()
        .filter(|c| !c.is_alphanumeric())
    {
        start += c.len_utf8();
    }
    while let Some(c) = text[start..end]
        .chars()
        .next_back()
        .filter(|c| !c.is_alphanumeric())
    {
        end -= c.len_utf8();
    }
    if start == end {
        return start..start;
    }
    while let Some(c) = text[..start].chars().next_back().filter(|c| is_word(*c)) {
        start -= c.len_utf8();
    }
    while let Some(c) = text[end..].chars().next().filter(|c| is_word(*c)) {
        end += c.len_utf8();
    }
    start..end
}

/// The files of one model, found in its folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFiles {
    pub model: PathBuf,
    pub src_vocab: PathBuf,
    pub trg_vocab: PathBuf,
    pub shortlist: Option<PathBuf>,
}

impl ModelFiles {
    pub fn find(dir: &Path) -> Result<ModelFiles, String> {
        let names: Vec<String> = std::fs::read_dir(dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .collect();
        let pick =
            |test: &dyn Fn(&str) -> bool| names.iter().find(|n| test(n)).map(|n| dir.join(n));
        let model = pick(&|n| n.starts_with("model.") && n.ends_with(".bin"))
            .ok_or_else(|| format!("no model file in {}", dir.display()))?;
        let shared = pick(&|n| n.starts_with("vocab.") && n.ends_with(".spm"));
        let (src_vocab, trg_vocab) = match shared {
            Some(vocab) => (vocab.clone(), vocab),
            None => (
                pick(&|n| n.starts_with("srcvocab.") && n.ends_with(".spm"))
                    .ok_or_else(|| format!("no vocabulary in {}", dir.display()))?,
                pick(&|n| n.starts_with("trgvocab.") && n.ends_with(".spm"))
                    .ok_or_else(|| format!("no target vocabulary in {}", dir.display()))?,
            ),
        };
        let shortlist = pick(&|n| n.starts_with("lex.") && n.ends_with(".bin"));
        Ok(ModelFiles {
            model,
            src_vocab,
            trg_vocab,
            shortlist,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_grow_to_whole_words() {
        let text = "Bir küme, konsensüse ulaşır.";
        let at = text.find("onsens").unwrap();
        let grown = whole_words(text, at..at + 6);
        assert_eq!(&text[grown], "konsensüse");
        // A piece with its leading space does not take the word before.
        let space = text.find(" konsens").unwrap();
        assert_eq!(&text[whole_words(text, space..space + 7)], "konsensüse");
        let comma = text.find(", ").unwrap();
        assert_eq!(&text[whole_words(text, comma..comma + 2)], "");
        assert_eq!(byte_at("çok iyi", utf16_at("çok iyi", 4)), 4);
    }

    #[test]
    fn the_same_occurrence_is_found_again() {
        let s = "the cat and the dog";
        let second = s.rfind("the").unwrap();
        assert_eq!(
            word_in_normalized(s, second..second + 3, "the cat and the dog"),
            Some(second..second + 3)
        );
        assert_eq!(word_in_normalized(s, 0..0, s), None);
    }

    /// Words of a real model in their sentences. Run with
    /// `CEVIRGEC_MODEL_DIR=<folder with en-tr> cargo test -p cevirgec-ai
    /// --release words_in_sentences -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a model folder (CEVIRGEC_MODEL_DIR)"]
    fn words_in_sentences() {
        let dir = PathBuf::from(std::env::var("CEVIRGEC_MODEL_DIR").expect("CEVIRGEC_MODEL_DIR"));
        let model = LocalModel::load(&dir).unwrap();
        let cases = [
            (
                "A cluster reaches consensus when a majority of its nodes accept the same value.",
                "consensus",
            ),
            (
                "A cluster reaches consensus when a majority of its nodes accept the same value.",
                "majority",
            ),
            (
                "A cluster reaches consensus when a majority of its nodes accept the same value.",
                "cluster",
            ),
            (
                "The leader proposes an entry, followers acknowledge it, and only then is the entry considered committed.",
                "committed",
            ),
            (
                "The leader proposes an entry, followers acknowledge it, and only then is the entry considered committed.",
                "acknowledge",
            ),
            (
                "If the leader goes silent, a follower waits for a randomized timeout and calls an election.",
                "silent",
            ),
            (
                "If the leader goes silent, a follower waits for a randomized timeout and calls an election.",
                "election",
            ),
            (
                "This small ritual is what keeps a replicated log from drifting apart.",
                "drifting",
            ),
            (
                "This small ritual is what keeps a replicated log from drifting apart.",
                "ritual",
            ),
            ("She took off her coat and sat down.", "took"),
        ];
        for (sentence, word) in cases {
            let at = sentence.find(word).unwrap();
            let started = std::time::Instant::now();
            let found = model.translate_word_in(sentence, at..at + word.len());
            eprintln!(
                "{word:>12} -> {:?}  ({:?})\n             {}",
                found.as_ref().map(InSentence::word),
                started.elapsed(),
                found
                    .as_ref()
                    .map(|f| f.sentence.as_str())
                    .unwrap_or_default()
            );
        }
    }

    #[test]
    fn a_models_files_are_found_by_their_names() {
        let dir = std::env::temp_dir().join(format!("cevirgec-model-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in [
            "model.entr.intgemm.alphas.bin",
            "vocab.entr.spm",
            "lex.50.50.entr.s2t.bin",
            "notes.txt",
        ] {
            std::fs::write(dir.join(name), b"").unwrap();
        }
        let files = ModelFiles::find(&dir).unwrap();
        assert!(files.model.ends_with("model.entr.intgemm.alphas.bin"));
        assert_eq!(files.src_vocab, files.trg_vocab);
        assert!(files.shortlist.unwrap().ends_with("lex.50.50.entr.s2t.bin"));
        std::fs::remove_file(dir.join("vocab.entr.spm")).unwrap();
        assert!(ModelFiles::find(&dir).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The test mirror: a folder like the release, made by
    /// mirror_models.py; `fail` names a file to serve damaged.
    struct Folder {
        dir: PathBuf,
        damage: Option<&'static str>,
    }

    impl ModelSource for Folder {
        fn get(&self, name: &str, progress: &mut dyn FnMut(u64)) -> Result<Vec<u8>, String> {
            let mut bytes = std::fs::read(self.dir.join(name)).map_err(|e| e.to_string())?;
            if self.damage == Some(name) {
                bytes = {
                    let mut plain = Vec::new();
                    flate2::read::GzDecoder::new(&bytes[..])
                        .read_to_end(&mut plain)
                        .unwrap();
                    plain[0] ^= 1;
                    let mut gz =
                        flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
                    std::io::Write::write_all(&mut gz, &plain).unwrap();
                    gz.finish().unwrap()
                };
            }
            progress(bytes.len() as u64);
            Ok(bytes)
        }
    }

    /// A tiny fake release: one pair, two files.
    fn fake_release(dir: &Path) -> Catalog {
        std::fs::create_dir_all(dir).unwrap();
        let mut files = Vec::new();
        for (kind, content) in [("model", &b"weights"[..]), ("vocab", b"words")] {
            let name = format!("de-en.{kind}.gz");
            let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            std::io::Write::write_all(&mut gz, content).unwrap();
            let gz = gz.finish().unwrap();
            std::fs::write(dir.join(&name), &gz).unwrap();
            let sha: String = Sha256::digest(content)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            files.push(format!(
                r#"{{"kind":"{kind}","name":"{name}","size":{},"sha256":"{sha}","download_size":{}}}"#,
                content.len(),
                gz.len()
            ));
        }
        let json = format!(
            r#"{{"format":1,"pairs":{{"de-en":{{"architecture":"tiny","files":[{}]}},"en-tr":{{"architecture":"tiny","files":[]}}}}}}"#,
            files.join(",")
        );
        Catalog::parse(json.as_bytes()).unwrap()
    }

    #[test]
    fn a_model_is_installed_whole_or_not_at_all() {
        let base = std::env::temp_dir().join(format!("cevirgec-models-{}", std::process::id()));
        let release = base.join("release");
        let root = base.join("models");
        let catalog = fake_release(&release);
        assert!(catalog.pairs["de-en"].download_size() > 0);

        // A damaged file: nothing is installed, no half folder left.
        let damaged = Folder {
            dir: release.clone(),
            damage: Some("de-en.vocab.gz"),
        };
        let err = install(&damaged, &catalog, &root, "de-en", &mut |_, _| {}).unwrap_err();
        assert!(err.contains("damaged"), "{err}");
        assert!(installed(&root).is_empty());

        let good = Folder {
            dir: release,
            damage: None,
        };
        let mut seen = 0;
        install(&good, &catalog, &root, "de-en", &mut |done, total| {
            assert!(done <= total);
            seen = done;
        })
        .unwrap();
        assert_eq!(seen, catalog.pairs["de-en"].download_size());
        assert_eq!(installed(&root), ["de-en"]);
        let files = ModelFiles::find(&root.join("de-en")).unwrap();
        assert_eq!(std::fs::read(files.model).unwrap(), b"weights");

        assert!(install(&good, &catalog, &root, "../x", &mut |_, _| {}).is_err());
        remove(&root, "de-en").unwrap();
        assert!(installed(&root).is_empty());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn pairs_without_english_go_through_it() {
        let all = |p: &str| ["de-en", "en-tr", "en-de", "tr-en"].contains(&p);
        assert_eq!(route("en", "tr", all), ["en-tr"]);
        assert_eq!(route("de", "tr", all), ["de-en", "en-tr"]);
        assert_eq!(route("tr", "de", all), ["tr-en", "en-de"]);
        assert!(route("fr", "tr", all).is_empty());
        assert!(route("tr", "tr", all).is_empty());
        assert!(is_pair("zh_hant-en"));
        assert!(!is_pair("en-tr-x") && !is_pair(".en-tr") && !is_pair("en/tr"));
    }

    /// The real mirror, end to end: `CEVIRGEC_MODEL_MIRROR=<folder made by
    /// mirror_models.py> cargo test -p cevirgec-ai --release real_mirror --
    /// --ignored --nocapture`.
    #[test]
    #[ignore = "needs a mirror folder (CEVIRGEC_MODEL_MIRROR)"]
    fn real_mirror_installs_and_translates_both_ways() {
        let mirror =
            PathBuf::from(std::env::var("CEVIRGEC_MODEL_MIRROR").expect("CEVIRGEC_MODEL_MIRROR"));
        let catalog = Catalog::parse(&std::fs::read(mirror.join("models.json")).unwrap()).unwrap();
        let root = std::env::temp_dir().join(format!("cevirgec-real-{}", std::process::id()));
        let source = Folder {
            dir: mirror,
            damage: None,
        };
        let translator = LocalTranslator::new(root.clone());
        assert_eq!(translator.needs("en", "tr"), ["en-tr"]);
        assert!(
            matches!(translator.translate("en", "tr", "Hello"), Err(LocalError::NotInstalled(n)) if n == ["en-tr"])
        );
        for pair in catalog
            .route("en", "tr")
            .iter()
            .chain(&catalog.route("tr", "en"))
        {
            let started = std::time::Instant::now();
            install(&source, &catalog, &root, pair, &mut |_, _| {}).unwrap();
            eprintln!("installed {pair} in {:?}", started.elapsed());
        }
        let started = std::time::Instant::now();
        let tr = translator
            .translate("en", "tr", "The leader proposes an entry.")
            .unwrap();
        eprintln!("en→tr {:?}: {tr}", started.elapsed());
        let en = translator.translate("tr", "en", &tr).unwrap();
        eprintln!("tr→en: {en}");
        assert!(!tr.is_empty() && !en.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A real model, timed: `CEVIRGEC_LOCAL_MODEL=<folder> cargo test -p
    /// cevirgec-ai --release local_model -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a model folder (CEVIRGEC_LOCAL_MODEL)"]
    fn local_model_translates_and_is_timed() {
        let dir =
            PathBuf::from(std::env::var("CEVIRGEC_LOCAL_MODEL").expect("CEVIRGEC_LOCAL_MODEL"));
        let started = std::time::Instant::now();
        let model = LocalModel::load(&dir).unwrap();
        eprintln!("load: {:?}", started.elapsed());
        for text in [
            "consensus",
            "A cluster reaches consensus when a majority of its nodes accept the same value.",
            "The leader proposes an entry, followers acknowledge it, and only then is the entry considered committed.",
            "If the leader goes silent, a follower waits for a randomized timeout and calls an election. Randomness keeps two candidates from splitting the vote forever.",
        ] {
            let started = std::time::Instant::now();
            let out = model.translate(text);
            eprintln!("{:>7.1?} | {text}\n        → {out}", started.elapsed());
            assert!(!out.trim().is_empty());
        }
    }
}
