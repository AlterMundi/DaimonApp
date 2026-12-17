//! The packages the generation tools save (#1555). Their server writes each job
//! down in the topic's ledger; what the ledger gained during a turn is that
//! turn's, as in the old engine (`adapters/muse/models.mjs`). What it gained
//! outside of one is nobody's for certain.

use std::io::{BufRead as _, BufReader, ErrorKind, Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

use daimon_core::files::open_inside;
use serde_json::Value;

const LEDGER: &str = ".muse-3d-jobs.jsonl";
const SCHEMA: &str = "daimon-gateway.muse-3d-job/v1";
const MAX_LINE: u64 = 1024 * 1024;

/// One saved file: where its line begins in the ledger, its path, the name the
/// person sees and its digest.
pub(super) struct Made {
    pub at: u64,
    pub path: PathBuf,
    pub name: String,
    pub digest: Option<String>,
}

/// The ledger's length now, also of one that cannot be read; `None`: unknown.
pub(super) fn length(workspace: &Path) -> Option<u64> {
    match std::fs::symlink_metadata(workspace.join(LEDGER)) {
        Ok(m) => m.is_file().then_some(m.len()),
        Err(e) => (e.kind() == ErrorKind::NotFound).then_some(0),
    }
}

/// What the ledger gained after `from`, which moves past it. Where it cannot be
/// read `from` stays, and a later call gives the rest.
pub(super) fn since(workspace: &Path, from: &mut u64) -> Vec<Made> {
    let mut all = Vec::new();
    let Ok((mut file, now)) = open_inside(workspace, &workspace.join(LEDGER)) else {
        return all;
    };
    *from = now.min(*from);
    if let Err(e) = file.seek(SeekFrom::Start(*from)) {
        eprintln!("the ledger of generation jobs: {e}");
        return all;
    }
    let mut lines = BufReader::new(file);
    loop {
        let mut line = Vec::new();
        match lines.by_ref().take(MAX_LINE).read_until(b'\n', &mut line) {
            Ok(n) if n as u64 == MAX_LINE || line.ends_with(b"\n") => {
                let receipt = serde_json::from_slice::<Value>(&line).ok();
                if let Some(r) = receipt.filter(|r| r["schema"] == SCHEMA) {
                    all.extend(package(&r, *from));
                }
                *from += n as u64;
            }
            // The end, or a line still being written: read when it is whole.
            Ok(_) => return all,
            Err(e) => {
                eprintln!("the ledger of generation jobs: {e}");
                return all;
            }
        }
    }
}

/// The model first, then its preview, the concept image and the companions.
fn package(receipt: &Value, at: u64) -> Vec<Made> {
    let saved = &receipt["saved"];
    let base = format!(
        "muse-3d-{}",
        safe(receipt["jobId"].as_str().unwrap_or_default())
    );
    let made = |path: &Value, name: &str, or: &str, sha: &Value| {
        let path = PathBuf::from(path.as_str()?);
        let end = path.extension().and_then(|e| e.to_str()).unwrap_or(or);
        Some(Made {
            at,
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
