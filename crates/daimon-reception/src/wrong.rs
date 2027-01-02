//! What is wrong now that concerns the person: `alert.list`.
//!
//! Nothing is decided here. Who watches the alerts of this being chooses what
//! concerns the person and writes it, with until when it holds. What is old, or
//! cannot be read, is not known: it is never said that all is well. Neither is
//! what another receiver wrote, of another scope or person: whose it is, is the
//! name of its file, `person-RECEIVING.json`, and is said in it too.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use daimon_client::v1::{Alert, Alerts};
use serde::Deserialize;

const SCHEMA: &str = "daimon.gateway-alerts/v1";
/// The largest file that is read.
const MAX: u64 = 1024 * 1024;

/// What was written for the person.
#[derive(Debug, Deserialize)]
struct Written {
    /// Whose it is.
    receiving: String,
    /// When it was looked at, and until when it holds, in seconds since 1970.
    /// None: that look did not say how things are.
    observed_at: Option<f64>,
    valid_until: Option<f64>,
    /// The language of who asks for none that is here.
    language: String,
    /// The same alerts, in the words of each language.
    alerts: BTreeMap<String, Vec<Alert>>,
}

/// What is wrong now, in the words of a language.
pub(crate) fn wrong(path: &Path, language: Option<&str>) -> Alerts {
    let written = read(path).unwrap_or_else(|why| {
        eprintln!("daimon-reception: the alerts: {why}");
        None
    });
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    told(written, language, now.map_or(0.0, |t| t.as_secs_f64()))
}

/// None: nobody wrote it yet.
fn read(path: &Path) -> Result<Option<Written>, String> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let mut text = String::new();
    (file.take(MAX).read_to_string(&mut text)).map_err(|e| e.to_string())?;
    let written: Written = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let name = path.file_stem().and_then(|name| name.to_str());
    if name.and_then(|name| name.strip_prefix("person-")) != Some(written.receiving.as_str()) {
        return Err("it is of another receiver".into());
    }
    Ok(Some(written))
}

fn told(written: Option<Written>, language: Option<&str>, now: f64) -> Alerts {
    let unknown = |observed_at| Alerts {
        schema: SCHEMA.into(),
        state: "unknown".into(),
        observed_at,
        valid_for: None,
        alerts: Vec::new(),
    };
    let Some(mut written) = written else {
        return unknown(None);
    };
    let left = written.valid_until.map_or(0.0, |until| until - now);
    let of = spoken(&written, language);
    match written.alerts.remove(&of).filter(|_| left > 0.0) {
        Some(alerts) => Alerts {
            state: "known".into(),
            valid_for: Some(left),
            alerts,
            ..unknown(written.observed_at)
        },
        None => unknown(written.observed_at),
    }
}

/// The same language, or the one that it is a form of, or the usual one.
fn spoken(written: &Written, asked: Option<&str>) -> String {
    let asked = asked.unwrap_or_default().trim().to_lowercase();
    let asked = asked.replace('_', "-");
    let form = asked.split('-').next().unwrap_or_default();
    [asked.as_str(), form]
        .into_iter()
        .find(|tag| written.alerts.contains_key(*tag))
        .unwrap_or(&written.language)
        .to_owned()
}

#[cfg(test)]
#[path = "../tests/unit/wrong.rs"]
mod tests;
