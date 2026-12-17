//! The packages the generation tools save (#1555). Their server writes each job
//! down in the topic's ledger and names it in the result of the tool: a package
//! is of the turn whose tool gave that result, and of no other. Any other one is
//! told once, for nobody.

use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead as _, BufReader, Read as _};
use std::path::{Path, PathBuf};

use daimon_core::files::{Root, digest};
use serde_json::Value;

const LEDGER: &str = ".muse-3d-jobs.jsonl";
const SCHEMA: &str = "daimon-gateway.muse-3d-job/v1";
const TOOLS: [&str; 2] = ["generate_3d_model", "check_3d_job"];
const MAX_LINE: u64 = 1024 * 1024;
/// How many jobs are remembered beside those the ledger has.
pub(super) const KNOWN: usize = 1000;

/// One saved file: its path, the name the person sees and its digest.
pub(super) struct Made {
    pub path: PathBuf,
    pub name: String,
    pub digest: Option<String>,
}

/// A workspace's ledger, and what became of its jobs.
#[derive(Default)]
pub(super) struct Ledger {
    path: PathBuf,
    root: Option<Root>,
    /// The jobs whose package was sent or told, oldest first, and where they are
    /// written down.
    known: Vec<String>,
    kept: PathBuf,
    changed: bool,
    /// The jobs that the tools of the turn that runs downloaded.
    heard: Vec<String>,
}

impl Ledger {
    /// Without a file of its own, what is there now is of before.
    pub fn of(workspace: &Path, state: &Path) -> Self {
        let id = digest(workspace.as_os_str().as_encoded_bytes()).replace(':', "-");
        let mut ledger = Self {
            path: workspace.join(LEDGER),
            root: Root::of(workspace).ok(),
            kept: state.join(format!("muse-jobs-{id}.json")),
            ..Self::default()
        };
        let known = std::fs::read(&ledger.kept).ok();
        if let Some(known) = known.and_then(|k| serde_json::from_slice(&k).ok()) {
            ledger.known = known;
        } else {
            ledger.gained();
            ledger.changed = true;
        }
        ledger
    }

    /// Takes the result of a tool of the turn that runs.
    pub fn hear(&mut self, item: &Value) {
        let tool = item["tool"].as_str().unwrap_or_default();
        if TOOLS.iter().any(|t| tool.ends_with(t)) {
            let result = item["visibleOutput"].as_str().unwrap_or_default();
            self.heard.extend(result.lines().filter_map(downloaded));
        }
    }

    /// That turn is gone.
    pub fn forget(&mut self) {
        self.heard.clear();
    }

    /// The packages of the turn that ends, and those not told yet, each with
    /// whether it is of that turn. Where the ledger cannot be read, a later call
    /// gives them, for nobody.
    pub fn gained(&mut self) -> Vec<(Made, bool)> {
        let heard = std::mem::take(&mut self.heard);
        let root = self.root.as_ref();
        let Some((file, _)) = root.and_then(|r| r.open(&self.path).ok()) else {
            return Vec::new();
        };
        let packages = packages(file);
        let there: HashSet<String> = packages.iter().map(|(job, _)| job.clone()).collect();
        let mut all = Vec::new();
        for (job, made) in packages {
            let of_it = heard.contains(&job);
            let new = !self.known.contains(&job);
            if of_it || new {
                all.extend(made.into_iter().map(|m| (m, of_it)));
            }
            if new {
                self.known.push(job);
                self.changed = true;
            }
        }
        let mut over = self.known.len().saturating_sub(KNOWN);
        self.known.retain(|job| {
            let keep = over == 0 || there.contains(job);
            over -= usize::from(!keep);
            keep
        });
        all
    }

    /// Writes down what was sent and told, once the kit has it: what a crash
    /// between the two leaves out is told again.
    pub fn save(&mut self) {
        if !self.changed {
            return;
        }
        self.changed = false;
        let tmp = self.kept.with_extension("tmp");
        let known = serde_json::json!(self.known).to_string();
        let kept = std::fs::write(&tmp, known).and_then(|()| std::fs::rename(&tmp, &self.kept));
        if let Err(e) = kept {
            eprintln!("the generation jobs already told: {e}");
        }
    }
}

/// The job of a tool's line `3D model downloaded (OPERATION, job ID, ...`.
fn downloaded(line: &str) -> Option<String> {
    let what = line.strip_prefix("3D model downloaded (")?;
    let job = what.split(", ").nth(1)?.strip_prefix("job ")?;
    Some(job.into())
}

/// The last package of each job, from the whole lines.
fn packages(file: File) -> Vec<(String, Vec<Made>)> {
    let mut packages: Vec<(String, Vec<Made>)> = Vec::new();
    let mut lines = BufReader::new(file);
    loop {
        let mut line = Vec::new();
        match lines.by_ref().take(MAX_LINE).read_until(b'\n', &mut line) {
            Ok(n) if n as u64 == MAX_LINE || line.ends_with(b"\n") => {
                if let Some((job, made)) = package(&line) {
                    packages.retain(|(other, _)| *other != job);
                    packages.push((job, made));
                }
            }
            // The end, or a line still being written.
            Ok(_) => return packages,
            Err(e) => {
                eprintln!("the ledger of generation jobs: {e}");
                return packages;
            }
        }
    }
}

/// A job and its files: the model first, then its preview, the concept image
/// and the companions.
fn package(line: &[u8]) -> Option<(String, Vec<Made>)> {
    let receipt: Value = serde_json::from_slice(line).ok()?;
    if receipt["schema"] != SCHEMA {
        return None;
    }
    let job = receipt["jobId"].as_str()?;
    let saved = &receipt["saved"];
    let base = format!("muse-3d-{}", safe(job));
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
    let model = made(&primary["path"], "", "glb", &primary["sha256"])?;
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
    let files = std::iter::once(model)
        .chain(images.into_iter().flatten())
        .chain(companions);
    Some((job.into(), files.collect()))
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
