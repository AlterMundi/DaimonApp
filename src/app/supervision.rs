//! What a program outside the Gateway reads to know that it goes on: Daimon
//! Alerts (`gateway_supervision_probe.py`) tells its person when this file is
//! older than thirty seconds, which is when nothing in here could tell it.
use super::*;
use serde_json::json;
use std::{io::Write, os::unix::fs::OpenOptionsExt, path::Path};

const EVERY: Duration = Duration::from_secs(5);
/// How long something may be with this Gateway and with nobody else. The pass
/// that hands over what was left (`routing::recover_stalled_queue`) comes first.
const WAITS_SECONDS: i64 = 180;

pub(super) async fn run(app: App) {
    let Some(path) = app
        .shared
        .config
        .interaction
        .as_ref()
        .and_then(|cfg| cfg.supervision.projection.clone())
    else {
        return;
    };
    let mut interval = tokio::time::interval(EVERY);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _=app.shared.shutdown.cancelled()=>return,
            _=interval.tick()=>{},
        }
        if let Err(error) = write(&app.shared.store, &path) {
            tracing::warn!(
                "The file that says that this Gateway goes on is not written: {error:#}"
            );
        }
    }
}

/// The whole file at once, for its owner only and with no text of anybody.
fn write(store: &Store, path: &Path) -> Result<()> {
    let waiting = store.interaction_stalled_queued(WAITS_SECONDS)?.len();
    let value = json!({
        "schema": "telecodex.gateway-supervision/v1",
        "observed_at": Utc::now().timestamp(),
        "open_circuits": [],
        "silent_originals": waiting,
    });
    let pending = path.with_extension("json.pending");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&pending)?;
    writeln!(file, "{value}")?;
    std::fs::rename(&pending, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn whoever_watches_from_outside_has_what_it_reads() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(
            &dir.path().join("app.sqlite"),
            &[100],
            &crate::app::tests::sample_defaults(),
        )
        .unwrap();
        let path = dir.path().join("seen.json");
        for _ in 0..2 {
            write(&store, &path).unwrap();
            let seen: Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(seen["schema"], "telecodex.gateway-supervision/v1");
            assert!(Utc::now().timestamp() - seen["observed_at"].as_i64().unwrap() < 5);
            assert_eq!(seen["silent_originals"], 0);
            assert_eq!(seen["open_circuits"], json!([]));
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}
