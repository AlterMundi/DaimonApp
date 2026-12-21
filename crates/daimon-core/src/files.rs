//! Files a turn made (#1555), for the core and the adapters alike: read and
//! kept below a directory that is held, through no link, and named by their
//! content.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
use std::path::{Component, Path, PathBuf};

use rustix::fs::{AtFlags, Dir, Mode, OFlags, mkdirat, open, openat, unlinkat};
use rustix::io::Errno;
use sha2::{Digest as _, Sha256};

/// The largest file a turn can send: what Telegram takes from a bot.
pub const MAX_FILE_BYTES: u64 = 50_000_000;

const DIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// A directory, held from the moment it was taken: links above it lead to it
/// then, and whatever its name leads to later is not used.
#[derive(Debug)]
pub struct Root {
    at: PathBuf,
    dir: File,
}

impl Root {
    /// The directory of this name now. It may be below a link, but is none.
    pub fn of(at: &Path) -> std::io::Result<Self> {
        let dir = open(at, DIR, Mode::empty())?.into();
        let at = at.into();
        Ok(Self { at, dir })
    }

    /// The same, made for this user only when there is none.
    pub fn made(at: &Path) -> std::io::Result<Self> {
        if let Some(above) = at.parent() {
            std::fs::create_dir_all(above)?;
        }
        match std::fs::DirBuilder::new().mode(0o700).create(at) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => Err(e),
            _ => Self::of(at),
        }
    }

    fn still(&self) -> Result<(), Errno> {
        let id = |m: std::fs::Metadata| (m.dev(), m.ino());
        let now = std::fs::symlink_metadata(&self.at).map(id);
        match (now, self.dir.metadata().map(id)) {
            (Ok(now), Ok(held)) if now == held => Ok(()),
            _ => Err(Errno::STALE),
        }
    }

    /// Opens the regular file `path`, named as below this directory, one name
    /// at a time and following no link, and gives its size. The error says why
    /// not, for a person.
    pub fn open(&self, path: &Path) -> Result<(File, u64), String> {
        let outside = || "it is outside the workspace".to_string();
        let mut names = path
            .strip_prefix(&self.at)
            .map_err(|_| outside())?
            .components()
            .map(|c| match c {
                Component::Normal(name) => Ok(name),
                _ => Err(outside()),
            })
            .collect::<Result<Vec<&OsStr>, String>>()?;
        let last = names.pop().ok_or_else(outside)?;
        let walk = || {
            self.still()?;
            let mut at = self.dir.try_clone().map_err(|_| Errno::MFILE)?;
            for name in names {
                at = openat(&at, name, DIR, Mode::empty())?.into();
            }
            let file = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
            openat(&at, last, file, Mode::empty())
        };
        let file = walk().map(File::from).map_err(why)?;
        match file.metadata() {
            Ok(m) if m.is_file() => Ok((file, m.len())),
            Ok(_) => Err("it is not a regular file".into()),
            Err(e) => Err(format!("it cannot be read ({e})")),
        }
    }

    /// Keeps a private copy of a content as `name/n`. The first one takes the
    /// place of all that were there.
    pub fn keep(&self, name: &OsStr, n: usize, body: &[u8]) -> std::io::Result<PathBuf> {
        self.still()?;
        match mkdirat(&self.dir, name, Mode::RWXU) {
            Err(e) if e != Errno::EXIST => return Err(e.into()),
            _ => {}
        }
        let dir = openat(&self.dir, name, DIR, Mode::empty())?;
        if n == 0 {
            for entry in Dir::read_from(&dir)? {
                let entry = entry?;
                if !matches!(entry.file_name().to_bytes(), b"." | b"..") {
                    unlinkat(&dir, entry.file_name(), AtFlags::empty())?;
                }
            }
        }
        let new = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
        let file = openat(&dir, n.to_string(), new, Mode::RUSR | Mode::WUSR)?;
        let mut file = File::from(file);
        file.write_all(body)?;
        file.sync_all()?;
        Ok(self.at.join(name).join(n.to_string()))
    }
}

/// Why something cannot be read, for a person.
fn why(e: Errno) -> String {
    match e {
        Errno::LOOP | Errno::NOTDIR => "there is a link in its path".into(),
        Errno::NOENT => "it is not there any more".into(),
        Errno::STALE => "its directory is another one than when the work began".into(),
        e => format!("it cannot be read ({e})"),
    }
}

/// The directory of this name, or why not, for a person.
pub fn root(at: &Path) -> Result<Root, String> {
    Root::of(at).map_err(|e| why(Errno::from_io_error(&e).unwrap_or(Errno::IO)))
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

/// The digest of what a reader gives, read in pieces however long it is
/// (#1844), and how many bytes it gave.
pub fn digest_of(mut from: impl std::io::Read) -> std::io::Result<(String, u64)> {
    let mut hash = Sha256::new();
    let mut piece = vec![0; 256 * 1024];
    let mut bytes = 0_u64;
    loop {
        match from.read(&mut piece) {
            Ok(0) => return Ok((format!("sha256:{:x}", hash.finalize()), bytes)),
            Ok(n) => {
                hash.update(&piece[..n]);
                bytes += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}
