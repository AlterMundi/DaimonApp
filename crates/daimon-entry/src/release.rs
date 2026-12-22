//! One update for every topic: the release that `current` names. A release is
//! a directory `ROOT/NAME` with this binary in `bin/`; `ROOT/current` links to
//! the one in use. An entry started as `ROOT/current/bin/daimon-entry` runs
//! the release that `current` named then, whole: the paths of its
//! configuration and of the harnesses' MCP server lists that go through
//! `ROOT/current/` are resolved to that release, so the version before and
//! the one after never share a file while both run. From then on it looks at
//! `current`: when it names another release, that release first checks this
//! topic's configuration (`daimon-entry check`), and then this process leaves
//! at rest ([`Core::update_to`]) with status [`CROSSED`], and its service
//! manager starts the other one. Going back is the same act.
//!
//! What a topic runs, and why it has not crossed, is `GET /v1/release`.

use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use daimon_core::Core;
use daimon_core::host::{Host, HostHandle};
use serde_json::{Value, json};

use crate::{AdapterFile, Config, EntryLauncher, body, call, media, operator, role, rollback};

/// The exit status of an entry that left for the current release: a failure
/// for the service manager, which starts it again (`Restart=on-failure`).
pub(crate) const CROSSED: i32 = 75;
/// How often `current` is looked at.
const LOOK: Duration = Duration::from_secs(2);
/// How long the other release has to check this topic, and how long until a
/// check that failed is made again.
const CHECK: Duration = Duration::from_secs(120);
const AGAIN: Duration = Duration::from_secs(60);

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

    /// The release `current` names now.
    fn current(&self) -> Result<String, String> {
        let link = self.root.join("current");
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
    fn missing(&self, value: &Value, found: &mut Vec<String>) {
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

fn resolved(path: &Path, release: Option<&Release>) -> Result<Value, String> {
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
    /// Puts each list that `adapters` name in `dir`, and names the copy there
    /// instead. The owner's file stays the source ([`Lists::refresh`]).
    fn copy<'a>(
        release: &Release,
        dir: &Path,
        adapters: impl Iterator<Item = (&'a String, &'a mut AdapterFile)>,
    ) -> Result<Self, String> {
        let mut lists = Self::default();
        for (harness, adapter) in adapters {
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

/// Resolves the MCP server lists of a configuration into `dir`.
pub(crate) fn lists(config: &mut Config, release: &Release, dir: &Path) -> Result<Lists, String> {
    let home = config.conversation.harness.clone();
    let all = std::iter::once((&home, &mut config.adapter)).chain(config.adapters.iter_mut());
    Lists::copy(release, dir, all)
}

/// `daimon-entry check <config.json>`: whether this release can serve this
/// topic as it is configured now, its store included. The running entry is
/// not touched, and nothing of the topic is written. Prints
/// `{"ok", "release", "problems"}`; exit status 0 when it can.
pub(crate) fn check_cli(args: &[String]) -> i32 {
    let Some(path) = args.first() else {
        eprintln!("usage: daimon-entry check <config.json>");
        return 2;
    };
    let release = Release::here();
    let problems = check(Path::new(path), release.as_ref());
    let ok = problems.is_empty();
    println!(
        "{}",
        json!({ "ok": ok, "release": release.map(|r| r.name), "problems": problems })
    );
    i32::from(!ok)
}

fn check(path: &Path, release: Option<&Release>) -> Vec<String> {
    let mut config = match load(path, release) {
        Ok(config) => config,
        Err(e) => return vec![format!("bad config: {e}")],
    };
    let dir = match rollback::private_dir() {
        Ok(dir) => dir,
        Err(e) => return vec![e],
    };
    let mut problems = Vec::new();
    if let Some(release) = release {
        match lists(&mut config, release, &dir) {
            Ok(lists) => {
                let copies = lists.0.iter().map(|(_, copy)| copy.as_path());
                for file in std::iter::once(path).chain(copies) {
                    match resolved(file, Some(release)) {
                        Ok(v) => release.missing(&v, &mut problems),
                        Err(e) => problems.push(format!("{}: {e}", file.display())),
                    }
                }
            }
            Err(e) => problems.push(e),
        }
    }
    problems.dedup();
    let mut need = |found: Result<(), String>| problems.extend(found.err());
    match config.harness_adapters() {
        Ok(adapters) => {
            for adapter in adapters.values() {
                need(program(&adapter.program));
            }
            let launcher = EntryLauncher {
                adapters: adapters.clone(),
                state_dir: dir.clone(),
                attachments: config.attachments(),
            };
            need(launcher.check());
            // A new version may read a store the one before cannot.
            need(
                rollback::bound_harness(&config).and_then(|bound| match bound {
                    Some(h) if !adapters.contains_key(&h) => Err(format!(
                        "the conversation is on harness {h}, which has no adapter here"
                    )),
                    _ => Ok(()),
                }),
            );
        }
        Err(e) => need(Err(e)),
    }
    need(body::check(&config));
    need(operator::control_secret(&config).map(|_| ()));
    if let Some(file) = &config.relay_secret {
        need(media::secret(file).map(|_| ()));
    }
    if let Some(role) = &config.role {
        need(role::Role::duties(role).map(|_| ()));
    }
    if let Some(file) = &config.standing_identity {
        need(
            crate::identity::owned_file(file)
                .map(|_| ())
                .map_err(|e| format!("the standing identity {}: {e}", file.display())),
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
    problems
}

/// An adapter's program is there to run.
fn program(path: &Path) -> Result<(), String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.is_file() && meta.permissions().mode() & 0o111 != 0 {
        Ok(())
    } else {
        Err(format!("{}: not a program", path.display()))
    }
}

/// What `current` asks of this process, and what the last look found.
pub(crate) struct Follower {
    release: Release,
    config: PathBuf,
    lists: Lists,
    seen: Mutex<Seen>,
}

#[derive(Default)]
struct Seen {
    /// The release that checked this topic, and what it checked.
    checked: Option<(String, Vec<Vec<u8>>)>,
    /// Why it does not leave, where the core is not asked at all.
    refused: Option<(String, Instant)>,
    /// A list the owner edited that cannot be read.
    list: Option<String>,
}

impl Follower {
    pub fn new(release: Release, config: &Path, lists: Lists) -> Self {
        let config = config.canonicalize().unwrap_or_else(|_| config.into());
        Self {
            release,
            config,
            lists,
            seen: Mutex::default(),
        }
    }

    /// What the check is of, by content: the configuration and the lists.
    fn content(&self) -> Vec<Vec<u8>> {
        let sources = self.lists.0.iter().map(|(source, _)| source);
        std::iter::once(&self.config)
            .chain(sources)
            .map(|p| std::fs::read(p).unwrap_or_default())
            .collect()
    }

    /// Looks at `current` for as long as the host serves.
    pub fn run(self: &Arc<Self>, handle: &HostHandle) {
        loop {
            let to = self.look();
            let Some(told) = call(handle, move |core: &mut Core, now| core.update_to(now, to))
            else {
                return;
            };
            if let Err(e) = told {
                eprintln!("daimon-entry: the update waits: {e}");
            }
            std::thread::sleep(LOOK);
        }
    }

    /// The release to leave for, once it checked this topic.
    fn look(&self) -> Option<String> {
        let list = self.lists.refresh(&self.release).err();
        self.seen().list = list;
        let current = match self.release.current() {
            Ok(name) if name == self.release.name => {
                let mut seen = self.seen();
                (seen.checked, seen.refused) = (None, None);
                return None;
            }
            Ok(name) => name,
            Err(e) => {
                self.seen().refused = Some((e, Instant::now()));
                return None;
            }
        };
        if !self.release.follows {
            return None;
        }
        let of = (current.clone(), self.content());
        {
            let mut seen = self.seen();
            let same = seen.checked.as_ref() == Some(&of);
            match &seen.refused {
                None if same => return Some(current),
                Some((_, at)) if same && at.elapsed() < AGAIN => return None,
                _ => seen.checked = Some(of),
            }
        }
        let refused = self.ask(&current).err();
        if let Some(why) = &refused {
            eprintln!("daimon-entry: staying on {}: {why}", self.release.name);
        }
        let mut seen = self.seen();
        seen.refused = refused.map(|why| (why, Instant::now()));
        seen.refused.is_none().then_some(current)
    }

    fn seen(&self) -> std::sync::MutexGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The other release checks this topic's configuration as it is now.
    fn ask(&self, name: &str) -> Result<(), String> {
        let program = self.release.root.join(name).join("bin/daimon-entry");
        let failed = |e: std::io::Error| format!("{name} cannot be asked: {e}");
        let mut child = Command::new(&program)
            .arg("check")
            .arg(&self.config)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(failed)?;
        let until = Instant::now() + CHECK;
        while child.try_wait().map_err(failed)?.is_none() {
            if Instant::now() >= until {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{name} did not check this topic in time"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let out = child.wait_with_output().map_err(failed)?;
        let said: Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
        if out.status.success() && said["ok"] == true {
            return Ok(());
        }
        let problems = said["problems"].as_array().cloned().unwrap_or_default();
        let problems: Vec<&str> = problems.iter().filter_map(Value::as_str).collect();
        Err(if problems.is_empty() {
            format!("{name} did not check this topic ({})", out.status)
        } else {
            format!("{name} cannot serve this topic: {}", problems.join("; "))
        })
    }

    /// In the host's thread, once every session has left at rest: true when
    /// the process may end. What was checked must be what the next one reads:
    /// an edit since then, or another `current`, is checked first.
    pub fn may_leave(&self, host: &mut Host) -> bool {
        let to = host.core.crossing().map(|c| c.to);
        let same = to.is_some() && self.release.current().ok() == to && {
            let now = to.map(|to| (to, self.content()));
            self.seen().checked == now
        };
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
        let why = if current.as_ref() == Ok(&self.release.name) {
            None
        } else if !self.release.follows {
            Some("its unit names a release, not `current`: it never follows".to_string())
        } else {
            let refused = seen.refused.as_ref().map(|(why, _)| why.clone());
            refused.or_else(|| crossing.as_ref().and_then(|c| c.why.clone()))
        };
        Some(json!({
            "release": self.release.name,
            "current": current.unwrap_or_else(|e| e),
            "follows": self.release.follows,
            "why": why,
            "why_since": crossing.as_ref().and_then(|c| c.why_since),
            "since": crossing.as_ref().map(|c| c.since),
            "mcp_servers": seen.list,
        }))
    }
}

#[cfg(test)]
#[path = "../tests/unit/release.rs"]
mod tests;
