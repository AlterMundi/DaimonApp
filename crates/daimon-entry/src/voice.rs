//! The voice that reads the daimon aloud, for its model. The door of the apps
//! keeps which one it is, with who chose it and when, and is the only one that
//! does; the folder of the general conversation has a link to that file. Without
//! it, or if it cannot be read, nothing is said and nothing waits.

use std::io::Read as _;
use std::path::Path;
use std::time::Duration;

use daimon_core::contract::SpokenVoice;
use daimon_core::host::HostHandle;
use daimon_core::ids::Timestamp;
use serde::Deserialize;

use crate::call;

const FILE: &str = "voice.json";
const MAX: u64 = 4096;
const EVERY: Duration = Duration::from_secs(10);

/// What the door writes of it (`daimon-reception`, `Chosen`).
#[derive(Deserialize)]
struct Kept {
    /// How a person calls it; empty for one that they cannot choose.
    called: String,
    /// The device; empty where who set it is not known.
    by: String,
    /// In seconds since 1970.
    at: u64,
}

/// The one that reads now.
pub(crate) fn now(dir: &Path) -> Option<SpokenVoice> {
    let path = dir.join(FILE);
    // one that is not a file could keep who opens it waiting
    if !std::fs::metadata(&path).ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(MAX).read_to_string(&mut text).ok()?;
    let kept: Kept = serde_json::from_str(&text).ok()?;
    let said = |text: String| Some(text).filter(|t| !t.trim().is_empty());
    Some(SpokenVoice {
        called: said(kept.called),
        by: said(kept.by),
        at: Timestamp(kept.at.checked_mul(1000)?),
    })
}

/// Follows it for the life of the entry.
pub(crate) fn watch(handle: &HostHandle, dir: &Path) {
    let mut told = None;
    loop {
        let voice = now(dir);
        if told.as_ref() != Some(&voice) {
            let next = voice.clone();
            if call(handle, move |core, _| core.set_voice(next)).is_some() {
                told = Some(voice);
            }
        }
        std::thread::sleep(EVERY);
    }
}

#[cfg(test)]
#[path = "../tests/unit/voice.rs"]
mod tests;
