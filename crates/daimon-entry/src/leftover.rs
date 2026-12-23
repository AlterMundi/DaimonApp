//! `daimon-entry end-leftover <config.json> --session ID --pid N --start N`
//! (#1893): the way on for a session that does not open because a process,
//! not proven to be of this state directory, may still write it. The health
//! names all three (`processes`, with `left`), and so does the notice in the
//! conversation. It ends exactly that process, with all below it, and the
//! session opens by itself. The entry may be running or not: the records say
//! who it is, and nothing is written. Exit 0 ended, 1 refused, 2 a bad
//! invocation.

use std::collections::BTreeSet;

use daimon_core::ids::HarnessName;
use daimon_core::lease;
use serde_json::json;

use crate::{Config, EntryLauncher, state_dir};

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

fn end(args: &[String]) -> Result<String, (i32, String)> {
    let usage = || {
        let text = "usage: daimon-entry end-leftover <config.json> --session ID --pid N --start N";
        (2, text.to_string())
    };
    let [path, rest @ ..] = args else {
        return Err(usage());
    };
    let (mut session, mut pid, mut start) = (None, None, None);
    for pair in rest.chunks(2) {
        match pair {
            [flag, value] if flag == "--session" => session = Some(value),
            [flag, value] if flag == "--pid" => pid = value.parse::<u32>().ok(),
            [flag, value] if flag == "--start" => start = value.parse::<u64>().ok(),
            _ => return Err(usage()),
        }
    }
    let (Some(session), Some(pid), Some(start)) = (session, pid, start) else {
        return Err(usage());
    };
    let config: Config = std::fs::read(path)
        .map_err(|e| e.to_string())
        .and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()))
        .map_err(|e| (2, format!("bad config: {e}")))?;
    let launcher = EntryLauncher::of(&config, &std::sync::Arc::default()).map_err(|e| (2, e))?;
    let mut dirs = BTreeSet::from([launcher.state_dir.clone()]);
    dirs.extend(launcher.adapters.keys().filter_map(|harness| {
        let command = launcher.adapter_command(
            &HarnessName::new(harness),
            &crate::settings::Choice::default(),
        )?;
        state_dir(&command)
    }));
    for dir in dirs {
        if lease::end_left(&dir, session, pid, start).map_err(|e| (1, e))? {
            let ended = json!({ "session": session, "pid": pid, "start": start });
            return Ok(json!({ "ok": true, "ended": ended }).to_string());
        }
    }
    Err((
        1,
        format!(
            "no process {pid} with start {start} runs that session {session} names: nothing was ended"
        ),
    ))
}
