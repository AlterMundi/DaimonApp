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

use daimon_core::contract::after_identity;
use daimon_core::host::HostHandle;
use rustix::fs::OFlags;

use crate::{Config, call};

/// The old engine's limit (`src/identity_prompt.rs`).
const MAX_BYTES: u64 = 16 * 1024;
/// The own text's limit, and what all that the entry gives may have together:
/// the rest of `MAX_STANDING_BYTES` (the kit's `context`) is the body block,
/// the adapter's rules and the project checkpoint.
const MAX_OWN: u64 = 80 * 1024;
const MAX_TOGETHER: u64 = 96 * 1024;
const EVERY: Duration = Duration::from_secs(10);

/// The text a session begins with.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Standing {
    pub text: String,
    /// Where the being's own text is in it, in bytes.
    pub own: Option<(usize, usize)>,
}

pub(crate) struct Identity {
    file: PathBuf,
    /// The last valid revision.
    kept: PathBuf,
    /// The being's own text, and its last valid revision.
    own: PathBuf,
    own_kept: PathBuf,
    /// Why the file is not served now, if it is not.
    fault: Mutex<Option<String>>,
    /// The bytes of the own text given now, if one is, and what is wrong with it.
    own_now: Mutex<(Option<usize>, Option<String>)>,
}

impl Identity {
    pub fn new(file: &Path, dir: &Path) -> Self {
        Self {
            file: file.into(),
            kept: dir.join("standing-identity.last-valid"),
            own: own_text(file),
            own_kept: dir.join("own-text.last-valid"),
            fault: Mutex::default(),
            own_now: Mutex::default(),
        }
    }

    /// The text a session begins with now: the identity, the being's own text,
    /// what is wrong with it if something is, the owner's `others`, and `rest`.
    /// Each section is whole and once, as it is served: of the own text, the
    /// newest revision that fits with the rest of them, or none.
    pub fn compose(&self, others: &[String], rest: &str) -> Result<Standing, String> {
        let head = self.read()?;
        let joined = |own: Option<&str>, note: Option<&str>| {
            let mut text = head.trim_end().to_owned();
            let mut add = |more: &str| {
                text.push_str("\n\n");
                let from = text.len();
                text.push_str(more.trim_end());
                (from, text.len())
            };
            // The own text's file often begins with a copy of the identity, for
            // a harness that reads it by itself: here it is given already.
            let once = own.map(|own| after_identity(own, &head));
            let own_at = once.filter(|own| !own.trim().is_empty()).map(&mut add);
            // One of the owner's may be this same text.
            let others = others.iter().map(String::as_str);
            let others = others.filter(|o| own.is_none_or(|own| own.trim() != o.trim()));
            for more in note.into_iter().chain(others).chain([rest]) {
                if !more.trim().is_empty() {
                    add(more);
                }
            }
            Standing { text, own: own_at }
        };
        let fits = |s: &Standing| s.text.len() as u64 <= MAX_TOGETHER;
        let (now, kept) = (self.own_now(), text_within(&self.own_kept, MAX_OWN).ok());
        let why = match now {
            None if kept.is_none() => {
                self.served(None, None);
                return Ok(joined(None, None));
            }
            None => "it is not there".to_owned(),
            Some(Err(why)) => why,
            Some(Ok(own)) => {
                let all = joined(Some(&own), None);
                if fits(&all) {
                    if kept.as_ref() != Some(&own)
                        && let Err(e) = replace(&self.own_kept, &own)
                    {
                        eprintln!("own text: the valid revision is not kept: {e}");
                    }
                    self.served(all.own, None);
                    return Ok(all);
                }
                format!(
                    "with the other texts you begin with it has {} bytes, over the limit of {MAX_TOGETHER}",
                    all.text.len()
                )
            }
        };
        eprintln!("the own text {}: {why}", self.own.display());
        let note = |given: &str| {
            format!(
                "# Your own text is not as you keep it\nThe file of your own text, {}, is not valid now: {why}. {given}. Tell your person in your next answer, and say what would repair it.",
                self.own.display()
            )
        };
        let last =
            kept.map(|own| joined(Some(&own), Some(&note("Above is its last valid revision"))));
        let all = last.filter(fits).unwrap_or_else(|| {
            joined(
                None,
                Some(&note("It is missing here, so you begin without it")),
            )
        });
        self.served(all.own, Some(why));
        Ok(all)
    }

    /// Keeps what is given of the own text, for the health and `/status`.
    fn served(&self, own: Option<(usize, usize)>, fault: Option<String>) {
        if let Ok(mut now) = self.own_now.lock() {
            *now = (own.map(|(from, to)| to - from), fault);
        }
    }

    /// The own text's file as it is, or why it is not valid. None where the
    /// being has none here. A link is followed: what it leads to keeps the
    /// same rules.
    fn own_now(&self) -> Option<Result<String, String>> {
        std::fs::symlink_metadata(&self.own).ok()?;
        let file = std::fs::canonicalize(&self.own);
        let file = file.map_err(|e| format!("it cannot be read ({e})"));
        Some(file.and_then(|file| text_within(&file, MAX_OWN)))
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

    /// Why the identity's file is not valid now, if it is not (#1824).
    fn own_file(&self) -> Option<String> {
        self.fault.lock().ok()?.clone()
    }

    /// The same of the being's own text, and what is served.
    fn own_text(&self) -> Option<String> {
        let now = self.own_now.lock().ok()?;
        let why = now.1.as_ref()?;
        let served = match now.0 {
            Some(_) => "its last valid one is served",
            None => "none is served",
        };
        Some(format!("{why}; {served}"))
    }

    /// What is not valid of it now, for the incident.
    pub fn invalid(&self) -> Option<String> {
        let own = || Some(format!("its own text, OWN-TEXT.md: {}", self.own_text()?));
        self.own_file().or_else(own)
    }

    /// The same for `/status`, each in its own words.
    pub fn told(&self) -> Option<String> {
        let file = self.own_file().map(|why| {
            format!("Standing identity: its file is not valid, so the last valid one is served. Reason: {why}")
        });
        let own = self
            .own_text()
            .map(|why| format!("Own text: its file, OWN-TEXT.md, is not valid. Reason: {why}"));
        let all: Vec<String> = file.into_iter().chain(own).collect();
        (!all.is_empty()).then(|| all.join("\n"))
    }

    /// The bytes of the own text given now, for `/v1/health`.
    pub fn own_text_bytes(&self) -> Option<usize> {
        self.own_now.lock().ok()?.0
    }

    /// What `/v1/health` says of it.
    pub fn health(&self) -> serde_json::Value {
        let file = self.own_file();
        let served = file.map(|f| format!("the last valid revision is served: {f}"));
        served
            .or_else(|| self.invalid())
            .map_or_else(|| "valid".into(), Into::into)
    }

    /// Follows the file for the life of the entry.
    pub fn watch(&self, handle: &HostHandle, config: &Config) {
        loop {
            match crate::role::compose(config, Some(self)) {
                Ok(given) => {
                    let given = given.unwrap_or_default();
                    let _ = call(handle, move |core, _| {
                        core.set_standing_identity(given.text, given.own);
                    });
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

    fn text(i: &Identity, others: &[String]) -> String {
        let given = i.compose(others, "").unwrap_or_default();
        if let Some((from, to)) = given.own {
            assert!(given.text[..from].ends_with("\n\n") && to <= given.text.len());
        }
        given.text
    }

    /// The being's own long text, through the link to the file it keeps:
    /// whole after the identity, read again when it changes. What is wrong
    /// with it is said and holds nothing.
    #[test]
    fn the_own_text_follows_the_identity_whole_and_its_faults_hold_nothing() {
        let d = dir("own");
        let file = d.0.join("identity.md");
        let agents = d.0.join("AGENTS.md");
        put(&file, b"I am Kit.\n");
        let new = || Identity::new(&file, &d.0);
        let i = new();
        assert_eq!(text(&i, &[]), "I am Kit.");
        assert!(i.own_text_bytes().is_none() && i.told().is_none());

        // As long as the longest of our beings'.
        let own = format!("My story.{}", "x".repeat(74 * 1024));
        put(&agents, own.as_bytes());
        assert!(std::os::unix::fs::symlink(&agents, d.0.join("OWN-TEXT.md")).is_ok());
        assert_eq!(text(&i, &[]), format!("I am Kit.\n\n{own}"));
        assert_eq!(i.own_text_bytes(), Some(own.len()));
        assert!(i.told().is_none() && i.health() == "valid");
        put(&agents, b"My story goes on.");
        let goes_on = "I am Kit.\n\nMy story goes on.";
        assert_eq!(text(&i, &[]), goes_on);

        // A copy of the identity in it is not given again; another text is.
        put(&agents, b"I am Kit.\n\nMy story goes on.\n");
        assert_eq!(text(&i, &[]), goes_on);
        assert_eq!(i.own_text_bytes(), Some("My story goes on.".len()));
        put(&agents, b"I am Kit.\n");
        assert_eq!(text(&i, &[]), "I am Kit.");
        assert!(i.own_text_bytes().is_none() && i.told().is_none());
        // Only a whole copy at its start is one: what quotes it stays as it is
        // written, and so does what begins with more of the same line.
        for own in [
            "Do not say \"I am Kit.\" to a stranger.",
            "I am Kit. And more.",
            "I am Kit.\nAnd more.",
            "  My story.\n\nI am Kit.\n\nIt goes on.",
        ] {
            put(&agents, own.as_bytes());
            assert_eq!(text(&i, &[]), format!("I am Kit.\n\n{own}"));
        }
        put(&agents, b"I am Kit.\n\n  - My story.");
        assert_eq!(text(&i, &[]), "I am Kit.\n\n  - My story.");
        put(&agents, b"I am Kat.\n\nMy story goes on.");
        assert_eq!(
            text(&i, &[]),
            format!("I am Kit.\n\nI am Kat.{}", &goes_on[9..])
        );
        put(&agents, b"My story goes on.");
        assert_eq!(text(&i, &[]), goes_on);

        // Too long, not its own, or gone: the last valid one, also for an
        // entry that starts then, and it is said. The being reads it too.
        put(&agents, "x".repeat(80 * 1024 + 1).as_bytes());
        let i = new();
        let still = |i: &Identity, others: &[String]| {
            let t = text(i, others);
            t.starts_with(goes_on) && t.contains("Above is its last valid revision")
        };
        assert!(still(&i, &[]));
        let told = i.told().unwrap_or_default();
        assert!(told.starts_with("Own text:") && told.contains("over the limit"));
        assert!(i.health().to_string().contains("OWN-TEXT.md"));
        assert!(std::fs::remove_file(&agents).is_ok());
        assert!(still(&i, &[]));
        assert!(i.invalid().is_some_and(|w| w.contains("cannot be read")));
        // Nor is one that never ends waited for.
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&agents)
                .status()
                .is_ok()
        );
        assert!(still(&i, &[]));
        assert!(std::fs::remove_file(&agents).is_ok());

        put(&agents, b"My story goes on.");
        assert_eq!(text(&i, &[]), goes_on);

        // What all the texts have together is what counts, as they are given:
        // also those whose file is shorter now than its last valid revision.
        let other = vec!["d".repeat(16 * 1024); 2];
        put(&agents, "x".repeat(80 * 1024).as_bytes());
        assert!(still(&i, &other));
        assert!(i.told().is_some_and(|w| w.contains("over the limit")));
        assert!(text(&i, &other).len() as u64 <= MAX_TOGETHER);
        put(&agents, "x".repeat(63 * 1024).as_bytes());
        assert!(text(&i, &other).len() > 95 * 1024 && i.told().is_none());
        // Not even the last valid one fits: it begins without it.
        put(&agents, b"\xff");
        let more = vec!["d".repeat(16 * 1024); 3];
        let t = text(&i, &more);
        assert!(t.contains("It is missing here") && t.len() as u64 <= MAX_TOGETHER);
        assert!(i.own_text_bytes().is_none());
    }

    /// A text that is also one of the owner's others is there once, whether
    /// its link is there or only its last valid revision.
    #[test]
    fn a_text_that_is_the_own_one_too_is_given_once() {
        let d = dir("own-once");
        let (file, own) = (d.0.join("identity.md"), d.0.join("OWN-TEXT.md"));
        put(&file, b"I am Kit.");
        put(&own, b"My story.\n");
        let i = Identity::new(&file, &d.0);
        let others = ["My story.".to_owned(), "Another.".to_owned()];
        assert_eq!(text(&i, &others), "I am Kit.\n\nMy story.\n\nAnother.");
        assert!(std::fs::remove_file(&own).is_ok());
        let t = text(&i, &others);
        assert_eq!(t.matches("My story.").count(), 1);
        assert!(t.ends_with("\n\nAnother.") && t.contains("it is not there"));
    }

    /// One that was never valid is not served, and the turns go on.
    #[test]
    fn an_own_text_that_was_never_valid_leaves_the_identity_alone() {
        let d = dir("own-never");
        let file = d.0.join("identity.md");
        put(&file, b"I am Kit.");
        put(&d.0.join("OWN-TEXT.md"), b"\xff");
        let i = Identity::new(&file, &d.0);
        let t = text(&i, &[]);
        assert!(t.starts_with("I am Kit.\n\n") && t.contains("It is missing here"));
        assert!(i.invalid().is_some_and(|w| w.contains("none is served")));
    }
}
