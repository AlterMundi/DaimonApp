//! `daimon-entry rollback-check <config.json>` (#1844): whether an entry of a
//! release before #1844 may take this conversation over, checked at rest with
//! this entry stopped. That entry would hand a kept file to the harness as is
//! (and fail on one over 50 MB), cannot read the receipts of a file that was
//! kept or is being written down, and refuses the new settings. Nothing is
//! written: the core store is read from a private copy, without outputs. What
//! cannot be inspected is an error, never a pass. Exit 0 when nothing blocks.

use std::io::ErrorKind;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use daimon_core::ids::Timestamp;
use daimon_core::{Core, Store};
use serde_json::{Value, json};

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
    for id in kept_waiting(&config)? {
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

/// The originals not settled that carry a kept file, read from a copy of the
/// store.
fn kept_waiting(config: &Config) -> Result<Vec<String>, String> {
    if !there(&config.dir.join("core.sqlite"))? {
        return Ok(Vec::new());
    }
    let copy = private_dir()?;
    let read = (|| {
        for end in ["", "-wal"] {
            let from = config.dir.join(format!("core.sqlite{end}"));
            if there(&from)? {
                std::fs::copy(&from, copy.join(format!("core.sqlite{end}")))
                    .map_err(|e| format!("{}: {e}", from.display()))?;
            }
        }
        let store = Store::open(&copy.join("core.sqlite")).map_err(|e| e.to_string())?;
        // Nothing of the entry is written: no outputs either.
        let mut at_rest = core_config(config);
        at_rest.adapter.outputs = None;
        let core = Core::open(store, at_rest, Timestamp::now()).map_err(|e| e.to_string())?;
        Ok(core
            .kept_waiting()
            .into_iter()
            .map(|id| id.as_str().to_string())
            .collect())
    })();
    let _ = std::fs::remove_dir_all(&copy);
    read
}
