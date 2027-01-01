//! How far who follows the stream is told.
//!
//! An app keeps the number that it read up to, and asks for what came after.
//! Each conversation gives the index its rows apart, so a row may be there
//! before one with a smaller number. One that was told of too soon would hide
//! the other for ever: what comes after a hole waits, until it is filled or is
//! old enough to be nobody's.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// How long a hole may still be filled.
const FILLS: Duration = Duration::from_secs(10);
/// How many numbers are looked at once.
const MANY: usize = 1000;

/// How many holes that nobody filled in time are looked at again.
const KEPT: usize = 1000;

/// The end of what is told.
#[derive(Debug)]
pub struct Tail {
    /// The holes that were not waited for any more, the last ones: the numbers
    /// at both of their sides.
    left: VecDeque<(i64, i64)>,
    missed: Missed,
    /// All until here is told, and no smaller number is waited for.
    until: i64,
    /// After it there is a hole: since when.
    hole: Option<Instant>,
}

/// What who follows may have missed, since this process started.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Missed {
    /// The holes that nobody filled in time. Most are of who writes nothing
    /// here, and hide nothing.
    pub holes: u64,
    /// The rows that came into one of them later: who followed then has each
    /// one only when it reads its page again.
    pub late: u64,
}

impl Tail {
    /// One that starts with all until `newest` told, its holes too.
    #[must_use]
    pub fn from(newest: i64) -> Self {
        Self {
            left: VecDeque::new(),
            missed: Missed::default(),
            until: newest,
            hole: None,
        }
    }

    /// Counts what came too late, and says what there is until now.
    pub fn missed<E>(
        &mut self,
        mut next: impl FnMut(i64, usize) -> Result<Vec<i64>, E>,
    ) -> Result<Missed, E> {
        for _ in 0..self.left.len() {
            let Some((from, to)) = self.left.pop_front() else {
                break;
            };
            // What came splits it in those that are left.
            let wide = usize::try_from(to - from).unwrap_or(MANY);
            let came = next(from, wide.min(MANY))?;
            let mut low = from;
            for n in came.into_iter().take_while(|n| *n < to) {
                self.missed.late += 1;
                if n > low + 1 {
                    self.left.push_back((low, n));
                }
                low = n;
            }
            if to > low + 1 {
                self.left.push_back((low, to));
            }
        }
        while self.left.len() > KEPT {
            self.left.pop_front();
        }
        Ok(self.missed)
    }

    /// The greatest number that is told now. `next` gives the numbers that
    /// there are after one, the smallest first.
    pub fn until<E>(
        &mut self,
        now: Instant,
        mut next: impl FnMut(i64, usize) -> Result<Vec<i64>, E>,
    ) -> Result<i64, E> {
        let mut until = self.until;
        loop {
            let there = next(until, MANY)?;
            let mut hole = false;
            for n in &there {
                let old = self.hole.is_some_and(|since| now - since >= FILLS);
                if *n > until + 1 && !old {
                    self.hole.get_or_insert(now);
                    hole = true;
                    break;
                }
                if *n > until + 1 {
                    self.missed.holes += 1;
                    self.left.push_back((until, *n));
                }
                self.hole = None;
                until = *n;
            }
            self.until = until;
            if hole || there.len() < MANY {
                return Ok(until);
            }
        }
    }

    /// Whether something waits for a hole, and so it has to be looked at again
    /// though nothing else comes.
    #[must_use]
    pub fn waits(&self) -> bool {
        self.hole.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_comes_after_a_hole_waits_until_it_is_filled_or_old() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut tail = Tail::from(7);
        let told = |tail: &mut Tail, now, there: &[i64]| {
            let next = |after: i64, limit: usize| {
                let some = there.iter().copied().filter(|n| *n > after);
                Ok::<_, ()>(some.take(limit).collect())
            };
            tail.until(now, next)
        };
        // what was there as it started is told, with its holes
        assert_eq!(told(&mut tail, at(0), &[3, 7]), Ok(7));
        assert_eq!(told(&mut tail, at(1), &[3, 7, 8, 10]), Ok(8));
        assert!(tail.waits());
        // a look that fails leaves it waiting
        assert_eq!(tail.until(at(1), |_, _| Err("busy")), Err("busy"));
        assert!(tail.waits());
        // it is filled
        assert_eq!(told(&mut tail, at(2), &[3, 7, 8, 9, 10]), Ok(10));
        assert!(!tail.waits());
        // another is not, and a second one has its own time
        assert_eq!(told(&mut tail, at(3), &[10, 12, 14]), Ok(10));
        assert_eq!(told(&mut tail, at(12), &[10, 12, 14]), Ok(10));
        assert_eq!(told(&mut tail, at(13), &[10, 12, 14]), Ok(12));
        assert_eq!(told(&mut tail, at(22), &[10, 12, 14]), Ok(12));
        assert_eq!(told(&mut tail, at(23), &[10, 12, 14]), Ok(14));
        // what was left behind is counted, and what comes into it later
        let missed = |tail: &mut Tail, there: &[i64]| {
            let next = |after: i64, limit: usize| {
                let some = there.iter().copied().filter(|n| *n > after);
                Ok::<_, ()>(some.take(limit).collect())
            };
            tail.missed(next).map(|m| (m.holes, m.late))
        };
        assert_eq!(missed(&mut tail, &[10, 12, 14]), Ok((2, 0)));
        assert_eq!(missed(&mut tail, &[10, 12, 13, 14]), Ok((2, 1)));
        assert_eq!(missed(&mut tail, &[10, 12, 13, 14]), Ok((2, 1)));
        assert_eq!(missed(&mut tail, &[10, 11, 12, 13, 14]), Ok((2, 2)));
        // more than what is looked at once
        let many: Vec<_> = (15..2600).collect();
        assert_eq!(told(&mut tail, at(24), &many), Ok(2599));
    }
}
