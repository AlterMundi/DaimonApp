//! The owner's files that direct this conversation (#1914), and those its work
//! resumes from. They are read each time the core gives them (after a
//! compaction, and with the first prompt after a start), so a session that
//! lives for weeks has them as they are now.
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

/// A longer file is named and not read.
const READ_BYTES: u64 = 4 * 1024 * 1024;

/// The setting `direction`. A path that is not absolute is one of the
/// conversation's workspace.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Files {
    /// What directs the conversation (its role, its rules, where it is
    /// heading): given whole, up to the core's bound.
    #[serde(default)]
    pub files: Vec<PathBuf>,
    /// Where its work goes on from (a plan, a state, a map): given whole
    /// where the room allows, and only named otherwise.
    #[serde(default)]
    pub resume: Vec<PathBuf>,
}

impl Direction for Files {
    fn now(&self, workspace: &str) -> Vec<DirectionFile> {
        let at = |path: &Path| Path::new(workspace).join(path);
        let files = self.files.iter().map(|p| read(&at(p), true));
        files
            .chain(self.resume.iter().map(|p| read(&at(p), false)))
            .collect()
    }
}

fn read(path: &Path, directs: bool) -> DirectionFile {
    let file = DirectionFile {
        path: path.display().to_string(),
        directs,
        ..DirectionFile::default()
    };
    match body(path) {
        Ok((bytes, None)) => DirectionFile { bytes, ..file },
        Ok((bytes, Some(body))) => DirectionFile {
            bytes,
            sha256: Some(daimon_core::files::digest(&body)),
            text: String::from_utf8(body).ok(),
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
