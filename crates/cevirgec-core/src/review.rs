//! When to show a card again, using FSRS.
//!
//! A card's schedule is never stored; it is *replayed* from the card's
//! review history. Two devices holding the same reviews therefore always
//! agree on the schedule, which is what makes server-less sync safe
//! (docs/decisions.md, D6). Everything here is pure: no database, no clock.

use fsrs::{FSRS, ItemState, MemoryState, NextStates};

use crate::card::Timestamp;

pub const MINUTE: i64 = 60;
pub const DAY: i64 = 86_400;

/// Probability of remembering a card when it comes due. 0.9 is the FSRS
/// default: higher means more reviews, lower means more forgetting.
pub const DEFAULT_RETENTION: f32 = 0.9;

/// FSRS can return intervals of a few seconds after "Again"; asking again
/// sooner than this is pointless.
const MIN_INTERVAL: i64 = MINUTE;

/// The four answers. The numbers are what FSRS and the database use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rating {
    Again = 1,
    Hard = 2,
    Good = 3,
    Easy = 4,
}

impl Rating {
    pub const ALL: [Rating; 4] = [Rating::Again, Rating::Hard, Rating::Good, Rating::Easy];

    pub fn from_number(n: i64) -> Option<Rating> {
        Rating::ALL.into_iter().find(|r| *r as i64 == n)
    }

    pub fn number(self) -> i64 {
        self as i64
    }

    fn pick(self, next: NextStates) -> ItemState {
        match self {
            Rating::Again => next.again,
            Rating::Hard => next.hard,
            Rating::Good => next.good,
            Rating::Easy => next.easy,
        }
    }
}

/// One answer given to one card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReviewEvent {
    pub rating: Rating,
    pub at: Timestamp,
}

/// Where a card stands after its history so far.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Schedule {
    /// FSRS memory model; `None` until the first review.
    pub memory: Option<MemoryState>,
    pub last_review: Option<Timestamp>,
    /// When the card should be shown next.
    pub due: Timestamp,
    /// Number of reviews.
    pub reps: u32,
    /// How many times a card that had been learned was forgotten.
    pub lapses: u32,
}

impl Schedule {
    pub fn is_new(&self) -> bool {
        self.reps == 0
    }

    pub fn is_due(&self, now: Timestamp) -> bool {
        self.due <= now
    }
}

pub struct Scheduler {
    fsrs: FSRS,
    desired_retention: f32,
}

impl Default for Scheduler {
    fn default() -> Self {
        Scheduler::new(DEFAULT_RETENTION)
    }
}

impl Scheduler {
    pub fn new(desired_retention: f32) -> Self {
        Scheduler {
            fsrs: FSRS::default(),
            desired_retention,
        }
    }

    /// A card nobody has reviewed yet: due as soon as it exists.
    pub fn new_card(created_at: Timestamp) -> Schedule {
        Schedule {
            memory: None,
            last_review: None,
            due: created_at,
            reps: 0,
            lapses: 0,
        }
    }

    /// The schedule after one more answer.
    pub fn apply(&self, current: &Schedule, review: ReviewEvent) -> Schedule {
        let elapsed_days = current
            .last_review
            .map(|last| (review.at - last).max(0) as f32 / DAY as f32)
            .unwrap_or(0.0);

        let (memory, interval) = match self.fsrs.next_states_with_elapsed_days(
            current.memory,
            self.desired_retention,
            elapsed_days,
        ) {
            Ok(next) => {
                let item = review.rating.pick(next);
                (Some(item.memory), to_seconds(item.interval))
            }
            // Only happens with corrupt memory values. Keep what we had and
            // ask again tomorrow rather than losing the card.
            Err(_) => (current.memory, DAY),
        };

        Schedule {
            memory,
            last_review: Some(review.at),
            due: review.at + interval,
            reps: current.reps + 1,
            lapses: current.lapses + u32::from(review.rating == Rating::Again && !current.is_new()),
        }
    }

    /// Rebuilds a card's schedule from its whole history.
    ///
    /// The events are sorted by time first. After a sync, reviews from two
    /// devices arrive in no particular order; sorting makes every device
    /// compute exactly the same result.
    pub fn replay(&self, created_at: Timestamp, events: &[ReviewEvent]) -> Schedule {
        let mut events = events.to_vec();
        events.sort_by_key(|e| (e.at, e.rating));
        events
            .iter()
            .fold(Scheduler::new_card(created_at), |schedule, event| {
                self.apply(&schedule, *event)
            })
    }

    /// For each answer button: how long until the card would come back, in
    /// seconds. Shown under the buttons ("10 min", "4 days", ...).
    pub fn preview(&self, current: &Schedule, now: Timestamp) -> [i64; 4] {
        Rating::ALL.map(|rating| self.apply(current, ReviewEvent { rating, at: now }).due - now)
    }
}

fn to_seconds(interval_days: f32) -> i64 {
    ((interval_days * DAY as f32).round() as i64).max(MIN_INTERVAL)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CREATED: Timestamp = 1_796_500_000;

    fn review(rating: Rating, at: Timestamp) -> ReviewEvent {
        ReviewEvent { rating, at }
    }

    #[test]
    fn new_card_is_due_immediately() {
        let s = Scheduler::new_card(CREATED);
        assert!(s.is_new());
        assert!(s.is_due(CREATED));
    }

    #[test]
    fn good_on_a_new_card_waits_a_few_days() {
        let s = Scheduler::default().replay(CREATED, &[review(Rating::Good, CREATED)]);
        let wait = s.due - CREATED;
        assert!((2 * DAY..10 * DAY).contains(&wait), "waited {wait} s");
        assert!(!s.is_due(CREATED + DAY));
    }

    #[test]
    fn again_comes_back_within_the_hour() {
        let s = Scheduler::default().replay(CREATED, &[review(Rating::Again, CREATED)]);
        let wait = s.due - CREATED;
        assert!(
            (MIN_INTERVAL..=60 * MINUTE).contains(&wait),
            "waited {wait} s"
        );
    }

    #[test]
    fn remembering_again_makes_the_gap_longer() {
        let scheduler = Scheduler::default();
        let first = scheduler.replay(CREATED, &[review(Rating::Good, CREATED)]);
        let second = scheduler.apply(&first, review(Rating::Good, first.due));

        let first_gap = first.due - CREATED;
        let second_gap = second.due - first.due;
        assert!(second_gap > first_gap, "{second_gap} <= {first_gap}");
    }

    #[test]
    fn forgetting_a_learned_card_counts_as_a_lapse() {
        let scheduler = Scheduler::default();
        let learned = scheduler.replay(CREATED, &[review(Rating::Good, CREATED)]);
        let forgot = scheduler.apply(&learned, review(Rating::Again, learned.due));
        assert_eq!(forgot.lapses, 1);
        assert_eq!(forgot.reps, 2);
        // "Again" on a brand-new card is not a lapse: it was never learned.
        let fresh = scheduler.replay(CREATED, &[review(Rating::Again, CREATED)]);
        assert_eq!(fresh.lapses, 0);
    }

    #[test]
    fn replay_order_does_not_matter() {
        let scheduler = Scheduler::default();
        let events = [
            review(Rating::Good, CREATED),
            review(Rating::Hard, CREATED + 4 * DAY),
            review(Rating::Easy, CREATED + 9 * DAY),
        ];
        let mut shuffled = events;
        shuffled.reverse();
        assert_eq!(
            scheduler.replay(CREATED, &events),
            scheduler.replay(CREATED, &shuffled)
        );
    }

    #[test]
    fn preview_grows_from_again_to_easy() {
        let scheduler = Scheduler::default();
        let [again, hard, good, easy] = scheduler.preview(&Scheduler::new_card(CREATED), CREATED);
        assert!(again < hard && hard < good && good < easy);
    }

    #[test]
    fn rating_numbers_round_trip() {
        for rating in Rating::ALL {
            assert_eq!(Rating::from_number(rating.number()), Some(rating));
        }
        assert_eq!(Rating::from_number(0), None);
        assert_eq!(Rating::from_number(5), None);
    }
}
