//! `daimon-entry rollback-check <config.json>` (#1844): whether an entry of a
//! release before #1844 may take this conversation over, checked at rest with
//! this entry stopped. That entry would hand a kept file to the harness as is
//! (and fail on one over 50 MB), cannot read the receipts of a file that was
//! kept or is being written down, and refuses the new settings. Nothing is
//! written: the core store is read from a copy. Exit 0 when nothing blocks.

use std::path::Path;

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
    for receipt in std::fs::read_dir(config.dir.join("media"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let receipt = receipt.path();
        if receipt.extension().is_some_and(|e| e == "json") && !media::earlier_reads(&receipt) {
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

/// The originals not settled that carry a kept file, read from a copy of the
/// store.
fn kept_waiting(config: &Config) -> Result<Vec<String>, String> {
    let store = config.dir.join("core.sqlite");
    if !store.exists() {
        return Ok(Vec::new());
    }
    let copy = std::env::temp_dir().join(format!("daimon-rollback-check-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&copy);
    std::fs::create_dir_all(&copy).map_err(|e| format!("{}: {e}", copy.display()))?;
    let read = (|| {
        for end in ["", "-wal"] {
            let from = config.dir.join(format!("core.sqlite{end}"));
            if from.exists() {
                std::fs::copy(&from, copy.join(format!("core.sqlite{end}")))
                    .map_err(|e| format!("{}: {e}", from.display()))?;
            }
        }
        let store = Store::open(&copy.join("core.sqlite")).map_err(|e| e.to_string())?;
        let core =
            Core::open(store, core_config(config), Timestamp::now()).map_err(|e| e.to_string())?;
        Ok(core
            .kept_waiting()
            .into_iter()
            .map(|id| id.as_str().to_string())
            .collect())
    })();
    let _ = std::fs::remove_dir_all(&copy);
    read
}
