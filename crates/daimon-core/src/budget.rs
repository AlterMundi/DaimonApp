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

    /// Asks to write. Never more than `capacity` writes in a window, of
    /// every kind; projections never pass their share, so they never take
    /// the places kept for replies.
    pub fn request(&mut self, now: Timestamp, kind: &WriteKind) -> Permit {
        if let Some(until) = self.blocked_until {
            if until > now {
                return Permit::NotBefore(until);
            }
            self.blocked_until = None;
        }
        self.trim(now);
        let projections = self.writes.iter().filter(|(_, p)| *p).count();
        let allowed = match kind {
            // Every write counts against the capacity (review of #1777,
            // round 2): replies come first because projections never pass
            // their share, so a window always keeps `capacity - share`
            // places that only replies take.
            WriteKind::Reply => self.writes.len() < self.capacity,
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
