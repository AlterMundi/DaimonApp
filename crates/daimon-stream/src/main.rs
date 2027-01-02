//! `daimon-stream knows INDEX PERSON`: tells the index of a being what is known
//! of its conversations, for who moves one here or makes it again. It reads one
//! on each line:
//!
//! `{"id": "CHAT:THREAD", "session": 5, "native": "…", "store": "…/core.sqlite",
//!   "name": "…", "status": "127.0.0.1:PORT"}`
//!
//! What the clients call it is worked out here and nowhere else. All of them go
//! in, or none does and it says which line is wrong.

#![forbid(unsafe_code)]

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use daimon_stream::{Conversation, Index, topic};
use serde::Deserialize;

/// A conversation, as it is told.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Said {
    id: String,
    session: Option<i64>,
    /// The native thread of its session in the Gateway.
    #[serde(default)]
    native: Option<String>,
    store: PathBuf,
    name: String,
    #[serde(default)]
    status: Option<String>,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [what, index, person] = args.as_slice() else {
        return usage();
    };
    if what != "knows" {
        return usage();
    }
    match knows(Path::new(index), person, std::io::stdin().lock()) {
        Ok(all) => {
            println!("{all}");
            ExitCode::SUCCESS
        }
        Err(why) => {
            eprintln!("daimon-stream: {why}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> ExitCode {
    eprintln!("usage: daimon-stream knows INDEX PERSON");
    ExitCode::from(2)
}

/// How many were told.
fn knows(index: &Path, person: &str, lines: impl BufRead) -> Result<usize, String> {
    let all = (lines.lines().enumerate())
        .map(|(n, line)| {
            let line = line.map_err(|e| e.to_string())?;
            read(&line).map_err(|why| format!("line {}: {why}", n + 1))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut index = Index::open(index, person).map_err(|e| e.to_string())?;
    index.know_all(&all).map_err(|e| e.to_string())?;
    Ok(all.len())
}

fn read(line: &str) -> Result<Conversation, String> {
    let said: Said = serde_json::from_str(line).map_err(|e| e.to_string())?;
    let (chat, thread) = said.id.split_once(':').ok_or("it is not CHAT:THREAD")?;
    let number = |n: &str| n.parse::<i64>().map_err(|e| format!("{n}: {e}"));
    let thread = (!thread.is_empty()).then(|| number(thread)).transpose()?;
    let chat = number(chat)?;
    let native = said.native.as_deref();
    Ok(Conversation {
        topic: (said.session).map(|session| topic(session, chat, thread, native)),
        session: said.session,
        store: said.store,
        name: said.name,
        status: said.status,
        id: said.id,
    })
}

#[cfg(test)]
#[path = "../tests/unit/knows.rs"]
mod tests;
