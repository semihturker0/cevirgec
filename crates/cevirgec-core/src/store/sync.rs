//! The change log that sync is built on (decisions.md, D6).
//!
//! Every change the user makes is written twice, in one transaction: to its
//! table, and as an [`Event`] to `sync_outbox`. Sync uploads the outbox and
//! applies other devices' events with [`Store::apply_events`]. Nothing here
//! talks to the network; see `crate::sync` for files and transport.
//!
//! Applying is designed so that every device ends up in the same state from
//! the same set of events, whatever order they arrive in, and applying an
//! event twice changes nothing:
//!
//! - Adds use the id the event carries; a second add of the same id is
//!   ignored.
//! - Edits keep the latest one, by (time, event id): last writer wins, and
//!   two edits in the same second are ordered the same way everywhere.
//! - Deletes are tombstones (`deleted_at`) and are never undone; an edit
//!   arriving after a delete changes a hidden row.
//! - Two devices may each add a card for the same word. Both rows are kept;
//!   reading shows the one added first (see `VISIBLE_CARD` in store.rs) and
//!   counts the answers given on either.
//! - A change to a card or text not seen yet (an answer, an edit, a
//!   delete) waits in `sync_parked` until the add arrives.

use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

use super::{Result, Store, new_id};
use crate::card::{Timestamp, lemma_key, parse_tags};

/// One change, as it travels between devices. Serialised as one JSON line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// UUIDv7: unique without coordination, and the tie-breaker between two
    /// edits made in the same second.
    pub id: String,
    /// When the change was made (seconds since 1970, the device's clock).
    pub at: Timestamp,
    #[serde(flatten)]
    pub change: Change,
}

/// What changed. The `kind` field names the variant in the JSON; a kind this
/// version does not know (from a newer version) is skipped, not an error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Change {
    CardAdded {
        card: CardData,
    },
    CardEdited {
        card: String,
        meaning: String,
        tags: Vec<String>,
    },
    CardDeleted {
        card: String,
    },
    Reviewed {
        review: String,
        card: String,
        rating: i64,
    },
    DocumentAdded {
        document: DocumentData,
    },
    DocumentLanguages {
        document: String,
        source_lang: String,
        target_lang: String,
        domain: String,
    },
    DocumentDeleted {
        document: String,
    },
    AnalysisSaved {
        analysis: AnalysisData,
    },
    /// A lesson of the course finished (D22), with its score (0-100), or
    /// `None` when passed by skipping a known level.
    LessonDone {
        lesson: String,
        #[serde(default)]
        score: Option<i64>,
    },
}

/// A card as it was added (with its meaning and tags at that moment).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardData {
    pub id: String,
    pub term: String,
    pub lemma: String,
    pub meaning: String,
    pub context: String,
    pub source_lang: String,
    pub target_lang: String,
    pub tags: Vec<String>,
    pub created_at: Timestamp,
}

/// A text. In the outbox `text` is left out (`None`): the text is already
/// in `documents`, and is filled in when the event is read for upload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentData {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub source_lang: String,
    pub target_lang: String,
    pub domain: String,
    pub created_at: Timestamp,
}

/// A cached AI answer (see `Store::save_analysis`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisData {
    pub key: String,
    pub lemma: String,
    pub part_of_speech: String,
    pub pronunciation: String,
    pub meaning: String,
    pub explanation: String,
    pub example: String,
    pub model: String,
    pub tokens: Option<i64>,
}

/// What `apply_events` did, for the log and the settings page.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ApplyReport {
    /// Events applied (including ones that turned out to change nothing).
    pub applied: usize,
    /// Changes waiting for the card or text they are about.
    pub parked: usize,
}

/// The setting that names this device in the sync folder.
const SET_DEVICE: &str = "sync.device";

impl Store {
    /// This device's id in the sync folder, made on first use. Not a secret
    /// and not tied to the hardware: a new install is a new device.
    pub fn device_id(&self) -> Result<String> {
        if let Some(id) = self.setting(SET_DEVICE)? {
            return Ok(id);
        }
        let id = uuid::Uuid::now_v7().to_string();
        self.set_setting(SET_DEVICE, &id)?;
        Ok(id)
    }

    /// Puts everything on this device into the outbox again, as on the
    /// upgrade that added sync: the next sync uploads it all. For a switch
    /// to another sync format (encryption), where nothing sent before is
    /// there. Events already waiting stay; receiving one twice is harmless.
    pub fn refill_outbox(&mut self) -> Result<()> {
        let tx = self.conn.transaction()?;
        backfill(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Events not uploaded yet, oldest first, at most `limit`, with the
    /// outbox position of each (for `mark_sent`). Texts are filled in.
    pub fn pending_events(&self, limit: usize) -> Result<Vec<(i64, Event)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT seq, event FROM sync_outbox ORDER BY seq LIMIT ?1")?;
        let rows = stmt
            .query_map([limit as i64], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut events = Vec::with_capacity(rows.len());
        for (seq, json) in rows {
            // Our own outbox: written by this code, so it always parses. A
            // row that does not is skipped rather than blocking sync forever.
            let Ok(mut event) = serde_json::from_str::<Event>(&json) else {
                continue;
            };
            if let Change::DocumentAdded { document } = &mut event.change {
                document.text = self
                    .conn
                    .query_row(
                        "SELECT text FROM documents WHERE id = ?1",
                        [&document.id],
                        |r| r.get(0),
                    )
                    .optional()?;
            }
            events.push((seq, event));
        }
        Ok(events)
    }

    /// Forgets outbox rows up to and including `seq`, once they are safely
    /// stored in the sync folder.
    pub fn mark_sent(&self, seq: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM sync_outbox WHERE seq <= ?1", [seq])?;
        Ok(())
    }

    /// Applies other devices' events in one transaction. Applying the same
    /// events again, or in another order, gives the same result. Nothing is
    /// written to the outbox: these changes are already in the sync folder.
    pub fn apply_events(&mut self, events: &[Event]) -> Result<ApplyReport> {
        let tx = self.conn.transaction()?;
        // Adds first: an answer or an edit in this batch may be for a card
        // added in the same batch by another device.
        let (adds, rest): (Vec<&Event>, Vec<&Event>) = events.iter().partition(|e| {
            matches!(
                e.change,
                Change::CardAdded { .. } | Change::DocumentAdded { .. }
            )
        });
        let mut report = ApplyReport::default();
        for event in adds.into_iter().chain(rest) {
            apply(&tx, event)?;
            report.applied += 1;
        }
        report.parked = retry_parked(&tx)?;
        tx.commit()?;
        Ok(report)
    }
}

/// Writes one local change to the outbox. Called inside the transaction
/// that makes the change, so both happen or neither does.
pub(super) fn record(conn: &rusqlite::Connection, at: Timestamp, change: Change) -> Result<String> {
    let event = Event {
        id: new_id(at),
        at,
        change,
    };
    let json = serde_json::to_string(&event).expect("events always serialise");
    conn.execute("INSERT INTO sync_outbox (event) VALUES (?1)", [json])?;
    Ok(event.id)
}

/// The card or text a change is about, if it is not an add.
fn target(change: &Change) -> Option<(&'static str, &str)> {
    match change {
        Change::CardEdited { card, .. }
        | Change::CardDeleted { card }
        | Change::Reviewed { card, .. } => Some(("cards", card)),
        Change::DocumentLanguages { document, .. } | Change::DocumentDeleted { document } => {
            Some(("documents", document))
        }
        Change::CardAdded { .. }
        | Change::DocumentAdded { .. }
        | Change::AnalysisSaved { .. }
        | Change::LessonDone { .. } => None,
    }
}

fn exists(tx: &Transaction<'_>, table: &str, id: &str) -> Result<bool> {
    // `table` is one of two constants above, never user input.
    Ok(tx.query_row(
        &format!("SELECT EXISTS (SELECT 1 FROM {table} WHERE id = ?1)"),
        [id],
        |r| r.get(0),
    )?)
}

fn apply(tx: &Transaction<'_>, event: &Event) -> Result<()> {
    if let Some((table, id)) = target(&event.change)
        && !exists(tx, table, id)?
    {
        let json = serde_json::to_string(event).expect("events always serialise");
        tx.execute(
            "INSERT OR IGNORE INTO sync_parked (id, event) VALUES (?1, ?2)",
            params![event.id, json],
        )?;
        return Ok(());
    }
    match &event.change {
        Change::CardAdded { card } => {
            tx.execute(
                "INSERT OR IGNORE INTO cards
                    (id, term, lemma, lemma_key, meaning, context, source_lang, target_lang,
                     tags, created_at, updated_at, updated_by)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    card.id,
                    card.term,
                    card.lemma,
                    lemma_key(&card.lemma, &card.source_lang),
                    card.meaning,
                    card.context,
                    card.source_lang,
                    card.target_lang,
                    card.tags.join(" "),
                    card.created_at,
                    event.at,
                    event.id,
                ],
            )?;
        }
        Change::CardEdited {
            card,
            meaning,
            tags,
        } => {
            // Only if newer than what is there, by (time, event id).
            tx.execute(
                "UPDATE cards SET meaning = ?2, tags = ?3, updated_at = ?4, updated_by = ?5
                 WHERE id = ?1 AND (updated_at < ?4 OR (updated_at = ?4 AND updated_by < ?5))",
                params![card, meaning, tags.join(" "), event.at, event.id],
            )?;
        }
        Change::CardDeleted { card } => {
            tx.execute(
                "UPDATE cards SET deleted_at = ?2 WHERE id = ?1 AND deleted_at IS NULL",
                params![card, event.at],
            )?;
        }
        Change::Reviewed {
            review,
            card,
            rating,
        } => {
            tx.execute(
                "INSERT OR IGNORE INTO reviews (id, card_id, rating, reviewed_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![review, card, rating, event.at],
            )?;
        }
        Change::DocumentAdded { document } => {
            let text = document.text.as_deref().unwrap_or_default();
            let words = u32::try_from(text.split_whitespace().count()).unwrap_or(u32::MAX);
            tx.execute(
                "INSERT OR IGNORE INTO documents
                    (id, title, text, words, source_lang, target_lang, domain,
                     created_at, opened_at, updated_at, updated_by)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9, ?10)",
                params![
                    document.id,
                    document.title,
                    text,
                    words,
                    document.source_lang,
                    document.target_lang,
                    document.domain,
                    document.created_at,
                    event.at,
                    event.id,
                ],
            )?;
        }
        Change::DocumentLanguages {
            document,
            source_lang,
            target_lang,
            domain,
        } => {
            tx.execute(
                "UPDATE documents
                 SET source_lang = ?2, target_lang = ?3, domain = ?4, updated_at = ?5,
                     updated_by = ?6
                 WHERE id = ?1 AND (updated_at < ?5 OR (updated_at = ?5 AND updated_by < ?6))",
                params![
                    document,
                    source_lang,
                    target_lang,
                    domain,
                    event.at,
                    event.id
                ],
            )?;
        }
        Change::DocumentDeleted { document } => {
            tx.execute(
                "UPDATE documents SET deleted_at = ?2 WHERE id = ?1 AND deleted_at IS NULL",
                params![document, event.at],
            )?;
        }
        Change::LessonDone { lesson, score } => {
            save_progress(tx, lesson, event.at, *score)?;
        }
        Change::AnalysisSaved { analysis: a } => {
            // A newer answer for the same question replaces an older one.
            tx.execute(
                "INSERT INTO analysis_cache
                    (key, lemma, part_of_speech, pronunciation, meaning, explanation, example,
                     model, tokens, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT (key) DO UPDATE SET
                    lemma = excluded.lemma, part_of_speech = excluded.part_of_speech,
                    pronunciation = excluded.pronunciation, meaning = excluded.meaning,
                    explanation = excluded.explanation, example = excluded.example,
                    model = excluded.model, tokens = excluded.tokens,
                    created_at = excluded.created_at
                 WHERE excluded.created_at > analysis_cache.created_at",
                params![
                    a.key,
                    a.lemma,
                    a.part_of_speech,
                    a.pronunciation,
                    a.meaning,
                    a.explanation,
                    a.example,
                    a.model,
                    a.tokens,
                    event.at,
                ],
            )?;
        }
    }
    Ok(())
}

/// Merges a finished lesson into `course_progress`: the earliest time and
/// the best score win, whatever order the devices' events come in, and the
/// same event twice changes nothing. A skip (no score) never hides a score.
pub(super) fn save_progress(
    conn: &rusqlite::Connection,
    lesson: &str,
    at: Timestamp,
    score: Option<i64>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO course_progress (lesson_id, done_at, best_score) VALUES (?1, ?2, ?3)
         ON CONFLICT (lesson_id) DO UPDATE SET
            done_at = min(done_at, excluded.done_at),
            best_score = CASE
                WHEN best_score IS NULL THEN excluded.best_score
                WHEN excluded.best_score IS NULL THEN best_score
                ELSE max(best_score, excluded.best_score)
            END",
        params![lesson, at, score],
    )?;
    Ok(())
}

/// Tries the parked changes again, oldest first; returns how many still
/// wait.
fn retry_parked(tx: &Transaction<'_>) -> Result<usize> {
    let parked: Vec<(String, String)> = tx
        .prepare("SELECT id, event FROM sync_parked ORDER BY id")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut waiting = 0;
    for (id, json) in parked {
        tx.execute("DELETE FROM sync_parked WHERE id = ?1", [&id])?;
        let Ok(event) = serde_json::from_str::<Event>(&json) else {
            continue;
        };
        // Parks it again if its card or text is still missing.
        apply(tx, &event)?;
        let still: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM sync_parked WHERE id = ?1)",
            [&id],
            |r| r.get(0),
        )?;
        waiting += usize::from(still);
    }
    Ok(waiting)
}

/// Fills the outbox from data made before sync existed, once, when the
/// database is upgraded: everything on this device becomes events, so the
/// first sync uploads it all.
pub(super) fn backfill(tx: &Transaction<'_>) -> Result<()> {
    let cards: Vec<(CardData, Timestamp, Option<Timestamp>)> = tx
        .prepare(
            "SELECT id, term, lemma, meaning, context, source_lang, target_lang, tags,
                    created_at, updated_at, deleted_at
             FROM cards ORDER BY created_at, rowid",
        )?
        .query_map([], |r| {
            Ok((
                CardData {
                    id: r.get(0)?,
                    term: r.get(1)?,
                    lemma: r.get(2)?,
                    meaning: r.get(3)?,
                    context: r.get(4)?,
                    source_lang: r.get(5)?,
                    target_lang: r.get(6)?,
                    tags: parse_tags(&r.get::<_, String>(7)?),
                    created_at: r.get(8)?,
                },
                r.get(9)?,
                r.get(10)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    for (card, updated_at, deleted_at) in cards {
        let id = card.id.clone();
        // The add carries the card as it is now, stamped with its last edit.
        let event = record(tx, updated_at, Change::CardAdded { card })?;
        tx.execute(
            "UPDATE cards SET updated_by = ?2 WHERE id = ?1",
            params![id, event],
        )?;
        if let Some(at) = deleted_at {
            record(tx, at, Change::CardDeleted { card: id })?;
        }
    }

    let reviews: Vec<(String, String, i64, Timestamp)> = tx
        .prepare("SELECT id, card_id, rating, reviewed_at FROM reviews ORDER BY reviewed_at")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (review, card, rating, at) in reviews {
        record(
            tx,
            at,
            Change::Reviewed {
                review,
                card,
                rating,
            },
        )?;
    }

    let documents: Vec<(DocumentData, Option<Timestamp>)> = tx
        .prepare(
            "SELECT id, title, source_lang, target_lang, domain, created_at, deleted_at
             FROM documents ORDER BY created_at, rowid",
        )?
        .query_map([], |r| {
            Ok((
                DocumentData {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    text: None,
                    source_lang: r.get(2)?,
                    target_lang: r.get(3)?,
                    domain: r.get(4)?,
                    created_at: r.get(5)?,
                },
                r.get(6)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    for (document, deleted_at) in documents {
        let id = document.id.clone();
        let at = document.created_at;
        let event = record(tx, at, Change::DocumentAdded { document })?;
        tx.execute(
            "UPDATE documents SET updated_by = ?2 WHERE id = ?1",
            params![id, event],
        )?;
        if let Some(at) = deleted_at {
            record(tx, at, Change::DocumentDeleted { document: id })?;
        }
    }

    let answers: Vec<(AnalysisData, Timestamp)> = tx
        .prepare(
            "SELECT key, lemma, part_of_speech, pronunciation, meaning, explanation, example,
                    model, tokens, created_at
             FROM analysis_cache",
        )?
        .query_map([], |r| {
            Ok((
                AnalysisData {
                    key: r.get(0)?,
                    lemma: r.get(1)?,
                    part_of_speech: r.get(2)?,
                    pronunciation: r.get(3)?,
                    meaning: r.get(4)?,
                    explanation: r.get(5)?,
                    example: r.get(6)?,
                    model: r.get(7)?,
                    tokens: r.get(8)?,
                },
                r.get(9)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    for (analysis, at) in answers {
        record(tx, at, Change::AnalysisSaved { analysis })?;
    }

    // Upgrading from before sync, this runs right after migration 8, when
    // the course's table (migration 9) is not there yet.
    let has_course: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'course_progress')",
        [],
        |r| r.get(0),
    )?;
    if has_course {
        let lessons: Vec<(String, Timestamp, Option<i64>)> = tx
            .prepare("SELECT lesson_id, done_at, best_score FROM course_progress")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (lesson, at, score) in lessons {
            record(tx, at, Change::LessonDone { lesson, score })?;
        }
    }
    Ok(())
}

/// Reads one line of a sync file. `None` for a kind this version does not
/// know (a newer version wrote it) or a damaged line.
pub fn parse_event(line: &str) -> Option<Event> {
    serde_json::from_str(line).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::WordAnalysis;
    use crate::card::NewCard;
    use crate::review::{Rating, Scheduler};
    use crate::store::{AddOutcome, NewDocument};

    const NOW: Timestamp = 1_796_500_000;

    fn card(term: &str) -> NewCard {
        NewCard {
            term: term.into(),
            lemma: term.into(),
            meaning: "anlam".into(),
            context: format!("A sentence with {term}."),
            source_lang: "en".into(),
            target_lang: "tr".into(),
        }
    }

    fn add(store: &mut Store, term: &str, at: Timestamp) -> String {
        match store.add_card(&card(term), at).unwrap() {
            AddOutcome::Created(c) => c.id,
            other => panic!("not added: {other:?}"),
        }
    }

    /// What a device uploads: its pending events, then forgotten locally.
    fn send(store: &Store) -> Vec<Event> {
        let pending = store.pending_events(usize::MAX).unwrap();
        if let Some((seq, _)) = pending.last() {
            store.mark_sent(*seq).unwrap();
        }
        pending.into_iter().map(|(_, e)| e).collect()
    }

    /// Everything a user could see, as one comparable string.
    fn state(store: &Store) -> String {
        let scheduler = Scheduler::default();
        let mut out = String::new();
        for (c, s) in store.scheduled_cards(&scheduler).unwrap() {
            let reviews = store.reviews_for(&c.id).unwrap().len();
            out += &format!(
                "card {} {} {:?} {:?} due={} reviews={}\n",
                c.id, c.lemma, c.meaning, c.tags, s.due, reviews
            );
        }
        for d in store.list_documents().unwrap() {
            let full = store.document(&d.id).unwrap().unwrap();
            out += &format!(
                "doc {} {:?} {:?} {}>{} {:?}\n",
                d.id, full.title, full.text, full.source_lang, full.target_lang, full.domain
            );
        }
        let cached = store.cached_analysis("k1").unwrap();
        out += &format!("cache {:?}\n", cached.map(|c| c.analysis.meaning));
        out
    }

    fn analysis(meaning: &str) -> WordAnalysis {
        WordAnalysis {
            lemma: "consensus".into(),
            meaning: meaning.into(),
            ..Default::default()
        }
    }

    fn document() -> NewDocument {
        NewDocument {
            title: "Lesson 4".into(),
            text: "Agreeing on one value is hard.".into(),
            source_lang: "en".into(),
            target_lang: "tr".into(),
            domain: "software".into(),
        }
    }

    #[test]
    fn a_new_device_gets_everything() {
        let mut a = Store::open_in_memory().unwrap();
        let id = add(&mut a, "consensus", NOW);
        a.add_review(&id, Rating::Good, NOW + 60).unwrap();
        a.update_card(&id, "uzlaşı", &["ielts".into()], NOW + 70)
            .unwrap();
        let doc = a.add_document(&document(), NOW + 80).unwrap();
        a.set_document_languages(&doc.id, "en", "tr", "law", NOW + 90)
            .unwrap();
        a.save_analysis("k1", &analysis("uzlaşı"), "m", Some(42), NOW + 95)
            .unwrap();

        let events = send(&a);
        // The text travels in the event, not twice in the outbox.
        assert!(events.iter().any(|e| matches!(&e.change,
            Change::DocumentAdded { document } if document.text.as_deref() == Some("Agreeing on one value is hard."))));
        assert!(a.pending_events(10).unwrap().is_empty());

        let mut b = Store::open_in_memory().unwrap();
        let report = b.apply_events(&events).unwrap();
        assert_eq!(report.parked, 0);
        assert_eq!(state(&a), state(&b));
        assert!(state(&b).contains("\"uzlaşı\" [\"ielts\"]"));
        assert!(state(&b).contains("law"));
        // Applied changes are not sent back out.
        assert!(b.pending_events(10).unwrap().is_empty());
    }

    #[test]
    fn applying_twice_or_in_any_order_gives_the_same_state() {
        let mut a = Store::open_in_memory().unwrap();
        let id = add(&mut a, "consensus", NOW);
        a.add_review(&id, Rating::Again, NOW + 60).unwrap();
        a.update_card(&id, "bir", &[], NOW + 70).unwrap();
        a.update_card(&id, "iki", &[], NOW + 80).unwrap();
        a.add_review(&id, Rating::Good, NOW + 90).unwrap();
        let events = send(&a);

        let mut forward = Store::open_in_memory().unwrap();
        forward.apply_events(&events).unwrap();
        forward.apply_events(&events).unwrap();

        let mut backward = Store::open_in_memory().unwrap();
        let reversed: Vec<Event> = events.iter().rev().cloned().collect();
        backward.apply_events(&reversed).unwrap();

        // One event at a time, last first: edits and answers wait for the add.
        let mut trickle = Store::open_in_memory().unwrap();
        for e in &reversed {
            trickle.apply_events(std::slice::from_ref(e)).unwrap();
        }

        assert_eq!(state(&a), state(&forward));
        assert_eq!(state(&a), state(&backward));
        assert_eq!(state(&a), state(&trickle));
    }

    #[test]
    fn the_later_edit_wins_on_both_devices() {
        let mut a = Store::open_in_memory().unwrap();
        let id = add(&mut a, "consensus", NOW);
        let mut b = Store::open_in_memory().unwrap();
        b.apply_events(&send(&a)).unwrap();

        a.update_card(&id, "A's meaning", &[], NOW + 20).unwrap();
        b.update_card(&id, "B's meaning", &[], NOW + 10).unwrap();
        let (from_a, from_b) = (send(&a), send(&b));
        a.apply_events(&from_b).unwrap();
        b.apply_events(&from_a).unwrap();

        assert_eq!(state(&a), state(&b));
        assert!(state(&a).contains("A's meaning"));
    }

    #[test]
    fn edits_in_the_same_second_still_agree() {
        let mut a = Store::open_in_memory().unwrap();
        let id = add(&mut a, "consensus", NOW);
        let mut b = Store::open_in_memory().unwrap();
        b.apply_events(&send(&a)).unwrap();

        a.update_card(&id, "A", &[], NOW + 5).unwrap();
        b.update_card(&id, "B", &[], NOW + 5).unwrap();
        let (from_a, from_b) = (send(&a), send(&b));
        a.apply_events(&from_b).unwrap();
        b.apply_events(&from_a).unwrap();
        assert_eq!(state(&a), state(&b));
    }

    #[test]
    fn a_delete_beats_edits_made_elsewhere() {
        let mut a = Store::open_in_memory().unwrap();
        let id = add(&mut a, "consensus", NOW);
        let mut b = Store::open_in_memory().unwrap();
        b.apply_events(&send(&a)).unwrap();

        a.delete_card(&id, NOW + 10).unwrap();
        b.update_card(&id, "later edit", &[], NOW + 20).unwrap();
        b.add_review(&id, Rating::Good, NOW + 30).unwrap();
        let (from_a, from_b) = (send(&a), send(&b));
        a.apply_events(&from_b).unwrap();
        b.apply_events(&from_a).unwrap();

        assert_eq!(state(&a), state(&b));
        assert!(!state(&a).contains("card "));
    }

    #[test]
    fn the_same_word_added_on_two_devices_becomes_one_card() {
        let mut a = Store::open_in_memory().unwrap();
        let mut b = Store::open_in_memory().unwrap();
        let first = add(&mut a, "consensus", NOW);
        let second = add(&mut b, "consensus", NOW + 5);
        a.add_review(&first, Rating::Good, NOW + 60).unwrap();
        b.add_review(&second, Rating::Hard, NOW + 70).unwrap();

        let (from_a, from_b) = (send(&a), send(&b));
        a.apply_events(&from_b).unwrap();
        b.apply_events(&from_a).unwrap();

        assert_eq!(state(&a), state(&b));
        let cards = a.list_cards().unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].id, first, "the card added first is the one shown");
        assert_eq!(
            a.reviews_for(&first).unwrap().len(),
            2,
            "both answers count"
        );

        // Adding the word again finds the card shown; deleting it removes
        // both, so the other one does not take its place.
        assert!(matches!(
            b.add_card(&card("consensus"), NOW + 100).unwrap(),
            AddOutcome::AlreadyExists(c) if c.id == first
        ));
        b.delete_card(&first, NOW + 200).unwrap();
        a.apply_events(&send(&b)).unwrap();
        assert!(a.list_cards().unwrap().is_empty());
        assert_eq!(state(&a), state(&b));
    }

    #[test]
    fn two_copies_from_the_same_second_pick_the_same_card_everywhere() {
        let mut a = Store::open_in_memory().unwrap();
        let mut b = Store::open_in_memory().unwrap();
        let ids = [add(&mut a, "consensus", NOW), add(&mut b, "consensus", NOW)];
        let (from_a, from_b) = (send(&a), send(&b));
        a.apply_events(&from_b).unwrap();
        b.apply_events(&from_a).unwrap();

        let lowest = ids.iter().min().unwrap();
        for store in [&a, &b] {
            let shown = store.list_cards().unwrap();
            assert_eq!(shown.len(), 1);
            assert_eq!(&shown[0].id, lowest);
            let found = store.find_card("consensus", "en", "tr").unwrap().unwrap();
            assert_eq!(&found.id, lowest, "lookup and list agree");
        }
    }

    #[test]
    fn a_delete_before_the_other_copy_arrives_still_agrees() {
        // A deletes its card before it ever sees B's card for the same word.
        let mut a = Store::open_in_memory().unwrap();
        let mut b = Store::open_in_memory().unwrap();
        let first = add(&mut a, "consensus", NOW);
        add(&mut b, "consensus", NOW + 5);
        a.delete_card(&first, NOW + 10).unwrap();

        let (from_a, from_b) = (send(&a), send(&b));
        a.apply_events(&from_b).unwrap();
        b.apply_events(&from_a).unwrap();
        assert_eq!(state(&a), state(&b));
        assert_eq!(a.list_cards().unwrap().len(), 1, "B's card stays");
    }

    #[test]
    fn changes_wait_for_their_card() {
        // C hears from B (an answer to A's card) before it hears from A.
        let mut a = Store::open_in_memory().unwrap();
        let id = add(&mut a, "consensus", NOW);
        let from_a = send(&a);
        let mut b = Store::open_in_memory().unwrap();
        b.apply_events(&from_a).unwrap();
        b.add_review(&id, Rating::Easy, NOW + 60).unwrap();
        let from_b = send(&b);

        let mut c = Store::open_in_memory().unwrap();
        assert_eq!(c.apply_events(&from_b).unwrap().parked, 1);
        assert_eq!(c.apply_events(&from_a).unwrap().parked, 0);
        assert_eq!(state(&b), state(&c));
        assert_eq!(c.reviews_for(&id).unwrap().len(), 1);
    }

    #[test]
    fn texts_sync_with_their_language_changes_and_deletes() {
        let mut a = Store::open_in_memory().unwrap();
        let doc = a.add_document(&document(), NOW).unwrap();
        let mut b = Store::open_in_memory().unwrap();
        b.apply_events(&send(&a)).unwrap();

        b.set_document_languages(&doc.id, "en", "tr", "law", NOW + 10)
            .unwrap();
        a.apply_events(&send(&b)).unwrap();
        assert_eq!(a.document(&doc.id).unwrap().unwrap().domain, "law");

        a.delete_document(&doc.id, NOW + 20).unwrap();
        b.apply_events(&send(&a)).unwrap();
        assert!(b.list_documents().unwrap().is_empty());
        assert_eq!(state(&a), state(&b));
    }

    #[test]
    fn a_newer_cached_answer_replaces_an_older_one() {
        let a = Store::open_in_memory().unwrap();
        let b = Store::open_in_memory().unwrap();
        a.save_analysis("k1", &analysis("old"), "m", None, NOW)
            .unwrap();
        b.save_analysis("k1", &analysis("new"), "m", None, NOW + 10)
            .unwrap();
        let (from_a, from_b) = (send(&a), send(&b));
        let (mut a, mut b) = (a, b);
        a.apply_events(&from_b).unwrap();
        b.apply_events(&from_a).unwrap();
        assert_eq!(state(&a), state(&b));
        assert!(state(&a).contains("\"new\""));
    }

    #[test]
    fn data_from_before_sync_is_queued_once() {
        // A database as version 0.5 left it: migrations 1-7, with data.
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        for sql in &super::super::MIGRATIONS[..7] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 7).unwrap();
        conn.execute_batch(
            "INSERT INTO cards (id, term, lemma, lemma_key, meaning, context, source_lang,
                                target_lang, created_at, deleted_at, tags, updated_at)
             VALUES ('c1', 'consensus', 'consensus', 'consensus', 'uzlaşı', 's', 'en', 'tr',
                     1796500000, NULL, 'ielts', 1796500100),
                    ('c2', 'gone', 'gone', 'gone', 'x', 's', 'en', 'tr',
                     1796500000, 1796500200, '', 1796500000);
             INSERT INTO reviews (id, card_id, rating, reviewed_at)
             VALUES ('r1', 'c1', 3, 1796500050);
             INSERT INTO documents (id, title, text, words, source_lang, target_lang, domain,
                                    created_at, opened_at)
             VALUES ('d1', 'T', 'one two', 2, 'en', 'tr', '', 1796500000, 1796500000);",
        )
        .unwrap();

        let old = Store::init(conn).unwrap();
        let events = send(&old);
        // c1 added, c2 added + deleted, r1, d1.
        assert_eq!(events.len(), 5);

        let mut fresh = Store::open_in_memory().unwrap();
        fresh.apply_events(&events).unwrap();
        assert_eq!(state(&old), state(&fresh));
        assert!(state(&fresh).contains("\"uzlaşı\" [\"ielts\"]"));
    }

    #[test]
    fn unknown_kinds_from_newer_versions_are_skipped() {
        assert!(parse_event(r#"{"id":"x","at":1,"kind":"card_starred","card":"c"}"#).is_none());
        assert!(parse_event("not json").is_none());
        let line = r#"{"id":"x","at":1,"kind":"card_deleted","card":"c"}"#;
        assert_eq!(
            parse_event(line).map(|e| e.change),
            Some(Change::CardDeleted { card: "c".into() })
        );
    }

    #[test]
    fn lesson_progress_converges_in_any_order() {
        let a = Store::open_in_memory().unwrap();
        let b = Store::open_in_memory().unwrap();
        a.finish_lesson("a1.x", Some(60), NOW).unwrap();
        a.finish_lesson("a1.x", Some(90), NOW + 100).unwrap();
        b.finish_lesson("a1.x", Some(75), NOW - 50).unwrap();
        // Skipped as known on one device, finished with a score on another.
        b.finish_lesson("a1.y", None, NOW).unwrap();
        a.finish_lesson("a1.y", Some(40), NOW + 10).unwrap();
        let from_a = send(&a);
        let from_b = send(&b);

        let mut one = Store::open_in_memory().unwrap();
        one.apply_events(&from_a).unwrap();
        one.apply_events(&from_b).unwrap();
        let mut two = Store::open_in_memory().unwrap();
        two.apply_events(&from_b).unwrap();
        two.apply_events(&from_a).unwrap();
        // The same events again change nothing.
        two.apply_events(&from_a).unwrap();

        let progress = one.course_progress().unwrap();
        assert_eq!(progress, two.course_progress().unwrap());
        let x = progress["a1.x"];
        assert_eq!((x.done_at, x.best_score), (NOW - 50, Some(90)));
        // A skip never hides a real score.
        assert_eq!(progress["a1.y"].best_score, Some(40));
    }

    #[test]
    fn finishing_again_keeps_the_first_time_and_the_best_score() {
        let store = Store::open_in_memory().unwrap();
        store.finish_lesson("a1.x", Some(80), NOW).unwrap();
        store.finish_lesson("a1.x", Some(50), NOW + 60).unwrap();
        store.finish_lesson("a1.x", None, NOW + 70).unwrap();
        let x = store.course_progress().unwrap()["a1.x"];
        assert_eq!((x.done_at, x.best_score), (NOW, Some(80)));
        // Both finishes go to the other devices.
        assert_eq!(send(&store).len(), 3);
    }

    #[test]
    fn a_new_sync_format_sends_the_course_progress_too() {
        let mut store = Store::open_in_memory().unwrap();
        store.finish_lesson("a1.x", Some(70), NOW).unwrap();
        send(&store);
        store.refill_outbox().unwrap();
        let resent = send(&store);
        assert!(resent.iter().any(|e| matches!(
            &e.change,
            Change::LessonDone { lesson, score: Some(70) } if lesson == "a1.x"
        )));
    }
}
