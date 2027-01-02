use std::path::PathBuf;

use chrono::{DateTime, FixedOffset, TimeZone};

pub fn default_codex_home() -> PathBuf {
    if let Some(codex_home) = std::env::var_os("CODEX_HOME") {
        return PathBuf::from(codex_home);
    }

    #[cfg(windows)]
    if let Some(user_profile) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(user_profile).join(".codex");
    }

    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".codex");
    }

    PathBuf::from(".codex")
}

/// The timezone people in the tribe live in: Argentina (Córdoba), UTC-3,
/// with no daylight saving. Hosts keep UTC internally; every time shown to a
/// person is converted here (Nicolás, 2026-12-14).
pub fn people_offset() -> FixedOffset {
    FixedOffset::west_opt(3 * 3600).expect("UTC-3 is a valid offset")
}

/// A UTC instant in people's time.
pub fn people_time<Tz: TimeZone>(at: DateTime<Tz>) -> DateTime<FixedOffset> {
    at.with_timezone(&people_offset())
}
