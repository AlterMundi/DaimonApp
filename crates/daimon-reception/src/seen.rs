//! Which devices came by this door, and so which ones still go by the web.
//!
//! The web and this door share the grants, where it is written that a device was
//! used and not by where. Here it is written that it asked this one for something
//! that it may do: an empty file for each device, whose time is when.
//!
//! It is about: both are written now and then, so one that went back to the web is
//! not seen at once, and what an app has in doubt is not said at all. It says whom to
//! ask, and is no proof that the web is not needed.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::accept::Asks;
use crate::grants::{Grants, LIFE, Unknown};

/// How often it is written, in seconds.
const EVERY: i64 = 3_600;

/// Where it is written.
#[derive(Debug, Clone)]
pub(crate) struct Seen(PathBuf);

impl Seen {
    /// Under the folder of the door.
    pub(crate) fn new(state: &Path) -> Self {
        Self(state.join("seen"))
    }

    /// This device came. If it cannot be written it is taken for one of the web:
    /// it is asked again before the web is turned off, and nobody waits for it.
    pub(crate) fn came(&self, device: &str) {
        if let Err(e) = self.write(device) {
            eprintln!("daimon-reception: {}: {e}", self.0.display());
        }
    }

    fn write(&self, device: &str) -> std::io::Result<()> {
        let now = crate::grants::now();
        if self.when(device).is_some_and(|last| now - last < EVERY) {
            return Ok(());
        }
        std::fs::create_dir_all(&self.0)?;
        File::create(self.0.join(device))?.set_modified(SystemTime::now())?;
        // those whose access ended long ago
        for one in std::fs::read_dir(&self.0)?.flatten() {
            let old = seconds(&one.path()).is_some_and(|last| now - last > LIFE);
            if old {
                let _ = std::fs::remove_file(one.path());
            }
        }
        Ok(())
    }

    fn when(&self, device: &str) -> Option<i64> {
        seconds(&self.0.join(device))
    }
}

fn seconds(path: &Path) -> Option<i64> {
    let when = std::fs::metadata(path).ok()?.modified().ok()?;
    i64::try_from(when.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok()
}

/// The devices that have access now and by where each one goes. One that was used
/// and did not come by here since goes by the web.
pub(crate) fn devices(grants: &Grants, human: i64, state: &Path) -> Result<Vec<Value>, Unknown> {
    let (seen, asks) = (Seen::new(state), Asks::new(Some(state)));
    let all = asks.list(grants, human)?.into_iter().map(|one| {
        let id = one["id"].as_str().unwrap_or_default();
        let here = seen.when(id);
        let used = one["used"].as_i64().unwrap_or_default();
        // both are written at the same request, but not at each one
        let by = if here.is_some_and(|here| here + 2 * EVERY >= used) {
            "door"
        } else {
            "web"
        };
        json!({"label": one["label"], "device": one["device"], "by": by,
            "used": used, "door": here, "approved": one["approved"]})
    });
    Ok(all.collect())
}

#[cfg(test)]
#[path = "../tests/unit/seen.rs"]
mod tests;
