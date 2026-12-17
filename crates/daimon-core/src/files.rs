//! Reading a file a turn made (#1555), for the core and the adapters alike:
//! below a given directory, through no link, and named by its content.

use std::ffi::OsStr;
use std::fs::File;
use std::io::Read as _;
use std::path::{Component, Path};

use rustix::fs::{Mode, OFlags, open, openat};
use rustix::io::Errno;
use sha2::{Digest as _, Sha256};

/// The largest file a turn can send: what Telegram takes from a bot.
pub const MAX_FILE_BYTES: u64 = 50_000_000;

/// Opens the regular file `path` below `root`, one name at a time and
/// following no link, not even where `root` itself is, and gives its size.
/// The error says why not, for a person.
pub fn open_inside(root: &Path, path: &Path) -> Result<(File, u64), String> {
    let outside = || "it is outside the workspace".to_string();
    let mut names = path
        .strip_prefix(root)
        .map_err(|_| outside())?
        .components()
        .map(|c| match c {
            Component::Normal(name) => Ok(name),
            _ => Err(outside()),
        })
        .collect::<Result<Vec<&OsStr>, String>>()?;
    let last = names.pop().ok_or_else(outside)?;
    let walk = || {
        let dir = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let mut at = open(root, dir | OFlags::NOFOLLOW, Mode::empty())?;
        for name in names {
            at = openat(&at, name, dir | OFlags::NOFOLLOW, Mode::empty())?;
        }
        let file = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        openat(&at, last, file, Mode::empty())
    };
    let file = walk().map(File::from).map_err(|e| match e {
        Errno::LOOP | Errno::NOTDIR => "there is a link in its path".to_string(),
        Errno::NOENT => "it is not there any more".to_string(),
        e => format!("it cannot be read ({e})"),
    })?;
    match file.metadata() {
        Ok(m) if m.is_file() => Ok((file, m.len())),
        Ok(_) => Err("it is not a regular file".into()),
        Err(e) => Err(format!("it cannot be read ({e})")),
    }
}

/// The content, when it is no more than `most` bytes.
pub fn read(file: File, most: u64) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    match file.take(most + 1).read_to_end(&mut body) {
        Ok(n) if n as u64 <= most => Ok(body),
        Ok(_) => Err("it grew while it was read".into()),
        Err(e) => Err(format!("it cannot be read ({e})")),
    }
}

/// The digest of a content, as the contract writes it.
#[must_use]
pub fn digest(body: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(body))
}
