//! The owner's standing identity (#1605): a file the owner writes and every
//! session of this entry is given. A revision that is not valid holds no turn:
//! the last valid one is kept and served, the conversation is told once per
//! invalid revision, and once more when the file is valid again.

use std::hash::{Hash as _, Hasher as _};
use std::io::Read as _;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use daimon_core::Core;
use daimon_core::host::HostHandle;
use daimon_core::ids::Timestamp;
use daimon_core::model::{ReturnAddress, Surface};
use rustix::fs::OFlags;

use crate::{Config, call};

/// The old engine's limit (`src/identity_prompt.rs`).
const MAX_BYTES: u64 = 16 * 1024;
const EVERY: Duration = Duration::from_secs(10);

/// Why the owner's file is not served.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Fault {
    reason: String,
    /// Names the revision: what was read, and why it is not valid.
    revision: String,
}

impl Fault {
    fn new(reason: String, read: &[u8]) -> Self {
        let mut h = std::hash::DefaultHasher::new();
        (&reason, read).hash(&mut h);
        Self {
            reason,
            revision: format!("{:016x}", h.finish()),
        }
    }
}

pub(crate) struct Identity {
    file: PathBuf,
    /// The last valid revision.
    kept: PathBuf,
    /// The invalid revision the conversation was told of, until it is told
    /// that the file is valid again.
    told: PathBuf,
    fault: Mutex<Option<Fault>>,
}

impl Identity {
    pub fn new(file: &Path, dir: &Path) -> Self {
        Self {
            file: file.into(),
            kept: dir.join("standing-identity.last-valid"),
            told: dir.join("standing-identity.invalid"),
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
                            fault.reason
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

    fn fault(&self) -> Option<Fault> {
        self.fault.lock().ok().and_then(|f| f.clone())
    }

    /// What `/v1/health` says of it.
    pub fn health(&self) -> serde_json::Value {
        self.fault().map_or_else(
            || "valid".into(),
            |f| format!("the last valid revision is served: {}", f.reason).into(),
        )
    }

    /// Follows the file for the life of the entry.
    pub fn watch(&self, handle: &HostHandle, config: &Config) {
        let home = ReturnAddress {
            surface: Surface::Telegram,
            conversation: config.conversation.id.clone(),
            message: None,
        };
        loop {
            let before = self.fault();
            match self.read() {
                Ok(text) => {
                    let _ = call(handle, move |core, _| core.set_standing_identity(text));
                }
                Err(e) => eprintln!("{e}"),
            }
            // A file seen halfway through a write is another one next time.
            if self.fault() == before
                && let Some(text) = self.news()
            {
                let home = home.clone();
                let _ = call(handle, move |core, now| tell(core, now, home, text));
            }
            std::thread::sleep(EVERY);
        }
    }

    /// What the conversation is not told yet. It is written down first: told
    /// at most once.
    fn news(&self) -> Option<String> {
        let told = std::fs::read_to_string(&self.told).ok();
        match self.fault() {
            Some(f) if told.as_ref() != Some(&f.revision) => {
                replace(&self.told, &f.revision).ok()?;
                Some(format!(
                    "The standing identity file is not valid: {}. Nothing stops: the last valid revision is served until the file is corrected.",
                    f.reason
                ))
            }
            None if told.is_some() => {
                std::fs::remove_file(&self.told).ok()?;
                Some("The standing identity file is valid again. A session takes it when it next opens.".into())
            }
            _ => None,
        }
    }
}

fn tell(core: &mut Core, now: Timestamp, home: ReturnAddress, text: String) {
    if let Err(e) = core.notify(now, home, text) {
        eprintln!("standing identity: {e}");
    }
}

/// The text of a regular file that only this user can write: not blank, UTF-8
/// without NUL, at most [`MAX_BYTES`].
fn owned_text(path: &Path) -> Result<String, Fault> {
    let unread = |e: std::io::Error| Fault::new(format!("it cannot be read ({e})"), &[]);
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
        return Err(Fault::new(reason.into(), &[]));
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
    Err(Fault::new(reason, &body))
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
    fn an_invalid_revision_serves_the_last_valid_one_and_is_told_once() {
        let d = dir("told");
        let file = d.0.join("identity.md");
        put(&file, b"I am Kit.");
        let identity = || Identity::new(&file, &d.0);
        let i = identity();
        assert_eq!(i.read().as_deref(), Ok("I am Kit."));
        assert_eq!(i.news(), None);

        let long = vec![b'x'; 16 * 1024 + 1];
        for (body, reason) in [
            (&long[..], "over the limit of 16384"),
            (b" \n", "empty"),
            (b"\xff", "UTF-8"),
            (b"a\0b", "NUL"),
        ] {
            put(&file, body);
            // Also for an entry that starts with the file invalid.
            let i = identity();
            assert_eq!(i.read().as_deref(), Ok("I am Kit."));
            let news = i.news().unwrap_or_default();
            assert!(news.contains(reason), "{news}");
            assert_eq!(i.read().as_deref(), Ok("I am Kit."));
            assert_eq!(i.news(), None, "told twice");
            assert!(i.health().to_string().contains(reason));
        }

        put(&file, &long[1..]);
        assert_eq!(i.read().map(|t| t.len()), Ok(16 * 1024));
        assert!(i.news().unwrap_or_default().contains("valid again"));
        assert_eq!(i.news(), None);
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
