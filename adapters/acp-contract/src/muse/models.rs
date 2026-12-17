//! The packages the generation tools save (#1555). Their server writes each job
//! down in the topic's ledger; what the ledger gained during a turn is that
//! turn's, as in the old engine (`adapters/muse/models.mjs`). What it gained
//! outside of one is nobody's for certain.

use std::fs::File;
use std::io::{BufRead as _, BufReader, ErrorKind, Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

use daimon_core::files::Root;
use serde_json::Value;

const LEDGER: &str = ".muse-3d-jobs.jsonl";
const SCHEMA: &str = "daimon-gateway.muse-3d-job/v1";
const MAX_LINE: u64 = 1024 * 1024;
/// How much of what was read last is compared.
const TAIL: u64 = 512;

/// One saved file: where its line begins in the ledger, its path, the name the
/// person sees and its digest.
pub(super) struct Made {
    pub at: u64,
    pub path: PathBuf,
    pub name: String,
    pub digest: Option<String>,
}

/// What of a workspace's ledger was read, and where the turn in hand begins.
#[derive(Default)]
pub(super) struct Ledger {
    workspace: PathBuf,
    root: Option<Root>,
    /// How far it was read (`None`: it was never known how long it is), and
    /// what stands right before that point, where that could be read: it tells
    /// a ledger that goes on from one that was emptied or replaced.
    read: Option<u64>,
    before: Vec<u8>,
    /// How long it was when the turn was asked for, if that is known.
    turn: Option<u64>,
}

impl Ledger {
    /// What is there now is of before.
    pub fn of(workspace: &Path) -> Self {
        let mut ledger = Self {
            workspace: workspace.into(),
            root: Root::of(workspace).ok(),
            ..Self::default()
        };
        ledger.begin();
        ledger
    }

    /// A prompt is about to be given: what the ledger gains from here on is its
    /// turn's. What was not read yet stays to be read, unless it is gone.
    pub fn begin(&mut self) {
        self.turn = self.length();
        if let Some(now) = self.turn {
            let file = self.open().map(|(file, _)| file);
            if !self.read.is_some_and(|at| self.goes_on(file, at, now)) {
                self.move_to(now);
            }
        }
    }

    /// No turn has what it gains.
    pub fn end(&mut self) {
        self.turn = None;
    }

    /// What it gained since it was read, and whether that is of the turn in
    /// hand for certain. Where it cannot be read, a later call gives it. One
    /// that is not the same any more is read whole, for nobody.
    pub fn gained(&mut self) -> Vec<(Made, bool)> {
        let (turn, next) = (self.turn, self.length());
        let mut all = Vec::new();
        if let Some((file, now)) = self.open() {
            let on = |at: &u64| self.goes_on(file.try_clone().ok(), *at, now);
            let same = self.read.filter(on);
            let turn = turn.filter(|_| same.is_some());
            let at = lines(file, same.unwrap_or(0), |made| {
                let of_it = turn.is_some_and(|turn| made.at >= turn);
                all.push((made, of_it));
            });
            self.move_to(at);
        }
        self.turn = next;
        all
    }

    /// Its length now, also of one that cannot be read; `None`: unknown.
    fn length(&self) -> Option<u64> {
        match std::fs::symlink_metadata(self.workspace.join(LEDGER)) {
            Ok(m) => m.is_file().then_some(m.len()),
            Err(e) => (e.kind() == ErrorKind::NotFound).then_some(0),
        }
    }

    fn open(&self) -> Option<(File, u64)> {
        let root = self.root.as_ref()?;
        root.open(&self.workspace.join(LEDGER)).ok()
    }

    fn goes_on(&self, file: Option<File>, at: u64, now: u64) -> bool {
        let same = |file| tail(file, at).is_none_or(|t| t == self.before);
        now >= at && (self.before.is_empty() || file.is_none_or(same))
    }

    fn move_to(&mut self, at: u64) {
        self.read = Some(at);
        let before = self.open().and_then(|(file, _)| tail(file, at));
        self.before = before.unwrap_or_default();
    }
}

/// The last bytes before a point.
fn tail(mut file: File, at: u64) -> Option<Vec<u8>> {
    let from = at.saturating_sub(TAIL);
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(from)).ok()?;
    file.take(at - from).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// Gives the files of the whole lines from `at` on, and where those end.
fn lines(mut file: File, mut at: u64, mut found: impl FnMut(Made)) -> u64 {
    if let Err(e) = file.seek(SeekFrom::Start(at)) {
        eprintln!("the ledger of generation jobs: {e}");
        return at;
    }
    let mut lines = BufReader::new(file);
    loop {
        let mut line = Vec::new();
        match lines.by_ref().take(MAX_LINE).read_until(b'\n', &mut line) {
            Ok(n) if n as u64 == MAX_LINE || line.ends_with(b"\n") => {
                let receipt = serde_json::from_slice::<Value>(&line).ok();
                if let Some(r) = receipt.filter(|r| r["schema"] == SCHEMA) {
                    package(&r, at).into_iter().for_each(&mut found);
                }
                at += n as u64;
            }
            // The end, or a line still being written: read when it is whole.
            Ok(_) => return at,
            Err(e) => {
                eprintln!("the ledger of generation jobs: {e}");
                return at;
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
