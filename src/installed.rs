//! What the new core's installed releases say of the person's pause of
//! everything (`app::stop_all`). An earlier one goes on in a pause, so the
//! pause is not switched on while one could serve, and a Topic that runs one
//! is told apart in a pause as not reached.
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;

/// What a release says of itself once it reads a pause (`STATE`, in
/// `crates/daimon-entry/src/rollback.rs`).
const READS_PAUSE: u64 = 2;
/// How long all the installed ones have to say it, at the start of the
/// Gateway; and one of them, while the person waits for an answer.
const ALL_WITHIN: Duration = Duration::from_secs(30);
const ONE_WITHIN: Duration = Duration::from_secs(5);
/// More than this is no such answer.
const AT_MOST: u64 = 64 * 1024;

/// Whether `/stop all` pauses anything here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GlobalStop {
    /// It is not configured.
    Off,
    /// Every release that could serve reads a pause.
    On,
    /// It is configured, and stays off: these could serve, and do not read
    /// one, or it is not known of these. Both empty: of none is it known.
    Kept {
        unread: Vec<String>,
        unknown: Vec<String>,
    },
}

/// What `daimon-release reads-pause` prints: each release of the folder, by its
/// answer. One that was proved to serve no Topic comes with the reason.
#[derive(Deserialize)]
struct Reads {
    read: BTreeSet<String>,
    do_not_read: Vec<String>,
    not_known: Vec<String>,
    cannot_serve: BTreeMap<String, String>,
}

impl Reads {
    /// Those of `there` that no answer names, and the one that serves unless
    /// it reads a pause itself: a release that is not named was not asked.
    fn unnamed(&self, there: BTreeSet<String>, serves: String) -> Vec<String> {
        let (no, unknown) = (&self.do_not_read, &self.not_known);
        let bad = |n: &String| no.contains(n) || unknown.contains(n);
        let named = |n: &String| self.read.contains(n) || self.cannot_serve.contains_key(n);
        let mut left: BTreeSet<_> = there.into_iter().filter(|n| !named(n)).collect();
        if !self.read.contains(&serves) {
            left.insert(serves);
        }
        left.into_iter().filter(|n| !bad(n)).collect()
    }
}

/// The releases of the folder, and the one that `current` names.
fn there(releases: &Path) -> std::io::Result<(BTreeSet<String>, String)> {
    let name = |n: &std::ffi::OsStr| n.to_string_lossy().into_owned();
    let mut all = BTreeSet::new();
    for one in std::fs::read_dir(releases)? {
        let one = one?;
        if one.file_type()?.is_dir() {
            all.insert(name(&one.file_name()));
        }
    }
    let current = releases.join("current").canonicalize()?;
    let current = current.file_name().map(name);
    Ok((all, current.ok_or(std::io::ErrorKind::NotFound)?))
}

impl GlobalStop {
    /// Asks the one that serves whether each release of that folder reads a
    /// pause. It is on only where each one has its answer, and that is that it
    /// does or that it cannot serve. Once, at the start of the Gateway, which
    /// starts whatever comes of it.
    pub(crate) fn asked(releases: Option<&Path>) -> Self {
        releases.map_or(Self::Off, |at| Self::of(at, ALL_WITHIN))
    }

    fn of(releases: &Path, within: Duration) -> Self {
        // Before they are asked: one that is not named is seen.
        let there = there(releases);
        let mut ask = Command::new("/usr/bin/python3");
        ask.args(["-I", "-B"]);
        ask.arg(releases.join("current/scripts/topic/daimon-release"));
        ask.arg("reads-pause").env("DAIMON_CORE_RELEASES", releases);
        let said = said(ask, within).filter(|(_, well)| *well);
        let said = said.and_then(|(out, _)| serde_json::from_slice::<Reads>(&out).ok());
        let (unread, unknown) = match (said, there) {
            (Some(all), Ok((there, serves))) => {
                let unnamed = all.unnamed(there, serves);
                let unknown = [all.not_known, unnamed].concat();
                if all.do_not_read.is_empty() && unknown.is_empty() {
                    tracing::info!(read = ?all.read, cannot_serve = ?all.cannot_serve, "The pause of everything is on");
                    return Self::On;
                }
                (all.do_not_read, unknown)
            }
            _ => Default::default(),
        };
        tracing::error!(
            ?unread,
            ?unknown,
            releases = %releases.display(),
            "The pause of everything stays off: not every installed release of the core is known to read it"
        );
        Self::Kept { unread, unknown }
    }
}

/// What a command wrote and whether it ended well, if it ended in time.
/// Nothing that it started outlives it.
fn said(mut command: Command, within: Duration) -> Option<(Vec<u8>, bool)> {
    let end = Instant::now() + within;
    command.process_group(0).stdin(Stdio::null());
    command.stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = command.spawn().ok()?;
    let out = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut all = Vec::new();
        let read = out.take(AT_MOST).read_to_end(&mut all);
        let _ = tx.send(read.ok().map(|_| all));
    });
    let out = rx.recv_timeout(within).ok().flatten();
    let mut well = None;
    while out.is_some() && well.is_none() && Instant::now() < end {
        well = child.try_wait().ok().flatten().map(|s| s.success());
        if well.is_none() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    if let Ok(group) = i32::try_from(child.id()) {
        // SAFETY: the group that this command leads; it is reaped only below,
        // or was just now, and nothing else began meanwhile.
        unsafe { libc::kill(-group, libc::SIGKILL) };
    }
    let _ = child.wait();
    out.zip(well)
}

/// Whether the release that an entry runs reads a pause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Runs {
    Reads,
    /// It does not: this one.
    Unread(String),
    /// It is not known; of this one, where that is.
    Unknown(Option<String>),
}

/// The programs that were asked, each one once.
#[derive(Default)]
pub(crate) struct Asked(BTreeMap<PathBuf, Runs>);

impl Asked {
    /// By the program of the process that serves a conversation: a release
    /// that knows nothing of a pause writes nowhere what it is.
    pub(crate) fn of(&mut self, process: Option<u32>) -> Runs {
        let program = process.and_then(|p| std::fs::read_link(format!("/proc/{p}/exe")).ok());
        let Some(program) = program else {
            return Runs::Unknown(None);
        };
        let asks = || by_itself(&program, ONE_WITHIN);
        self.0.entry(program.clone()).or_insert_with(asks).clone()
    }
}

fn by_itself(program: &Path, within: Duration) -> Runs {
    let release = program.parent().and_then(Path::parent);
    let name = release.and_then(|r| Some(r.file_name()?.to_string_lossy().into_owned()));
    if program.file_name().is_none_or(|n| n != "daimon-entry") {
        return Runs::Unknown(name);
    }
    // Of a configuration that is nowhere, it says what it is and no more.
    let mut ask = Command::new(program);
    ask.args(["takes-over", "/dev/null/entry.json"]);
    let said = said(ask, within);
    let said = said.and_then(|(out, _)| serde_json::from_slice::<serde_json::Value>(&out).ok());
    match (said.and_then(|s| s["state"].as_u64()), name) {
        (Some(READS_PAUSE..), _) => Runs::Reads,
        (Some(_), Some(name)) => Runs::Unread(name),
        (_, name) => Runs::Unknown(name),
    }
}

#[cfg(test)]
#[path = "installed_tests.rs"]
mod tests;
