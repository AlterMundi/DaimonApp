//! The releases that may serve a conversation of this host from now on: the one
//! that `current` names, and the one to go back to, which is the last other one
//! that `current` named, as `daimon-release use` writes it in `deploy-log.txt`,
//! of those that are still in the folder. Each says itself what it reads, by its
//! number (`STATE`, `crates/daimon-entry/src/rollback.rs`). No store says it: it
//! is looked at each time, so nothing has to be taken back when it changes.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long a release has to say its number, which takes milliseconds.
const SAYS_WITHIN: Duration = Duration::from_secs(5);

/// One of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MayServe {
    /// Its name.
    pub name: String,
    /// What it reads. `None`: it does not say.
    pub reads: Option<u64>,
    /// Whether it is the way back, and not the one that `current` names.
    pub back: bool,
}

/// The folder of the releases: where whoever starts this says, as the scripts
/// of a Topic do, or the one that this program runs from
/// (`RELEASES/RELEASE/bin/PROGRAM`).
fn folder() -> Result<PathBuf, String> {
    if let Some(named) = std::env::var_os("DAIMON_CORE_RELEASES") {
        return Ok(named.into());
    }
    let program = std::env::current_exe().map_err(|e| e.to_string())?;
    let bin = program.parent().filter(|bin| bin.ends_with("bin"));
    let releases = bin.and_then(|bin| bin.parent()?.parent());
    releases.map(Path::to_path_buf).ok_or_else(|| {
        "this program is of no release, so which ones may serve is not known: run the one of `current`, or name their folder in DAIMON_CORE_RELEASES".into()
    })
}

/// The releases that may serve, of the folder that this program is of.
///
/// # Errors
/// It is not known which they are.
pub fn may_serve() -> Result<Vec<MayServe>, String> {
    may_serve_of(&folder()?)
}

/// The same, of this folder.
///
/// # Errors
/// It is not known which they are.
pub fn may_serve_of(releases: &Path) -> Result<Vec<MayServe>, String> {
    let link = releases.join("current");
    let unknown = |why: &str| format!("{}: {why}", releases.display());
    let current = std::fs::canonicalize(&link).map_err(|e| unknown(&format!("`current`: {e}")))?;
    let current = current.file_name().unwrap_or_default().to_string_lossy();
    let log = releases.join("deploy-log.txt");
    let log = std::fs::read(&log).map_err(|e| unknown(&format!("deploy-log.txt: {e}")))?;
    let log = String::from_utf8_lossy(&log);
    // `AT current: BEFORE -> AFTER`, the last one first.
    let set = log.lines().rev().filter_map(|line| {
        let (_, set) = line.split_once(" current: ")?;
        set.split_once(" -> ")
    });
    let mut set = set.peekable();
    if set.peek().is_none_or(|(_, last)| *last != current) {
        return Err(unknown(&format!(
            "deploy-log.txt does not say what served before {current}, so the release to go back to is not known: `daimon-release use {current}` writes it"
        )));
    }
    let program = |name: &str| releases.join(name).join("bin/daimon-entry");
    let back = set
        .flat_map(|(before, after)| [after, before])
        .find(|name| *name != current && program(name).is_file());
    let of = |name: &str, back| MayServe {
        name: name.to_owned(),
        reads: says(&program(name)),
        back,
    };
    Ok([of(&current, false)]
        .into_iter()
        .chain(back.map(|name| of(name, true)))
        .collect())
}

/// The number of a release. Of a configuration that is nowhere it says that, and
/// what it is.
fn says(program: &Path) -> Option<u64> {
    let mut asked = Command::new(program);
    asked.args(["takes-over", "/dev/null/entry.json"]);
    asked.stdin(Stdio::null()).stderr(Stdio::null());
    let mut asked = asked.stdout(Stdio::piped()).spawn().ok()?;
    let until = Instant::now() + SAYS_WITHIN;
    // One line, which the pipe holds.
    while let Ok(None) = asked.try_wait() {
        if Instant::now() >= until {
            let _ = asked.kill();
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let said = asked.wait_with_output().ok()?.stdout;
    let said: serde_json::Value = serde_json::from_slice(&said).ok()?;
    said["state"].as_u64()
}
