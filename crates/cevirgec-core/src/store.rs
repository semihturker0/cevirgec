//! Saving cards in a local SQLite database.
//!
//! One `Store` owns one database connection. It is not shared between
//! threads: the UI keeps it on its own thread and calls it directly.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::analysis::WordAnalysis;
use crate::card::{Card, NewCard, Timestamp, lemma_key, parse_tags};
use crate::pack::{Entry, PackInfo, PackMatch, TermPack, rank_matches, term_key};
use crate::review::{Rating, ReviewEvent, Schedule, Scheduler};

mod sync;
pub use sync::{AnalysisData, ApplyReport, CardData, Change, DocumentData, Event, parse_event};
use sync::{backfill, record};

/// Schema changes, in order. Each entry runs once; `PRAGMA user_version`
/// remembers how many have run. Never edit an entry that has shipped:
/// append a new one.
const MIGRATIONS: &[&str] = &[
    // 1: cards
    "CREATE TABLE cards (
        id          TEXT PRIMARY KEY,
        term        TEXT NOT NULL,
        lemma       TEXT NOT NULL,
        lemma_key   TEXT NOT NULL,
        meaning     TEXT NOT NULL,
        context     TEXT NOT NULL,
        source_lang TEXT NOT NULL,
        target_lang TEXT NOT NULL,
        created_at  INTEGER NOT NULL,
        deleted_at  INTEGER
    );
    -- One live card per lemma and language pair. Deleted cards do not count,
    -- so a word can be added again after deleting it.
    CREATE UNIQUE INDEX cards_one_per_lemma
        ON cards (source_lang, target_lang, lemma_key)
        WHERE deleted_at IS NULL;",
    // 2: review history. Append-only: rows are never updated or deleted,
    // because a card's schedule is replayed from them (see review.rs).
    "CREATE TABLE reviews (
        id          TEXT PRIMARY KEY,
        card_id     TEXT NOT NULL REFERENCES cards (id),
        rating      INTEGER NOT NULL CHECK (rating BETWEEN 1 AND 4),
        reviewed_at INTEGER NOT NULL
    );
    CREATE INDEX reviews_by_card ON reviews (card_id, reviewed_at);",
    // 3: answers from the AI provider, so the same question is never paid
    // for twice. Safe to empty at any time: it is only a cache.
    "CREATE TABLE analysis_cache (
        key            TEXT PRIMARY KEY,
        lemma          TEXT NOT NULL,
        part_of_speech TEXT NOT NULL,
        pronunciation  TEXT NOT NULL,
        meaning        TEXT NOT NULL,
        explanation    TEXT NOT NULL,
        example        TEXT NOT NULL,
        model          TEXT NOT NULL,
        tokens         INTEGER,
        created_at     INTEGER NOT NULL
    );",
    // 4: this device's settings. Never synced, and never holds secrets: the
    // API key lives in the operating system's keychain.
    "CREATE TABLE settings (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );",
    // 5: texts the user reads. `words` is counted once on import so the
    // library list never has to load whole texts.
    "CREATE TABLE documents (
        id          TEXT PRIMARY KEY,
        title       TEXT NOT NULL,
        text        TEXT NOT NULL,
        words       INTEGER NOT NULL,
        source_lang TEXT NOT NULL,
        target_lang TEXT NOT NULL,
        domain      TEXT NOT NULL,
        created_at  INTEGER NOT NULL,
        opened_at   INTEGER NOT NULL,
        deleted_at  INTEGER
    );
    CREATE INDEX documents_by_opened ON documents (opened_at) WHERE deleted_at IS NULL;",
    // 6: the user's tags (space-separated; `parse_tags` never lets a tag hold
    // a space) and the time of the last edit, for last-writer-wins sync.
    "ALTER TABLE cards ADD COLUMN tags TEXT NOT NULL DEFAULT '';
    ALTER TABLE cards ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0;
    UPDATE cards SET updated_at = created_at;",
    // 7: installed term packs (pack.rs). An entry is stored whole as JSON:
    // it is only ever read whole. `pack_keys` is what lookups search: the
    // entry's term and each of its forms, as `term_key` writes them.
    // Packs are not user data: deleting one really removes its rows, so
    // there are no foreign keys to slow down installing 100 000 entries.
    "CREATE TABLE packs (
        id           TEXT PRIMARY KEY,
        name         TEXT NOT NULL,
        version      TEXT NOT NULL,
        source_lang  TEXT NOT NULL,
        target_lang  TEXT NOT NULL,
        domain       TEXT NOT NULL,
        license      TEXT NOT NULL,
        attribution  TEXT NOT NULL,
        url          TEXT NOT NULL,
        entries      INTEGER NOT NULL,
        enabled      INTEGER NOT NULL,
        installed_at INTEGER NOT NULL
    );
    CREATE TABLE pack_entries (
        pack_id TEXT NOT NULL,
        entry   INTEGER NOT NULL,
        data    TEXT NOT NULL,
        PRIMARY KEY (pack_id, entry)
    ) WITHOUT ROWID;
    CREATE TABLE pack_keys (
        key     TEXT NOT NULL,
        pack_id TEXT NOT NULL,
        entry   INTEGER NOT NULL,
        by_form INTEGER NOT NULL,
        PRIMARY KEY (key, pack_id, entry)
    ) WITHOUT ROWID;",
    // 8: sync (store/sync.rs). The outbox holds this device's changes until
    // they are uploaded; `sync_parked` holds other devices' changes whose
    // card or text has not arrived yet. `updated_by` is the event id of the
    // last edit: with `updated_at` it decides which of two edits wins.
    // Two devices can each add a card for the same word, so the one-card-
    // per-word rule moves from the index to reading (VISIBLE_CARD).
    "CREATE TABLE sync_outbox (
        seq   INTEGER PRIMARY KEY AUTOINCREMENT,
        event TEXT NOT NULL
    );
    CREATE TABLE sync_parked (
        id    TEXT PRIMARY KEY,
        event TEXT NOT NULL
    );
    ALTER TABLE cards ADD COLUMN updated_by TEXT NOT NULL DEFAULT '';
    ALTER TABLE documents ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE documents ADD COLUMN updated_by TEXT NOT NULL DEFAULT '';
    UPDATE documents SET updated_at = created_at;
    DROP INDEX cards_one_per_lemma;
    CREATE INDEX cards_by_lemma ON cards (source_lang, target_lang, lemma_key)
        WHERE deleted_at IS NULL;",
    // 9: the course (D22). One row per finished lesson: when it was first
    // finished, and the best score (0-100; NULL when it was passed by
    // skipping a level the user already knows). Synced as LessonDone.
    "CREATE TABLE course_progress (
        lesson_id  TEXT PRIMARY KEY,
        done_at    INTEGER NOT NULL,
        best_score INTEGER
    );",
];

/// The migration that added sync; data older than it is copied to the
/// outbox once (see `sync::backfill`).
const SYNC_MIGRATION: usize = 8;

/// A live card is shown unless another live card for the same word and
/// language pair was added before it (by time, then id): two devices may
/// each have added one. The one shown also counts the other's answers.
const VISIBLE_CARD: &str = "cards.deleted_at IS NULL AND NOT EXISTS (
    SELECT 1 FROM cards o
    WHERE o.deleted_at IS NULL AND o.source_lang = cards.source_lang
      AND o.target_lang = cards.target_lang AND o.lemma_key = cards.lemma_key
      AND (o.created_at < cards.created_at
           OR (o.created_at = cards.created_at AND o.id < cards.id)))";

/// A text in the library, with its content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub id: String,
    pub title: String,
    pub text: String,
    pub source_lang: String,
    pub target_lang: String,
    /// "software", "medicine"...; empty for general texts.
    pub domain: String,
    pub created_at: Timestamp,
    pub opened_at: Timestamp,
}

/// A library entry without the text, for lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentSummary {
    pub id: String,
    pub title: String,
    /// Whitespace-separated words: approximate for Chinese and Japanese.
    pub words: u32,
    pub created_at: Timestamp,
    pub opened_at: Timestamp,
}

/// What a new document needs besides its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDocument {
    pub title: String,
    pub text: String,
    pub source_lang: String,
    pub target_lang: String,
    pub domain: String,
}

/// A finished lesson of the course.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LessonProgress {
    /// When it was first finished, on any device.
    pub done_at: Timestamp,
    /// The best score, 0-100; `None` if it was skipped as already known.
    pub best_score: Option<u8>,
}

/// An answer from the cache, with where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedAnalysis {
    pub analysis: WordAnalysis,
    pub model: String,
    /// What the original request cost, if the provider said.
    pub tokens: Option<u32>,
}

#[derive(Debug)]
pub struct StoreError(rusqlite::Error);

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "card storage: {}", self.0)
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError(e)
    }
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// What `add_card` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddOutcome {
    Created(Card),
    /// A live card with the same lemma and language pair was already there;
    /// nothing was written.
    AlreadyExists(Card),
}

pub struct Store {
    conn: Connection,
}

impl Store {
    /// Opens (or creates) the database file and brings its schema up to date.
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    /// A throw-away database that lives only in memory (tests, previews).
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        // WAL: readers never block the writer, and a crash cannot leave a
        // half-written page behind.
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // SQLite ignores REFERENCES unless asked: without this a review
        // could point at a card that does not exist.
        conn.pragma_update(None, "foreign_keys", "ON")?;
        // Sync writes from a second connection on another thread: wait for
        // the other writer instead of failing at once.
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        let mut store = Store { conn };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&mut self) -> Result<()> {
        // SQLite integers are i64; Rust's usize may not fit, so convert.
        let done: i64 = self
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))?;
        let done = usize::try_from(done).unwrap_or(0);
        let tx = self.conn.transaction()?;
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(done) {
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", (i + 1) as i64)?;
            if i + 1 == SYNC_MIGRATION {
                backfill(&tx)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Notes a finished lesson (and the change for sync). Finishing it again
    /// keeps the first time and the best score; `score` is 0-100, or `None`
    /// for a lesson passed by skipping its level.
    pub fn finish_lesson(&self, lesson: &str, score: Option<u8>, now: Timestamp) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let score = score.map(|s| i64::from(s.min(100)));
        sync::save_progress(&tx, lesson, now, score)?;
        record(
            &tx,
            now,
            Change::LessonDone {
                lesson: lesson.to_owned(),
                score,
            },
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Every finished lesson, by id.
    pub fn course_progress(&self) -> Result<std::collections::HashMap<String, LessonProgress>> {
        let mut stmt = self
            .conn
            .prepare("SELECT lesson_id, done_at, best_score FROM course_progress")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                LessonProgress {
                    done_at: r.get(1)?,
                    best_score: r.get::<_, Option<i64>>(2)?.map(|s| s.clamp(0, 100) as u8),
                },
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Saves a card unless the same lemma already has a live card.
    ///
    /// `now` is the creation time; it also seeds the id so ids sort by time.
    pub fn add_card(&mut self, new: &NewCard, now: Timestamp) -> Result<AddOutcome> {
        let lemma = if new.lemma.trim().is_empty() {
            new.term.trim()
        } else {
            new.lemma.trim()
        };
        if let Some(existing) = self.find_card(lemma, &new.source_lang, &new.target_lang)? {
            return Ok(AddOutcome::AlreadyExists(existing));
        }

        let tx = self.conn.transaction()?;
        let card = Card {
            id: new_id(now),
            term: new.term.trim().to_owned(),
            lemma: lemma.to_owned(),
            meaning: new.meaning.trim().to_owned(),
            context: new.context.trim().to_owned(),
            source_lang: new.source_lang.clone(),
            target_lang: new.target_lang.clone(),
            tags: Vec::new(),
            created_at: now,
            updated_at: now,
        };
        let event = record(
            &tx,
            now,
            Change::CardAdded {
                card: CardData {
                    id: card.id.clone(),
                    term: card.term.clone(),
                    lemma: card.lemma.clone(),
                    meaning: card.meaning.clone(),
                    context: card.context.clone(),
                    source_lang: card.source_lang.clone(),
                    target_lang: card.target_lang.clone(),
                    tags: Vec::new(),
                    created_at: now,
                },
            },
        )?;
        tx.execute(
            "INSERT INTO cards (id, term, lemma, lemma_key, meaning, context,
                                source_lang, target_lang, created_at, updated_at, updated_by)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?10)",
            params![
                card.id,
                card.term,
                card.lemma,
                lemma_key(&card.lemma, &card.source_lang),
                card.meaning,
                card.context,
                card.source_lang,
                card.target_lang,
                card.created_at,
                event,
            ],
        )?;
        tx.commit()?;
        Ok(AddOutcome::Created(card))
    }

    /// The live card for this lemma and language pair, if any.
    pub fn find_card(
        &self,
        lemma: &str,
        source_lang: &str,
        target_lang: &str,
    ) -> Result<Option<Card>> {
        let card = self
            .conn
            .query_row(
                &format!(
                    "SELECT {CARD_COLUMNS} FROM cards
                     WHERE source_lang = ?1 AND target_lang = ?2 AND lemma_key = ?3
                       AND deleted_at IS NULL
                     ORDER BY created_at, id LIMIT 1"
                ),
                params![source_lang, target_lang, lemma_key(lemma, source_lang)],
                card_from_row,
            )
            .optional()?;
        Ok(card)
    }

    /// All live cards, newest first. Cards added in the same second come in
    /// the order they were added (`rowid` grows with each insert); their ids
    /// would order them at random, since the end of a UUIDv7 is random.
    pub fn list_cards(&self) -> Result<Vec<Card>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {CARD_COLUMNS} FROM cards WHERE {VISIBLE_CARD}
             ORDER BY created_at DESC, rowid DESC"
        ))?;
        let cards = stmt
            .query_map([], card_from_row)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(cards)
    }

    /// Changes what the user may change on a card: its meaning and tags.
    /// The term, lemma and sentence stay as they were saved. Sets
    /// `updated_at` to `now`. Returns false if there is no such live card.
    ///
    /// `tags` is stored as one string, the tags joined with spaces.
    pub fn update_card(
        &self,
        id: &str,
        meaning: &str,
        tags: &[String],
        now: Timestamp,
    ) -> Result<bool> {
        let tx = self.conn.unchecked_transaction()?;
        let live: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM cards WHERE id = ?1 AND deleted_at IS NULL)",
            [id],
            |r| r.get(0),
        )?;
        if !live {
            return Ok(false);
        }
        let event = record(
            &tx,
            now,
            Change::CardEdited {
                card: id.to_owned(),
                meaning: meaning.trim().to_owned(),
                tags: tags.to_vec(),
            },
        )?;
        tx.execute(
            "UPDATE cards SET meaning = ?2, tags = ?3, updated_at = ?4, updated_by = ?5
             WHERE id = ?1",
            params![id, meaning.trim(), tags.join(" "), now, event],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Hides a card. Rows are never removed: a mistaken delete can be undone,
    /// and sync needs to know the card existed. Another device's card for
    /// the same word, shown as this one, goes too: otherwise it would appear
    /// in its place. Returns false if there was no such live card.
    pub fn delete_card(&self, id: &str, now: Timestamp) -> Result<bool> {
        let tx = self.conn.unchecked_transaction()?;
        let same_word: Vec<String> = tx
            .prepare(
                "SELECT o.id FROM cards c JOIN cards o
                   ON o.source_lang = c.source_lang AND o.target_lang = c.target_lang
                  AND o.lemma_key = c.lemma_key
                 WHERE c.id = ?1 AND c.deleted_at IS NULL AND o.deleted_at IS NULL",
            )?
            .query_map([id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if same_word.is_empty() {
            return Ok(false);
        }
        for card in same_word {
            tx.execute(
                "UPDATE cards SET deleted_at = ?2 WHERE id = ?1",
                params![card, now],
            )?;
            record(&tx, now, Change::CardDeleted { card })?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// Records one answer. Fails if the card does not exist.
    pub fn add_review(&self, card_id: &str, rating: Rating, now: Timestamp) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let review = new_id(now);
        tx.execute(
            "INSERT INTO reviews (id, card_id, rating, reviewed_at) VALUES (?1, ?2, ?3, ?4)",
            params![review, card_id, rating.number(), now],
        )?;
        record(
            &tx,
            now,
            Change::Reviewed {
                review,
                card: card_id.to_owned(),
                rating: rating.number(),
            },
        )?;
        tx.commit()?;
        Ok(())
    }

    /// One card's answers, oldest first, including those given on another
    /// device's card for the same word (see `VISIBLE_CARD`).
    pub fn reviews_for(&self, card_id: &str) -> Result<Vec<ReviewEvent>> {
        let mut stmt = self.conn.prepare(
            "SELECT r.rating, r.reviewed_at
             FROM cards c
             JOIN cards m ON m.source_lang = c.source_lang AND m.target_lang = c.target_lang
                         AND m.lemma_key = c.lemma_key AND m.deleted_at IS NULL
             JOIN reviews r ON r.card_id = m.id
             WHERE c.id = ?1
             ORDER BY r.reviewed_at",
        )?;
        let rows = stmt.query_map([card_id], review_from_row)?;
        Ok(rows
            .filter_map(|r| r.transpose())
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Live cards whose schedule says "now or earlier", most overdue first.
    pub fn due_cards(
        &self,
        scheduler: &Scheduler,
        now: Timestamp,
    ) -> Result<Vec<(Card, Schedule)>> {
        let mut due: Vec<(Card, Schedule)> = self
            .scheduled_cards(scheduler)?
            .into_iter()
            .filter(|(_, schedule)| schedule.is_due(now))
            .collect();
        // The id breaks ties, so cards created in the same second always come
        // in the same order on every device.
        due.sort_by(|(a, sa), (b, sb)| {
            (sa.due, a.created_at, &a.id).cmp(&(sb.due, b.created_at, &b.id))
        });
        Ok(due)
    }

    /// All live cards with their schedules, newest first.
    ///
    /// Schedules are replayed from the review history on every call. That is
    /// cheap for thousands of cards; a cache can come later if it is not.
    pub fn scheduled_cards(&self, scheduler: &Scheduler) -> Result<Vec<(Card, Schedule)>> {
        // Keyed by word and language pair, not card: answers given on
        // another device's card for the same word count too.
        type Word = (String, String, String);
        let mut history: HashMap<Word, Vec<ReviewEvent>> = HashMap::new();
        let mut stmt = self.conn.prepare(
            "SELECT c.source_lang, c.target_lang, c.lemma_key, r.rating, r.reviewed_at
             FROM reviews r JOIN cards c ON c.id = r.card_id
             WHERE c.deleted_at IS NULL",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let word: Word = (row.get(0)?, row.get(1)?, row.get(2)?);
            let rating: i64 = row.get(3)?;
            let at: Timestamp = row.get(4)?;
            if let Some(rating) = Rating::from_number(rating) {
                history
                    .entry(word)
                    .or_default()
                    .push(ReviewEvent { rating, at });
            }
        }

        Ok(self
            .list_cards()?
            .into_iter()
            .map(|card| {
                let word = (
                    card.source_lang.clone(),
                    card.target_lang.clone(),
                    lemma_key(&card.lemma, &card.source_lang),
                );
                let events = history.get(&word).map(Vec::as_slice).unwrap_or(&[]);
                let schedule = scheduler.replay(card.created_at, events);
                (card, schedule)
            })
            .collect())
    }

    /// A cached answer for this key (see `AnalysisRequest::cache_key`).
    pub fn cached_analysis(&self, key: &str) -> Result<Option<CachedAnalysis>> {
        let found = self
            .conn
            .query_row(
                "SELECT lemma, part_of_speech, pronunciation, meaning, explanation, example,
                        model, tokens
                 FROM analysis_cache WHERE key = ?1",
                [key],
                |row| {
                    let tokens: Option<i64> = row.get(7)?;
                    Ok(CachedAnalysis {
                        analysis: WordAnalysis {
                            lemma: row.get(0)?,
                            part_of_speech: row.get(1)?,
                            pronunciation: row.get(2)?,
                            meaning: row.get(3)?,
                            explanation: row.get(4)?,
                            example: row.get(5)?,
                        },
                        model: row.get(6)?,
                        tokens: tokens.and_then(|t| u32::try_from(t).ok()),
                    })
                },
            )
            .optional()?;
        Ok(found)
    }

    /// Remembers an answer. A second answer for the same key replaces the
    /// first (for example after the user asked again with another model).
    pub fn save_analysis(
        &self,
        key: &str,
        analysis: &WordAnalysis,
        model: &str,
        tokens: Option<u32>,
        now: Timestamp,
    ) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO analysis_cache
                (key, lemma, part_of_speech, pronunciation, meaning, explanation, example,
                 model, tokens, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                key,
                analysis.lemma,
                analysis.part_of_speech,
                analysis.pronunciation,
                analysis.meaning,
                analysis.explanation,
                analysis.example,
                model,
                tokens.map(i64::from),
                now,
            ],
        )?;
        record(
            &tx,
            now,
            Change::AnalysisSaved {
                analysis: AnalysisData {
                    key: key.to_owned(),
                    lemma: analysis.lemma.clone(),
                    part_of_speech: analysis.part_of_speech.clone(),
                    pronunciation: analysis.pronunciation.clone(),
                    meaning: analysis.meaning.clone(),
                    explanation: analysis.explanation.clone(),
                    example: analysis.example.clone(),
                    model: model.to_owned(),
                    tokens: tokens.map(i64::from),
                },
            },
        )?;
        tx.commit()?;
        Ok(())
    }
}

impl Store {
    /// A setting's value, if it has been set.
    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        let value = self
            .conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(value)
    }

    /// Sets a setting; an empty value removes it.
    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        if value.is_empty() {
            self.conn
                .execute("DELETE FROM settings WHERE key = ?1", [key])?;
        } else {
            self.conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
                params![key, value],
            )?;
        }
        Ok(())
    }
}

impl Store {
    /// Saves a new document; it counts as opened now.
    pub fn add_document(&self, new: &NewDocument, now: Timestamp) -> Result<Document> {
        let doc = Document {
            id: new_id(now),
            title: new.title.trim().to_owned(),
            text: new.text.clone(),
            source_lang: new.source_lang.clone(),
            target_lang: new.target_lang.clone(),
            domain: new.domain.clone(),
            created_at: now,
            opened_at: now,
        };
        let words = u32::try_from(doc.text.split_whitespace().count()).unwrap_or(u32::MAX);
        let tx = self.conn.unchecked_transaction()?;
        let event = record(
            &tx,
            now,
            Change::DocumentAdded {
                document: DocumentData {
                    id: doc.id.clone(),
                    title: doc.title.clone(),
                    text: None,
                    source_lang: doc.source_lang.clone(),
                    target_lang: doc.target_lang.clone(),
                    domain: doc.domain.clone(),
                    created_at: now,
                },
            },
        )?;
        tx.execute(
            "INSERT INTO documents (id, title, text, words, source_lang, target_lang, domain,
                                    created_at, opened_at, updated_at, updated_by)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?8, ?10)",
            params![
                doc.id,
                doc.title,
                doc.text,
                words,
                doc.source_lang,
                doc.target_lang,
                doc.domain,
                doc.created_at,
                doc.opened_at,
                event,
            ],
        )?;
        tx.commit()?;
        Ok(doc)
    }

    /// Live documents, most recently opened first. Ties (opened in the same
    /// second) go to the one imported last: `rowid` grows with each insert.
    pub fn list_documents(&self) -> Result<Vec<DocumentSummary>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, title, words, created_at, opened_at FROM documents
             WHERE deleted_at IS NULL ORDER BY opened_at DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(DocumentSummary {
                id: row.get(0)?,
                title: row.get(1)?,
                words: row.get(2)?,
                created_at: row.get(3)?,
                opened_at: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// One live document with its text.
    pub fn document(&self, id: &str) -> Result<Option<Document>> {
        let doc = self
            .conn
            .query_row(
                &format!(
                    "SELECT {DOCUMENT_COLUMNS} FROM documents WHERE id = ?1 AND deleted_at IS NULL"
                ),
                [id],
                document_from_row,
            )
            .optional()?;
        Ok(doc)
    }

    /// The document read most recently, to reopen on start.
    pub fn last_opened_document(&self) -> Result<Option<Document>> {
        let doc = self
            .conn
            .query_row(
                &format!(
                    "SELECT {DOCUMENT_COLUMNS} FROM documents WHERE deleted_at IS NULL
                     ORDER BY opened_at DESC, rowid DESC LIMIT 1"
                ),
                [],
                document_from_row,
            )
            .optional()?;
        Ok(doc)
    }

    /// Moves a document to the top of the library.
    pub fn mark_opened(&self, id: &str, now: Timestamp) -> Result<()> {
        self.conn.execute(
            "UPDATE documents SET opened_at = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        Ok(())
    }

    /// Changes a document's language pair and field, for when the wrong ones
    /// were picked on import. Cards already made from it keep their own
    /// pair: each card carries its sentence and languages. Returns false if
    /// there is no such live document.
    pub fn set_document_languages(
        &self,
        id: &str,
        source_lang: &str,
        target_lang: &str,
        domain: &str,
        now: Timestamp,
    ) -> Result<bool> {
        let tx = self.conn.unchecked_transaction()?;
        let live: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM documents WHERE id = ?1 AND deleted_at IS NULL)",
            [id],
            |r| r.get(0),
        )?;
        if !live {
            return Ok(false);
        }
        let event = record(
            &tx,
            now,
            Change::DocumentLanguages {
                document: id.to_owned(),
                source_lang: source_lang.to_owned(),
                target_lang: target_lang.to_owned(),
                domain: domain.to_owned(),
            },
        )?;
        tx.execute(
            "UPDATE documents SET source_lang = ?2, target_lang = ?3, domain = ?4,
                                  updated_at = ?5, updated_by = ?6
             WHERE id = ?1",
            params![id, source_lang, target_lang, domain, now, event],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Hides a document (never removed; see `delete_card`). Cards made from
    /// it stay: they carry their own sentence.
    pub fn delete_document(&self, id: &str, now: Timestamp) -> Result<bool> {
        let tx = self.conn.unchecked_transaction()?;
        let changed = tx.execute(
            "UPDATE documents SET deleted_at = ?2 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, now],
        )?;
        if changed == 1 {
            record(
                &tx,
                now,
                Change::DocumentDeleted {
                    document: id.to_owned(),
                },
            )?;
        }
        tx.commit()?;
        Ok(changed == 1)
    }
}

impl Store {
    /// Installs a pack, replacing an installed pack with the same id. An
    /// updated pack stays disabled if the user had disabled the old one.
    /// One transaction: a failure leaves the old pack as it was.
    pub fn install_pack(&mut self, pack: &TermPack, now: Timestamp) -> Result<PackInfo> {
        let enabled = self
            .conn
            .query_row("SELECT enabled FROM packs WHERE id = ?1", [&pack.id], |r| {
                r.get::<_, bool>(0)
            })
            .optional()?
            .unwrap_or(true);
        let info = PackInfo {
            id: pack.id.clone(),
            name: pack.name.clone(),
            version: pack.version.clone(),
            source: pack.source.clone(),
            target: pack.target.clone(),
            domain: pack.domain.clone(),
            license: pack.license.clone(),
            attribution: pack.attribution.clone(),
            url: pack.url.clone(),
            entries: u32::try_from(pack.entries.len()).unwrap_or(u32::MAX),
            enabled,
            installed_at: now,
        };

        let tx = self.conn.transaction()?;
        delete_pack_rows(&tx, &pack.id)?;
        tx.execute(
            &format!("INSERT INTO packs ({PACK_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)"),
            params![
                info.id,
                info.name,
                info.version,
                info.source,
                info.target,
                info.domain,
                info.license,
                info.attribution,
                info.url,
                info.entries,
                info.enabled,
                info.installed_at,
            ],
        )?;
        {
            // Prepared once, run for every entry: parsing the SQL 100 000
            // times would cost more than the inserts.
            let mut add_entry =
                tx.prepare("INSERT INTO pack_entries (pack_id, entry, data) VALUES (?1, ?2, ?3)")?;
            // OR IGNORE: a form spelled like the term (or like another form)
            // is the same key; the term goes in first, so it keeps by_form = 0.
            let mut add_key = tx.prepare(
                "INSERT OR IGNORE INTO pack_keys (key, pack_id, entry, by_form)
                 VALUES (?1, ?2, ?3, ?4)",
            )?;
            for (i, entry) in pack.entries.iter().enumerate() {
                let i = i as i64;
                let data = serde_json::to_string(entry).expect("an entry always serializes");
                add_entry.execute(params![pack.id, i, data])?;
                add_key.execute(params![
                    term_key(&entry.term, &pack.source),
                    pack.id,
                    i,
                    false
                ])?;
                for form in &entry.forms {
                    let key = term_key(form, &pack.source);
                    if !key.is_empty() {
                        add_key.execute(params![key, pack.id, i, true])?;
                    }
                }
            }
        }
        tx.commit()?;
        Ok(info)
    }

    /// Installed packs, in the order they were installed.
    pub fn list_packs(&self) -> Result<Vec<PackInfo>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {PACK_COLUMNS} FROM packs ORDER BY installed_at, id"
        ))?;
        let packs = stmt
            .query_map([], pack_info_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(packs)
    }

    /// Turns a pack on or off. Returns false if it is not installed.
    pub fn set_pack_enabled(&self, id: &str, enabled: bool) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE packs SET enabled = ?2 WHERE id = ?1",
            params![id, enabled],
        )?;
        Ok(changed == 1)
    }

    /// Removes a pack and all its entries. Returns false if it was not
    /// installed.
    pub fn delete_pack(&mut self, id: &str) -> Result<bool> {
        let tx = self.conn.transaction()?;
        let removed = delete_pack_rows(&tx, id)?;
        tx.commit()?;
        Ok(removed)
    }

    /// Entries of enabled packs for `term` as it appears in a text, best
    /// first for a text of `domain` (see `rank_matches`). Empty if no pack
    /// knows it.
    ///
    /// `term` may be several words ("load balancer"). If nothing is found
    /// and it holds an apostrophe ("user's", "İstanbul'da"), the part before
    /// it is tried.
    pub fn lookup_term(
        &self,
        term: &str,
        source_lang: &str,
        target_lang: &str,
        domain: &str,
    ) -> Result<Vec<PackMatch>> {
        let mut found =
            self.find_in_packs(&term_key(term, source_lang), source_lang, target_lang)?;
        if found.is_empty()
            && let Some(cut) = term.find(['\'', '’'])
        {
            let stem = term_key(&term[..cut], source_lang);
            if !stem.is_empty() {
                found = self.find_in_packs(&stem, source_lang, target_lang)?;
            }
        }
        rank_matches(&mut found, domain);
        Ok(found)
    }

    fn find_in_packs(
        &self,
        key: &str,
        source_lang: &str,
        target_lang: &str,
    ) -> Result<Vec<PackMatch>> {
        if key.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT p.id, p.name, p.domain, p.license, p.attribution, k.by_form, e.data
             FROM pack_keys k
             JOIN packs p ON p.id = k.pack_id
             JOIN pack_entries e ON e.pack_id = k.pack_id AND e.entry = k.entry
             WHERE k.key = ?1 AND p.source_lang = ?2 AND p.target_lang = ?3 AND p.enabled
             ORDER BY p.installed_at, p.id, k.entry",
        )?;
        let rows = stmt.query_map(params![key, source_lang, target_lang], |row| {
            let data: String = row.get(6)?;
            Ok((
                PackMatch {
                    pack_id: row.get(0)?,
                    pack_name: row.get(1)?,
                    pack_domain: row.get(2)?,
                    license: row.get(3)?,
                    attribution: row.get(4)?,
                    by_form: row.get(5)?,
                    entry: Entry::default(),
                },
                data,
            ))
        })?;
        let mut found = Vec::new();
        for row in rows {
            let (mut m, data) = row?;
            // Written by install_pack from a checked pack, so this only fails
            // if the database was edited by hand: skip that entry.
            if let Ok(entry) = serde_json::from_str(&data) {
                m.entry = entry;
                found.push(m);
            }
        }
        Ok(found)
    }
}

fn delete_pack_rows(conn: &Connection, id: &str) -> Result<bool> {
    conn.execute("DELETE FROM pack_keys WHERE pack_id = ?1", [id])?;
    conn.execute("DELETE FROM pack_entries WHERE pack_id = ?1", [id])?;
    Ok(conn.execute("DELETE FROM packs WHERE id = ?1", [id])? == 1)
}

const PACK_COLUMNS: &str = "id, name, version, source_lang, target_lang, domain, license, \
                            attribution, url, entries, enabled, installed_at";

fn pack_info_from_row(row: &Row<'_>) -> rusqlite::Result<PackInfo> {
    Ok(PackInfo {
        id: row.get(0)?,
        name: row.get(1)?,
        version: row.get(2)?,
        source: row.get(3)?,
        target: row.get(4)?,
        domain: row.get(5)?,
        license: row.get(6)?,
        attribution: row.get(7)?,
        url: row.get(8)?,
        entries: row.get(9)?,
        enabled: row.get(10)?,
        installed_at: row.get(11)?,
    })
}

const DOCUMENT_COLUMNS: &str =
    "id, title, text, source_lang, target_lang, domain, created_at, opened_at";

fn document_from_row(row: &Row<'_>) -> rusqlite::Result<Document> {
    Ok(Document {
        id: row.get(0)?,
        title: row.get(1)?,
        text: row.get(2)?,
        source_lang: row.get(3)?,
        target_lang: row.get(4)?,
        domain: row.get(5)?,
        created_at: row.get(6)?,
        opened_at: row.get(7)?,
    })
}

/// A stored answer, or `None` if its rating is not one we know (the CHECK
/// constraint makes that impossible today; a future version might add one).
fn review_from_row(row: &Row<'_>) -> rusqlite::Result<Option<ReviewEvent>> {
    let rating: i64 = row.get(0)?;
    let at: Timestamp = row.get(1)?;
    Ok(Rating::from_number(rating).map(|rating| ReviewEvent { rating, at }))
}

const CARD_COLUMNS: &str =
    "id, term, lemma, meaning, context, source_lang, target_lang, tags, created_at, updated_at";

fn card_from_row(row: &Row<'_>) -> rusqlite::Result<Card> {
    Ok(Card {
        id: row.get(0)?,
        term: row.get(1)?,
        lemma: row.get(2)?,
        meaning: row.get(3)?,
        context: row.get(4)?,
        source_lang: row.get(5)?,
        target_lang: row.get(6)?,
        tags: parse_tags(&row.get::<_, String>(7)?),
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
    })
}

/// A UUIDv7 built from `now`: the time goes in the first bits, the rest is
/// random. Two devices can create cards at the same moment without clashing.
fn new_id(now: Timestamp) -> String {
    let seconds = u64::try_from(now).unwrap_or(0);
    let ts = uuid::Timestamp::from_unix(uuid::NoContext, seconds, 0);
    uuid::Uuid::new_v7(ts).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Timestamp = 1_796_500_000; // a fixed moment in December 2026

    fn new_card(term: &str, lemma: &str) -> NewCard {
        NewCard {
            term: term.into(),
            lemma: lemma.into(),
            meaning: "anlam".into(),
            context: format!("A sentence with {term}."),
            source_lang: "en".into(),
            target_lang: "tr".into(),
        }
    }

    fn created(outcome: AddOutcome) -> Card {
        match outcome {
            AddOutcome::Created(card) => card,
            other => panic!("expected a new card, got {other:?}"),
        }
    }

    #[test]
    fn adds_and_lists_newest_first() {
        let mut store = Store::open_in_memory().unwrap();
        created(
            store
                .add_card(&new_card("consensus", "consensus"), NOW)
                .unwrap(),
        );
        created(
            store
                .add_card(&new_card("committed", "commit"), NOW + 60)
                .unwrap(),
        );

        let lemmas: Vec<_> = store
            .list_cards()
            .unwrap()
            .into_iter()
            .map(|c| c.lemma)
            .collect();
        assert_eq!(lemmas, ["commit", "consensus"]);
    }

    #[test]
    fn same_lemma_is_not_added_twice() {
        let mut store = Store::open_in_memory().unwrap();
        let first = created(store.add_card(&new_card("commits", "commit"), NOW).unwrap());

        // Different surface form and case, same lemma.
        let again = store
            .add_card(&new_card("Committed", "Commit"), NOW + 1)
            .unwrap();
        assert_eq!(again, AddOutcome::AlreadyExists(first));
        assert_eq!(store.list_cards().unwrap().len(), 1);
    }

    #[test]
    fn language_pair_is_part_of_identity() {
        let mut store = Store::open_in_memory().unwrap();
        created(store.add_card(&new_card("hand", "hand"), NOW).unwrap());

        let mut german = new_card("Hand", "Hand");
        german.source_lang = "de".into();
        created(store.add_card(&german, NOW).unwrap());
        assert_eq!(store.list_cards().unwrap().len(), 2);
    }

    #[test]
    fn empty_lemma_falls_back_to_term() {
        let mut store = Store::open_in_memory().unwrap();
        let card = created(store.add_card(&new_card(" quorum ", ""), NOW).unwrap());
        assert_eq!(card.lemma, "quorum");
        assert_eq!(card.term, "quorum");
    }

    #[test]
    fn deleted_card_is_hidden_and_can_be_added_again() {
        let mut store = Store::open_in_memory().unwrap();
        let card = created(store.add_card(&new_card("leader", "leader"), NOW).unwrap());

        assert!(store.delete_card(&card.id, NOW + 5).unwrap());
        assert!(!store.delete_card(&card.id, NOW + 6).unwrap()); // already gone
        assert!(store.list_cards().unwrap().is_empty());

        let again = created(
            store
                .add_card(&new_card("leader", "leader"), NOW + 10)
                .unwrap(),
        );
        assert_ne!(again.id, card.id);
    }

    #[test]
    fn edit_changes_meaning_and_tags_only() {
        let mut store = Store::open_in_memory().unwrap();
        let card = created(store.add_card(&new_card("leader", "leader"), NOW).unwrap());
        assert!(card.tags.is_empty());
        assert_eq!(card.updated_at, NOW);

        let tags = parse_tags("ielts politika");
        assert!(
            store
                .update_card(&card.id, " lider ", &tags, NOW + 5)
                .unwrap()
        );

        let edited = store.list_cards().unwrap().remove(0);
        assert_eq!(edited.meaning, "lider"); // trimmed, like add_card
        assert_eq!(edited.tags, ["ielts", "politika"]);
        assert_eq!(edited.updated_at, NOW + 5);
        assert_eq!(edited.term, card.term); // frozen fields untouched
        assert_eq!(edited.context, card.context);
        assert_eq!(edited.created_at, NOW);
    }

    #[test]
    fn deleted_or_missing_cards_cannot_be_edited() {
        let mut store = Store::open_in_memory().unwrap();
        let card = created(store.add_card(&new_card("leader", "leader"), NOW).unwrap());
        store.delete_card(&card.id, NOW + 1).unwrap();
        assert!(!store.update_card(&card.id, "x", &[], NOW + 2).unwrap());
        assert!(
            !store
                .update_card("no-such-card", "x", &[], NOW + 2)
                .unwrap()
        );
    }

    #[test]
    fn data_survives_reopening_the_file() {
        let dir = std::env::temp_dir().join(format!("cevirgec-test-{}", new_id(NOW)));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cards.db");

        {
            let mut store = Store::open(&path).unwrap();
            created(
                store
                    .add_card(&new_card("election", "election"), NOW)
                    .unwrap(),
            );
        } // the store is dropped here, closing the file

        let reopened = Store::open(&path).unwrap(); // migrations must not run twice
        assert_eq!(reopened.list_cards().unwrap().len(), 1);

        drop(reopened);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn new_cards_are_due_and_answered_ones_wait() {
        use crate::review::DAY;

        let mut store = Store::open_in_memory().unwrap();
        let scheduler = Scheduler::default();
        let quorum = created(store.add_card(&new_card("quorum", "quorum"), NOW).unwrap());
        created(
            store
                .add_card(&new_card("leader", "leader"), NOW + 1)
                .unwrap(),
        );
        assert_eq!(store.due_cards(&scheduler, NOW + 2).unwrap().len(), 2);

        store
            .add_review(&quorum.id, Rating::Good, NOW + 10)
            .unwrap();
        let due_now: Vec<_> = store
            .due_cards(&scheduler, NOW + 20)
            .unwrap()
            .into_iter()
            .map(|(card, _)| card.lemma)
            .collect();
        assert_eq!(due_now, ["leader"]);

        // Weeks later both are due again.
        assert_eq!(
            store.due_cards(&scheduler, NOW + 30 * DAY).unwrap().len(),
            2
        );
        assert_eq!(store.reviews_for(&quorum.id).unwrap().len(), 1);
    }

    #[test]
    fn analysis_cache_round_trip() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.cached_analysis("k").unwrap(), None);

        let analysis = WordAnalysis {
            lemma: "consensus".into(),
            meaning: "uzlaşı".into(),
            ..Default::default()
        };
        store
            .save_analysis("k", &analysis, "model-a", Some(212), NOW)
            .unwrap();
        let cached = store.cached_analysis("k").unwrap().unwrap();
        assert_eq!(cached.analysis, analysis);
        assert_eq!(cached.model, "model-a");
        assert_eq!(cached.tokens, Some(212));

        // Saving again under the same key replaces the old answer.
        store
            .save_analysis("k", &analysis, "model-b", None, NOW + 1)
            .unwrap();
        assert_eq!(
            store.cached_analysis("k").unwrap().unwrap().model,
            "model-b"
        );
    }

    #[test]
    fn settings_round_trip_and_clear() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.setting("ai.model").unwrap(), None);
        store.set_setting("ai.model", "some/model").unwrap();
        assert_eq!(
            store.setting("ai.model").unwrap().as_deref(),
            Some("some/model")
        );
        store.set_setting("ai.model", "").unwrap();
        assert_eq!(store.setting("ai.model").unwrap(), None);
    }

    fn new_document(title: &str, text: &str) -> NewDocument {
        NewDocument {
            title: title.into(),
            text: text.into(),
            source_lang: "en".into(),
            target_lang: "tr".into(),
            domain: "software".into(),
        }
    }

    #[test]
    fn documents_are_listed_by_last_opened() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.last_opened_document().unwrap(), None);

        let first = store
            .add_document(&new_document("First", "one two three"), NOW)
            .unwrap();
        let second = store
            .add_document(&new_document("Second", "four five"), NOW + 10)
            .unwrap();
        let titles = |s: &Store| -> Vec<String> {
            s.list_documents()
                .unwrap()
                .into_iter()
                .map(|d| d.title)
                .collect()
        };
        assert_eq!(titles(&store), ["Second", "First"]);
        assert_eq!(store.list_documents().unwrap()[1].words, 3);

        store.mark_opened(&first.id, NOW + 20).unwrap();
        assert_eq!(titles(&store), ["First", "Second"]);
        assert_eq!(store.last_opened_document().unwrap().unwrap().id, first.id);
        assert_eq!(
            store.document(&second.id).unwrap().unwrap().text,
            "four five"
        );
    }

    #[test]
    fn document_languages_can_be_corrected() {
        let store = Store::open_in_memory().unwrap();
        let doc = store
            .add_document(&new_document("Texto", "uno dos"), NOW)
            .unwrap();
        assert!(
            store
                .set_document_languages(&doc.id, "es", "tr", "medicine", NOW + 1)
                .unwrap()
        );
        let fixed = store.document(&doc.id).unwrap().unwrap();
        assert_eq!(
            (fixed.source_lang.as_str(), fixed.target_lang.as_str()),
            ("es", "tr")
        );
        assert_eq!(fixed.domain, "medicine");
        assert_eq!(fixed.text, "uno dos");

        store.delete_document(&doc.id, NOW + 1).unwrap();
        assert!(
            !store
                .set_document_languages(&doc.id, "en", "tr", "", NOW + 2)
                .unwrap()
        );
    }

    #[test]
    fn deleted_documents_disappear() {
        let store = Store::open_in_memory().unwrap();
        let doc = store
            .add_document(&new_document("Gone", "text"), NOW)
            .unwrap();
        assert!(store.delete_document(&doc.id, NOW + 1).unwrap());
        assert!(store.list_documents().unwrap().is_empty());
        assert_eq!(store.document(&doc.id).unwrap(), None);
        assert_eq!(store.last_opened_document().unwrap(), None);
    }

    #[test]
    fn review_needs_an_existing_card() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.add_review("no-such-card", Rating::Good, NOW).is_err());
    }

    #[test]
    fn deleted_cards_are_never_due() {
        let mut store = Store::open_in_memory().unwrap();
        let card = created(store.add_card(&new_card("term", "term"), NOW).unwrap());
        store.delete_card(&card.id, NOW + 1).unwrap();
        assert!(
            store
                .due_cards(&Scheduler::default(), NOW + 2)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn ids_sort_by_creation_time() {
        assert!(new_id(NOW) < new_id(NOW + 1));
    }

    fn entry(term: &str, forms: &[&str], meaning: &str) -> crate::pack::Entry {
        crate::pack::Entry {
            term: term.into(),
            forms: forms.iter().map(|f| f.to_string()).collect(),
            equivalents: vec![meaning.into()],
            ..Default::default()
        }
    }

    fn term_pack(id: &str, entries: Vec<crate::pack::Entry>) -> TermPack {
        TermPack {
            format: crate::pack::FORMAT,
            id: id.into(),
            name: format!("Pack {id}"),
            version: "1".into(),
            source: "en".into(),
            target: "tr".into(),
            domain: String::new(),
            license: "CC0-1.0".into(),
            attribution: "Written for the tests".into(),
            url: String::new(),
            entries,
        }
    }

    fn equivalents(found: &[PackMatch]) -> Vec<&str> {
        found
            .iter()
            .map(|m| m.entry.equivalents[0].as_str())
            .collect()
    }

    #[test]
    fn finds_terms_by_forms_phrases_and_apostrophes() {
        let mut store = Store::open_in_memory().unwrap();
        let pack = term_pack(
            "a",
            vec![
                entry("commit", &["commits", "committed", "Commit"], "işlemek"),
                entry("load balancer", &["load balancers"], "yük dengeleyici"),
                entry("user", &["users"], "kullanıcı"),
            ],
        );
        let info = store.install_pack(&pack, NOW).unwrap();
        assert_eq!((info.entries, info.enabled), (3, true));

        let found = store
            .lookup_term("Committed", "en", "tr", "general")
            .unwrap();
        assert_eq!(equivalents(&found), ["işlemek"]);
        assert!(found[0].by_form);
        assert_eq!(found[0].attribution, "Written for the tests");
        // A form spelled like the term does not turn the term into a form.
        assert!(!store.lookup_term("commit", "en", "tr", "").unwrap()[0].by_form);

        let phrase = store
            .lookup_term("Load\n balancers", "en", "tr", "")
            .unwrap();
        assert_eq!(equivalents(&phrase), ["yük dengeleyici"]);
        let possessive = store.lookup_term("user’s", "en", "tr", "").unwrap();
        assert_eq!(equivalents(&possessive), ["kullanıcı"]);

        assert!(
            store
                .lookup_term("nothing", "en", "tr", "")
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .lookup_term("commit", "en", "de", "")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn reinstalling_replaces_and_keeps_the_switch() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .install_pack(&term_pack("a", vec![entry("old", &[], "eski")]), NOW)
            .unwrap();
        assert!(store.set_pack_enabled("a", false).unwrap());
        assert!(store.lookup_term("old", "en", "tr", "").unwrap().is_empty());

        let info = store
            .install_pack(&term_pack("a", vec![entry("new", &[], "yeni")]), NOW + 1)
            .unwrap();
        assert!(!info.enabled);
        assert_eq!(store.list_packs().unwrap(), [info]);

        store.set_pack_enabled("a", true).unwrap();
        assert!(store.lookup_term("old", "en", "tr", "").unwrap().is_empty());
        assert_eq!(
            equivalents(&store.lookup_term("new", "en", "tr", "").unwrap()),
            ["yeni"]
        );
    }

    #[test]
    fn several_packs_answer_and_deleting_one_removes_its_entries() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .install_pack(&term_pack("general", vec![entry("bug", &[], "böcek")]), NOW)
            .unwrap();
        let mut software = term_pack("software", vec![entry("bug", &[], "hata")]);
        software.domain = "software".into();
        store.install_pack(&software, NOW + 1).unwrap();

        let both = store.lookup_term("bug", "en", "tr", "software").unwrap();
        assert_eq!(equivalents(&both), ["hata", "böcek"]); // field pack first
        let both = store.lookup_term("bug", "en", "tr", "general").unwrap();
        assert_eq!(equivalents(&both), ["böcek", "hata"]); // install order

        assert!(store.delete_pack("software").unwrap());
        assert!(!store.delete_pack("software").unwrap());
        let left = store.lookup_term("bug", "en", "tr", "software").unwrap();
        assert_eq!(equivalents(&left), ["böcek"]);
        assert_eq!(store.list_packs().unwrap().len(), 1);
    }
}
