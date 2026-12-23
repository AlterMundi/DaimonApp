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
use daimon_core::model::ReturnAddress;
use rustix::fs::OFlags;

use crate::{Config, call, ingress};

/// The old engine's limit (`src/identity_prompt.rs`).
const MAX_BYTES: u64 = 16 * 1024;
const EVERY: Duration = Duration::from_secs(10);

/// What the core keeps the state told last under: the invalid revision, or
/// [`VALID`].
const TOPIC: &str = "standing-identity";
const VALID: &str = "valid";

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
    fault: Mutex<Option<Fault>>,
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
        let (text, fault) = self.served()?;
        if fault.is_none()
            && owned_text(&self.kept).ok().as_ref() != Some(&text)
            && let Err(e) = replace(&self.kept, &text)
        {
            eprintln!("standing identity: the valid revision is not kept: {e}");
        }
        if let Ok(mut now) = self.fault.lock() {
            *now = fault;
        }
        Ok(text)
    }

    /// What [`Self::read`] would serve; nothing is written.
    pub fn check(&self) -> Result<String, String> {
        self.served().map(|(text, _)| text)
    }

    fn served(&self) -> Result<(String, Option<Fault>), String> {
        Ok(match owned_text(&self.file) {
            Ok(text) => (text, None),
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
        })
    }

    fn fault(&self) -> Option<Fault> {
        self.fault.lock().ok().and_then(|f| f.clone())
    }

    /// Why the configured file is not valid now, if it is not (#1824).
    pub fn invalid(&self) -> Option<String> {
        self.fault().map(|f| f.reason)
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
        let home = ingress::home(config, None);
        loop {
            let before = self.fault();
            match self.read() {
                Ok(text) => {
                    let text = crate::role::compose(config, Some(text)).unwrap_or_default();
                    let _ = call(handle, move |core, _| core.set_standing_identity(text));
                }
                Err(e) => eprintln!("{e}"),
            }
            // A file seen halfway through a write is another one next time.
            let fault = self.fault();
            if fault == before {
                let home = home.clone();
                let _ = call(handle, move |core, now| tell(core, now, home, fault));
            }
            std::thread::sleep(EVERY);
        }
    }
}

/// Tells the conversation what it was not told yet. The core writes down with
/// the notice that it was told, so one that failed is tried at the next pass.
fn tell(core: &mut Core, now: Timestamp, home: ReturnAddress, fault: Option<Fault>) {
    let told = match core.told_state(TOPIC) {
        Ok(told) => told.unwrap_or_else(|| VALID.into()),
        Err(e) => return eprintln!("standing identity: {e}"),
    };
    let (state, text) = match fault {
        Some(f) => (
            f.revision,
            format!(
                "The standing identity file is not valid: {}. Nothing stops: the last valid revision is served until the file is corrected.",
                f.reason
            ),
        ),
        None => (
            VALID.into(),
            "The standing identity file is valid again. A session takes it when its harness next starts.".into(),
        ),
    };
    if state != told
        && let Err(e) = core.notify_state(now, home, text, (TOPIC, &state))
    {
        eprintln!("standing identity: {e}");
    }
}

/// The text of a regular file that only this user can write: not blank, UTF-8
/// without NUL, at most [`MAX_BYTES`].
/// The owner's text file, validated as the standing identity is (also a
/// role's duties, role.rs).
pub(crate) fn owned_file(path: &Path) -> Result<String, String> {
    owned_text(path).map_err(|f| f.reason)
}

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
    use daimon_core::model::Surface;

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

    /// One pass of the entry; what the conversation was told of it so far.
    fn pass(core: &mut Core, i: &Identity) -> Vec<String> {
        assert_eq!(i.read().map(|t| t.starts_with("I am Kit")), Ok(true));
        let home = ReturnAddress {
            surface: Surface::Telegram,
            conversation: "100:8".into(),
            message: None,
        };
        tell(core, Timestamp::now(), home, i.fault());
        let all = core.observe().deliveries;
        all.into_iter().map(|d| d.text).collect()
    }

    fn core(d: &Dir) -> Core {
        let store = daimon_core::Store::open(&d.0.join("core.sqlite"));
        let config = daimon_core::CoreConfig::default();
        store
            .and_then(|s| Core::open(s, config, Timestamp::now()))
            .unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn an_invalid_revision_serves_the_last_valid_one_and_is_told_once() {
        let d = dir("told");
        let file = d.0.join("identity.md");
        put(&file, b"I am Kit.");
        let i = Identity::new(&file, &d.0);
        assert!(pass(&mut core(&d), &i).is_empty());

        let long = [b"I am Kit".as_slice(), &[b'x'; 16 * 1024 - 7]].concat();
        for (n, (body, reason)) in [
            (&long[..], "over the limit of 16384"),
            (b" \n", "empty"),
            (b"\xff", "UTF-8"),
            (b"a\0b", "NUL"),
        ]
        .into_iter()
        .enumerate()
        {
            put(&file, body);
            // Also for an entry that starts with the file invalid.
            let i = Identity::new(&file, &d.0);
            for _ in 0..2 {
                let told = pass(&mut core(&d), &i);
                assert_eq!(told.len(), n + 1, "{told:?}");
                assert!(told.iter().any(|t| t.contains(reason)), "{told:?}");
            }
            assert!(i.health().to_string().contains(reason));
        }

        put(&file, &long[..16 * 1024]);
        for _ in 0..2 {
            let told = pass(&mut core(&d), &i);
            assert_eq!(told.len(), 5, "{told:?}");
            assert!(told.iter().any(|t| t.contains("valid again")), "{told:?}");
        }
        assert_eq!(i.health(), "valid");
    }

    /// Review of #1710: what the core could not write is not told yet.
    #[test]
    fn a_notice_that_could_not_be_written_is_told_at_the_next_pass() {
        let d = dir("failed");
        let file = d.0.join("identity.md");
        put(&file, b"I am Kit.");
        let i = Identity::new(&file, &d.0);
        let mut c = core(&d);
        assert!(pass(&mut c, &i).is_empty());
        for (n, body) in [(0, " "), (1, "I am Kit again.")] {
            put(&file, body.as_bytes());
            c.inject_commit_failures(1);
            assert_eq!(pass(&mut c, &i).len(), n);
            c = core(&d);
            let i = Identity::new(&file, &d.0);
            assert_eq!(pass(&mut c, &i).len(), n + 1);
            assert_eq!(pass(&mut c, &i).len(), n + 1, "told twice");
        }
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
