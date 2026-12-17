//! The write budget of one surface account (F15).
//!
//! A transport owns one budget per surface account. Human-visible replies
//! come before module projections; projections get a bounded share and
//! coalesce by key (the latest text wins); a rate-limit answer from the
//! surface stops every writer of that account until it lifts.

use std::collections::{BTreeMap, VecDeque};

use crate::ids::Timestamp;

/// What a write is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteKind {
    /// A reply a human waits for.
    Reply,
    /// A module projection (status card, reaction), coalesced by key.
    Projection {
        /// Coalescing key (for example the card's message).
        key: String,
    },
}

/// Answer of the budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permit {
    /// Write now.
    Now,
    /// Not before this time.
    NotBefore(Timestamp),
}

/// A private chat shows a draft for 30 s after its last update, or until the
/// bot sends it a message.
const DRAFT_MS: u64 = 31_000;

#[derive(Debug, Clone)]
struct Draft {
    topic: i64,
    until: Timestamp,
    /// A message for another topic waits for it.
    yielding: bool,
}

/// The draft each private chat may be showing (#1601). Clients show the bot's
/// next message where that draft is, whatever topic the message is for: so a
/// message for another topic waits for it, and it is not renewed meanwhile.
#[derive(Debug, Clone, Default)]
pub struct LiveDrafts(BTreeMap<i64, Draft>);

impl LiveDrafts {
    fn live(&mut self, now: Timestamp, chat: i64) -> Option<&mut Draft> {
        self.0.get_mut(&chat).filter(|d| d.until > now)
    }

    /// Until when a draft for this topic may not be shown, if it may not now.
    pub fn refused(&mut self, now: Timestamp, chat: i64, topic: i64) -> Option<Timestamp> {
        let live = self.live(now, chat)?;
        (live.topic != topic || live.yielding).then_some(live.until)
    }

    /// A draft for this topic is sent.
    pub fn shown(&mut self, now: Timestamp, chat: i64, topic: i64) {
        let until = now.plus(DRAFT_MS);
        let yielding = false;
        self.0.insert(
            chat,
            Draft {
                topic,
                until,
                yielding,
            },
        );
    }

    /// Until when a message for this topic waits, if another topic shows a
    /// draft now.
    pub fn wait(&mut self, now: Timestamp, chat: i64, topic: i64) -> Option<Timestamp> {
        let live = self.live(now, chat).filter(|d| d.topic != topic)?;
        live.yielding = true;
        Some(live.until)
    }

    /// A message was sent to the chat: it shows no draft.
    pub fn ended(&mut self, chat: i64) {
        self.0.remove(&chat);
    }
}

/// A sliding-window write budget for one account.
#[derive(Debug, Clone)]
pub struct SurfaceBudget {
    window_ms: u64,
    capacity: usize,
    projection_share: usize,
    writes: VecDeque<(Timestamp, bool)>,
    blocked_until: Option<Timestamp>,
    pending_projections: BTreeMap<String, String>,
}

impl SurfaceBudget {
    /// `capacity` writes per `window_ms`; projections may use at most
    /// `projection_share` of them.
    pub fn new(window_ms: u64, capacity: usize, projection_share: usize) -> Self {
        Self {
            window_ms,
            capacity: capacity.max(1),
            projection_share: projection_share.min(capacity.saturating_sub(1)),
            writes: VecDeque::new(),
            blocked_until: None,
            pending_projections: BTreeMap::new(),
        }
    }

    fn trim(&mut self, now: Timestamp) {
        while self
            .writes
            .front()
            .is_some_and(|(at, _)| at.plus(self.window_ms) <= now)
        {
            self.writes.pop_front();
        }
    }

    /// Asks to write. A reply is refused only by a rate limit or a window
    /// full of replies; projections never take a reply's place.
    pub fn request(&mut self, now: Timestamp, kind: &WriteKind) -> Permit {
        if let Some(until) = self.blocked_until {
            if until > now {
                return Permit::NotBefore(until);
            }
            self.blocked_until = None;
        }
        self.trim(now);
        let projections = self.writes.iter().filter(|(_, p)| *p).count();
        let replies = self.writes.len() - projections;
        let allowed = match kind {
            WriteKind::Reply => replies < self.capacity,
            WriteKind::Projection { .. } => {
                projections < self.projection_share && self.writes.len() < self.capacity
            }
        };
        if allowed {
            self.writes
                .push_back((now, matches!(kind, WriteKind::Projection { .. })));
            Permit::Now
        } else {
            let next = self
                .writes
                .front()
                .map_or(now, |(at, _)| at.plus(self.window_ms));
            Permit::NotBefore(next)
        }
    }

    /// Queues a projection, replacing an earlier one with the same key.
    pub fn coalesce(&mut self, key: String, text: String) {
        self.pending_projections.insert(key, text);
    }

    /// Takes the queued projections (latest text per key).
    pub fn take_projections(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.pending_projections)
            .into_iter()
            .collect()
    }

    /// Until when a rate limit stops every writer, if one does now.
    pub fn blocked(&self, now: Timestamp) -> Option<Timestamp> {
        self.blocked_until.filter(|until| *until > now)
    }

    /// The surface answered with a rate limit: every writer stops.
    pub fn rate_limited(&mut self, until: Timestamp) {
        self.blocked_until = Some(until);
    }
}
