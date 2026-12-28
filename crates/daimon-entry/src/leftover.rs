//! `daimon-entry end-leftover <config.json> --session ID --pid N --start N
//! --by WHO --reason TEXT [--stopped] [--unwritten]` (#1893, #2080): the way on
//! for a session that does not open because a process still has it. Nothing here ends that
//! process unasked, and nothing calls this by itself. The health and the alert
//! name the process.
//!
//! It ends exactly that process, with all below it, as any other end
//! ([`lease::end`]): half done, the next worker of the session finishes it.
//! The session then opens by itself. A process that is stopped was paused by
//! somebody, and is ended only with `--stopped`. `--unwritten` accepts that an
//! answer is lost that it could not write: it is needed where that is known, and
//! where it is not known whether there is one. Only the worker itself, asked now,
//! takes that need away. A process that is stopped, or known to have such an
//! answer, is ended only on a person's word. Where that is not known, whoever
//! keeps the host may give the flag once they saw that it is hung. What is known
//! of it is said before it is ended. Who asked and why is on the disk, in `end-leftover.jsonl`
//! of the entry's directory, before the process is touched, and what came of it
//! after. The entry may be running or not.
//! Exit 0 ended, 1 refused, 2 a bad invocation.

use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use daimon_core::contract::Holder;
use daimon_core::ids::HarnessName;
use daimon_core::process::ProcessId;
use daimon_core::{Store, lease};
use serde_json::{Value, json};

use crate::{Config, EntryLauncher, now, state_dir};

const USAGE: &str = "usage: daimon-entry end-leftover <config.json> --session ID --pid N --start N --by WHO --reason TEXT [--stopped] [--unwritten]";
const WITHIN: Duration = Duration::from_secs(10);
/// How long the worker has to answer.
const ASK: Duration = Duration::from_secs(2);
const STOPPED: &str = "--stopped";
const UNWRITTEN: &str = "--unwritten";
/// Who asked for an end, why and what came of it, one per line.
const RECORD: &str = "end-leftover.jsonl";

/// The command that ends this holder of a session, for whoever keeps the host
/// to fill in. The flags it needs are said beside it ([`needs`]), not in it.
/// The session is the one that the holder's record is of; none without it.
pub(crate) fn command(config: &Path, holder: &Holder) -> Option<String> {
    let entry = std::env::current_exe().unwrap_or_else(|_| "daimon-entry".into());
    let session = holder.session.as_ref()?;
    Some(format!(
        "{} end-leftover {} --session {session} --pid {} --start {} --by WHO --reason WHY",
        entry.display(),
        config.display(),
        holder.pid,
        holder.start,
    ))
}

/// What the end of this holder takes besides, if anything.
pub(crate) fn needs(holder: &Holder) -> Option<String> {
    Known {
        stopped: holder.stopped,
        unwritten: holder.unwritten,
        unread: false,
    }
    .needs()
}

/// Why there is none.
pub(crate) const NO_COMMAND: &str = "the record that names the process does not say its session";

pub(crate) fn cli(args: &[String]) -> i32 {
    match end(args) {
        Ok(out) => {
            println!("{out}");
            0
        }
        Err((code, e)) => {
            eprintln!("daimon-entry end-leftover: {e}");
            code
        }
    }
}

struct Asked {
    session: String,
    pid: u32,
    start: u64,
    by: String,
    reason: String,
    stopped: bool,
    unwritten: bool,
}

/// What is known of the process that is to be ended.
#[derive(Clone, Copy)]
struct Known {
    stopped: bool,
    /// Whether it has an answer that it could not write, if that is known.
    unwritten: Option<bool>,
    /// What the entry keeps of that cannot be read: it may be known.
    unread: bool,
}

impl Known {
    /// As the health, the alert and the notice have it from the core
    /// ([`lease::known_unwritten`]), and the worker is asked now.
    fn of(config: &Config, dir: &Path, session: &str, p: &ProcessId) -> Self {
        let now = lease::says_unwritten(dir, session, p, ASK);
        let kept = Store::keeps_unwritten(&config.dir.join("core.sqlite"), p.pid, p.start);
        if let Err(e) = &kept {
            eprintln!(
                "what the entry keeps of process {} cannot be read: {e}",
                p.pid
            );
        }
        let before = lease::unwritten(dir, p) || kept.as_ref().is_ok_and(|kept| *kept);
        let unwritten = lease::known_unwritten(now, before);
        Self {
            stopped: !p.goes_on(),
            unwritten,
            unread: unwritten.is_none() && kept.is_err(),
        }
    }

    /// What its end takes, in words.
    fn needs(self) -> Option<String> {
        let flags = self.flags().join(" and ");
        if flags.is_empty() {
            None
        } else if self.takes_a_person() {
            Some(format!("only with a person's word, and with {flags} too"))
        } else {
            Some(format!(
                "with {flags} too, by whoever keeps the host, once seen that it is hung: an answer may be lost"
            ))
        }
    }

    /// The flags that its end takes.
    fn flags(self) -> Vec<&'static str> {
        let stopped = self.stopped.then_some(STOPPED);
        let loses = (self.unwritten != Some(false)).then_some(UNWRITTEN);
        stopped.into_iter().chain(loses).collect()
    }

    /// Somebody paused it, or an answer is known to be lost. That it is not known
    /// is no dead end: whoever keeps the host looks, and decides.
    fn takes_a_person(self) -> bool {
        self.stopped || self.unwritten == Some(true) || self.unread
    }

    fn text(self) -> String {
        let runs = if self.stopped {
            "is stopped: somebody paused it, and may want it to go on"
        } else {
            "runs"
        };
        let answer = match self.unwritten {
            Some(true) => "it has an answer that it could not write, and its end loses it",
            Some(false) => "it says that it has no answer that is not written",
            None => {
                "whether it has an answer that it could not write is not known, and its end may lose one"
            }
        };
        format!("{runs}; {answer}")
    }
}

impl Asked {
    fn of(args: &[String]) -> Option<Self> {
        let (mut session, mut pid, mut start) = (None, None, None);
        let (mut by, mut reason) = (None, None);
        let (mut stopped, mut unwritten) = (false, false);
        let mut args = args.iter();
        while let Some(flag) = args.next() {
            if flag == STOPPED {
                stopped = true;
                continue;
            }
            if flag == UNWRITTEN {
                unwritten = true;
                continue;
            }
            let value = args.next()?;
            let said = Some(value.trim()).filter(|v| !v.is_empty());
            match flag.as_str() {
                "--session" => session = said,
                "--pid" => pid = value.parse().ok(),
                "--start" => start = value.parse().ok(),
                "--by" => by = said,
                "--reason" => reason = said,
                _ => return None,
            }
        }
        Some(Self {
            session: session?.into(),
            pid: pid?,
            start: start?,
            by: by?.into(),
            reason: reason?.into(),
            stopped,
            unwritten,
        })
    }

    /// The process it names, in the state directory whose record says so, or
    /// why it is not to be ended now.
    fn find(
        &self,
        config: &Config,
        dirs: &BTreeSet<PathBuf>,
    ) -> Result<(PathBuf, ProcessId, Known), String> {
        for dir in dirs {
            let Some(p) = lease::left(dir, &self.session, self.pid, self.start)? else {
                continue;
            };
            let known = Known::of(config, dir, &self.session, &p);
            let given = [(STOPPED, self.stopped), (UNWRITTEN, self.unwritten)];
            let mut needs = known.flags();
            needs.retain(|flag| !given.contains(&(*flag, true)));
            // An end begun was decided: its stop is nobody's pause.
            if !needs.is_empty() && !lease::being_ended(dir, &p) {
                let who = if known.takes_a_person() {
                    "Only with a person's word,"
                } else {
                    "Whoever keeps the host may, once seen that it is hung,"
                };
                return Err(format!(
                    "process {} {}. {who} ask again with {}",
                    p.pid,
                    known.text(),
                    needs.join(" and ")
                ));
            }
            return Ok((dir.clone(), p, known));
        }
        let has = dirs.iter().find_map(|d| lease::holder(d, &self.session));
        let has = has.map_or_else(String::new, |p| {
            format!(
                ". Process {} (start {}) has the session now",
                p.pid, p.start
            )
        });
        Err(format!(
            "no process {} with start {} runs that session {} names: nothing was ended{has}",
            self.pid, self.start, self.session
        ))
    }
}

fn record(dir: &Path, asked: &Asked, known: Known, state: &str) -> std::io::Result<()> {
    let line = json!({ "at": now(), "state": state, "by": asked.by, "reason": asked.reason,
        "session": asked.session, "pid": asked.pid, "start": asked.start,
        "stopped": known.stopped, "unwritten": known.unwritten });
    let mut file = std::fs::File::options()
        .create(true)
        .append(true)
        .open(dir.join(RECORD))?;
    file.write_all(format!("{line}\n").as_bytes())?;
    file.sync_all()?;
    std::fs::File::open(dir)?.sync_all()
}

fn end(args: &[String]) -> Result<Value, (i32, String)> {
    let usage = || (2, USAGE.to_string());
    let (path, rest) = args.split_first().ok_or_else(usage)?;
    let asked = Asked::of(rest).ok_or_else(usage)?;
    let config = Config::read(Path::new(path)).map_err(|e| (2, e))?;
    let launcher = EntryLauncher::of(&config, &std::sync::Arc::default()).map_err(|e| (2, e))?;
    let mut dirs = BTreeSet::from([launcher.state_dir.clone()]);
    dirs.extend(launcher.adapters.keys().filter_map(|harness| {
        let command = launcher.adapter_command(
            &HarnessName::new(harness),
            &crate::settings::Choice::default(),
        )?;
        state_dir(&command)
    }));
    let refused = |e| (1, e);
    let (_, p, known) = asked.find(&config, &dirs).map_err(refused)?;
    let unwritten = |e| refused(format!("who asks for it cannot be written: {e}"));
    record(&config.dir, &asked, known, "asked").map_err(unwritten)?;
    eprintln!("process {} {}", p.pid, known.text());
    // Writing it took time.
    let ended = asked.find(&config, &dirs).and_then(|(dir, p, _)| {
        if lease::end(Some(&dir), &p, WITHIN) {
            Ok(())
        } else {
            Err(format!("process {} was not seen to end: ask again", p.pid))
        }
    });
    let state = ended.as_ref().map_or_else(String::as_str, |()| "ended");
    if let Err(e) = record(&config.dir, &asked, known, state) {
        eprintln!("daimon-entry end-leftover: what came of it is not written: {e}");
    }
    ended.map_err(refused)?;
    let ended = json!({ "session": asked.session, "pid": asked.pid, "start": asked.start });
    Ok(json!({ "ok": true, "ended": ended }))
}

#[cfg(test)]
#[path = "../tests/unit/leftover.rs"]
mod tests;
