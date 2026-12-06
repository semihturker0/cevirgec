//! Saving cards in a local SQLite database.
//!
//! One `Store` owns one database connection. It is not shared between
//! threads: the UI keeps it on its own thread and calls it directly.

use std::fmt;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::card::{Card, NewCard, Timestamp, lemma_key};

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
];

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
        }
        tx.commit()?;
        Ok(())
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

        let card = Card {
            id: new_id(now),
            term: new.term.trim().to_owned(),
            lemma: lemma.to_owned(),
            meaning: new.meaning.trim().to_owned(),
            context: new.context.trim().to_owned(),
            source_lang: new.source_lang.clone(),
            target_lang: new.target_lang.clone(),
            created_at: now,
        };
        self.conn.execute(
            "INSERT INTO cards (id, term, lemma, lemma_key, meaning, context,
                                source_lang, target_lang, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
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
            ],
        )?;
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
                       AND deleted_at IS NULL"
                ),
                params![source_lang, target_lang, lemma_key(lemma, source_lang)],
                card_from_row,
            )
            .optional()?;
        Ok(card)
    }

    /// All live cards, newest first.
    pub fn list_cards(&self) -> Result<Vec<Card>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {CARD_COLUMNS} FROM cards WHERE deleted_at IS NULL
             ORDER BY created_at DESC, id DESC"
        ))?;
        let cards = stmt
            .query_map([], card_from_row)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(cards)
    }

    /// Hides a card. Rows are never removed: a mistaken delete can be undone,
    /// and sync needs to know the card existed. Returns false if there was no
    /// such live card.
    pub fn delete_card(&self, id: &str, now: Timestamp) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE cards SET deleted_at = ?2 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, now],
        )?;
        Ok(changed == 1)
    }
}

const CARD_COLUMNS: &str =
    "id, term, lemma, meaning, context, source_lang, target_lang, created_at";

fn card_from_row(row: &Row<'_>) -> rusqlite::Result<Card> {
    Ok(Card {
        id: row.get(0)?,
        term: row.get(1)?,
        lemma: row.get(2)?,
        meaning: row.get(3)?,
        context: row.get(4)?,
        source_lang: row.get(5)?,
        target_lang: row.get(6)?,
        created_at: row.get(7)?,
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
    fn ids_sort_by_creation_time() {
        assert!(new_id(NOW) < new_id(NOW + 1));
    }
}
