//! `daimon-entry end-leftover <config.json> --session ID --pid N --start N
//! --by WHO --reason TEXT [--stopped]` (#1893, #2080): the way on for a session
//! that does not open because a process still has it. Nothing here ends that
//! process unasked, and nothing calls this by itself. The health and the alert
//! name the process.
//!
//! It ends exactly that process, with all below it, as any other end
//! ([`lease::end`]): half done, the next worker of the session finishes it.
//! The session then opens by itself. A process that is stopped was paused by
//! somebody, and is ended only with `--stopped`. Who asked and why is on the
//! disk, in `end-leftover.jsonl` of the entry's directory, before the process
//! is touched, and what came of it after. The entry may be running or not.
//! Exit 0 ended, 1 refused, 2 a bad invocation.

use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use daimon_core::contract::Holder;
use daimon_core::ids::HarnessName;
use daimon_core::lease;
use daimon_core::process::ProcessId;
use serde_json::{Value, json};

use crate::{Config, EntryLauncher, now, state_dir};

const USAGE: &str = "usage: daimon-entry end-leftover <config.json> --session ID --pid N --start N --by WHO --reason TEXT [--stopped]";
const WITHIN: Duration = Duration::from_secs(10);
/// Who asked for an end, why and what came of it, one per line.
const RECORD: &str = "end-leftover.jsonl";

/// The command that ends this holder of a session, for whoever keeps the host
/// to fill in. That a paused one needs `--stopped` is not in it: that takes a
/// person's word.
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
}

impl Asked {
    fn of(args: &[String]) -> Option<Self> {
        let (mut session, mut pid, mut start) = (None, None, None);
        let (mut by, mut reason, mut stopped) = (None, None, false);
        let mut args = args.iter();
        while let Some(flag) = args.next() {
            if flag == "--stopped" {
                stopped = true;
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
        })
    }

    /// The process it names, in the state directory whose record says so, or
    /// why it is not to be ended now.
    fn find(&self, dirs: &BTreeSet<PathBuf>) -> Result<(PathBuf, ProcessId), String> {
        for dir in dirs {
            let Some(p) = lease::left(dir, &self.session, self.pid, self.start)? else {
                continue;
            };
            // A stop that is of an end begun is nobody's pause.
            if !p.goes_on() && !self.stopped && !lease::being_ended(dir, &p) {
                return Err(format!(
                    "process {} is stopped: somebody paused it, and may want it to go on. With their word, or a person's, ask again with --stopped",
                    p.pid
                ));
            }
            return Ok((dir.clone(), p));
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

fn record(dir: &Path, asked: &Asked, was_stopped: bool, state: &str) -> std::io::Result<()> {
    let line = json!({ "at": now(), "state": state, "by": asked.by, "reason": asked.reason,
        "session": asked.session, "pid": asked.pid, "start": asked.start, "stopped": was_stopped });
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
    let (_, p) = asked.find(&dirs).map_err(refused)?;
    let stopped = !p.goes_on();
    let unwritten = |e| refused(format!("who asks for it cannot be written: {e}"));
    record(&config.dir, &asked, stopped, "asked").map_err(unwritten)?;
    // Writing it took time.
    let ended = asked.find(&dirs).and_then(|(dir, p)| {
        if lease::end(Some(&dir), &p, WITHIN) {
            Ok(())
        } else {
            Err(format!("process {} was not seen to end: ask again", p.pid))
        }
    });
    let state = ended.as_ref().map_or_else(String::as_str, |()| "ended");
    if let Err(e) = record(&config.dir, &asked, stopped, state) {
        eprintln!("daimon-entry end-leftover: what came of it is not written: {e}");
    }
    ended.map_err(refused)?;
    let ended = json!({ "session": asked.session, "pid": asked.pid, "start": asked.start });
    Ok(json!({ "ok": true, "ended": ended }))
}
