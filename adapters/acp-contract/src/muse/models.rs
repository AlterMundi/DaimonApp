//! The packages the generation tools save (#1555). Their server writes each job
//! down in the topic's ledger; what the ledger gained during a turn is that
//! turn's, as in the old engine (`adapters/muse/models.mjs`). What it gained
//! outside of one is nobody's for certain.

use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead as _, BufReader, ErrorKind, Read as _, Seek as _, SeekFrom};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use daimon_core::files::{Root, digest};
use serde_json::Value;

const LEDGER: &str = ".muse-3d-jobs.jsonl";
const SCHEMA: &str = "daimon-gateway.muse-3d-job/v1";
const MAX_LINE: u64 = 1024 * 1024;
/// How much of what was read last is compared.
const TAIL: u64 = 512;
/// How far the time of a new file may be behind the clock.
const CLOCK: Duration = Duration::from_millis(10);

/// One saved file: its path, the name the person sees and its digest.
pub(super) struct Made {
    pub path: PathBuf,
    pub name: String,
    pub digest: Option<String>,
}

/// A point of the ledger: the file, how far into it, and what stands right
/// before that. It holds while the same file still has that there.
struct Point {
    file: (u64, u64),
    at: u64,
    before: Vec<u8>,
}

impl Point {
    fn of(file: &File, at: u64) -> Option<Self> {
        let m = file.metadata().ok()?;
        Some(Self {
            file: (m.dev(), m.ino()),
            at,
            before: tail(file, at)?,
        })
    }

    fn holds(&self, file: &File) -> bool {
        Self::of(file, self.at).is_some_and(|p| p.file == self.file && p.before == self.before)
    }
}

/// Where the turn in hand begins.
#[derive(Default)]
enum Begin {
    #[default]
    Unknown,
    /// There was no ledger at this time.
    Absent(SystemTime),
    At(Point),
}

/// What of a workspace's ledger was told, and where the turn in hand begins.
#[derive(Default)]
pub(super) struct Ledger {
    workspace: PathBuf,
    root: Option<Root>,
    /// How far it was read: what is written after that was never told.
    read: Option<Point>,
    /// The packages of any ledger that was here, told or of before, by the
    /// digest of their line: in a ledger that was replaced, the place says
    /// nothing.
    told: HashSet<String>,
    turn: Begin,
}

impl Ledger {
    /// What is there now is of before.
    pub fn of(workspace: &Path) -> Self {
        let mut ledger = Self {
            workspace: workspace.into(),
            root: Root::of(workspace).ok(),
            ..Self::default()
        };
        ledger.gained();
        ledger
    }

    /// A prompt is about to be given: what the ledger gains from here on is its
    /// turn's.
    pub fn begin(&mut self) {
        let now = SystemTime::now();
        self.turn = match self.open() {
            Some((file, len)) => Point::of(&file, len).map_or(Begin::Unknown, Begin::At),
            None => match std::fs::symlink_metadata(self.workspace.join(LEDGER)) {
                Err(e) if e.kind() == ErrorKind::NotFound => Begin::Absent(now),
                _ => Begin::Unknown,
            },
        };
    }

    /// No turn has what it gains.
    pub fn end(&mut self) {
        self.turn = Begin::Unknown;
    }

    /// The packages that were not told yet, and whether each is of the turn in
    /// hand for certain. Where the ledger cannot be read, a later call gives
    /// them.
    pub fn gained(&mut self) -> Vec<(Made, bool)> {
        let turn = std::mem::take(&mut self.turn);
        self.begin();
        let Some((file, _)) = self.open() else {
            return Vec::new();
        };
        let read = self.read.take().filter(|p| p.holds(&file));
        let from = read.as_ref().map_or(0, |p| p.at);
        let mut rows = Vec::new();
        let to = lines(&file, from, |at, line| {
            let made = package(line);
            if !made.is_empty() {
                rows.push((at, digest(line), made));
            }
        });
        let of_turn = match turn {
            Begin::At(p) if p.holds(&file) => Some(p.at),
            // One made since, and not from another: none of it is known.
            Begin::Absent(then) => {
                let made = file.metadata().and_then(|m| m.created());
                let new = made.is_ok_and(|made| made + CLOCK >= then);
                let known = rows.iter().any(|(_, row, _)| self.told.contains(row));
                (new && !known).then_some(0)
            }
            _ => None,
        };
        let mut all = Vec::new();
        for (at, row, made) in rows {
            let of_it = of_turn.is_some_and(|begin| at >= begin);
            if self.told.insert(row) || read.is_some() || of_it {
                all.extend(made.into_iter().map(|m| (m, of_it)));
            }
        }
        self.read = Point::of(&file, to);
        all
    }

    fn open(&self) -> Option<(File, u64)> {
        let root = self.root.as_ref()?;
        root.open(&self.workspace.join(LEDGER)).ok()
    }
}

/// The last bytes before a point.
fn tail(mut file: &File, at: u64) -> Option<Vec<u8>> {
    let from = at.saturating_sub(TAIL);
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(from)).ok()?;
    file.take(at - from).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 == at - from).then_some(bytes)
}

/// Gives the whole lines from `at` on, each with its place, and where they end.
fn lines(mut file: &File, mut at: u64, mut found: impl FnMut(u64, &[u8])) -> u64 {
    if let Err(e) = file.seek(SeekFrom::Start(at)) {
        eprintln!("the ledger of generation jobs: {e}");
        return at;
    }
    let mut lines = BufReader::new(file);
    loop {
        let mut line = Vec::new();
        match lines.by_ref().take(MAX_LINE).read_until(b'\n', &mut line) {
            Ok(n) if n as u64 == MAX_LINE || line.ends_with(b"\n") => {
                found(at, &line);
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
fn package(line: &[u8]) -> Vec<Made> {
    let receipt: Value = serde_json::from_slice(line).unwrap_or_default();
    if receipt["schema"] != SCHEMA {
        return Vec::new();
    }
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
