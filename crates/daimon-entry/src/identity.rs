//! The owner's standing identity (#1605): a file the owner writes and every
//! session of this entry is given. A revision that is not valid holds no turn:
//! the last valid one is kept and served, and `/status`, the health and the
//! alert `identity` say so. The conversation is sent nothing: the file is of
//! every topic, and one fault of it would be a message in each.

use std::io::Read as _;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use daimon_core::host::HostHandle;
use rustix::fs::OFlags;

use crate::{Config, call};

/// The old engine's limit (`src/identity_prompt.rs`).
const MAX_BYTES: u64 = 16 * 1024;
const EVERY: Duration = Duration::from_secs(10);

pub(crate) struct Identity {
    file: PathBuf,
    /// The last valid revision.
    kept: PathBuf,
    /// Why the file is not served now, if it is not.
    fault: Mutex<Option<String>>,
}

impl Identity {
    pub fn new(file: &Path, dir: &Path) -> Self {
        Self {
            file: file.into(),
            kept: dir.join("standing-identity.last-valid"),
            fault: Mutex::default(),
        }
    }

    /// The identity to serve now. An error only where no revision was ever
    /// valid, here or for the old engine.
    pub fn read(&self) -> Result<String, String> {
        let (text, fault) = match owned_text(&self.file) {
            Ok(text) => {
                if owned_text(&self.kept).ok().as_ref() != Some(&text)
                    && let Err(e) = replace(&self.kept, &text)
                {
                    eprintln!("standing identity: the valid revision is not kept: {e}");
                }
                (text, None)
            }
            Err(fault) => {
                let mut old = self.file.clone().into_os_string();
                old.push(".last-valid");
                let text = owned_text(&self.kept)
                    .or_else(|_| owned_text(Path::new(&old)))
                    .map_err(|_| {
                        format!(
                            "standing identity {}: {}, and no valid revision is kept",
                            self.file.display(),
                            fault
                        )
                    })?;
                (text, Some(fault))
            }
        };
        if let Ok(mut now) = self.fault.lock() {
            *now = fault;
        }
        Ok(text)
    }

    /// Why the configured file is not valid now, if it is not (#1824).
    pub fn invalid(&self) -> Option<String> {
        self.fault.lock().ok()?.clone()
    }

    /// What `/v1/health` says of it.
    pub fn health(&self) -> serde_json::Value {
        self.invalid().map_or_else(
            || "valid".into(),
            |f| format!("the last valid revision is served: {f}").into(),
        )
    }

    /// Follows the file for the life of the entry.
    pub fn watch(&self, handle: &HostHandle, config: &Config) {
        loop {
            match self.read() {
                Ok(text) => {
                    let text = crate::role::compose(config, Some(text)).unwrap_or_default();
                    let _ = call(handle, move |core, _| core.set_standing_identity(text));
                }
                Err(e) => eprintln!("{e}"),
            }
            std::thread::sleep(EVERY);
        }
    }
}

/// The owner's text file, validated as the standing identity is (also a
/// role's duties, role.rs).
pub(crate) fn owned_file(path: &Path) -> Result<String, String> {
    owned_text(path)
}

/// The text of a regular file that only this user can write: not blank, UTF-8
/// without NUL, at most [`MAX_BYTES`].
fn owned_text(path: &Path) -> Result<String, String> {
    let unread = |e: std::io::Error| format!("it cannot be read ({e})");
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits().cast_signed())
        .open(path)
        .map_err(unread)?;
    let meta = file.metadata().map_err(unread)?;
    if !meta.is_file()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o022 != 0
    {
        let reason = "it is not a regular file that only its owner can write";
        return Err(reason.into());
    }
    let mut body = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut body)
        .map_err(unread)?;
    let reason = match std::str::from_utf8(&body) {
        _ if body.len() as u64 > MAX_BYTES => {
            format!("it has {} bytes, over the limit of {MAX_BYTES}", meta.len())
        }
        Err(_) => "it is not UTF-8".into(),
        Ok(text) if text.contains('\0') => "it contains a NUL byte".into(),
        Ok(text) if text.trim().is_empty() => "it is empty".into(),
        Ok(text) => return Ok(text.into()),
    };
    Err(reason)
}

/// Replaced whole, for its owner only.
fn replace(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn dir(name: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("identity-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());
        Dir(dir)
    }

    fn put(path: &Path, body: &[u8]) {
        assert!(std::fs::write(path, body).is_ok());
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o600);
        assert!(std::fs::set_permissions(path, mode).is_ok());
    }

    #[test]
    fn an_invalid_revision_serves_the_last_valid_one_and_says_why() {
        let d = dir("told");
        let file = d.0.join("identity.md");
        put(&file, b"I am Kit.");
        let i = Identity::new(&file, &d.0);
        let served = |i: &Identity| i.read().is_ok_and(|t| t.starts_with("I am Kit"));
        assert!(served(&i) && i.invalid().is_none());

        let long = [b"I am Kit".as_slice(), &[b'x'; 16 * 1024 - 7]].concat();
        for (body, reason) in [
            (&long[..], "over the limit of 16384"),
            (b" \n", "empty"),
            (b"\xff", "UTF-8"),
            (b"a\0b", "NUL"),
        ] {
            put(&file, body);
            // Also for an entry that starts with the file invalid.
            let i = Identity::new(&file, &d.0);
            assert!(served(&i));
            assert!(i.invalid().is_some_and(|why| why.contains(reason)));
            assert!(i.health().to_string().contains(reason));
        }

        put(&file, &long[..16 * 1024]);
        assert!(served(&i) && i.invalid().is_none());
        assert_eq!(i.health(), "valid");
    }

    #[test]
    fn a_file_others_can_write_is_not_taken_and_the_old_engine_s_copy_serves() {
        let d = dir("others");
        let file = d.0.join("identity.md");
        put(&file, b"I am Kit.");
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o666);
        assert!(std::fs::set_permissions(&file, mode).is_ok());
        let i = Identity::new(&file, &d.0.join("none"));
        assert!(i.read().is_err(), "no valid revision was ever kept");
        put(&d.0.join("identity.md.last-valid"), b"I was Kit.");
        assert_eq!(i.read().as_deref(), Ok("I was Kit."));
    }
}
