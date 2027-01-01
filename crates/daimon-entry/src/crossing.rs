//! The crossing of this entry to the release that `current`, the link beside
//! the releases, names (docs/core-rewrite-entry.md, *One pointer*). There is
//! no order nor request: the core asks at each step whether the link names
//! another release ([`Successor::wanted`]) and this process ends when the
//! conversation is at rest. Its unit starts again by the link
//! (`scripts/topic/start-topic`), which also gives the one record of the
//! Topic, `release.json`: the last release that opened, and one that did not
//! and is not tried again until the link is set again. An entry started
//! without that record never crosses.
//!
//! An earlier release goes on in the person's pause of everything, which it
//! does not know, and its `start-topic` gives a release up for good over it.
//! So nothing of it runs while one holds: this entry, which reads the pause,
//! does not leave for it then ([`Successor::waits`]), and where it died and
//! was started again it takes that refusal back ([`refused`]).
//!
//! [`Successor::wanted`]: daimon_core::Successor::wanted
//! [`Successor::waits`]: daimon_core::Successor::waits

use std::io::Write as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use daimon_core::host::HostHandle;
use daimon_core::ids::{ConversationId, Order, Timestamp};
use daimon_core::{Core, Stands};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{Flag, media, pause, rollback};

/// Where `start-topic` keeps the record.
const RECORD: &str = "DAIMON_RELEASE_RECORD";
/// How long another release may take to say which stores it reads, and how
/// much it may write: it copies the store, as `releases.py` lets it.
const SAYS_WITHIN: Duration = Duration::from_secs(5 * 60);
const SAYS_AT_MOST: u64 = 64 * 1024;
/// The status this process ends with to be started again by `current`.
pub(crate) const CROSSES: i32 = 75;
/// How long a release that is tried has to get to serve, and then its session
/// to open each time, before its process ends, which counts as one that did
/// not.
const OPENS_WITHIN: Duration = Duration::from_secs(5 * 60);
/// How long it answers with its session open, the same worker all the time,
/// before it counts as opened: one that ends in its first seconds did not.
const STAYS: Duration = Duration::from_secs(20);
/// How many times the session of a release that is tried may open without
/// staying open.
const OPENINGS: u32 = 3;
/// How many starts in an hour are alerted, of a release that had opened
/// (`scripts/topic/start-topic` keeps as many).
const STARTS: usize = 5;
const HOUR_S: u64 = 3600;
/// How long after `current` was set a conversation that has not crossed is
/// alerted.
const LATE_MS: u64 = 24 * 3600 * 1000;
/// How long after a release did not say which stores it reads it is asked again.
const ASKED_AGAIN: Duration = Duration::from_secs(60);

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
}

/// The crossing, as this entry sees it.
#[derive(Debug)]
pub(crate) struct Crossing {
    /// The directory of the release that runs.
    own: PathBuf,
    /// `current`.
    link: PathBuf,
    record: PathBuf,
    config: PathBuf,
    refused: Mutex<Option<Refused>>,
    /// It got to serve.
    serves: AtomicBool,
    /// Where a pause is written.
    paused: OnceLock<Arc<Flag>>,
    next: Arc<Mutex<Next>>,
    says_within: Duration,
}

/// What the release that `current` names says of the stores it reads
/// (`takes-over`, `state`), asked once each time that `current` is set.
#[derive(Debug, Default)]
struct Next {
    of: Option<(PathBuf, i64)>,
    /// None until it answered, and where it did not say.
    state: Option<u64>,
    asks: bool,
    asked: Option<Instant>,
}

/// What is seen of the session of a release that is tried.
struct Trial {
    began: Instant,
    /// Since when it opens; none while it is open, or has not to.
    opens: Option<Instant>,
    /// The last time it opened, and how many there were.
    last: Option<Timestamp>,
    openings: u32,
}

#[derive(Debug, PartialEq, Eq)]
enum Seen {
    /// Not enough yet.
    Tried,
    Opened,
    DidNot(&'static str),
}

impl Trial {
    fn new(began: Instant) -> Self {
        Self {
            began,
            opens: None,
            last: None,
            openings: 0,
        }
    }

    /// `now` is the core's clock, `at` this one's. No limit ends a session
    /// that is open: a turn may run in it.
    fn sees(&mut self, stands: Stands, now: Timestamp, at: Instant) -> Seen {
        let opens = self.opens.take();
        let up = match stands {
            Stands::Since(opened) => {
                if self.last.replace(opened) != Some(opened) {
                    self.openings += 1;
                }
                if self.openings > 2 * OPENINGS {
                    return Seen::DidNot("its session does not stay open");
                }
                Duration::from_millis(now.0.saturating_sub(opened.0))
            }
            Stands::Alone => STAYS,
            // Another release would not open it either.
            Stands::Account => return Seen::Tried,
            Stands::Fails => return Seen::DidNot("its session does not open"),
            Stands::Opens if self.openings >= OPENINGS => {
                return Seen::DidNot("its session does not stay open");
            }
            Stands::Opens => {
                let since = *self.opens.insert(opens.unwrap_or(at));
                return if at.duration_since(since) < OPENS_WITHIN {
                    Seen::Tried
                } else {
                    Seen::DidNot("its session did not open in time")
                };
            }
        };
        if up.min(at.duration_since(self.began)) < STAYS {
            Seen::Tried
        } else {
            Seen::Opened
        }
    }
}

/// What is read or written down now that a restart would lose, and whether
/// nothing more may begin.
static INTAKE: Mutex<(usize, bool)> = Mutex::new((0, false));

fn intake() -> MutexGuard<'static, (usize, bool)> {
    lock(&INTAKE)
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
    pub(crate) fn open(config: &Path) -> Result<Option<Self>, String> {
        let (Some(record), Some(own)) = (std::env::var_os(RECORD), daimon_core::release::dir())
        else {
            return Ok(None);
        };
        let record = PathBuf::from(record);
        let refused = refused(&record)?;
        let link = own.with_file_name("current");
        Ok(Some(Self {
            own,
            link,
            record,
            config: config.to_owned(),
            refused: Mutex::new(refused),
            serves: AtomicBool::new(false),
            paused: OnceLock::new(),
            next: Arc::default(),
            says_within: SAYS_WITHIN,
        }))
    }

    /// From here on a pause is read.
    pub(crate) fn reads_pause(&self, flag: Arc<Flag>) {
        let _ = self.paused.set(flag);
    }

    /// Why the release that is wanted is not to come yet: everything is
    /// paused, and it would go on. What is not known is not that it reads it.
    fn paused(&self, resumed: Option<Order>) -> Option<String> {
        let flag = self.paused.get()?;
        let row = match flag.with(|s| s.pause()) {
            Some(Ok(row)) => row.filter(|row| pause::holds(row, resumed))?,
            _ => return Some("whether everything is paused could not be read".into()),
        };
        let of = self.current().filter(|(to, _)| *to != self.own)?;
        let to = name(&of.0);
        if (self.state_of(of)).is_some_and(|n| n >= u64::from(rollback::PAUSES)) {
            return None;
        }
        let until = daimon_core::engine::people_time(Timestamp(row.until));
        Some(format!(
            "everything is paused until {until}, which {to} does not read: it crosses after that, or once the person sends /resume all"
        ))
    }

    /// Why the release that is wanted is not to come yet: it does not know what
    /// a microphone heard, or does not say, and a request made on that is open
    /// somewhere on this host, which may reach this conversation.
    fn asked_on_heard(&self) -> Option<String> {
        let flag = self.paused.get()?;
        let of = self.current().filter(|(to, _)| *to != self.own)?;
        let to = name(&of.0);
        if (self.state_of(of)).is_some_and(|n| n >= u64::from(rollback::HEARD)) {
            return None;
        }
        match flag.with(|s| s.on_heard(0)) {
            Some(Ok(open)) => {
                let open = open.first()?;
                Some(format!(
                    "{open} is open, and {to} would lose where it was heard"
                ))
            }
            _ => Some("whether a request made on something heard is open could not be read".into()),
        }
    }

    /// Why the release that is wanted is not to come: this being is only in the
    /// app, and it does not say that it serves such a one, by its number. Until
    /// it says one, it is not known, and this one goes on.
    fn only_in_app(&self) -> Option<String> {
        let body = std::fs::read(&self.config).ok()?;
        let config: Value = serde_json::from_slice(&body).ok()?;
        config.get("app_home").filter(|home| !home.is_null())?;
        let of = self.current().filter(|(to, _)| *to != self.own)?;
        let to = name(&of.0);
        match self.state_of(of) {
            Some(n) if n >= u64::from(rollback::APP_HOME) => None,
            Some(_) => Some(format!(
                "this being has no Telegram, and {to} cannot serve a being without it: it stays on this release"
            )),
            None => Some(format!(
                "this being has no Telegram, and {to} has not said yet whether it can serve it"
            )),
        }
    }

    /// Which stores that release reads, by its own word ([`STATE`]). It is
    /// asked apart from the core, once each time that `current` is set, and
    /// again some time after it did not say.
    ///
    /// [`STATE`]: rollback::STATE
    fn state_of(&self, of: (PathBuf, i64)) -> Option<u64> {
        let mut next = lock(&self.next);
        if next.of.as_ref() != Some(&of) {
            *next = Next {
                of: Some(of.clone()),
                ..Next::default()
            };
        }
        let due = next.asked.is_none_or(|at| at.elapsed() >= ASKED_AGAIN);
        if next.state.is_some() || next.asks || !due {
            return next.state;
        }
        next.asks = true;
        // It opens the store in a copy: beside it, as start-topic has it.
        let mut ask = media::tied(&of.0.join("bin/daimon-entry").to_string_lossy());
        ask.arg("takes-over").arg(&self.config);
        if let Some(beside) = self.record.parent() {
            ask.env("TMPDIR", beside);
        }
        let (known, within) = (self.next.clone(), self.says_within);
        std::thread::spawn(move || {
            // Also of one that does not take this Topic, and so ends badly.
            let said = media::ran(ask, SAYS_AT_MOST, within, &media::Stopped::default());
            let said = said.and_then(|(said, _)| serde_json::from_slice::<Value>(&said).ok());
            let state = said.and_then(|said| said["state"].as_u64());
            if state.is_none() {
                eprintln!("daimon-entry: the next release does not say which stores it reads");
            }
            let mut next = lock(&known);
            if next.of.as_ref() == Some(&of) {
                (next.state, next.asks, next.asked) = (state, false, Some(Instant::now()));
            }
        });
        None
    }

    /// The release `current` names now, and when it was set, in seconds.
    fn current(&self) -> Option<(PathBuf, i64)> {
        let set = std::fs::symlink_metadata(&self.link).ok()?.mtime();
        Some((std::fs::canonicalize(&self.link).ok()?, set))
    }

    /// The one it did not open with, while `current` still names it.
    fn stays(&self) -> Option<Refused> {
        let (to, set) = self.current()?;
        let refused = lock(&self.refused).clone();
        refused.filter(|r| r.release == name(&to) && r.since == set)
    }

    /// A release from before projects was refused here for what is open for
    /// them, and nothing else: this one waits for that, and then crosses.
    pub(crate) fn waits_for_projects(&self) -> Result<(), String> {
        let waits = |r: &Refused| r.why.contains(rollback::GOES_BACK_BY_ITSELF);
        if !self.stays().as_ref().is_some_and(waits) {
            return Ok(());
        }
        let mut record = read(&self.record)?;
        record.refused = None;
        write(&self.record, &record)?;
        *lock(&self.refused) = None;
        Ok(())
    }

    /// Its release opened: whatever could not start before is over.
    fn opened(&self) -> Result<(), String> {
        let mut record = read(&self.record)?;
        let own = name(&self.own);
        record.rest.remove("silent");
        record.rest.remove("said");
        record.refused = record.refused.filter(|r| r.release != own);
        record.rest.remove("trying");
        record.opened = Some(own);
        write(&self.record, &record)
    }

    /// This entry serves now: whether its release opened is seen here from
    /// now on ([`Trial`]). One that did not ends this process, unless it had
    /// opened before and only what was said is to be taken away.
    pub(crate) fn watch_serving(self: &Arc<Self>, handle: &HostHandle, conversation: &str) {
        self.serves.store(true, Ordering::Relaxed);
        let (this, handle) = (self.clone(), handle.clone());
        let id = ConversationId::new(conversation);
        std::thread::spawn(move || {
            let mut trial = Trial::new(Instant::now());
            while read(&this.record).map_or(true, |r| watched(&r, &name(&this.own))) {
                std::thread::sleep(Duration::from_millis(500));
                let id = id.clone();
                let ask = move |core: &mut Core, now: Timestamp| (core.stands(&id), now);
                let Some((stands, now)) = crate::call(&handle, ask) else {
                    return; // It ends.
                };
                match trial.sees(stands, now, Instant::now()) {
                    Seen::Tried => {}
                    Seen::Opened => {
                        if let Err(e) = this.opened() {
                            eprintln!("daimon-entry: that it opened is not written yet: {e}");
                        }
                    }
                    Seen::DidNot(_) if !this.is_tried().unwrap_or(true) => {
                        trial = Trial::new(Instant::now());
                    }
                    Seen::DidNot(why) => {
                        eprintln!("daimon-entry: {why}");
                        std::process::exit(1);
                    }
                }
            }
        });
    }

    /// Whether its release has not opened here yet.
    pub(crate) fn is_tried(&self) -> Result<bool, String> {
        Ok(read(&self.record)?.opened != Some(name(&self.own)))
    }

    /// Ends this process if it does not get to serve in time, unless its
    /// release opened before.
    pub(crate) fn watch_opening(self: &Arc<Self>) -> Result<(), String> {
        if !self.is_tried()? {
            return Ok(());
        }
        let this = self.clone();
        std::thread::spawn(move || {
            std::thread::sleep(OPENS_WITHIN);
            if !this.serves.load(Ordering::Relaxed) {
                eprintln!("daimon-entry: it did not get to serve in time");
                std::process::exit(1);
            }
        });
        Ok(())
    }

    /// What `start-topic` wrote of the last starts: that this entry keeps
    /// ending after its release opened, in words.
    pub(crate) fn keeps_ending(&self, now_ms: u64) -> Option<String> {
        let mut record = read(&self.record).ok()?;
        if let Some(why) = nobody(&record, &name(&self.own), false) {
            return Some(format!(
                "whether a release can take it was not known: {why}"
            ));
        }
        let starts = &record.rest.remove("starts")?["at"];
        let recent = |at: &&Value| at.as_u64().is_some_and(|at| at + HOUR_S > now_ms / 1000);
        let recent = starts.as_array()?.iter().filter(recent).count();
        (recent >= STARTS).then(|| format!("{} started {recent} times in an hour", name(&self.own)))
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
        // Tried again where no release could take it: that lasts until it opens.
        if let Some(why) =
            (read(&self.record).ok()).and_then(|r| nobody(&r, &name(&self.own), true))
        {
            return Some((true, format!("no release could take it: {why}")));
        }
        let (to, since) = self.current()?;
        let late = now_ms.saturating_sub(u64::try_from(since).ok()? * 1000) >= LATE_MS;
        (late && to != self.own).then(|| {
            let (own, to, waits) = (name(&self.own), name(&to), waits(handle));
            (false, format!("{own} runs and current is {to}: {waits}"))
        })
    }
}

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether it is still to be seen that this release opened: for the first time,
/// or since the person was told that the conversation did not start.
fn watched(record: &Record, own: &str) -> bool {
    record.opened.as_deref() != Some(own) || record.rest.contains_key("said")
}

/// Why no release could take the conversation (`no`), or why that was not known
/// often enough to be alerted, while this one is only tried.
fn nobody(record: &Record, own: &str, no: bool) -> Option<String> {
    let silent = record.rest.get("silent")?;
    let alerted = no || silent["times"].as_u64() >= Some(STARTS as u64);
    let lasts = record.opened.as_deref() != Some(own) && silent["no"] == json!(no) && alerted;
    lasts.then(|| silent["why"].as_str().unwrap_or_default().to_string())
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

    fn waits(&self, resumed: Option<Order>) -> Option<String> {
        let reads = (intake().0 > 0).then(|| "a file that came is being read".into());
        reads
            .or_else(|| self.only_in_app())
            .or_else(|| self.paused(resumed))
            .or_else(|| self.asked_on_heard())
    }

    fn closes(&self) -> bool {
        let mut now = intake();
        now.1 |= now.0 == 0;
        now.1
    }

    fn serves_projects(&self) -> Option<bool> {
        let state = self.state_of(self.current()?)?;
        Some(state >= u64::from(rollback::PROJECTS))
    }

    fn knows_heard(&self) -> Option<bool> {
        let state = self.state_of(self.current()?)?;
        Some(state >= u64::from(rollback::HEARD))
    }
}

/// The one it did not open with. One that the `start-topic` of an earlier
/// release gave up because everything was paused is taken back, in the record
/// too: that ends, and it does not ask again by itself.
fn refused(record: &Path) -> Result<Option<Refused>, String> {
    let mut kept = read(record)?;
    let paused = |r: &mut Refused| rollback::only_paused(&r.why);
    if kept.refused.take_if(paused).is_some() {
        write(record, &kept)?;
    }
    Ok(kept.refused)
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

#[cfg(test)]
#[path = "../tests/unit/crossing.rs"]
mod tests;
