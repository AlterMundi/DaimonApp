//! What the person said, as it was heard: each recording is kept for some time
//! after its words were taken, so that one that turns out to be worth it can
//! still be chosen. It is a stretch of time and not an archive.
//!
//! Each one is a file named by its SHA-256, and a receipt of it
//! (`telecodex.original-audio/v1`, as the dashboard wrote them) named by that of
//! what it is of and of the sound: `RECEIPT.json`. So the same one that comes
//! again is the one that there is, and takes no room. Whoever wants one for good makes an empty file
//! `RECEIPT.kept` beside it, and it stays until they take that away. The
//! oldest of the others make room for a new one, and the file `early.json` says how
//! many went before their time and since when all are there: nobody counts on days
//! that there are not. With no room even so the new one is not kept, no other goes
//! for it, and the file `full` says since when.
//!
//! The same sound said twice is one file with two receipts: it is there while one
//! of them is, and counts once.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::{Value, json};

/// Where they are kept, and how long.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sounds {
    /// A folder of its own.
    pub folder: PathBuf,
    /// For how many days.
    pub days: u32,
    /// How many bytes they take at most, all together.
    pub most: u64,
}

/// One that is there.
struct One {
    receipt: PathBuf,
    sound: String,
    receipt_bytes: u64,
    sound_bytes: u64,
    at: SystemTime,
    kept: bool,
}

/// One is kept at a time: each makes its own room.
static ONE: Mutex<()> = Mutex::new(());

impl Sounds {
    /// Keeps one. `source`: what it is of.
    pub(crate) fn keep(&self, source: &Value, mime: &str, sound: &[u8]) -> Result<(), String> {
        let _one = ONE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let wrong = |e: std::io::Error| e.to_string();
        make(&self.folder).map_err(wrong)?;
        let now = SystemTime::now();
        let digest = crate::grants::sha256(sound);
        let (path, whose) = (self.folder.join(&digest), json!([source, digest]));
        let name = crate::grants::sha256(whose.to_string());
        let name = self.folder.join(format!("{name}.json"));
        if name.exists() && path.exists() {
            return Ok(()); // it came again
        }
        let size = sound.len() as u64;
        let at = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let receipt = json!({"schema": "telecodex.original-audio/v1", "speaker": "human",
            "mime": mime, "source": source, "reconstruction": false,
            "playback": "not_observed", "protection_since": at, "complete": true,
            "audio_bytes": size, "audio_sha256": digest})
        .to_string();
        let full = self.folder.join("full");
        let room = self.room(now, &digest, size, receipt.len() as u64);
        if !room.map_err(wrong)? {
            if !full.exists() {
                write(&full, at.to_string().as_bytes()).map_err(wrong)?;
            }
            return Err(
                "there is no room for what was said: all that is there was chosen to stay".into(),
            );
        }
        if !path.exists() {
            write(&path, sound).map_err(wrong)?;
        }
        // The receipt goes last: without it there is no recording.
        write(&name, receipt.as_bytes()).map_err(wrong)?;
        match std::fs::remove_file(full) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    }

    /// Takes away what is over its time, and the oldest until this sound and its
    /// receipt fit. Whether they do.
    fn room(&self, now: SystemTime, new: &str, size: u64, receipt: u64) -> std::io::Result<bool> {
        let mut all = self.all()?;
        all.sort_by_key(|one| one.at);
        let life = Duration::from_secs(u64::from(self.days) * 86_400);
        // how many receipts each sound has: the new one's stays for it
        let mut of: BTreeMap<String, usize> = BTreeMap::from([(new.to_owned(), 1)]);
        let mut used = size + receipt;
        for one in &all {
            let n = of.entry(one.sound.clone()).or_default();
            used += one.receipt_bytes + if *n == 0 { one.sound_bytes } else { 0 };
            *n += 1;
        }
        // What was chosen, and the new one, stay whatever goes: with no room for
        // them none goes before its time.
        let stays = all.iter().filter(|one| one.kept);
        let mut sounds = BTreeSet::from([new]);
        let mut least = size + receipt;
        for one in stays {
            let first = sounds.insert(&one.sound);
            least += one.receipt_bytes + if first { one.sound_bytes } else { 0 };
        }
        let fits = least <= self.most;
        for one in all {
            let old = now.duration_since(one.at).is_ok_and(|age| age > life);
            if one.kept || !(old || fits && used > self.most) {
                continue;
            }
            if !old {
                // Said before it goes: a cut leaves one too many, never one unsaid.
                self.say_early(one.at)?;
            }
            std::fs::remove_file(&one.receipt)?;
            used -= one.receipt_bytes;
            if let Some(n) = of.get_mut(&one.sound) {
                *n -= 1;
                if *n == 0 {
                    of.remove(&one.sound);
                    used -= one.sound_bytes;
                }
            }
        }
        // a sound whose receipt went away, or never came
        for entry in std::fs::read_dir(&self.folder)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let of_sound = name.len() == 64 || name.ends_with(".part");
            if of_sound && !of.contains_key(&*name) {
                std::fs::remove_file(entry.path())?;
            }
        }
        Ok(used <= self.most)
    }

    /// Writes that one of this moment goes before its time: how many did, and the
    /// moment after which none has.
    fn say_early(&self, at: SystemTime) -> std::io::Result<()> {
        let path = self.folder.join("early.json");
        let said: Value = match std::fs::read(&path) {
            Ok(said) => serde_json::from_slice(&said)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Value::Null,
            Err(e) => return Err(e),
        };
        let at = at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let after = said["whole_after"].as_u64().unwrap_or(0).max(at);
        let said = json!({"gone": said["gone"].as_u64().unwrap_or(0) + 1, "whole_after": after});
        write(&path, said.to_string().as_bytes())
    }

    fn all(&self) -> std::io::Result<Vec<One>> {
        let mut all = Vec::new();
        for entry in std::fs::read_dir(&self.folder)? {
            let receipt = entry?.path();
            if receipt.file_stem().is_none_or(|name| name.len() != 64)
                || receipt.extension().is_none_or(|e| e != "json")
            {
                continue;
            }
            let about = std::fs::metadata(&receipt)?;
            let said: Value = serde_json::from_slice(&std::fs::read(&receipt)?)?;
            let Some(sound) = said["audio_sha256"].as_str() else {
                continue;
            };
            all.push(One {
                receipt_bytes: about.len(),
                sound_bytes: said["audio_bytes"].as_u64().unwrap_or(0),
                at: about.modified()?,
                kept: receipt.with_extension("kept").exists(),
                sound: sound.to_owned(),
                receipt,
            });
        }
        Ok(all)
    }
}

/// A folder only for who keeps them.
fn make(folder: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    let mut new = std::fs::DirBuilder::new();
    new.recursive(true).mode(0o700).create(folder)
}

/// Whole or not at all.
fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new("."));
    let mut new = tempfile::Builder::new()
        .suffix(".part")
        .tempfile_in(folder)?;
    new.write_all(bytes)?;
    new.as_file().sync_all()?;
    new.persist(path)?;
    std::fs::File::open(folder)?.sync_all()
}

#[cfg(test)]
#[path = "../tests/unit/sounds.rs"]
mod tests;
