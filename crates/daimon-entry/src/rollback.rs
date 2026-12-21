//! `daimon-entry rollback-check <config.json>` (#1844): whether an entry of a
//! release before #1844 may take this conversation over, checked at rest with
//! this entry stopped. That entry would hand a kept file to the harness as is
//! (and fail on one over 50 MB), cannot read the receipts of a file that was
//! kept or is being written down, gives up a document it finds downloaded
//! with no receipt yet (only the journal names it then), and refuses the new
//! settings. Nothing is
//! written: the core store is read from a private copy, without outputs. What
//! cannot be inspected is an error, never a pass. Exit 0 when nothing blocks.

use std::io::ErrorKind;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use daimon_core::ids::Timestamp;
use daimon_core::{Core, Store};
use serde_json::{Value, json};

use daimon_engine_flag::{ConversationKey, Engine, FlagStore};

use crate::ingress::{Item, item};
use crate::{Config, core_config, media};

/// Settings of this release that an earlier entry refuses.
const NEW_SETTINGS: [&str; 2] = ["max_file_bytes", "incoming_max_bytes"];

pub(crate) fn cli(args: &[String]) -> i32 {
    let Some(path) = args.first() else {
        eprintln!("usage: daimon-entry rollback-check <config.json>");
        return 2;
    };
    match check(Path::new(path)) {
        Ok(blockers) => {
            let ok = blockers.is_empty();
            println!("{}", json!({ "ok": ok, "blockers": blockers }));
            i32::from(!ok)
        }
        Err(e) => {
            println!("{}", json!({ "ok": false, "error": e }));
            1
        }
    }
}

/// What keeps an earlier entry from taking over now.
pub(crate) fn check(path: &Path) -> Result<Vec<String>, String> {
    let body = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let raw: Value = serde_json::from_slice(&body).map_err(|e| format!("bad config: {e}"))?;
    let config: Config =
        serde_json::from_value(raw.clone()).map_err(|e| format!("bad config: {e}"))?;
    let mut blockers = Vec::new();
    for key in NEW_SETTINGS.iter().filter(|k| raw.get(**k).is_some()) {
        blockers.push(format!("remove `{key}` from the configuration"));
    }
    for receipt in receipts(&config.dir.join("media"))? {
        if !media::earlier_reads(&receipt) {
            blockers.push(format!(
                "a file still waits in a receipt of this release: {}",
                receipt.display()
            ));
        }
    }
    // Before its first receipt, only the journal ties a file (maybe already
    // downloaded) to its message: every media item that waits blocks, unless
    // the core applied it or a receipt the earlier entry reads finished it.
    let waiting = journal_media(&config)?;
    let keys: Vec<String> = waiting.iter().map(|seq| format!("journal:{seq}")).collect();
    let (kept, applied) = core_view(&config, &keys)?;
    for (seq, applied) in waiting.iter().zip(applied) {
        let receipt = config.dir.join("media").join(format!("{seq}.json"));
        if !applied && !media::earlier_finished(&receipt) {
            blockers.push(format!(
                "journal item {seq} carries a file this release has not finished reading"
            ));
        }
    }
    for id in kept {
        blockers.push(format!(
            "original {id} carries a kept file and is not settled"
        ));
    }
    Ok(blockers)
}

/// The receipts of the files being read. Only a directory that is not there
/// at all has none: one that cannot be read is an error, never "nothing".
fn receipts(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let failed = |e: std::io::Error| format!("{}: {e}", dir.display());
    match std::fs::symlink_metadata(dir) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(failed(e)),
        Ok(m) if !m.is_dir() => return Err(format!("{}: not a directory", dir.display())),
        Ok(_) => {}
    }
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(failed)? {
        let path = entry.map_err(failed)?.path();
        if path.extension().is_some_and(|e| e == "json") {
            found.push(path);
        }
    }
    Ok(found)
}

/// Whether a file of the store is there; an error when that cannot be known.
fn there(path: &Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(true),
        Ok(_) => Err(format!("{}: not a file", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// A directory made for this check alone, for this user only: never one that
/// was there before.
fn private_dir() -> Result<PathBuf, String> {
    let base = std::env::temp_dir();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    for n in 0..64 {
        let dir = base.join(format!(
            "daimon-rollback-check-{}-{nanos}-{n}",
            std::process::id()
        ));
        let mut new = std::fs::DirBuilder::new();
        match new.mode(0o700).create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{}: {e}", dir.display())),
        }
    }
    Err(format!("{}: no free name", base.display()))
}

/// Copies of these files of a store (each with its write-ahead log) into a
/// private directory, which `read` gets; the directory goes after.
fn copied<R>(files: &[&Path], read: impl FnOnce(&Path) -> Result<R, String>) -> Result<R, String> {
    let copy = private_dir()?;
    let done = (|| {
        for file in files {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            for end in ["", "-wal"] {
                let from = file.with_file_name(format!("{name}{end}"));
                if there(&from)? {
                    std::fs::copy(&from, copy.join(format!("{name}{end}")))
                        .map_err(|e| format!("{}: {e}", from.display()))?;
                }
            }
        }
        read(&copy)
    })();
    let _ = std::fs::remove_dir_all(&copy);
    done
}

/// The media items of this conversation that wait in the journal: claimed and
/// not confirmed, or not claimed yet. Read from a copy: nothing is claimed or
/// confirmed. A journal that cannot be read is an error.
fn journal_media(config: &Config) -> Result<Vec<u64>, String> {
    let store = &config.flag_store;
    if !there(store)? {
        return Err(format!("{}: no journal", store.display()));
    }
    let name = store.file_name().unwrap_or_default().to_os_string();
    copied(&[store], |copy| {
        let flag = FlagStore::open(&copy.join(&name)).map_err(|e| e.to_string())?;
        let key = ConversationKey::new(&config.conversation.id);
        let waiting = flag
            .waiting_conversation(Engine::New, &key)
            .map_err(|e| e.to_string())?;
        let media = waiting
            .iter()
            .filter(|e| matches!(item(config, e), Item::Media(..)));
        Ok(media.map(|e| e.seq).collect())
    })
}

/// The originals not settled that carry a kept file, and whether the core
/// applied each of these journal items, read from a copy of the store. A log
/// without its store is an error.
fn core_view(config: &Config, keys: &[String]) -> Result<(Vec<String>, Vec<bool>), String> {
    let store = config.dir.join("core.sqlite");
    if !there(&store)? {
        if there(&config.dir.join("core.sqlite-wal"))? {
            return Err(format!("{}: a log without its store", store.display()));
        }
        return Ok((Vec::new(), vec![false; keys.len()]));
    }
    copied(&[&store], |copy| {
        let store = Store::open(&copy.join("core.sqlite")).map_err(|e| e.to_string())?;
        // Nothing of the entry is written: no outputs either.
        let mut at_rest = core_config(config);
        at_rest.adapter.outputs = None;
        let core = Core::open(store, at_rest, Timestamp::now()).map_err(|e| e.to_string())?;
        let kept = core
            .kept_waiting()
            .into_iter()
            .map(|id| id.as_str().to_string());
        let applied = keys
            .iter()
            .map(|k| core.applied(k).map_err(|e| e.to_string()));
        Ok((kept.collect(), applied.collect::<Result<_, _>>()?))
    })
}
