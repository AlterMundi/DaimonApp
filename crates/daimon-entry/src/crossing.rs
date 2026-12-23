//! What a topic writes down of a crossing (`DIR/crossing.json`), and what a
//! start does with it. A crossing begins when the entry sees that `current`
//! names another release, and is over once that one is ready: nothing is
//! written then, and `current` alone says what runs.
//!
//! A start that fails before it is ready is a crossing that did not happen:
//! the unit starts `current` again, and that process gives its place (same
//! pid, `exec`) to the release that left. That one serves, says why, and
//! does not try the other again; nor does any later start, until `current` is
//! named anew, which every `update` does, also of the same release. If the one
//! that left does not start either, a person is told and nothing is tried any
//! more.

use std::os::unix::fs::MetadataExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::http::{self, Sent};
use crate::release::{self, Release};

/// How long a crossing's start may take to be ready.
const START: Duration = Duration::from_secs(120);
/// How often the alert that nothing starts is tried, and how far apart: its
/// relay may be down too.
const TELLS: u32 = 5;
const TELL_AGAIN: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    /// `from` runs, and is to leave.
    Leaving,
    /// `to` starts.
    Starting,
    /// `to` did not start, or said that it could not: `from` serves.
    Back,
    /// `from` starts again, after `to` did not.
    Returning,
    /// Neither started.
    Neither,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Record {
    /// The release that left, or is to.
    pub from: String,
    /// The one that `current` named.
    pub to: String,
    /// `current` as it was then: named anew, it is asked again.
    pub asked: String,
    pub stage: Stage,
    /// Why it did not happen.
    pub why: String,
    /// A person was told that neither starts.
    #[serde(default)]
    pub told: bool,
}

impl Record {
    pub fn leaving(from: &str, to: &str, asked: &str) -> Self {
        Self {
            from: from.into(),
            to: to.into(),
            asked: asked.into(),
            stage: Stage::Leaving,
            why: String::new(),
            told: false,
        }
    }
}

/// The record of one topic.
#[derive(Debug, Clone)]
pub(crate) struct File(PathBuf);

impl File {
    pub fn of(dir: &Path) -> Self {
        Self(dir.join("crossing.json"))
    }

    /// The crossing on record; one that cannot be read is none.
    pub fn read(&self) -> Option<Record> {
        let bytes = std::fs::read(&self.0).ok()?;
        serde_json::from_slice(&bytes)
            .inspect_err(|e| eprintln!("daimon-entry: {}: {e}", self.0.display()))
            .ok()
    }

    pub fn write(&self, record: &Record) -> Result<(), String> {
        let write = || {
            let new = self.0.with_extension("new");
            let mut file = std::fs::File::create(&new)?;
            serde_json::to_writer(&mut file, record)?;
            file.sync_all()?;
            std::fs::rename(&new, &self.0)?;
            std::fs::File::open(self.0.parent().unwrap_or(Path::new(".")))?.sync_all()
        };
        write().map_err(|e: std::io::Error| format!("{}: {e}", self.0.display()))
    }

    pub fn clear(&self) {
        if let Err(e) = std::fs::remove_file(&self.0)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("daimon-entry: {}: {e}", self.0.display());
        }
    }
}

/// `current` as it is now: the release, and which naming of it this is.
pub(crate) fn asked(release: &Release) -> Result<(String, String), String> {
    let name = release.current()?;
    let link = release.link();
    let meta = std::fs::symlink_metadata(&link).map_err(|e| format!("{}: {e}", link.display()))?;
    let at = format!("{name}@{}.{:09}", meta.mtime(), meta.mtime_nsec());
    Ok((name, at))
}

/// What a start does first.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// It starts as always; `Some`: the crossing on record is this now.
    Start(Option<Record>),
    /// The release that left takes its place.
    GoBack(Record),
    /// Nothing starts.
    Stop(Record),
}

fn step(me: &str, current: &str, asked: &str, record: Record) -> Step {
    if me != current {
        // Another start gave it its place.
        return Step::Start(Some(record));
    }
    if record.asked != asked || record.to != current {
        // A person asked anew.
        return Step::Start((record.from != current).then(|| Record {
            to: current.into(),
            asked: asked.into(),
            stage: Stage::Starting,
            why: String::new(),
            told: false,
            ..record
        }));
    }
    let died = "it ended before it was ready";
    let to = record.to.clone();
    match record.stage {
        Stage::Leaving => Step::Start(Some(Record {
            stage: Stage::Starting,
            ..record
        })),
        Stage::Starting => Step::GoBack(Record {
            stage: Stage::Returning,
            why: format!("{to} did not start: {died}"),
            ..record
        }),
        Stage::Back => Step::GoBack(Record {
            stage: Stage::Returning,
            ..record
        }),
        Stage::Returning => Step::Stop(neither(record, died)),
        Stage::Neither => Step::Stop(record),
    }
}

fn neither(record: Record, why: &str) -> Record {
    Record {
        stage: Stage::Neither,
        why: format!("{}; {} did not start: {why}", record.why, record.from),
        ..record
    }
}

/// A start that a crossing waits for.
pub(crate) struct Trial {
    file: File,
    config: PathBuf,
    /// Taken once it is known how it ended.
    record: Mutex<Option<Record>>,
}

/// Before anything else of a start. Returns only if this process is to start.
pub(crate) fn gate(config: &Path, release: Option<&Release>) -> Arc<Trial> {
    let raw = release::resolved(config, None).unwrap_or_default();
    let file = File::of(Path::new(raw["dir"].as_str().unwrap_or_default()));
    let trial = |record| {
        Arc::new(Trial {
            file: file.clone(),
            config: config.into(),
            record: Mutex::new(record),
        })
    };
    // Only a unit that follows `current` crosses.
    let Some(release) = release.filter(|r| r.follows()) else {
        return trial(None);
    };
    let (Some(record), Ok((current, asked))) = (file.read(), asked(release)) else {
        return trial(None);
    };
    let record = match step(release.name(), &current, &asked, record) {
        Step::Start(None) => {
            file.clear();
            None
        }
        Step::Start(Some(record)) => {
            let begins = matches!(record.stage, Stage::Starting | Stage::Returning);
            if let Err(e) = file.write(&record) {
                eprintln!("daimon-entry failed: {e}");
                std::process::exit(1);
            }
            Some(record).filter(|_| begins)
        }
        Step::GoBack(record) => {
            let failed = file.write(&record).err().unwrap_or_else(|| {
                eprintln!("daimon-entry: {}; {} serves", record.why, record.from);
                let program = release.of_name(&record.from).join("bin/daimon-entry");
                let e = Command::new(&program)
                    .arg0(release.link().join("bin/daimon-entry"))
                    .arg(config)
                    .exec();
                format!("{}: {e}", program.display())
            });
            stop(&file, &raw, neither(record, &failed));
        }
        Step::Stop(record) => stop(&file, &raw, record),
    };
    let trial = trial(record);
    if trial.lock().is_some() {
        let late = trial.clone();
        std::thread::spawn(move || {
            std::thread::sleep(START);
            if late.lock().is_some() {
                late.failed(&format!("it was not ready in {} s", START.as_secs()));
                std::process::exit(1);
            }
        });
    }
    trial
}

impl Trial {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Record>> {
        self.record.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// This process serves.
    pub fn ready(&self) {
        let Some(record) = self.lock().take() else {
            return;
        };
        if record.stage == Stage::Starting {
            return self.file.clear();
        }
        let back = Record {
            stage: Stage::Back,
            ..record
        };
        if let Err(e) = self.file.write(&back) {
            eprintln!("daimon-entry: {e}");
        }
    }

    /// It ends before it was ready: the unit's next start knows what to do.
    pub fn failed(&self, why: &str) {
        let Some(record) = self.lock().take() else {
            return;
        };
        let record = if record.stage == Stage::Starting {
            Record {
                stage: Stage::Back,
                why: format!("{} did not start: {why}", record.to),
                ..record
            }
        } else {
            neither(record, why)
        };
        if record.stage == Stage::Neither {
            let raw = release::resolved(&self.config, None).unwrap_or_default();
            stop(&self.file, &raw, record);
        }
        if let Err(e) = self.file.write(&record) {
            eprintln!("daimon-entry: {e}");
        }
    }
}

/// Neither release starts: a person is told, once, and nothing is tried
/// again. The unit starts this a few times more and gives up (its start
/// limit), which leaves it `failed`.
fn stop(file: &File, raw: &Value, mut record: Record) -> ! {
    eprintln!("daimon-entry: nothing starts: {}", record.why);
    if let Err(e) = file.write(&record) {
        eprintln!("daimon-entry: {e}");
    }
    if !record.told {
        record.told = true;
        let text = format!(
            "This topic is down: neither {} nor {} starts. {}. Nothing more is tried, and messages wait. Correct it and run `core_topics.py update` (or `rollback`), which starts it again.",
            record.to, record.from, record.why
        );
        tell(raw, &text);
        if let Err(e) = file.write(&record) {
            eprintln!("daimon-entry: {e}");
        }
    }
    std::process::exit(1)
}

/// Straight to the topic: no core runs that could hold a delivery.
fn tell(raw: &Value, text: &str) {
    let id = raw["conversation"]["id"].as_str().unwrap_or_default();
    let (chat, thread) = id.split_once(':').unwrap_or((id, "0"));
    let body = json!({
        "chat_id": chat.parse::<i64>().unwrap_or(0),
        "message_thread_id": thread.parse::<i64>().unwrap_or(0),
        "text": text.chars().take(4_000).collect::<String>(),
    });
    let api = raw["telegram"].as_str().unwrap_or_default();
    let url = format!("{api}/sendMessage");
    for n in 1..=TELLS {
        let kind = [("Content-Type", "application/json")];
        let sent = http::post(&url, &kind, body.to_string().as_bytes(), START);
        // One that may have arrived is not sent twice.
        if !matches!(
            sent,
            Sent::Refused
                | Sent::Answered {
                    status: 429 | 500..=599,
                    ..
                }
        ) {
            return;
        }
        if n < TELLS {
            std::thread::sleep(TELL_AGAIN);
        }
    }
    eprintln!("daimon-entry: nobody could be told");
}

#[cfg(test)]
#[path = "../tests/unit/crossing.rs"]
mod tests;
