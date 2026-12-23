//! The conversations of the projects, seen from outside the core (#1784).
//!
//! - **Files.** The core keeps each project's dossier and says when its files
//!   are behind; one writer here puts them where the owner's list says
//!   (`dossier`, a directory per project that several conversations share),
//!   or in the entry's own directory. `NAME.md` is the short form and
//!   `NAME.2026-12.md` the whole record of a month. Each is written whole and
//!   renamed into place, owner-only, and begins with a line that says whose
//!   it is: another's file is never written over.
//! - **The others.** The short forms other conversations keep in the same
//!   directory are read when somebody asks for them.
//! - **The operator.** `daimon-entry projects <config.json> here|own|renew
//!   [PROJECT]` (`POST /v1/projects`, with the control secret) says where a
//!   project is worked, as the `project_place` tool does.

use std::collections::BTreeMap;
use std::io::{ErrorKind, Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use daimon_core::contract::PlaceKind;
use daimon_core::dossier::{DossierFiles, Dossiers};
use daimon_core::host::HostHandle;
use daimon_core::ids::ConversationId;
use rustix::fs::OFlags;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::operator::{answer, ask, authorized, status_of};
use crate::project::Source;
use crate::{Config, call, http};

/// How the first line of each file begins.
const MARK: &str = "<!-- daimon-dossier/v1 ";
/// The most of another's short form that is read, and the most of them.
const READ_BYTES: u64 = 64 * 1024;
const OTHERS: usize = 16;
/// The most entries looked at in a directory others write.
const ENTRIES: usize = 2_000;
/// The most turns of one being at once.
const PARALLEL_MAX: usize = 8;
const PASS: Duration = Duration::from_secs(1);
const PATH: &str = "/v1/projects";

/// How requests about projects are worked.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProjectConversations {
    /// The most turns at once of the conversation and all its projects'
    /// together.
    #[serde(default = "parallel")]
    pub parallel: usize,
}

fn parallel() -> usize {
    3
}

/// Refuses the start with a setting that cannot work.
pub(crate) fn check(config: &Config) -> Result<(), String> {
    let Some(p) = &config.project_conversations else {
        return Ok(());
    };
    if config.projects_registry.is_none() {
        return Err("`project_conversations` needs `projects_registry`".into());
    }
    if !(1..=PARALLEL_MAX).contains(&p.parallel) {
        return Err(format!(
            "`project_conversations.parallel` is {}, not 1 to {PARALLEL_MAX}",
            p.parallel
        ));
    }
    Ok(())
}

/// Where the files of the dossiers are.
#[derive(Debug)]
pub(crate) struct Files {
    projects: Source,
    /// For a project whose list says no directory.
    own: PathBuf,
    conversation: String,
    name: String,
}

impl Files {
    pub fn of(config: &Config) -> Option<Self> {
        Some(Self {
            projects: config.project_source()?,
            own: config.dir.join("dossiers"),
            conversation: config.conversation.id.clone(),
            name: config.conversation.name.clone(),
        })
    }

    /// Writes what is due, until the host is gone.
    pub fn run(&self, handle: &HostHandle) {
        while let Some(due) = call(handle, |core, now| core.dossiers_due(now)) {
            for d in due {
                let result = self.write(&d);
                if let Err(e) = &result {
                    eprintln!(
                        "daimon-entry: the dossier of {} is not written: {e}",
                        d.project
                    );
                }
                let done = call(handle, move |core, now| {
                    core.dossier_written(now, &d.id, d.seq, result)
                });
                if let Some(Err(e)) = done {
                    eprintln!("daimon-entry: a written dossier is not recorded yet: {e}");
                }
            }
            std::thread::sleep(PASS);
        }
    }

    /// The directory the list gives a project's dossiers, if any.
    fn shared(&self, project: &str) -> Result<Option<(PathBuf, PathBuf)>, String> {
        let all = self.projects.projects();
        let all = all.map_err(|e| format!("the project registry cannot be read: {e}"))?;
        let p = all.into_iter().find(|p| p.id == project);
        let p = p.ok_or_else(|| format!("the project registry has no {project} any more"))?;
        Ok(p.dossier.map(|d| (d, p.source)))
    }

    fn write(&self, d: &DossierFiles) -> Result<(), String> {
        let directory = if let Some((directory, source)) = self.shared(&d.project)? {
            made(&directory)?;
            // Also through a link: the project's repository is not written.
            let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.into());
            if real(&directory).starts_with(real(&source)) {
                return Err(format!(
                    "{} is inside the project's source",
                    directory.display()
                ));
            }
            directory
        } else {
            made(&self.own)?;
            let directory = self.own.join(&d.project);
            made(&directory)?;
            directory
        };
        let stem = stem(&self.name, &self.conversation);
        // The record first: the short form points at it.
        for (month, text) in &d.months {
            self.put(&directory.join(format!("{stem}.{month}.md")), text)?;
        }
        self.put(&directory.join(format!("{stem}.md")), &d.current)
    }

    /// The first line of this conversation's files.
    fn mark(&self) -> String {
        let name = daimon_core::margin::name(&self.name).replace("--", "- -");
        format!("{MARK}{} {name} -->", self.conversation)
    }

    /// One file, whole or as it was.
    fn put(&self, path: &Path, text: &str) -> Result<(), String> {
        let failed = |e: std::io::Error| format!("{}: {e}", path.display());
        match std::fs::symlink_metadata(path) {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(failed(e)),
            Ok(_) => {
                let held = read(path, 4 * 1024).unwrap_or_default();
                if !matches!(marked(&held), Some((id, _)) if id == self.conversation) {
                    return Err(format!(
                        "{} is there already and is not this conversation's",
                        path.display()
                    ));
                }
            }
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let temporary = path.with_file_name(format!(".{name}.new"));
        let _ = std::fs::remove_file(&temporary);
        let done = (|| {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temporary)?;
            write!(file, "{}\n{text}", self.mark())?;
            file.sync_all()?;
            std::fs::rename(&temporary, path)
        })();
        if done.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        done.map_err(failed)
    }
}

impl Dossiers for Files {
    fn others(&self, project: &str) -> Result<Vec<(String, String)>, String> {
        let Some((directory, _)) = self.shared(project)? else {
            return Ok(Vec::new());
        };
        let failed = |e: std::io::Error| format!("{}: {e}", directory.display());
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(failed(e)),
        };
        // One of each conversation: the last it wrote, where it was renamed.
        let mut all: BTreeMap<String, (SystemTime, String, String)> = BTreeMap::new();
        for entry in entries.take(ENTRIES) {
            let entry = entry.map_err(failed)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            // The records by month have a second dot; a file being written
            // begins with one.
            let Some(stem) = name.strip_suffix(".md").filter(|s| !s.contains('.')) else {
                continue;
            };
            let Ok(text) = read(&entry.path(), READ_BYTES) else {
                continue;
            };
            let Some((id, title)) = marked(&text) else {
                continue;
            };
            if id == self.conversation {
                continue;
            }
            let at = entry
                .metadata()
                .and_then(|m| m.modified())
                .map_err(failed)?;
            if all.get(id).is_some_and(|(before, ..)| *before >= at) {
                continue;
            }
            let title = if title.is_empty() { stem } else { title };
            let body = text.split_once('\n').map_or("", |(_, b)| b);
            all.insert(id.into(), (at, title.into(), body.into()));
        }
        let all = all.into_values().take(OTHERS);
        Ok(all.map(|(_, name, text)| (name, text)).collect())
    }
}

/// The name of a conversation's files.
fn stem(name: &str, conversation: &str) -> String {
    let plain = |text: &str| -> String {
        let kept = text
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '-' });
        let kept: String = kept.take(60).collect();
        kept.trim_matches('-').to_string()
    };
    let of = plain(name);
    if of.is_empty() {
        plain(conversation)
    } else {
        of
    }
}

/// Whose a file is: the conversation and its name.
fn marked(text: &str) -> Option<(&str, &str)> {
    let line = text.lines().next()?;
    let whose = line.strip_prefix(MARK)?.strip_suffix(" -->")?;
    Some(whose.split_once(' ').unwrap_or((whose, "")))
}

/// A regular file only its owner can write, of this user, and no link: at
/// most `most` bytes of it.
fn read(path: &Path, most: u64) -> Result<String, String> {
    let failed = |e: std::io::Error| format!("{}: {e}", path.display());
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits().cast_signed())
        .open(path)
        .map_err(failed)?;
    let meta = file.metadata().map_err(failed)?;
    if !meta.is_file()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o022 != 0
    {
        return Err(format!(
            "{}: not a regular file that only its owner can write",
            path.display()
        ));
    }
    let mut body = Vec::new();
    file.take(most).read_to_end(&mut body).map_err(failed)?;
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// A directory, made owner-only when its parent is there.
fn made(directory: &Path) -> Result<(), String> {
    match std::fs::DirBuilder::new().mode(0o700).create(directory) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists && directory.is_dir() => Ok(()),
        done => done.map_err(|e| format!("{}: {e}", directory.display())),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Placed {
    place: PlaceKind,
    #[serde(default)]
    project: Option<String>,
}

/// The operator's control of the projects' conversations; `None`: another
/// request.
pub(crate) fn serve(
    handle: &HostHandle,
    conversation: &str,
    secret: Option<&str>,
    req: &http::Request,
) -> Option<(u16, String)> {
    if (req.method.as_str(), req.path.as_str()) != ("POST", PATH) {
        return None;
    }
    let Some(secret) = secret else {
        return Some(answer(
            404,
            "operator controls are off: the entry has no control_secret",
        ));
    };
    if !authorized(secret, req.authorization.as_deref()) {
        return Some(answer(401, "not authorized"));
    }
    let placed: Placed = match serde_json::from_slice(&req.body) {
        Ok(p) => p,
        Err(e) => return Some(answer(400, &e.to_string())),
    };
    let conv = ConversationId::new(conversation);
    let done = call(handle, move |core, now| {
        core.place_project(now, &conv, placed.project.as_deref(), placed.place)
    });
    Some(match done {
        Some(Ok(said)) => (200, json!({ "done": said }).to_string()),
        Some(Err(e)) => answer(status_of(&e), &e.to_string()),
        None => answer(503, "the entry is stopping"),
    })
}

/// `daimon-entry projects <config.json> here|own|renew [PROJECT]`: asks the
/// running entry; none is every project. Exit 0 done, 1 refused or failed, 2
/// a bad invocation.
pub(crate) fn cli(args: &[String]) -> i32 {
    let (path, place, project) = match args {
        [path, place] => (path, place, Value::Null),
        [path, place, project] => (path, place, json!(project)),
        _ => {
            eprintln!("usage: daimon-entry projects <config.json> here|own|renew [PROJECT]");
            return 2;
        }
    };
    match ask(path, PATH, &json!({ "place": place, "project": project })) {
        Ok(out) => {
            println!("{out}");
            0
        }
        Err((code, e)) => {
            eprintln!("daimon-entry projects: {e}");
            code
        }
    }
}

#[cfg(test)]
#[path = "../tests/unit/dossier.rs"]
mod tests;
