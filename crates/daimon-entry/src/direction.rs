//! The owner's files that direct this conversation (#1914): its role, and
//! where its work resumes. They are read each time a compaction makes the
//! core give them back, so a session that lives for weeks is pointed to them
//! as they are now.
//!
//! These are the working files of the topic, in its own workspace. The
//! standing identity and the duties of `role` are not among them: they are
//! the session's system text, which a compaction does not touch.

use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use daimon_core::direction::{Direction, DirectionFile};
use rustix::fs::OFlags;
use serde::Deserialize;

/// A longer role is a path and its digest, for the session to read.
const ROLE_BYTES: u64 = 3 * 1024;
/// A longer file is named and not read.
const READ_BYTES: u64 = 4 * 1024 * 1024;
/// Files to resume from that are named; the rest of the list is a gap.
const RESUME: usize = 8;

/// The setting `direction`. A path that is not absolute is one of the
/// conversation's workspace.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Files {
    /// What this conversation is for and how it works.
    #[serde(default)]
    pub role: Option<PathBuf>,
    /// Where its work goes on from (a plan, a state, a map).
    #[serde(default)]
    pub resume: Vec<PathBuf>,
}

impl Direction for Files {
    fn now(&self, workspace: &str) -> Vec<DirectionFile> {
        let at = |path: &Path| Path::new(workspace).join(path);
        let mut out: Vec<_> = self.role.iter().map(|p| read(&at(p), true)).collect();
        out.extend(self.resume.iter().take(RESUME).map(|p| read(&at(p), false)));
        if let Some(over) = self.resume.get(RESUME) {
            out.push(DirectionFile {
                path: at(over).display().to_string(),
                gap: Some(format!(
                    "`direction.resume` names more than {RESUME} files: this one and those after it are not given"
                )),
                ..DirectionFile::default()
            });
        }
        out
    }
}

fn read(path: &Path, role: bool) -> DirectionFile {
    let file = DirectionFile {
        path: path.display().to_string(),
        role,
        ..DirectionFile::default()
    };
    match body(path) {
        Ok((bytes, None)) => DirectionFile { bytes, ..file },
        Ok((bytes, Some(body))) => DirectionFile {
            bytes,
            sha256: Some(daimon_core::files::digest(&body)),
            text: (role && bytes <= ROLE_BYTES)
                .then(|| String::from_utf8(body).ok())
                .flatten(),
            ..file
        },
        Err(why) => DirectionFile {
            gap: Some(why),
            ..file
        },
    }
}

/// Its size, and what it holds unless it is too long.
fn body(path: &Path) -> Result<(u64, Option<Vec<u8>>), String> {
    // A pipe in its place holds nobody.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(OFlags::NONBLOCK.bits().cast_signed())
        .open(path)
        .map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("it is not a regular file".into());
    }
    if meta.len() > READ_BYTES {
        return Ok((meta.len(), None));
    }
    let mut body = Vec::new();
    file.take(READ_BYTES)
        .read_to_end(&mut body)
        .map_err(|e| e.to_string())?;
    Ok((body.len() as u64, Some(body)))
}

#[cfg(test)]
#[path = "../tests/unit/direction.rs"]
mod tests;
