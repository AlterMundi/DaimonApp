//! Whether all that may come to have something knows what it is: what a microphone
//! heard, which has to keep where (#2189), and what a door of the apps or a module
//! gives (#1787), which has to be given once and begin no turn. All are every release that is installed, as whatever opens a
//! conversation (`daimon-release use`, or the one that it opened with last, in
//! `start-topic`) is one of them, and the program that serves each conversation
//! now, which may be of one that is gone. Each says it of itself
//! (`takes-over`). Nothing is written: it is looked at each time.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rustix::fs::{FlockOperation, flock};

use crate::{Engine, FlagError, FlagStore};

/// Something that not every release knows.
pub(crate) struct New {
    /// How `takes-over` of a release that knows it says so.
    says: &'static str,
    /// What it is.
    what: &'static str,
    /// What one that does not know it would do.
    would: &'static str,
}

pub(crate) const HEARD: New = New {
    says: "heard",
    what: "what a microphone heard",
    would: "lose where it was heard",
};
pub(crate) const DOOR: New = New {
    says: "door",
    what: "what the person writes in their app",
    would: "give it a second time",
};
pub(crate) const NOTICE: New = New {
    says: "notice",
    what: "what a module tells the person",
    would: "begin a turn with it",
};

/// How long a program has to answer, which takes milliseconds.
const SAYS_WITHIN: Duration = Duration::from_secs(5);

/// The folder of the releases: where whoever starts this says, as the scripts
/// of a Topic do, or the one that this program runs from
/// (`RELEASES/RELEASE/bin/PROGRAM`).
///
/// # Errors
/// This program is of no release, and nobody says where they are.
pub fn folder() -> Result<PathBuf, String> {
    if let Some(named) = std::env::var_os("DAIMON_CORE_RELEASES") {
        return Ok(named.into());
    }
    let program = std::env::current_exe().map_err(|e| e.to_string())?;
    let bin = program.parent().filter(|bin| bin.ends_with("bin"));
    let releases = bin.and_then(|bin| bin.parent()?.parent());
    releases.map(Path::to_path_buf).ok_or_else(|| {
        "this program is of no release, so which ones are installed is not known: run the one of `current`, or name their folder in DAIMON_CORE_RELEASES".into()
    })
}

/// That all of them know it, and go on so while what this returns is held:
/// `daimon-release use` waits for its lock. What is not known is no yes.
pub(crate) fn all_know(it: &New, store: &FlagStore, releases: &Path) -> Result<File, FlagError> {
    let would = it.would;
    let no = |at: &Path, why: &dyn std::fmt::Display| {
        FlagError::NotYet(it.what, format!("{}: {why}", at.display()))
    };
    let at = releases.join("use.lock");
    let lock = File::options().append(true).create(true).open(&at);
    let lock = lock.map_err(|e| no(&at, &e))?;
    flock(&lock, FlockOperation::NonBlockingLockShared).map_err(|e| match e.kind() {
        ErrorKind::WouldBlock => no(&at, &"`daimon-release use` is under way"),
        _ => no(&at, &e),
    })?;
    let mut asked = BTreeMap::new();
    let mut keeps = |program: &Path| {
        let file = std::fs::metadata(program)?;
        let said = asked.entry((file.dev(), file.ino()));
        Ok::<_, std::io::Error>(*said.or_insert_with(|| says(program, it.says)))
    };
    let (mut kept, mut retire) = (false, Vec::new());
    for one in std::fs::read_dir(releases).map_err(|e| no(releases, &e))? {
        let one = one.map_err(|e| no(releases, &e))?;
        // `current` is a link to one of them.
        if !(one.file_type().map_err(|e| no(&one.path(), &e))?).is_dir() {
            continue;
        }
        let name = one.file_name().to_string_lossy().into_owned();
        match keeps(&one.path().join("bin/daimon-entry")) {
            Ok(true) => kept = true,
            Ok(false) => retire.push(name),
            // With no program nothing starts it, whoever names it.
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                eprintln!("daimon-engine-flag: {name} is no whole release, and does not count");
            }
            Err(e) => return Err(no(&one.path(), &e)),
        }
    }
    retire.sort();
    let mut why = Vec::new();
    if !retire.is_empty() {
        why.push(format!(
            "these releases would {would}, or do not say, and are to be retired (`daimon-release retire REL`) from {}: {}",
            releases.display(),
            retire.join(", ")
        ));
    } else if !kept {
        why.push(format!("no release is in {}", releases.display()));
    }
    let locks = crate::pauses::locked()?;
    for (key, owner) in store.owners()? {
        if owner.engine != Some(Engine::New) {
            continue;
        }
        let Some(process) = store.holder(&key, &locks)? else {
            continue; // Nobody serves it, and whatever opens it is installed.
        };
        if !keeps(Path::new(&format!("/proc/{process}/exe"))).unwrap_or(false) {
            why.push(format!(
                "conversation {key} is served by a program that would {would}, or does not say, until it crosses (process {process}, `daimon-release status`)"
            ));
        }
    }
    if why.is_empty() {
        Ok(lock)
    } else {
        Err(FlagError::NotYet(it.what, why.join("; ")))
    }
}

/// What a program of a release says of itself. Of a configuration that is
/// nowhere it says no more than that.
fn says(program: &Path, it: &str) -> bool {
    let mut ask = Command::new(program);
    ask.args(["takes-over", "/dev/null/entry.json"]);
    ask.stdin(Stdio::null()).stderr(Stdio::null());
    let Ok(mut asked) = ask.stdout(Stdio::piped()).spawn() else {
        return false;
    };
    let until = Instant::now() + SAYS_WITHIN;
    // One line, which the pipe holds.
    while let Ok(None) = asked.try_wait() {
        if Instant::now() >= until {
            let _ = asked.kill();
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let said = asked.wait_with_output().map(|done| done.stdout);
    let said = said.map(|said| serde_json::from_slice::<serde_json::Value>(&said));
    matches!(said, Ok(Ok(said)) if said[it] == true)
}
