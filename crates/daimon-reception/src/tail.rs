//! How far who follows the stream is told.
//!
//! An app keeps the number that it read up to, and asks for what came after.
//! Each conversation gives the index its rows apart, so a row may be there
//! before one with a smaller number. One that was told of too soon would hide
//! the other for ever: what comes after a hole waits, until it is filled or is
//! old enough to be nobody's.
//!
//! How far it was told, and the holes that were left behind, outlive the process
//! ([`Kept`]): one that started again at the last number would pass over a hole
//! that its apps still wait for, and nobody would know that it did.

use std::collections::VecDeque;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// How long a hole may still be filled.
const FILLS: Duration = Duration::from_secs(10);
/// How many numbers are looked at once.
const MANY: usize = 1000;

/// How many holes that nobody filled in time are looked at again.
const KEPT: usize = 1000;

/// What of it outlives the process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Told {
    /// The holes that were not waited for any more, the last ones: the numbers
    /// at both of their sides.
    left: VecDeque<(i64, i64)>,
    missed: Missed,
    /// All until here is told, and no smaller number is waited for.
    until: i64,
}

/// The end of what is told.
#[derive(Debug)]
pub struct Tail {
    told: Told,
    /// After it there is a hole: since when.
    hole: Option<Instant>,
    /// What there was when this process started, and when it did: a hole before
    /// that waits from then on. Of those that came while nobody looked, each one
    /// would have its own time otherwise.
    there: (i64, Instant),
}

/// What who follows may have missed, since the index is this one.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
            told: Told {
                left: VecDeque::new(),
                missed: Missed::default(),
                until: newest,
            },
            hole: None,
            there: (newest, Instant::now()),
        }
    }

    /// The number until which all is told.
    #[must_use]
    pub fn told(&self) -> i64 {
        self.told.until
    }

    /// What there is until now of what may have been missed.
    #[must_use]
    pub fn counted(&self) -> Missed {
        self.told.missed
    }

    /// Counts what came too late. A hole that cannot be looked at now is looked at
    /// the next time.
    pub fn missed<E>(
        &mut self,
        mut next: impl FnMut(i64, usize) -> Result<Vec<i64>, E>,
    ) -> Result<(), E> {
        let told = &mut self.told;
        for _ in 0..told.left.len() {
            let Some(&(from, to)) = told.left.front() else {
                break;
            };
            // What came splits it in those that are left.
            let wide = usize::try_from(to - from).unwrap_or(MANY);
            let came = next(from, wide.min(MANY))?;
            told.left.pop_front();
            let mut low = from;
            for n in came.into_iter().take_while(|n| *n < to) {
                told.missed.late += 1;
                if n > low + 1 {
                    told.left.push_back((low, n));
                }
                low = n;
            }
            if to > low + 1 {
                told.left.push_back((low, to));
            }
        }
        while told.left.len() > KEPT {
            told.left.pop_front();
        }
        Ok(())
    }

    /// The greatest number that is told now. `next` gives the numbers that
    /// there are after one, the smallest first.
    pub fn until<E>(
        &mut self,
        now: Instant,
        mut next: impl FnMut(i64, usize) -> Result<Vec<i64>, E>,
    ) -> Result<i64, E> {
        loop {
            let there = next(self.told.until, MANY)?;
            let mut hole = false;
            for n in &there {
                let until = self.told.until;
                if *n > until + 1 {
                    let since = if *n <= self.there.0 {
                        self.there.1
                    } else {
                        *self.hole.get_or_insert(now)
                    };
                    if now.saturating_duration_since(since) < FILLS {
                        self.hole.get_or_insert(since);
                        hole = true;
                        break;
                    }
                    self.told.missed.holes += 1;
                    self.told.left.push_back((until, *n));
                }
                self.hole = None;
                self.told.until = *n;
            }
            if hole || there.len() < MANY {
                return Ok(self.told.until);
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

/// Where it is between one process and the next, and of which index.
#[derive(Debug)]
pub struct Kept {
    file: PathBuf,
    epoch: String,
    last: Option<Told>,
}

#[derive(Serialize, Deserialize)]
struct Written {
    epoch: String,
    #[serde(flatten)]
    told: Told,
}

impl Kept {
    /// What was told of this index, in this folder; `newest` is its last number.
    /// With nothing there, all that it has was.
    pub fn open(folder: &Path, epoch: &str, newest: i64) -> Result<(Self, Tail), String> {
        let file = folder.join("told.json");
        let wrong = |e: &dyn std::fmt::Display| format!("{}: {e}", file.display());
        let was = match std::fs::read(&file) {
            Ok(text) => Some(serde_json::from_slice::<Written>(&text).map_err(|e| wrong(&e))?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(wrong(&e)),
        };
        let mut tail = Tail::from(newest);
        // An index that was made again has other numbers.
        if let Some(was) = was.filter(|w| w.epoch == epoch && w.told.until <= newest) {
            tail.told = was.told;
        }
        let epoch = epoch.to_owned();
        let last = None;
        let mut kept = Self { file, epoch, last };
        kept.keep(&tail)?;
        Ok((kept, tail))
    }

    /// Writes how it is now, if it changed. What was not written is told again by
    /// the next process, and never passed over.
    pub fn keep(&mut self, tail: &Tail) -> Result<(), String> {
        if self.last.as_ref() == Some(&tail.told) {
            return Ok(());
        }
        let wrong = |e: &dyn std::fmt::Display| format!("{}: {e}", self.file.display());
        let (epoch, told) = (self.epoch.clone(), tail.told.clone());
        let text = serde_json::to_vec(&Written { epoch, told }).map_err(|e| wrong(&e))?;
        let folder = self.file.parent().unwrap_or(Path::new("."));
        let written = tempfile::NamedTempFile::new_in(folder).and_then(|mut new| {
            new.write_all(&text)?;
            new.as_file().sync_all()?;
            Ok(new.persist(&self.file)?)
        });
        written.map_err(|e| wrong(&e))?;
        self.last = Some(tail.told.clone());
        Ok(())
    }
}

#[cfg(test)]
#[path = "../tests/unit/tail.rs"]
mod tests;
