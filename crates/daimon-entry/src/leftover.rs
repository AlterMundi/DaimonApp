//! `daimon-entry end-leftover <config.json> --session ID --pid N --start N
//! --word-of PERSON --reason TEXT` (#1893, #2080): the way on for a session that
//! does not open because a process still has it. Nothing here ends that process
//! unasked, and nothing calls this by itself. The health and the alert name the
//! process.
//!
//! It ends exactly that process, with all below it, as any other end
//! ([`lease::end`]): half done, the next worker of the session finishes it.
//! The session then opens by itself. It takes one thing: the word of a person,
//! and it is said whose. What the process answers now is told before
//! ([`Holder::told`]) and changes nothing of that; without the option that is
//! all it does. Whose word it was and why is on the disk, in `end-leftover.jsonl`
//! of the entry's directory, before the process is touched, and what came of it
//! after. The entry may be running or not.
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

const USAGE: &str = "usage: daimon-entry end-leftover <config.json> --session ID --pid N --start N [--word-of PERSON] --reason TEXT";
const WITHIN: Duration = Duration::from_secs(10);
/// How long the worker has to answer.
const ASK: Duration = Duration::from_secs(2);
/// Whose word an end was on, why and what came of it, one per line.
const RECORD: &str = "end-leftover.jsonl";

/// The command that ends this holder of a session, for whoever keeps the host
/// to fill in. The session is the one that the holder's record is of; none without it.
pub(crate) fn command(config: &Path, holder: &Holder) -> Option<String> {
    let entry = std::env::current_exe().unwrap_or_else(|_| "daimon-entry".into());
    let session = holder.session.as_ref()?;
    Some(format!(
        "{} end-leftover {} --session {session} --pid {} --start {} --word-of PERSON --reason WHY",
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
    word_of: Option<String>,
    reason: String,
}

impl Asked {
    fn of(args: &[String]) -> Option<Self> {
        let (mut session, mut pid, mut start) = (None, None, None);
        let (mut word_of, mut reason) = (None, None);
        let mut args = args.iter();
        while let Some(flag) = args.next() {
            let value = args.next()?;
            let said = Some(value.trim()).filter(|v| !v.is_empty());
            match flag.as_str() {
                "--session" => session = said,
                "--pid" => pid = value.parse().ok(),
                "--start" => start = value.parse().ok(),
                "--word-of" => word_of = Some(said?),
                "--reason" => reason = said,
                _ => return None,
            }
        }
        Some(Self {
            session: session?.into(),
            pid: pid?,
            start: start?,
            word_of: word_of.map(Into::into),
            reason: reason?.into(),
        })
    }

    /// The process it names, in the state directory whose record says so, or
    /// why there is none.
    fn find(&self, dirs: &BTreeSet<PathBuf>) -> Result<(PathBuf, ProcessId), String> {
        for dir in dirs {
            if let Some(p) = lease::left(dir, &self.session, self.pid, self.start)? {
                return Ok((dir.clone(), p));
            }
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

fn record(dir: &Path, asked: &Asked, state: &str) -> std::io::Result<()> {
    let line = json!({ "at": now(), "state": state, "word_of": asked.word_of, "reason": asked.reason,
        "session": asked.session, "pid": asked.pid, "start": asked.start });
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
    let (dir, p) = asked.find(&dirs).map_err(refused)?;
    let holder = Holder {
        pid: p.pid,
        start: p.start,
        stopped: !p.goes_on(),
        session: None,
        unwritten: lease::says_unwritten(&dir, &asked.session, &p, ASK),
    };
    let told = format!("process {}: {}", p.pid, holder.told().1);
    if asked.word_of.is_none() {
        return Err(refused(format!("{told} Ask again with --word-of PERSON")));
    }
    let unwritten = |e| refused(format!("who asks for it cannot be written: {e}"));
    record(&config.dir, &asked, "asked").map_err(unwritten)?;
    eprintln!("{told}");
    // Writing it took time.
    let ended = asked.find(&dirs).and_then(|(dir, p)| {
        if lease::end(Some(&dir), &p, WITHIN) {
            Ok(())
        } else {
            Err(format!("process {} was not seen to end: ask again", p.pid))
        }
    });
    let state = ended.as_ref().map_or_else(String::as_str, |()| "ended");
    if let Err(e) = record(&config.dir, &asked, state) {
        eprintln!("daimon-entry end-leftover: what came of it is not written: {e}");
    }
    ended.map_err(refused)?;
    let ended = json!({ "session": asked.session, "pid": asked.pid, "start": asked.start });
    Ok(json!({ "ok": true, "ended": ended }))
}
