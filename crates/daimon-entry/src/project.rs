//! The projects of this host and their guides (#1914).
//!
//! One owner file for every entry of the host (`projects_registry`) names the
//! projects: id, aliases, repository, ref, a local git source and where the
//! dossiers live. It is read at each use, so a project is added with no
//! restart. What a project's guide is, the project declares in its own
//! repository, in the form of daimon-matrix's `project-contract.md`:
//! `AGENTS.md`, `NORTE.md` and the relative links of `NORTE.md`. A link's
//! `#section` is the governing block of a larger document, and the links
//! inside that block belong to the guide too. A map kept in another
//! repository is read from the project the owner names (`map_from`), at that
//! project's own commit: both commits travel and both are compared.
//!
//! All of it is text read from git objects at one commit. Nothing is checked
//! out and nothing of the project is loaded or run: no setting, hook, command,
//! server or script. A symbolic link is never followed. A fetch adds objects
//! to the local source and moves none of its refs or files.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::io::Read as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use daimon_core::project::{Guide, KnownProject, Look, Projects};
use serde::Deserialize;

const SCHEMA: &str = "daimon.projects/v1";
const MAP: &str = "NORTE.md";
const RULES: &str = "AGENTS.md";
/// The first line of a map nobody wrote yet (daimon-matrix).
const PLACEHOLDER: &str = "STATUS: TO BE COMPLETED";

/// The guide given to a session, and the most of one governing block in it.
const GUIDE_BYTES: usize = 48 * 1024;
const BLOCK_BYTES: usize = 24 * 1024;
/// The names, in it, of what it does not give.
const REST_BYTES: usize = 2_000;
/// What a subagent is given: a harness cuts a hook's text at 10,000
/// characters.
const BRIEF_BYTES: usize = 9_000;
/// The largest file read, the most a listed directory gives and the most
/// links followed.
const FILE_BYTES: u64 = 512 * 1024;
const DIRECTORY_FILES: usize = 200;
const LINKS: usize = 40;
/// The most git may write in one answer.
const OUTPUT_BYTES: u64 = 2 * 1024 * 1024;

/// All of one look, and its part that waits for the network.
const LOOK: Duration = Duration::from_secs(30);
const REMOTE: Duration = Duration::from_secs(20);
/// An origin that did not answer is not waited for again before this.
const UNREACHABLE: Duration = Duration::from_secs(60);

#[derive(Debug, Deserialize)]
struct Registry {
    schema: String,
    projects: Vec<Project>,
}

/// One project of the owner's list. Fields of a later release are ignored:
/// one file serves entries of several releases.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Project {
    /// Its id.
    pub id: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    /// Where its current revision is asked for (a URL, or a path).
    pub repository: String,
    /// The branch or full ref that is current.
    #[serde(rename = "ref")]
    pub reference: String,
    /// A local git repository that has or can take its objects.
    pub source: PathBuf,
    /// Paths compared for freshness beside the guide, never read or run (a
    /// check of the project's own, say).
    #[serde(default)]
    pub compare: Vec<String>,
    /// The project whose guide holds this one's map, where it is not in this
    /// repository. The owner's word, never a link found in a file, and one
    /// level only.
    #[serde(default)]
    pub map_from: Option<String>,
}

/// The registry of the owner's file.
#[derive(Debug)]
pub(crate) struct Source {
    file: PathBuf,
    /// The last revision each project's origin gave, and since when an
    /// origin does not answer.
    seen: Mutex<HashMap<String, Seen>>,
}

#[derive(Debug, Clone, Default)]
struct Seen {
    revision: Option<String>,
    failed: Option<(Instant, String)>,
}

impl Source {
    pub fn new(file: &Path) -> Self {
        Self {
            file: file.into(),
            seen: Mutex::default(),
        }
    }

    pub fn projects(&self) -> Result<Vec<Project>, String> {
        let text = crate::identity::owned_file(&self.file)?;
        let registry: Registry =
            serde_json::from_str(&text).map_err(|e| format!("it is not valid: {e}"))?;
        if registry.schema != SCHEMA {
            return Err(format!("its schema is not {SCHEMA}"));
        }
        let mut names = std::collections::HashSet::new();
        for p in &registry.projects {
            valid(p)?;
            for name in std::iter::once(&p.id).chain(&p.aliases) {
                if !names.insert(name.to_lowercase()) {
                    return Err(format!("{name} names two projects"));
                }
            }
        }
        for p in &registry.projects {
            let Some(from) = &p.map_from else { continue };
            let owner = registry.projects.iter().find(|o| o.id == *from);
            if owner.is_none_or(|o| o.id == p.id || o.map_from.is_some()) {
                return Err(format!(
                    "the map of {} is said to be in {from}, which is not another listed project with its own map",
                    p.id
                ));
            }
        }
        Ok(registry.projects)
    }

    /// A project's own files at the commit to read.
    fn read(&self, p: Project, until: Instant) -> Result<Reading, String> {
        let git = Git {
            source: p.source.clone(),
            until,
        };
        let (revision, unverified) = self.current(&p, &git)?;
        let declared =
            declared(&git, &p, &revision).map_err(|why| format!("revision {revision}: {why}"))?;
        Ok(Reading {
            project: p,
            git,
            revision,
            unverified,
            declared,
        })
    }

    fn seen(&self, id: &str) -> Seen {
        self.seen
            .lock()
            .ok()
            .and_then(|s| s.get(id).cloned())
            .unwrap_or_default()
    }

    fn see(&self, id: &str, f: impl FnOnce(&mut Seen)) {
        if let Ok(mut seen) = self.seen.lock() {
            f(seen.entry(id.to_string()).or_default());
        }
    }

    /// The commit to read, and why it may not be the current one.
    fn current(&self, p: &Project, git: &Git) -> Result<(String, Option<String>), String> {
        let seen = self.seen(&p.id);
        let failed = seen
            .failed
            .filter(|(at, _)| at.elapsed() < UNREACHABLE)
            .map(|(_, why)| why);
        let why = match failed {
            Some(why) => why,
            None => match git.origin(p) {
                Ok(commit) => {
                    self.see(&p.id, |s| {
                        *s = Seen {
                            revision: Some(commit.clone()),
                            failed: None,
                        };
                    });
                    return Ok((commit, None));
                }
                Err(why) => {
                    self.see(&p.id, |s| s.failed = Some((Instant::now(), why.clone())));
                    why
                }
            },
        };
        // The last one its origin gave here, else what the source had.
        let had = seen
            .revision
            .filter(|c| git.has(c))
            .or_else(|| git.local(p));
        had.map(|c| (c, Some(why.clone()))).ok_or(why)
    }
}

fn valid(p: &Project) -> Result<(), String> {
    let name = |n: &str| {
        !n.is_empty()
            && n.len() <= 64
            && n.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            && !n.starts_with(['-', '.'])
    };
    if !name(&p.id) {
        return Err(format!("{:?} is not a project id", p.id));
    }
    let spoken = |a: &String| !a.trim().is_empty() && !a.chars().any(char::is_control);
    if !p.aliases.iter().all(spoken) {
        return Err(format!("{} has an alias that is not a name", p.id));
    }
    let plain = |s: &str| {
        !s.is_empty()
            && !s.starts_with('-')
            && !s.chars().any(|c| c.is_whitespace() || c.is_control())
    };
    if !plain(&p.repository) || p.repository.contains("::") {
        return Err(format!("the repository of {} is not one", p.id));
    }
    if !plain(&p.reference) || p.reference.contains([':', '*', '^', '~', '?', '[', '\\']) {
        return Err(format!("the ref of {} is not one", p.id));
    }
    if !p.source.is_absolute() {
        return Err(format!("the source of {} is not an absolute path", p.id));
    }
    match p.compare.iter().find(|c| joined("", c).is_none()) {
        Some(c) => Err(format!("{} compares {c:?}, outside its repository", p.id)),
        None => Ok(()),
    }
}

impl Projects for Source {
    fn known(&self) -> Result<Vec<KnownProject>, String> {
        let all = self.projects()?;
        Ok(all
            .into_iter()
            .map(|p| KnownProject {
                id: p.id,
                aliases: p.aliases,
            })
            .collect())
    }

    fn look(&self, project: &str, since: &[String]) -> Look {
        let all = match self.projects() {
            Ok(all) => all,
            Err(e) => return Look::unverified(format!("the project registry cannot be read: {e}")),
        };
        let named = |id: &str| all.iter().find(|p| p.id == id).cloned();
        let Some(p) = named(project) else {
            return Look::unverified(format!("the project registry has no {project} any more"));
        };
        let until = Instant::now() + LOOK;
        let owner = p.map_from.as_deref().and_then(named);
        let mut own = match self.read(p, until) {
            Ok(own) => own,
            Err(why) => return Look::unverified(why),
        };
        let mut unverified: Vec<String> = own.unverified.take().into_iter().collect();
        // Its own files and, for a map kept elsewhere, the owner's guide.
        let map = owner.and_then(|o| {
            let id = o.id.clone();
            match self.read(o, until) {
                Ok(mut map) => {
                    let why = map.unverified.take();
                    unverified.extend(why.map(|why| format!("the map in {id}: {why}")));
                    Some(map)
                }
                Err(why) => {
                    unverified.push(format!("the map in {id} could not be read: {why}"));
                    None
                }
            }
        });
        let revision = both(&own.revision, map.as_ref());
        let changed = since
            .iter()
            .filter_map(|r| Some((r.clone(), changed(r, &own, map.as_ref())?)))
            .collect();
        Look {
            guide: Some(composed(revision, own, map, changed)),
            unverified: (!unverified.is_empty()).then(|| unverified.join("; ")),
        }
    }
}

/// One repository of a guide, read at a commit.
struct Reading {
    project: Project,
    git: Git,
    revision: String,
    unverified: Option<String>,
    declared: Declared,
}

/// The revision of a guide: its commit and, where the map is in another
/// project, that project and its commit.
fn both(own: &str, map: Option<&Reading>) -> String {
    map.map_or_else(
        || own.to_string(),
        |m| format!("{own}+{}@{}", m.project.id, m.revision),
    )
}

/// What changed in the guide since an earlier revision of it. `None`: it
/// cannot be compared, which is told.
fn changed(since: &str, own: &Reading, map: Option<&Reading>) -> Option<Vec<String>> {
    let one = |r: &Reading, before: &str| {
        if r.revision == before {
            return Some(Vec::new());
        }
        let before = declared(&r.git, &r.project, before).ok()?;
        let files = differ(&before.compared, &r.declared.compared);
        let unseen = files.is_empty() && (before.partial || r.declared.partial);
        (!unseen).then_some(files)
    };
    let (before, map_before) = match since.split_once('+') {
        Some((own, map)) => (own, map.rsplit_once('@')),
        None => (since, None),
    };
    let mut files = one(own, before)?;
    match (map, map_before) {
        (None, None) => {}
        (Some(m), Some((id, at))) if m.project.id == id => {
            files.extend(one(m, at)?.iter().map(|f| format!("{id}: {f}")));
        }
        _ => return None,
    }
    Some(files)
}

/// Git over the local source, within the look's time.
struct Git {
    source: PathBuf,
    until: Instant,
}

/// One path in a commit.
#[derive(Debug, Clone)]
struct Entry {
    mode: String,
    oid: String,
    size: u64,
    path: String,
}

impl Git {
    fn run(&self, args: &[&str], within: Duration) -> Result<Vec<u8>, String> {
        let until = self.until.min(Instant::now() + within);
        let mut cmd = Command::new("git");
        // Its environment is ours alone: neither a variable of the service
        // nor a hook of the source changes what is read.
        cmd.env_clear();
        for key in ["HOME", "PATH", "SSH_AUTH_SOCK", "XDG_CONFIG_HOME"] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        cmd.envs([
            ("LC_ALL", "C"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_OPTIONAL_LOCKS", "0"),
            ("GIT_NO_LAZY_FETCH", "1"),
            ("GIT_NO_REPLACE_OBJECTS", "1"),
            ("GIT_LITERAL_PATHSPECS", "1"),
            ("GIT_ALLOW_PROTOCOL", "https:ssh:file"),
            ("GIT_SSH_COMMAND", "ssh -oBatchMode=yes"),
        ])
        .arg("-C")
        .arg(&self.source)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
        ])
        .args(["-c", "gc.auto=0", "-c", "maintenance.auto=false"])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Its helpers end with it.
        .process_group(0);
        let mut child = cmd.spawn().map_err(|e| format!("git did not start: {e}"))?;
        let read = |pipe: Option<Box<dyn std::io::Read + Send>>| {
            std::thread::spawn(move || {
                let mut out = Vec::new();
                if let Some(pipe) = pipe {
                    let _ = pipe.take(OUTPUT_BYTES + 1).read_to_end(&mut out);
                }
                out
            })
        };
        let out = read(child.stdout.take().map(|p| Box::new(p) as _));
        let err = read(child.stderr.take().map(|p| Box::new(p) as _));
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                _ => {
                    if let Some(group) = i32::try_from(child.id())
                        .ok()
                        .and_then(rustix::process::Pid::from_raw)
                    {
                        let _ = rustix::process::kill_process_group(
                            group,
                            rustix::process::Signal::KILL,
                        );
                    }
                    let _ = child.wait();
                    break None;
                }
            }
        };
        let (out, err) = (
            out.join().unwrap_or_default(),
            err.join().unwrap_or_default(),
        );
        let Some(status) = status else {
            return Err(format!("git {} did not end in time", args[0]));
        };
        if !status.success() {
            let text = String::from_utf8_lossy(&err);
            let line = text.lines().next().unwrap_or("no reason given");
            return Err(format!("git {} failed: {}", args[0], cut(line, 200)));
        }
        if out.len() as u64 > OUTPUT_BYTES {
            return Err(format!("git {} answered too much", args[0]));
        }
        Ok(out)
    }

    fn text(&self, args: &[&str]) -> Result<String, String> {
        let out = self.run(args, LOOK)?;
        String::from_utf8(out).map_err(|_| "git answered no text".into())
    }

    fn has(&self, commit: &str) -> bool {
        let of = format!("{commit}^{{commit}}");
        hash(commit) && self.run(&["cat-file", "-e", &of], LOOK).is_ok()
    }

    /// The commit the origin's ref is at, with its objects here.
    fn origin(&self, p: &Project) -> Result<String, String> {
        let (reference, repository) = (full(&p.reference), p.repository.as_str());
        let out = self.run(
            &["ls-remote", "--exit-code", "--", repository, &reference],
            REMOTE,
        )?;
        let out = String::from_utf8_lossy(&out);
        let commit = out
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .find(|(_, name)| *name == reference)
            .map(|(commit, _)| commit.to_string())
            .filter(|c| hash(c))
            .ok_or_else(|| format!("its origin has no {reference}"))?;
        if !self.has(&commit) {
            self.run(
                &[
                    "fetch",
                    "--quiet",
                    "--no-tags",
                    "--no-write-fetch-head",
                    "--no-recurse-submodules",
                    "--refmap=",
                    "--",
                    repository,
                    &reference,
                ],
                REMOTE,
            )?;
        }
        if self.has(&commit) {
            Ok(commit)
        } else {
            Err(format!("revision {commit} did not arrive"))
        }
    }

    /// The ref as this source last had it.
    fn local(&self, p: &Project) -> Option<String> {
        let branch = p.reference.strip_prefix("refs/heads/");
        let branch = branch.unwrap_or(&p.reference);
        [format!("refs/remotes/origin/{branch}"), full(&p.reference)]
            .iter()
            .find_map(|r| {
                let of = format!("{r}^{{commit}}");
                let out = self.text(&["rev-parse", "--verify", "--quiet", "--end-of-options", &of]);
                out.ok().map(|o| o.trim().to_string()).filter(|c| hash(c))
            })
    }

    fn list(&self, commit: &str, path: &str, below: bool) -> Result<Vec<Entry>, String> {
        let mut args = vec!["ls-tree", "-z", "-l"];
        if below {
            args.push("-r");
        }
        args.extend(["--full-tree", commit, "--", path]);
        let out = self.run(&args, LOOK)?;
        Ok(out
            .split(|b| *b == 0)
            .filter_map(|row| {
                // A name that is not text is still compared.
                let row = String::from_utf8_lossy(row);
                let (meta, path) = row.split_once('\t')?;
                let mut meta = meta.split_whitespace();
                let (mode, _, oid) = (meta.next()?, meta.next()?, meta.next()?);
                Some(Entry {
                    mode: mode.into(),
                    oid: oid.into(),
                    size: meta.next().and_then(|s| s.parse().ok()).unwrap_or(0),
                    path: path.into(),
                })
            })
            .collect())
    }

    fn entry(&self, commit: &str, path: &str) -> Result<Option<Entry>, String> {
        let all = self.list(commit, path, false)?;
        Ok(all.into_iter().find(|e| e.path == path))
    }

    /// A file's text; an error says why it is not given.
    fn read(&self, e: &Entry) -> Result<String, String> {
        match e.mode.as_str() {
            "100644" | "100755" => {}
            "120000" => return Err("is a symbolic link, which is not followed".into()),
            _ => return Err("is not a file".into()),
        }
        if e.size > FILE_BYTES {
            return Err(format!("has {} bytes, too many to read", e.size));
        }
        let body = self.run(&["cat-file", "blob", &e.oid], LOOK)?;
        match String::from_utf8(body) {
            Ok(text) if !text.contains('\0') => Ok(text),
            _ => Err("is not text".into()),
        }
    }
}

fn hash(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn full(reference: &str) -> String {
    if reference.starts_with("refs/") {
        reference.to_string()
    } else {
        format!("refs/heads/{reference}")
    }
}

/// What a project declares as its guide at one commit.
#[derive(Debug, Default)]
struct Declared {
    /// What is given, most binding first: the path, its section if one is
    /// named, and the text.
    parts: Vec<Part>,
    /// Paths that belong to the guide and are only named.
    named: Vec<String>,
    gaps: Vec<String>,
    /// Every path of it, with what git has there.
    compared: BTreeMap<String, String>,
    /// A document has more links than are read: what the others name could
    /// change unseen, so nothing says that this guide did not.
    partial: bool,
}

#[derive(Debug)]
struct Part {
    path: String,
    section: Option<String>,
    text: String,
    governs: bool,
    /// It is a NORTE.md.
    map: bool,
}

/// Reads the guide at a commit. An error is git's: a guide with holes is not
/// one, its gaps say them.
fn declared(git: &Git, p: &Project, commit: &str) -> Result<Declared, String> {
    if !git.has(commit) {
        return Err("it is not in the local source".into());
    }
    let mut d = Declared::default();
    let mut map = None;
    for (path, missing) in [
        (MAP, "it has no NORTE.md, so its direction is not stated"),
        (RULES, "it has no AGENTS.md"),
    ] {
        let Some(e) = git.entry(commit, path)? else {
            d.gaps.push(missing.into());
            continue;
        };
        d.compared.insert(path.into(), e.oid.clone());
        match git.read(&e) {
            Ok(text) => {
                if path == MAP {
                    if unwritten(&text) {
                        d.gaps.push(
                            "its NORTE.md is still to be completed, so its direction is not stated"
                                .into(),
                        );
                    }
                    map = Some(text.clone());
                }
                d.parts.push(Part {
                    path: path.into(),
                    section: None,
                    text,
                    governs: true,
                    map: false,
                });
            }
            Err(why) => d.gaps.push(format!("its {path} {why}")),
        }
    }
    if let Some(url) = elsewhere(map.as_deref().unwrap_or_default())
        && p.map_from.is_none()
    {
        d.gaps.push(format!(
            "its NORTE.md points to {url}, outside the repository, which is not read: the owner's list can name the project that has the map (`map_from`)"
        ));
    }
    let mut inner = Vec::new();
    for (path, section) in read_links(&mut d, MAP, map.as_deref().unwrap_or_default()) {
        let Some(path) = path else {
            d.gaps
                .push("NORTE.md names a path outside the repository, which is not read".into());
            continue;
        };
        if section.is_none() && d.compared.contains_key(&path) {
            continue;
        }
        take(git, commit, &mut d, &path, section.as_deref(), &mut inner)?;
    }
    // What the governing block names belongs to the guide: compared, and
    // named with the way to read it.
    for path in inner {
        if d.compared.contains_key(&path) {
            continue;
        }
        if let Some(e) = git.entry(commit, &path)? {
            compare(git, commit, &e, &mut d.compared)?;
            d.named.push(path);
        }
    }
    for path in p.compare.iter().filter_map(|c| joined("", c)) {
        if let Some(e) = git.entry(commit, &path)? {
            compare(git, commit, &e, &mut d.compared)?;
        }
    }
    Ok(d)
}

/// One link of the map: a file, its section, or the files of a directory.
fn take(
    git: &Git,
    commit: &str,
    d: &mut Declared,
    path: &str,
    section: Option<&str>,
    inner: &mut Vec<String>,
) -> Result<(), String> {
    let Some(e) = git.entry(commit, path)? else {
        d.gaps.push(format!(
            "NORTE.md names {path}, which is not at this revision"
        ));
        return Ok(());
    };
    compare(git, commit, &e, &mut d.compared)?;
    if e.mode == "040000" {
        let (files, more) = files(git, commit, path)?;
        if more > 0 {
            d.gaps.push(format!(
                "{path}/ has {more} files beyond the first {DIRECTORY_FILES}, which are not read"
            ));
        }
        for f in files {
            match git.read(&f) {
                Ok(text) => d.parts.push(Part {
                    path: f.path,
                    section: None,
                    text,
                    governs: false,
                    map: false,
                }),
                Err(_) => d.named.push(f.path),
            }
        }
        return Ok(());
    }
    let text = match git.read(&e) {
        Ok(text) => text,
        Err(why) => {
            d.gaps.push(format!("NORTE.md names {path}, which {why}"));
            return Ok(());
        }
    };
    let (part, governs) = match section {
        None => (text, false),
        Some(anchor) => {
            if let Some(block) = block(&text, anchor) {
                let of = read_links(d, path, &block);
                inner.extend(of.into_iter().filter_map(|(path, _)| path));
                (block, true)
            } else {
                d.gaps.push(format!(
                    "NORTE.md names the section #{anchor} of {path}, which has no one section of that name"
                ));
                (text, true)
            }
        }
    };
    d.parts.push(Part {
        path: path.into(),
        section: section.map(str::to_string),
        text: part,
        governs,
        map: false,
    });
    Ok(())
}

/// A path as it is compared: a directory by each of its files.
fn compare(
    git: &Git,
    commit: &str,
    e: &Entry,
    to: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    if e.mode == "040000" {
        let (files, more) = files(git, commit, &e.path)?;
        for f in files {
            to.insert(f.path, f.oid);
        }
        // Too many to name each: the directory's own tree says whether any
        // of them changed.
        if more > 0 {
            to.insert(format!("{}/", e.path), e.oid.clone());
        }
    } else {
        to.insert(e.path.clone(), e.oid.clone());
    }
    Ok(())
}

/// The first files under a directory, and how many more there are.
fn files(git: &Git, commit: &str, directory: &str) -> Result<(Vec<Entry>, usize), String> {
    let mut all = git.list(commit, &format!("{directory}/"), true)?;
    let more = all.len().saturating_sub(DIRECTORY_FILES);
    all.truncate(DIRECTORY_FILES);
    Ok((all, more))
}

fn differ(before: &BTreeMap<String, String>, now: &BTreeMap<String, String>) -> Vec<String> {
    let mut paths: Vec<String> = before
        .iter()
        .filter(|(path, oid)| now.get(*path) != Some(oid))
        .map(|(path, _)| path.clone())
        .chain(now.keys().filter(|p| !before.contains_key(*p)).cloned())
        .collect();
    paths.sort();
    paths
}

/// Whether nobody wrote the map yet, by daimon-matrix's rule.
fn unwritten(map: &str) -> bool {
    map.lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .is_none_or(|l| l.starts_with(PLACEHOLDER))
}

/// The first links of a document of the guide. The rest is told as a gap.
fn read_links(
    d: &mut Declared,
    document: &str,
    text: &str,
) -> Vec<(Option<String>, Option<String>)> {
    let mut all = links(document, text);
    if all.len() > LINKS {
        d.partial = true;
        d.gaps.push(format!(
            "{document} has {} links: those after the first {LINKS} are not read",
            all.len()
        ));
        all.truncate(LINKS);
    }
    all
}

/// The relative links of a document, each once: the path from the root of
/// the repository (`None`: outside it) and its section.
fn links(document: &str, text: &str) -> Vec<(Option<String>, Option<String>)> {
    let base = document.rsplit_once('/').map_or("", |(dir, _)| dir);
    let mut out = Vec::new();
    for rest in text.split("](").skip(1) {
        let Some(end) = rest.find([')', ' ', '\n']) else {
            continue;
        };
        let target = rest[..end].trim_matches(['<', '>']);
        let (path, section) = match target.split_once('#') {
            Some((path, section)) => (path, Some(section.to_string()).filter(|s| !s.is_empty())),
            None => (target, None),
        };
        // Another scheme, or a place in this same document.
        if path.is_empty() || path.contains(':') || path.starts_with("//") {
            continue;
        }
        let one = (joined(base, &path.replace("%20", " ")), section);
        if !out.contains(&one) {
            out.push(one);
        }
    }
    out
}

/// The document in another repository a map points to, if it does.
fn elsewhere(map: &str) -> Option<&str> {
    map.split("](").skip(1).find_map(|rest| {
        let url = &rest[..rest.find([')', ' ', '\n'])?];
        let page = url.split('#').next()?;
        let document = page.strip_prefix("https://")?.rsplit_once('.')?.1;
        document.eq_ignore_ascii_case("md").then_some(url)
    })
}

/// A relative path from a directory of the repository; `None` outside it.
fn joined(base: &str, path: &str) -> Option<String> {
    if path.starts_with('/') || path.chars().any(char::is_control) {
        return None;
    }
    let mut parts: Vec<&str> = base.split('/').filter(|p| !p.is_empty()).collect();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            // Never git's own.
            p if p.eq_ignore_ascii_case(".git") => return None,
            p => parts.push(p),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// The one section of a document with this anchor: its heading to the next
/// of its level or above.
fn block(text: &str, anchor: &str) -> Option<String> {
    let mut fenced = false;
    let headings: Vec<(usize, usize, String)> = text
        .lines()
        .enumerate()
        .filter_map(|(n, l)| {
            if l.trim_start().starts_with("```") {
                fenced = !fenced;
            }
            let level = l.bytes().take_while(|b| *b == b'#').count();
            let title = l.get(level..)?.strip_prefix(' ')?;
            (!fenced && (1..=6).contains(&level)).then(|| (n, level, slug(title)))
        })
        .collect();
    let mut of = headings.iter().filter(|(_, _, s)| s == anchor);
    let (at, level, _) = of.next()?;
    if of.next().is_some() {
        return None;
    }
    let end = headings
        .iter()
        .find(|(n, l, _)| n > at && l <= level)
        .map_or(usize::MAX, |(n, _, _)| *n);
    let lines: Vec<&str> = text
        .lines()
        .skip(*at)
        .take(end.saturating_sub(*at))
        .collect();
    Some(lines.join("\n"))
}

/// A heading's anchor, as the forge makes it.
fn slug(title: &str) -> String {
    title
        .trim()
        .to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            c if c.is_alphanumeric() || matches!(c, '-' | '_') => Some(c),
            _ => None,
        })
        .collect()
}

/// The guide as a session is given it: the governing parts first, then what
/// fits whole; what does not is named with the way to read it.
fn composed(
    revision: String,
    own: Reading,
    map: Option<Reading>,
    changed: BTreeMap<String, Vec<String>>,
) -> Guide {
    let mut head = String::new();
    let (mut parts, mut others, mut gaps) = (Vec::new(), Vec::new(), Vec::new());
    for (n, r) in std::iter::once(own).chain(map).enumerate() {
        let p = &r.project;
        let opening = if n == 0 {
            format!("Guide of {}", p.id)
        } else {
            format!("\nIts map is in {}", p.id)
        };
        let _ = write!(
            head,
            "{opening} ({}, {}), every file read at commit {rev}. Any file of it at that commit: git -C {} show {rev}:PATH",
            p.repository,
            p.reference,
            r.git.source.display(),
            rev = r.revision,
        );
        // The files of the other project are told apart by its name.
        let of = |path: String| {
            if n == 0 {
                path
            } else {
                format!("{}: {path}", p.id)
            }
        };
        parts.extend(r.declared.parts.into_iter().map(|one| Part {
            map: one.path == MAP,
            path: of(one.path),
            ..one
        }));
        others.extend(r.declared.named.into_iter().map(of));
        gaps.extend(r.declared.gaps.into_iter().map(of));
    }
    let mut text = head.clone();
    let mut left = Vec::new();
    parts.sort_by_key(|p: &Part| !p.governs);
    for part in &parts {
        let title = part.title();
        let room = GUIDE_BYTES.saturating_sub(text.len() + title.len() + 200 + REST_BYTES);
        if part.text.len() <= room && (!part.governs || part.text.len() <= BLOCK_BYTES) {
            let _ = write!(text, "\n\n===== {title} =====\n{}", part.text.trim_end());
            if let Some(section) = &part.section {
                left.push(format!("{} (beyond #{section})", part.path));
            }
        } else if part.governs && room > 1_000 {
            let kept = cut(&part.text, room.min(BLOCK_BYTES));
            let _ = write!(
                text,
                "\n\n===== {title} (first {} of {} bytes: read the rest) =====\n{kept}",
                kept.len(),
                part.text.len()
            );
            left.push(part.path.clone());
        } else {
            left.push(part.path.clone());
        }
    }
    left.extend(others);
    left.dedup();
    if !left.is_empty() {
        let names = left.join(", ");
        let shown = cut(&names, REST_BYTES);
        let _ = write!(
            text,
            "\n\nAlso part of the guide, not given here for its size; read what the work touches: {shown}{}",
            if shown.len() < names.len() {
                " and more, which the files above link"
            } else {
                ""
            }
        );
    }
    let brief = brief(&head, &parts, &gaps);
    Guide {
        revision,
        text,
        brief,
        gaps,
        changed,
    }
}

impl Part {
    fn title(&self) -> String {
        match &self.section {
            Some(s) => format!("{}#{s}", self.path),
            None => self.path.clone(),
        }
    }
}

/// The guide for a subagent: the governing block of the map as far as it
/// fits, and what to read before the work.
fn brief(head: &str, parts: &[Part], gaps: &[String]) -> String {
    let mut out = format!("{head}\nRead before you work or judge, at that commit:");
    for part in parts {
        let line = format!(" {};", part.title());
        if out.len() + line.len() > BRIEF_BYTES / 3 {
            out.push_str(" and what those name.");
            break;
        }
        out.push_str(&line);
    }
    for gap in gaps {
        if out.len() + gap.len() < BRIEF_BYTES / 2 {
            let _ = write!(out, "\nGap: {gap}.");
        }
    }
    let block = parts
        .iter()
        .find(|p| p.section.is_some())
        .or_else(|| parts.iter().find(|p| p.map));
    if let Some(part) = block {
        let title = format!("\n\n===== {} =====\n", part.title());
        let room = BRIEF_BYTES.saturating_sub(out.len() + title.len() + 40);
        let kept = cut(&part.text, room);
        out.push_str(&title);
        out.push_str(kept);
        if kept.len() < part.text.len() {
            out.push_str("\n[cut here: read the rest]");
        }
    }
    out
}

/// The first bytes of a text, at a character's end.
fn cut(text: &str, most: usize) -> &str {
    if text.len() <= most {
        return text;
    }
    let mut end = most;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
#[path = "../tests/unit/project.rs"]
mod tests;
