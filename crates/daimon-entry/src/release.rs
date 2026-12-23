//! One update for every topic: the release that `current` names. A release is
//! a directory `ROOT/NAME` with this binary in `bin/`; `ROOT/current` links to
//! the one in use. An entry started as `ROOT/current/bin/daimon-entry` runs
//! the release that `current` named then, whole: the paths of its
//! configuration and of the harnesses' MCP server lists that go through
//! `ROOT/current/` are resolved to that release, so the version before and
//! the one after never share a file while both run. From then on it looks at
//! `current`: when it names another release and every session is at rest
//! ([`Core::update_to`]), that release runs the first phase of its own start
//! for this topic ([`crate::start`]); if it can start, this process leaves
//! with status [`CROSSED`], and its service manager starts the other one. One
//! that cannot is not left for, and one that then does not start is left
//! again ([`crate::crossing`]). Going back is the same act.
//!
//! What a topic runs, and why it has not crossed, is `GET /v1/release`.

use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use daimon_core::Core;
use daimon_core::host::{Host, HostHandle};
use daimon_core::ids::Timestamp;
use daimon_core::model::ReturnAddress;
use rustix::process::{Pid, Signal, kill_process_group};
use serde_json::{Value, json};

use crate::crossing::{self, Record, Stage};
use crate::{Config, call, ingress, rollback, start};

/// The exit status of an entry that left for the current release: a failure
/// for the service manager, which starts it again (`Restart=on-failure`).
pub(crate) const CROSSED: i32 = 75;
/// How often `current` is looked at, and whether every session is at rest.
const LOOK: Duration = Duration::from_secs(2);
const REST: Duration = Duration::from_millis(100);
/// How long the other release has to say whether it can start here.
const CHECK: Duration = Duration::from_secs(60);
/// The core's word that a person was told of a crossing that did not happen.
const TOLD: &str = "crossing";
const NOT_AGAIN: &str = "It is not tried again until `core_topics.py update` asks";

/// The release this process runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Release {
    root: PathBuf,
    name: String,
    /// It was started through `current`, so a new start runs what that names.
    follows: bool,
}

impl Release {
    /// This process's own, by its executable; none outside a release.
    pub fn here() -> Option<Self> {
        let exe = std::fs::read_link("/proc/self/exe").ok()?;
        let started = std::env::args_os().next().unwrap_or_default();
        Self::of(&exe, Path::new(&started))
    }

    fn of(exe: &Path, started: &Path) -> Option<Self> {
        let release = exe.parent().filter(|b| b.ends_with("bin"))?.parent()?;
        let root = release.parent()?.to_path_buf();
        if !root.join("current").is_symlink() {
            return None;
        }
        let through = started.parent().and_then(Path::parent);
        let follows = through.is_some_and(|c| {
            c.ends_with("current")
                && c.parent().and_then(|r| r.canonicalize().ok()) == Some(root.clone())
        });
        Some(Self {
            name: release.file_name()?.to_str()?.to_string(),
            root,
            follows,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn follows(&self) -> bool {
        self.follows
    }

    pub fn link(&self) -> PathBuf {
        self.root.join("current")
    }

    /// Another release of the same root.
    pub fn of_name(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// The release `current` names now.
    pub fn current(&self) -> Result<String, String> {
        let link = self.link();
        let failed = |e: std::io::Error| format!("{}: {e}", link.display());
        let to = link.canonicalize().map_err(failed)?;
        if to.parent() != Some(&self.root) {
            return Err(format!("{} leaves {}", link.display(), self.root.display()));
        }
        let name = to.file_name().and_then(|n| n.to_str());
        Ok(name.ok_or("current names no release")?.to_string())
    }

    /// Every string with a path through `current`, with this release instead.
    fn resolve(&self, value: &mut Value) {
        match value {
            Value::String(s) => {
                let through = format!("{}/current/", self.root.display());
                let own = format!("{}/{}/", self.root.display(), self.name);
                if s.contains(&through) {
                    *s = s.replace(&through, &own);
                }
            }
            Value::Array(all) => all.iter_mut().for_each(|v| self.resolve(v)),
            Value::Object(all) => all.values_mut().for_each(|v| self.resolve(v)),
            _ => {}
        }
    }

    /// What `value`, resolved, names of this release that it does not have.
    /// A program or a script that is not there would be left out by the
    /// harness, and told only once this release runs.
    pub fn missing(&self, value: &Value, found: &mut Vec<String>) {
        match value {
            Value::String(s) => {
                let own = format!("{}/{}/", self.root.display(), self.name);
                for (at, _) in s.match_indices(&own) {
                    let rest = &s[at..];
                    let ends = |c: char| c.is_whitespace() || ":,;'\"".contains(c);
                    let path = &rest[..rest.find(ends).unwrap_or(rest.len())];
                    if !Path::new(path).exists() {
                        found.push(format!("{path}: this release does not have it"));
                    }
                }
            }
            Value::Array(all) => all.iter().for_each(|v| self.missing(v, found)),
            Value::Object(all) => all.values().for_each(|v| self.missing(v, found)),
            _ => {}
        }
    }
}

/// The configuration as this process runs it.
pub(crate) fn load(path: &Path, release: Option<&Release>) -> Result<Config, String> {
    let raw = resolved(path, release)?;
    serde_json::from_value(raw).map_err(|e| e.to_string())
}

pub(crate) fn resolved(path: &Path, release: Option<&Release>) -> Result<Value, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let mut raw: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if let Some(release) = release {
        release.resolve(&mut raw);
    }
    Ok(raw)
}

/// The harnesses' MCP server lists as this release reads them: each is
/// written, resolved, to a private file that its adapter is given.
#[derive(Debug, Clone, Default)]
pub(crate) struct Lists(Vec<(PathBuf, PathBuf)>);

impl Lists {
    /// Puts each list that the configuration names in `dir`, and names the
    /// copy there instead. The owner's file stays the source
    /// ([`Lists::refresh`]).
    pub fn copy(config: &mut Config, release: &Release, dir: &Path) -> Result<Self, String> {
        let mut lists = Self::default();
        let home = config.conversation.harness.clone();
        let all = std::iter::once((&home, &mut config.adapter)).chain(config.adapters.iter_mut());
        for (harness, adapter) in all {
            let Some(source) = adapter.mcp_servers.clone() else {
                continue;
            };
            let copy = dir.join(format!("mcp-{harness}.json"));
            lists.0.push((source, copy.clone()));
            adapter.mcp_servers = Some(copy);
        }
        if !lists.0.is_empty() {
            let mut new = std::fs::DirBuilder::new();
            new.recursive(true)
                .mode(0o700)
                .create(dir)
                .map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        lists.refresh(release)?;
        Ok(lists)
    }

    /// The private copies.
    pub fn copies(&self) -> impl Iterator<Item = &Path> {
        self.0.iter().map(|(_, copy)| copy.as_path())
    }

    /// Follows an owner's edit of a list: adapters read it at each start of
    /// their harness. One that cannot be read leaves the copy as it was.
    fn refresh(&self, release: &Release) -> Result<(), String> {
        for (source, copy) in &self.0 {
            let failed = |e: String| format!("MCP server list {}: {e}", source.display());
            let bytes = std::fs::read(source).map_err(|e| failed(e.to_string()))?;
            let meta = std::fs::metadata(source).map_err(|e| failed(e.to_string()))?;
            if meta.permissions().mode() & 0o077 != 0 {
                return Err(failed("not private (mode 0600)".into()));
            }
            let mut list: Value = serde_json::from_slice(&bytes)
                .map_err(|e| failed(format!("not JSON, at line {}", e.line())))?;
            release.resolve(&mut list);
            let text = list.to_string();
            if std::fs::read(copy).is_ok_and(|was| was == text.as_bytes()) {
                continue;
            }
            let new = copy.with_extension("new");
            let _ = std::fs::remove_file(&new);
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&new)
                .and_then(|mut f| f.write_all(text.as_bytes()).and_then(|()| f.sync_all()))
                .and_then(|()| std::fs::rename(&new, copy))
                .map_err(|e| format!("{}: {e}", copy.display()))?;
        }
        Ok(())
    }
}

/// What `current` asks of this process, and what the last look found.
pub(crate) struct Follower {
    release: Release,
    config: PathBuf,
    home: ReturnAddress,
    lists: Lists,
    /// The crossing on record.
    file: crossing::File,
    seen: Mutex<Seen>,
}

#[derive(Default)]
struct Seen {
    /// The release that is current instead of this one, and since when.
    behind: Option<(String, Timestamp)>,
    /// Why it does not leave, where the core is not asked at all, and since
    /// when that is the reason.
    why: Option<(String, Timestamp)>,
    /// A list the owner edited that cannot be read.
    list: Option<String>,
}

impl Seen {
    fn stays(&mut self, why: String) {
        if self.why.as_ref().is_none_or(|(w, _)| *w != why) {
            self.why = Some((why, Timestamp::now()));
        }
    }
}

/// What the other release said of this topic.
enum Said {
    CanStart,
    Cannot(String),
    /// Something began meanwhile: it was not waited for.
    Withdrawn,
}

impl Follower {
    pub fn new(release: Release, path: &Path, config: &Config, lists: Lists) -> Self {
        Self {
            release,
            // As the next process will be given it, links and all.
            config: path.into(),
            home: ingress::home(config, None),
            lists,
            file: crossing::File::of(&config.dir),
            seen: Mutex::default(),
        }
    }

    /// Looks at `current` for as long as the host serves.
    pub fn run(self: &Arc<Self>, handle: &HostHandle) {
        loop {
            let to = self.look(handle);
            let waits = to.is_some();
            let told = call(handle, move |core: &mut Core, now| core.update_to(now, to));
            match told {
                None => return,
                Some(Err(e)) => eprintln!("daimon-entry: the update waits: {e}"),
                Some(Ok(())) => {}
            }
            // At rest it is asked at once: messages wait meanwhile.
            let until = Instant::now() + LOOK;
            while Instant::now() < until {
                std::thread::sleep(REST);
                if !waits {
                    continue;
                }
                match call(handle, |core, _| core.resting()) {
                    None => return,
                    Some(None) => {}
                    Some(Some(moment)) => {
                        self.cross(handle, moment);
                        break;
                    }
                }
            }
        }
    }

    /// The release to leave for, unless it was already seen that it cannot
    /// start here.
    fn look(&self, handle: &HostHandle) -> Option<String> {
        let list = self.lists.refresh(&self.release).err();
        self.seen().list = list;
        let (current, asked) = match crossing::asked(&self.release) {
            Ok((name, _)) if name == self.release.name => {
                let mut seen = self.seen();
                (seen.behind, seen.why) = (None, None);
                if self.file.read().is_some() {
                    self.file.clear();
                }
                return None;
            }
            Ok(asked) => asked,
            Err(e) => {
                self.seen().stays(e);
                return None;
            }
        };
        if self.seen().behind.as_ref().is_none_or(|b| b.0 != current) {
            self.seen().behind = Some((current.clone(), Timestamp::now()));
        }
        if !self.release.follows {
            return None;
        }
        // From here on this process may end in any way, and the next start
        // is the other release's: it is written down first who was here.
        let (stage, why) = match self.file.read().filter(|r| r.asked == asked) {
            Some(r) if r.from == self.release.name => (r.stage, r.why),
            _ => {
                let leaving = Record::leaving(&self.release.name, &current, &asked);
                if let Err(e) = self.file.write(&leaving) {
                    self.seen().stays(e);
                    return None;
                }
                (leaving.stage, leaving.why)
            }
        };
        if stage == Stage::Leaving {
            self.seen().why = None;
            return Some(current);
        }
        self.tell(handle, &current, &asked, &why);
        self.seen().stays(format!("{why}. {NOT_AGAIN}"));
        None
    }

    /// Every session is at rest: the other release says whether it can start
    /// here, with all of them still up. Then they leave; or it stays, and the
    /// question is not made again until `current` is named anew.
    fn cross(&self, handle: &HostHandle, moment: u64) {
        let Ok((current, asked)) = crossing::asked(&self.release) else {
            return;
        };
        let rests = || call(handle, |core, _| core.resting()).flatten() == Some(moment);
        match self.ask(&current, &rests) {
            Said::CanStart => {
                // Another `current` by now is asked for itself.
                let to = current.clone();
                let left = call(handle, move |core, now| {
                    let same = core.crossing().is_some_and(|c| c.to == to);
                    if same {
                        core.leave(now, moment)
                    } else {
                        Ok(false)
                    }
                });
                if let Some(Err(e)) = left {
                    eprintln!("daimon-entry: the update waits: {e}");
                }
            }
            Said::Withdrawn => {}
            Said::Cannot(why) => {
                eprintln!("daimon-entry: staying on {}: {why}", self.release.name);
                let back = Record {
                    stage: Stage::Back,
                    why,
                    ..Record::leaving(&self.release.name, &current, &asked)
                };
                if let Err(e) = self.file.write(&back) {
                    eprintln!("daimon-entry: {e}");
                }
            }
        }
    }

    /// A person is told once of each time that it was asked.
    fn tell(&self, handle: &HostHandle, to: &str, asked: &str, why: &str) {
        let (home, asked) = (self.home.clone(), asked.to_string());
        let text = format!(
            "The update to {to} did not reach this topic, which goes on with {}. {why}. {NOT_AGAIN}",
            self.release.name
        );
        call(handle, move |core, now| {
            let told = core.told_state(TOLD).map(|t| t.as_deref() == Some(&asked));
            let done = told.and_then(|told| {
                if told {
                    return Ok(());
                }
                core.notify_state(now, home, text, (TOLD, &asked))
            });
            if let Err(e) = done {
                eprintln!("daimon-entry: {e}");
            }
        });
    }

    fn seen(&self) -> std::sync::MutexGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The first phase of the other release's own start (`daimon-entry
    /// check`), for this topic, while `rests`.
    fn ask(&self, name: &str, rests: &dyn Fn() -> bool) -> Said {
        let program = self.release.of_name(name).join("bin/daimon-entry");
        let failed = |e: std::io::Error| Said::Cannot(format!("{name} cannot be asked: {e}"));
        // Where it copies the stores: gone after it, however it ends.
        let copies = match rollback::private_dir() {
            Ok(dir) => start::Private(dir),
            Err(e) => return Said::Cannot(format!("{name} cannot be asked: {e}")),
        };
        let child = Command::new(&program)
            .env("TMPDIR", &copies.0)
            .arg("check")
            .arg(&self.config)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn();
        let mut child = match child {
            Ok(child) => child,
            Err(e) => return failed(e),
        };
        let until = Instant::now() + CHECK;
        let ended = loop {
            match child.try_wait() {
                Ok(Some(_)) => break None,
                Ok(None) if !rests() => break Some(Said::Withdrawn),
                Ok(None) if Instant::now() < until => std::thread::sleep(REST / 4),
                Ok(None) => {
                    let secs = CHECK.as_secs();
                    let why = format!("{name} did not say in {secs} s that it can start here");
                    break Some(Said::Cannot(why));
                }
                Err(e) => break Some(failed(e)),
            }
        };
        if let Some(said) = ended {
            // Its adapters' own checks with it.
            if let Some(group) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) {
                let _ = kill_process_group(group, Signal::KILL);
            }
            let _ = child.wait();
            return said;
        }
        let out = match child.wait_with_output() {
            Ok(out) => out,
            Err(e) => return failed(e),
        };
        let Ok(said) = serde_json::from_slice::<Value>(&out.stdout) else {
            let status = out.status;
            return Said::Cannot(format!(
                "{name} cannot say whether it starts here ({status})"
            ));
        };
        let problems = said["problems"].as_array().cloned().unwrap_or_default();
        let problems: Vec<&str> = problems.iter().filter_map(Value::as_str).collect();
        if out.status.success() && said["ok"] == true {
            Said::CanStart
        } else {
            Said::Cannot(format!("{name} cannot start here: {}", problems.join("; ")))
        }
    }

    /// In the host's thread, once every session has left at rest: true when
    /// the process may end: what `current` names is still what was asked.
    pub fn may_leave(&self, host: &mut Host) -> bool {
        let to = host.core.crossing().map(|c| c.to);
        let now = crossing::asked(&self.release).ok();
        let record = self.file.read();
        let same = now.is_some_and(|(current, asked)| {
            to.as_ref() == Some(&current)
                && record.is_some_and(|r| r.asked == asked && r.stage == Stage::Leaving)
        });
        if !same {
            let now = host.now();
            if let Err(e) = host.core.update_to(now, None) {
                eprintln!("daimon-entry: {e}");
            }
        }
        same
    }

    /// `GET /v1/release`.
    pub fn status(&self, handle: &HostHandle) -> Option<Value> {
        let crossing = call(handle, |core, _| core.crossing())?;
        let current = self.release.current();
        let seen = self.seen();
        let behind = seen.behind.as_ref().map(|b| b.1);
        let behind = behind.filter(|_| current.as_ref() != Ok(&self.release.name));
        let (why, why_since) = if current.as_ref() == Ok(&self.release.name) {
            None
        } else if !self.release.follows {
            let why = "its unit names a release, not `current`: it never follows";
            Some((why.to_string(), behind))
        } else if let Some((why, since)) = &seen.why {
            Some((why.clone(), Some(*since)))
        } else {
            crossing.and_then(|c| Some((c.why?, c.why_since)))
        }
        .unzip();
        Some(json!({
            "release": self.release.name,
            "current": current.unwrap_or_else(|e| e),
            "follows": self.release.follows,
            "why": why,
            "why_since": why_since.flatten(),
            "since": behind,
            "mcp_servers": seen.list,
        }))
    }
}

#[cfg(test)]
#[path = "../tests/unit/release.rs"]
mod tests;
