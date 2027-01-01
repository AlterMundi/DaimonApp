//! What the person may do here now, as their Home says it for this application:
//! an app of theirs can what they can, and no more.
//!
//! It is the decision that the dashboard reads too, in the same two places: what
//! the shared sign-in of this application gives (`[shared_auth]` of its settings),
//! and whether the person is let in. It is read with each thing that is asked, so
//! one that is taken away ends at once, with no need to accept the device again.
//! What is not said there is not given.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension as _};
use serde::Deserialize;

use crate::Unknown;

/// Where it is said.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Permits {
    /// The settings of the application, with what its sign-in gives.
    pub settings: PathBuf,
    /// The store that says who is let in (`users`).
    pub people: PathBuf,
}

/// What the person may do beside the conversation itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct May {
    /// Open the files of an answer.
    pub files: bool,
    /// See what is wrong.
    pub alerts: bool,
    /// See the conversations, and put one away.
    pub topics: bool,
}

#[derive(Deserialize)]
struct Settings {
    #[serde(default)]
    shared_auth: Option<Shared>,
}

#[derive(Deserialize)]
#[allow(clippy::struct_excessive_bools)]
struct Shared {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    home_origin: String,
    #[serde(default)]
    artifact_access: bool,
    #[serde(default)]
    alerts_access: bool,
    #[serde(default)]
    workspace_access: bool,
}

impl Permits {
    /// What they may do now, in the Home of this address. [`Unknown::Nobody`]:
    /// they are not let in.
    pub fn of(&self, origin: &str, person: i64) -> Result<May, Unknown> {
        let wrong = |what: &Path, e: &dyn std::fmt::Display| {
            Unknown::Now(format!("what is allowed: {}: {e}", what.display()))
        };
        let said = std::fs::read_to_string(&self.settings);
        let said = said.map_err(|e| wrong(&self.settings, &e))?;
        // Its words are not told: there may be a secret beside them.
        let said: Settings =
            toml::from_str(&said).map_err(|e| wrong(&self.settings, &e.message()))?;
        let said = (said.shared_auth).filter(|s| s.enabled && s.home_origin == origin);
        let said = said.ok_or(Unknown::Nobody)?;
        let let_in = self.let_in(person).map_err(|e| wrong(&self.people, &e))?;
        if !let_in {
            return Err(Unknown::Nobody);
        }
        Ok(May {
            files: said.artifact_access,
            alerts: said.alerts_access,
            topics: said.workspace_access,
        })
    }

    fn let_in(&self, person: i64) -> rusqlite::Result<bool> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let store = Connection::open_with_flags(&self.people, flags)?;
        store.busy_timeout(std::time::Duration::from_secs(5))?;
        let said = "SELECT allowed FROM users WHERE tg_user_id = ?1";
        let said: Option<bool> = store.query_row(said, [person], |r| r.get(0)).optional()?;
        Ok(said == Some(true))
    }
}

#[cfg(test)]
#[path = "../tests/unit/permits.rs"]
pub(crate) mod tests;
