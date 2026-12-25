//! The crossing of this entry to the release that `current`, the link beside
//! the releases, names (docs/core-rewrite-entry.md, *One pointer*). There is
//! no order nor request: the core asks at each step whether the link names
//! another release ([`Successor::wanted`]) and this process ends when the
//! conversation is at rest. Its unit starts again by the link
//! (`scripts/topic/start-topic`), which also gives the one record of the
//! Topic, `release.json`: the last release that opened, and one that did not
//! and is not tried again until the link is set again. An entry started
//! without that record never crosses.

use std::io::Write as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use daimon_core::host::HostHandle;
use daimon_core::ids::{ConversationId, Timestamp};
use daimon_core::{Core, Stands};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Where `start-topic` keeps the record.
const RECORD: &str = "DAIMON_RELEASE_RECORD";
/// The status this process ends with to be started again by `current`.
pub(crate) const CROSSES: i32 = 75;
/// How long a release that is tried has to open before its process ends,
/// which counts as one that did not.
const OPENS_WITHIN: Duration = Duration::from_secs(5 * 60);
/// How long it answers with its session open, the same worker all the time,
/// before it counts as opened: one that ends in its first seconds did not.
const STAYS: Duration = Duration::from_secs(20);
/// How long after `current` was set a conversation that has not crossed is
/// alerted.
const LATE_MS: u64 = 24 * 3600 * 1000;

#[derive(Debug, Default, Serialize, Deserialize)]
struct Record {
    #[serde(skip_serializing_if = "Option::is_none")]
    opened: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    refused: Option<Refused>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

/// A release that did not open here.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Refused {
    release: String,
    /// When `current` was set to it, in seconds.
    since: i64,
    why: String,
    /// Nobody could take the conversation: it was left stopped.
    #[serde(default)]
    stopped: bool,
}

/// The crossing, as this entry sees it.
#[derive(Debug)]
pub(crate) struct Crossing {
    /// The directory of the release that runs.
    own: PathBuf,
    /// `current`.
    link: PathBuf,
    record: PathBuf,
    refused: Option<Refused>,
}

/// What is read or written down now that a restart would lose, and whether
/// nothing more may begin.
static INTAKE: Mutex<(usize, bool)> = Mutex::new((0, false));

fn intake() -> std::sync::MutexGuard<'static, (usize, bool)> {
    INTAKE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A file that came is being read: the crossing waits for it.
pub(crate) struct Reading;

impl Reading {
    /// Begins. Once this entry leaves nothing begins: whoever asks stays here
    /// until the process ends.
    pub(crate) fn begin() -> Self {
        loop {
            {
                let mut now = intake();
                if !now.1 {
                    now.0 += 1;
                    return Self;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        intake().0 -= 1;
    }
}

fn name(release: &Path) -> String {
    let name = release.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

impl Crossing {
    /// None where this process was not started by `start-topic`, or is of no
    /// release.
    pub(crate) fn open() -> Result<Option<Self>, String> {
        let (Some(record), Some(own)) = (std::env::var_os(RECORD), daimon_core::release::dir())
        else {
            return Ok(None);
        };
        let record = PathBuf::from(record);
        let refused = read(&record)?.refused;
        let link = own.with_file_name("current");
        Ok(Some(Self {
            own,
            link,
            record,
            refused,
        }))
    }

    /// The release `current` names now, and when it was set, in seconds.
    fn current(&self) -> Option<(PathBuf, i64)> {
        let set = std::fs::symlink_metadata(&self.link).ok()?.mtime();
        Some((std::fs::canonicalize(&self.link).ok()?, set))
    }

    /// The one it did not open with, while `current` still names it.
    fn stays(&self) -> Option<&Refused> {
        let (to, set) = self.current()?;
        let refused = self.refused.as_ref();
        refused.filter(|r| r.release == name(&to) && r.since == set)
    }

    /// Its release opened.
    fn opened(&self) -> Result<(), String> {
        let mut record = read(&self.record)?;
        let own = name(&self.own);
        record.refused = record.refused.filter(|r| r.release != own);
        record.rest.remove("trying");
        record.opened = Some(own);
        write(&self.record, &record)
    }

    /// This entry serves now. Its release opened once it stays so for
    /// [`STAYS`]; one whose session does not open ends this process.
    pub(crate) fn watch_serving(self: &Arc<Self>, handle: &HostHandle, conversation: &str) {
        let (this, handle) = (self.clone(), handle.clone());
        let (id, began) = (ConversationId::new(conversation), Instant::now());
        std::thread::spawn(move || {
            while this.is_tried().unwrap_or(true) {
                std::thread::sleep(Duration::from_millis(500));
                let id = id.clone();
                let ask = move |core: &mut Core, now: Timestamp| (core.stands(&id), now);
                let up = match crate::call(&handle, ask) {
                    None => return, // It ends.
                    Some((Stands::Since(at), now)) => began
                        .elapsed()
                        .min(Duration::from_millis(now.0.saturating_sub(at.0))),
                    Some((Stands::Alone, _)) => began.elapsed(),
                    Some((Stands::Opens, _)) => continue,
                    Some((Stands::Fails, _)) => {
                        eprintln!("daimon-entry: its session does not open");
                        std::process::exit(1);
                    }
                };
                if up >= STAYS
                    && let Err(e) = this.opened()
                {
                    eprintln!("daimon-entry: that it opened is not written yet: {e}");
                }
            }
        });
    }

    /// Whether its release has not opened here yet.
    fn is_tried(&self) -> Result<bool, String> {
        Ok(read(&self.record)?.opened != Some(name(&self.own)))
    }

    /// Ends this process if it has not opened in time, unless it opened
    /// before.
    pub(crate) fn watch_opening(&self) -> Result<(), String> {
        let own = Some(name(&self.own));
        if !self.is_tried()? {
            return Ok(());
        }
        let record = self.record.clone();
        std::thread::spawn(move || {
            std::thread::sleep(OPENS_WITHIN);
            if !read(&record).is_ok_and(|r| r.opened == own) {
                eprintln!("daimon-entry: it did not open in time");
                std::process::exit(1);
            }
        });
        Ok(())
    }

    /// For `/v1/health` and `daimon-release status`.
    pub(crate) fn health(&self, handle: &HostHandle) -> Value {
        let mut said = json!({ "running": name(&self.own) });
        let Some((to, since)) = self.current() else {
            said["error"] = json!("`current` names no release");
            return said;
        };
        said["current"] = json!(name(&to));
        if let Some(refused) = self.stays() {
            said["did_not_open"] = json!(refused);
        } else if to != self.own {
            said["since"] = json!(since);
            said["waits"] = json!(waits(handle));
        }
        said
    }

    /// What is alerted now: why it has not crossed, or that the release did
    /// not open here.
    pub(crate) fn failing(&self, handle: &HostHandle, now_ms: u64) -> Option<(bool, String)> {
        if let Some(r) = self.stays() {
            return Some((true, format!("{} did not open: {}", r.release, r.why)));
        }
        let (to, since) = self.current()?;
        let late = now_ms.saturating_sub(u64::try_from(since).ok()? * 1000) >= LATE_MS;
        (late && to != self.own).then(|| {
            let (own, to, waits) = (name(&self.own), name(&to), waits(handle));
            (false, format!("{own} runs and current is {to}: {waits}"))
        })
    }
}

fn waits(handle: &HostHandle) -> String {
    match crate::call(handle, |core, _| core.crossing_waits()) {
        Some(Some(waits)) => waits,
        Some(None) => "nothing: it crosses now".into(),
        None => "the core did not answer".into(),
    }
}

impl daimon_core::Successor for Crossing {
    fn wanted(&self) -> bool {
        (self.current()).is_some_and(|(to, _)| to != self.own) && self.stays().is_none()
    }

    fn waits(&self) -> Option<String> {
        (intake().0 > 0).then(|| "a file that came is being read".into())
    }

    fn closes(&self) -> bool {
        let mut now = intake();
        now.1 |= now.0 == 0;
        now.1
    }
}

fn read(path: &Path) -> Result<Record, String> {
    let failed = |e: String| format!("{}: {e}", path.display());
    match std::fs::read(path) {
        Ok(body) => serde_json::from_slice(&body).map_err(|e| failed(e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Record::default()),
        Err(e) => Err(failed(e.to_string())),
    }
}

fn write(path: &Path, record: &Record) -> Result<(), String> {
    let new = path.with_extension("json.new");
    let body = serde_json::to_vec(record).map_err(|e| e.to_string())?;
    std::fs::File::create(&new)
        .and_then(|mut f| f.write_all(&body).and_then(|()| f.sync_all()))
        .and_then(|()| std::fs::rename(&new, path))
        .map_err(|e| format!("{}: {e}", path.display()))
}
