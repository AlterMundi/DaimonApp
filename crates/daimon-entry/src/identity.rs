//! The owner's standing identity (#1605): a file the owner writes and every
//! session of this entry is given. A revision that is not valid holds no turn:
//! the last valid one is kept and served, and `/status`, the health and the
//! alert `identity` say so. The conversation is sent nothing: the file is of
//! every topic, and one fault of it would be a message in each.
//!
//! Beside it the being may have its own text, `OWN-TEXT.md`: what it writes
//! of itself, as long as it is, usually a link to the file its harness read
//! before (its `AGENTS.md`). It is found by its name and not by the
//! configuration, so an earlier release, whose limit is shorter, is not
//! stopped by it. It is given whole right after the identity, never cut, by
//! the same rules, and never holds a turn: where its file is not valid the
//! being reads so there, to say it to its person.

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
/// The own text's limit, and what it and the owner's other texts may have
/// together: the rest of `MAX_STANDING_BYTES` (the kit's `context`) is the
/// body block, the rules and the project checkpoint.
const MAX_OWN: u64 = 80 * 1024;
const MAX_TOGETHER: u64 = 96 * 1024;
const EVERY: Duration = Duration::from_secs(10);

pub(crate) struct Identity {
    file: PathBuf,
    /// The last valid revision.
    kept: PathBuf,
    /// The being's own text, and its last valid revision.
    own: PathBuf,
    own_kept: PathBuf,
    /// The owner's other texts, which the own text has to fit with.
    others: Vec<PathBuf>,
    /// Why the file is not served now, if it is not.
    fault: Mutex<Option<String>>,
    /// The bytes of the own text given now, if one is, and what is wrong with it.
    own_now: Mutex<(Option<usize>, Option<String>)>,
}

impl Identity {
    pub fn new(file: &Path, dir: &Path, others: Vec<PathBuf>) -> Self {
        Self {
            file: file.into(),
            kept: dir.join("standing-identity.last-valid"),
            own: own_text(file),
            own_kept: dir.join("own-text.last-valid"),
            others,
            fault: Mutex::default(),
            own_now: Mutex::default(),
        }
    }

    /// The identity and the being's own text to serve now, in that order.
    pub fn text(&self) -> Result<String, String> {
        let mut text = self.read()?;
        let (own, fault) = self.own(text.len() as u64);
        let mut add = |more: &str| {
            text.truncate(text.trim_end().len());
            text.push_str("\n\n");
            text.push_str(more);
        };
        if let Some(own) = &own {
            add(own);
        }
        if let Some(why) = &fault {
            eprintln!("the own text {}: {why}", self.own.display());
            let given = match own {
                Some(_) => "above is its last valid revision",
                None => "it is missing here, so you begin without it",
            };
            add(&format!(
                "# Your own text is not as you keep it\nThe file of your own text, {}, is not valid now: {why}. {given}. Tell your person in your next answer, and say what would repair it.",
                self.own.display()
            ));
        }
        if let Ok(mut now) = self.own_now.lock() {
            *now = (own.as_ref().map(String::len), fault);
        }
        Ok(text)
    }

    /// The own text to serve, and what is wrong with its file. Neither where the
    /// being has none here and never had.
    fn own(&self, identity: u64) -> (Option<String>, Option<String>) {
        // Each of the others is given at most its own limit.
        let size = |f: &PathBuf| std::fs::metadata(f).map_or(0, |m| m.len().min(MAX_BYTES));
        let others = identity + self.others.iter().map(size).sum::<u64>();
        let limit = MAX_OWN.min(MAX_TOGETHER.saturating_sub(others));
        let kept = || text_within(&self.own_kept, limit).ok();
        if std::fs::symlink_metadata(&self.own).is_err() && !self.own_kept.exists() {
            return (None, None);
        }
        // A link is followed: what it leads to keeps the same rules.
        let now = std::fs::canonicalize(&self.own)
            .map_err(|e| format!("it cannot be read ({e})"))
            .and_then(|file| text_within(&file, limit));
        match now {
            Ok(text) => {
                if kept().as_ref() != Some(&text)
                    && let Err(e) = replace(&self.own_kept, &text)
                {
                    eprintln!("own text: the valid revision is not kept: {e}");
                }
                (Some(text), None)
            }
            Err(why) => (kept(), Some(why)),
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

    /// Why the identity's file, or the own text's, is not valid now (#1824).
    pub fn invalid(&self) -> Option<String> {
        let fault = self.fault.lock().ok()?.clone();
        fault.or_else(|| {
            let now = self.own_now.lock().ok()?;
            let why = now.1.as_ref()?;
            let served = match now.0 {
                Some(_) => "its last valid one is served",
                None => "none is served",
            };
            Some(format!("its own text, OWN-TEXT.md: {why}; {served}"))
        })
    }

    /// The bytes of the own text given now, for `/v1/health`.
    pub fn own_text_bytes(&self) -> Option<usize> {
        self.own_now.lock().ok()?.0
    }

    /// What `/v1/health` says of it.
    pub fn health(&self) -> serde_json::Value {
        self.invalid().map_or_else(
            || "valid".into(),
            |f| {
                // Of the own text, it already says what is served.
                let own = self.fault.lock().is_ok_and(|why| why.is_none());
                let served = "the last valid revision is served: ";
                format!("{}{f}", if own { "" } else { served }).into()
            },
        )
    }

    /// Follows the file for the life of the entry.
    pub fn watch(&self, handle: &HostHandle, config: &Config) {
        loop {
            match self.text() {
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

/// Where a being keeps its own text: beside its standing identity.
pub(crate) fn own_text(identity: &Path) -> PathBuf {
    identity.with_file_name("OWN-TEXT.md")
}

/// The owner's text file, validated as the standing identity is (also a
/// role's duties, role.rs).
pub(crate) fn owned_file(path: &Path) -> Result<String, String> {
    owned_text(path)
}

/// The text of a regular file that only this user can write: not blank, UTF-8
/// without NUL, at most [`MAX_BYTES`].
fn owned_text(path: &Path) -> Result<String, String> {
    text_within(path, MAX_BYTES)
}

fn text_within(path: &Path, limit: u64) -> Result<String, String> {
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
    file.take(limit + 1)
        .read_to_end(&mut body)
        .map_err(unread)?;
    let reason = match std::str::from_utf8(&body) {
        _ if body.len() as u64 > limit => {
            format!("it has {} bytes, over the limit of {limit}", meta.len())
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
        let i = Identity::new(&file, &d.0, Vec::new());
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
            let i = Identity::new(&file, &d.0, Vec::new());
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
        let i = Identity::new(&file, &d.0.join("none"), Vec::new());
        assert!(i.read().is_err(), "no valid revision was ever kept");
        put(&d.0.join("identity.md.last-valid"), b"I was Kit.");
        assert_eq!(i.read().as_deref(), Ok("I was Kit."));
    }

    /// The being's own long text, through the link to the file it keeps:
    /// whole after the identity, read again when it changes. What is wrong
    /// with it is said and holds nothing.
    #[test]
    fn the_own_text_follows_the_identity_whole_and_its_faults_hold_nothing() {
        let d = dir("own");
        let file = d.0.join("identity.md");
        let agents = d.0.join("AGENTS.md");
        let other = d.0.join("doctrine.md");
        put(&file, b"I am Kit.\n");
        let new = || Identity::new(&file, &d.0, vec![other.clone()]);
        let i = new();
        assert_eq!(i.text().as_deref(), Ok("I am Kit.\n"));
        assert!(i.own_text_bytes().is_none() && i.invalid().is_none());

        // As long as the longest of our beings'.
        let own = format!("My story.{}", "x".repeat(74 * 1024));
        put(&agents, own.as_bytes());
        assert!(std::os::unix::fs::symlink(&agents, d.0.join("OWN-TEXT.md")).is_ok());
        assert_eq!(i.text(), Ok(format!("I am Kit.\n\n{own}")));
        assert_eq!(i.own_text_bytes(), Some(own.len()));
        assert!(i.invalid().is_none());
        put(&agents, b"My story goes on.");
        let goes_on = "I am Kit.\n\nMy story goes on.";
        assert_eq!(i.text().as_deref(), Ok(goes_on));

        // Too long, not its own, or gone: the last valid one, also for an
        // entry that starts then, and it is said.
        put(&agents, "x".repeat(80 * 1024 + 1).as_bytes());
        let i = new();
        // The being reads it too.
        let still = |i: &Identity| {
            i.text().is_ok_and(|t| {
                t.starts_with(goes_on) && t.contains("above is its last valid revision")
            })
        };
        assert!(still(&i));
        assert!(
            i.invalid()
                .is_some_and(|w| w.contains("OWN-TEXT.md") && w.contains("over the limit"))
        );
        assert!(i.health().to_string().contains("OWN-TEXT.md"));
        assert!(std::fs::remove_file(&agents).is_ok());
        assert!(still(&i));
        assert!(i.invalid().is_some_and(|w| w.contains("cannot be read")));

        put(&agents, b"My story goes on.");
        assert_eq!(i.text().as_deref(), Ok(goes_on));

        // With the owner's other texts it has to fit in what a harness takes.
        put(&other, &[b'd'; 16 * 1024]);
        let i = new();
        put(&agents, "x".repeat(80 * 1024).as_bytes());
        assert!(still(&i));
        assert!(i.invalid().is_some_and(|w| w.contains("over the limit")));
        put(&agents, "x".repeat(79 * 1024).as_bytes());
        assert!(i.text().is_ok_and(|t| t.len() > 79 * 1024));
        assert!(i.invalid().is_none());
    }

    /// One that was never valid is not served, and the turns go on.
    #[test]
    fn an_own_text_that_was_never_valid_leaves_the_identity_alone() {
        let d = dir("own-never");
        let file = d.0.join("identity.md");
        put(&file, b"I am Kit.");
        put(&d.0.join("OWN-TEXT.md"), b"\xff");
        let i = Identity::new(&file, &d.0, Vec::new());
        assert!(
            i.text().is_ok_and(|t| {
                t.starts_with("I am Kit.\n\n") && t.contains("it is missing here")
            })
        );
        assert!(i.invalid().is_some_and(|w| w.contains("none is served")));
    }
}
