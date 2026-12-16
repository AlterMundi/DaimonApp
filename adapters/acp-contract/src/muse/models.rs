//! The packages the generation tools save (#1555). Their server writes each job
//! down in the topic's ledger; what the ledger gained during a turn is that
//! turn's, as in the old engine (`adapters/muse/models.mjs`).

use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

use daimon_core::files::open_inside;
use serde_json::Value;

const LEDGER: &str = ".muse-3d-jobs.jsonl";
const SCHEMA: &str = "daimon-gateway.muse-3d-job/v1";
const MAX_READ: u64 = 1024 * 1024;

/// One saved file: its path, the name the person sees and its digest.
pub(super) struct Made {
    pub path: PathBuf,
    pub name: String,
    pub digest: Option<String>,
}

/// The ledger's length now.
pub(super) fn length(workspace: &Path) -> u64 {
    open_inside(workspace, &workspace.join(LEDGER)).map_or(0, |(_, n)| n)
}

/// What the ledger gained after `from`, which moves past it.
pub(super) fn since(workspace: &Path, from: &mut u64) -> Vec<Made> {
    let Ok((mut file, now)) = open_inside(workspace, &workspace.join(LEDGER)) else {
        return Vec::new();
    };
    let start = std::mem::replace(from, now);
    let mut text = Vec::new();
    if now <= start
        || file.seek(SeekFrom::Start(start)).is_err()
        || file.take(MAX_READ).read_to_end(&mut text).is_err()
    {
        return Vec::new();
    }
    // A line still being written is read when it is whole.
    if let Some(end) = text.iter().rposition(|b| *b == b'\n') {
        text.truncate(end + 1);
        *from = start + text.len() as u64;
    }
    String::from_utf8_lossy(&text)
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|r| r["schema"] == SCHEMA)
        .flat_map(|r| package(&r))
        .collect()
}

/// The model first, then its preview, the concept image and the companions.
fn package(receipt: &Value) -> Vec<Made> {
    let saved = &receipt["saved"];
    let base = format!(
        "muse-3d-{}",
        safe(receipt["jobId"].as_str().unwrap_or_default())
    );
    let made = |path: &Value, name: &str, or: &str, sha: &Value| {
        let path = PathBuf::from(path.as_str()?);
        let end = path.extension().and_then(|e| e.to_str()).unwrap_or(or);
        Some(Made {
            name: format!("{base}{name}.{end}"),
            digest: sha.as_str().map(|s| format!("sha256:{s}")),
            path,
        })
    };
    let primary = &saved["primary"];
    let Some(model) = made(&primary["path"], "", "glb", &primary["sha256"]) else {
        return Vec::new();
    };
    let images = [
        made(&saved["preview"], "-preview", "png", &Value::Null),
        made(&receipt["conceptImage"], "-concept", "png", &Value::Null),
    ];
    let companions = saved["companions"].as_array().into_iter().flatten();
    let companions = companions.filter_map(|c| {
        let stem = Path::new(c["path"].as_str()?).file_stem()?.to_str()?;
        let kind = c["kind"].as_str().unwrap_or("companion");
        let name = format!("-{}-{}", safe(kind), safe(stem));
        made(&c["path"], &name, "bin", &c["sha256"])
    });
    std::iter::once(model)
        .chain(images.into_iter().flatten())
        .chain(companions)
        .collect()
}

fn safe(name: &str) -> String {
    name.chars()
        .map(|c| {
            let keep = c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-');
            if keep { c } else { '_' }
        })
        .take(64)
        .collect()
}
