//! What the Gateway and the entries of the core share of the command that
//! writes a voice message down (#2199): what a failure of it says, when it may
//! be tried again by itself, and since when it cannot begin on this host.

use std::time::Duration;

use rusqlite::params;
use serde_json::{Value, json};

use crate::{FlagError, FlagStore};

/// How long to wait before each new try, in seconds. After the last one it is
/// told and nothing is tried again.
const WAITS: [u64; 3] = [3, 10, 30];

/// The class a command answers (`"cause"`) when it could not begin.
pub const NOT_STARTED: &str = "not_started";

/// A command that failed, as far as it is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failed {
    /// It could not begin: what it needs is not on this host (a module, a
    /// program, its binding), and every later clip fails the same way.
    pub not_started: bool,
    /// Whether a provider may have been called, by the command's own word.
    /// `None`: nobody knows.
    pub provider_called: Option<bool>,
}

impl Failed {
    /// Its program is not there or cannot be run.
    pub const NO_PROGRAM: Self = Self {
        not_started: true,
        provider_called: Some(false),
    };

    /// A command that ended badly by itself with this status, and what it
    /// wrote. One that began answers in JSON also when it fails: with no answer
    /// at all its interpreter ended before it, which is no word about the
    /// provider. Over 127 a shell says that a signal ended it.
    pub fn of(output: &[u8], code: Option<i32>) -> Self {
        let answer: Value = serde_json::from_slice(output).unwrap_or_default();
        let silent = output.is_empty() && code.is_some_and(|code| (1..=127).contains(&code));
        Self {
            not_started: silent || answer["cause"] == NOT_STARTED,
            provider_called: answer["provider_called"].as_bool(),
        }
    }

    /// How long to wait before it is tried again, after so many tries. `None`:
    /// it is not. Only one that could not begin, and where no provider was
    /// called for sure, is ever tried again by itself.
    pub fn again_after(&self, tries: u32) -> Option<Duration> {
        let may = self.not_started && self.provider_called == Some(false);
        let next = usize::try_from(tries).ok()?.checked_sub(1)?;
        let wait = WAITS.get(next).filter(|_| may)?;
        Some(Duration::from_secs(*wait))
    }
}

/// In `meta`: `{"since": MS, "told_by": WHO or null}` while it is broken.
const BROKEN: &str = "transcriber_broken";

impl FlagStore {
    /// The command that writes voice down could not begin on this host, or
    /// wrote a clip down: whoever runs it says so, and one of them tells it
    /// ([`Self::transcriber_told_by`]).
    pub fn transcriber_works(&self, works: bool, now: u64) -> Result<(), FlagError> {
        if works {
            self.conn
                .execute("DELETE FROM meta WHERE key = ?1", [BROKEN])?;
        } else {
            let broken = json!({ "since": now, "told_by": null }).to_string();
            self.conn.execute(
                "INSERT OR IGNORE INTO meta(key, value) VALUES(?1, ?2)",
                params![BROKEN, broken],
            )?;
        }
        Ok(())
    }

    /// Since when it cannot begin, if it is `who` that raises the alert of it:
    /// the first that asks, until it works again. One alert for this host.
    pub fn transcriber_told_by(&self, who: &str) -> Result<Option<u64>, FlagError> {
        self.conn.execute(
            "UPDATE meta SET value = json_set(value, '$.told_by', ?2)
             WHERE key = ?1 AND json_extract(value, '$.told_by') IS NULL",
            params![BROKEN, who],
        )?;
        let broken = self.kept(BROKEN)?.unwrap_or_default();
        Ok(broken["since"]
            .as_u64()
            .filter(|_| broken["told_by"] == who))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_known_to_be_before_any_call_is_tried_again_and_few_times() {
        let waits = |failed: Failed| -> Vec<Duration> {
            (1..).map_while(|tries| failed.again_after(tries)).collect()
        };
        let before = Failed::of(
            br#"{"cause":"not_started","provider_called":false}"#,
            Some(1),
        );
        for known in [before, Failed::NO_PROGRAM] {
            let waits = waits(known);
            assert_eq!(waits.len(), 3);
            assert!(waits.is_sorted_by(|a, b| a < b), "{waits:?}");
        }
        for (said, code, not_started) in [
            // It ended before it answered: nobody knows what it did.
            ("", Some(1), true),
            ("", Some(127), true),
            (r#"{"cause":"not_started"}"#, Some(1), true),
            (
                r#"{"cause":"not_started","provider_called":true}"#,
                Some(1),
                true,
            ),
            (
                r#"{"cause":"other","provider_called":false}"#,
                Some(1),
                false,
            ),
            (
                r#"{"cause":"network","provider_called":true}"#,
                Some(1),
                false,
            ),
            ("", None, false),
            ("", Some(137), false),
            ("words", Some(1), false),
        ] {
            let failed = Failed::of(said.as_bytes(), code);
            assert_eq!(failed.not_started, not_started, "{said} {code:?}");
            assert!(waits(failed).is_empty(), "{said} {code:?}");
        }
    }

    #[test]
    fn one_tells_it_since_the_first_clip_that_could_not_begin_until_one_is_written()
    -> Result<(), FlagError> {
        let store = FlagStore::memory()?;
        assert_eq!(store.transcriber_told_by("gateway")?, None);
        store.transcriber_works(false, 2)?;
        store.transcriber_works(false, 3)?;
        assert_eq!(store.transcriber_told_by("general")?, Some(2));
        store.transcriber_works(false, 4)?;
        assert_eq!(store.transcriber_told_by("gateway")?, None);
        assert_eq!(store.transcriber_told_by("general")?, Some(2));
        store.transcriber_works(true, 5)?;
        assert_eq!(store.transcriber_told_by("general")?, None);
        store.transcriber_works(false, 6)?;
        assert_eq!(store.transcriber_told_by("gateway")?, Some(6));
        Ok(())
    }
}
