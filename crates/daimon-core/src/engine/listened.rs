//! The time the host listened to its workers: the one clock of a turn's
//! silence, its limit and the grace of a stop. A host that is itself held
//! (its disk stalled, the machine slept) hears nobody, and a worker is not
//! judged by that time. It runs on real listening and stands still in a
//! pause; nothing is set back or moved for one.

use crate::ids::Timestamp;

/// The most pauses kept apart. Past it the two with the least listened
/// between them become one, as long as both.
const KEPT: usize = 64;

/// The pauses of the host, oldest first and apart from each other. What is
/// timed keeps its date by the wall; these say how much of it was listened.
#[derive(Debug, Default)]
pub(crate) struct Listened {
    pauses: Vec<(Timestamp, Timestamp)>,
    /// They changed since they were stored.
    pub(crate) unsaved: bool,
}

impl Listened {
    /// From what was stored; nothing readable, no pause.
    pub(crate) fn stored(text: Option<&str>) -> Self {
        let pauses = text.and_then(|t| serde_json::from_str(t).ok());
        Self {
            pauses: pauses.unwrap_or_default(),
            unsaved: false,
        }
    }

    pub(crate) fn text(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(&self.pauses)
    }

    /// The host heard nobody for the last `ms` until now.
    pub(crate) fn pause(&mut self, now: Timestamp, ms: u64) {
        let before = self.pauses.last().map_or(Timestamp(0), |(_, to)| *to);
        let from = Timestamp(now.0.saturating_sub(ms)).max(before);
        if from >= now {
            return;
        }
        self.pauses.push((from, now));
        self.unsaved = true;
        if self.pauses.len() > KEPT {
            let apart = |i: &usize| self.pauses[i + 1].0.0.saturating_sub(self.pauses[*i].1.0);
            if let Some(i) = (0..self.pauses.len() - 1).min_by_key(apart) {
                let (from, to) = self.pauses.remove(i);
                let next = &mut self.pauses[i].0;
                *next = Timestamp(next.0.saturating_sub(to.0.saturating_sub(from.0)));
            }
        }
    }

    /// How long the host listened between those dates.
    pub(crate) fn between(&self, from: Timestamp, to: Timestamp) -> u64 {
        let paused: u64 = self
            .pauses
            .iter()
            .map(|(a, b)| (*b).min(to).0.saturating_sub((*a).max(from).0))
            .sum();
        to.0.saturating_sub(from.0).saturating_sub(paused)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: fn(u64) -> Timestamp = Timestamp;

    #[test]
    fn it_runs_on_listening_and_stands_still_in_a_pause() {
        let mut l = Listened::default();
        l.pause(T(1_000), 400);
        l.pause(T(5_000), 1_000);
        assert_eq!(l.between(T(0), T(10_000)), 8_600);
        assert_eq!(l.between(T(800), T(4_500)), 3_000, "within both");
        assert_eq!(l.between(T(700), T(900)), 0);
        assert_eq!(l.between(T(5_000), T(6_000)), 1_000);
        let again = Listened::stored(l.text().ok().as_deref());
        assert_eq!(again.between(T(0), T(10_000)), 8_600);
        // What was counted already is not a pause again.
        l.pause(T(5_500), 3_000);
        assert_eq!(l.between(T(0), T(10_000)), 8_100);
    }

    #[test]
    fn many_pauses_keep_their_whole_length() {
        let mut l = Listened::default();
        for i in 1..=1_000 {
            l.pause(T(i * 100), 60);
        }
        assert_eq!(l.pauses.len(), KEPT);
        assert_eq!(l.between(T(0), T(100_000)), 40_000);
        assert!(l.pauses.windows(2).all(|w| w[0].1 <= w[1].0), "{l:?}");
    }
}
