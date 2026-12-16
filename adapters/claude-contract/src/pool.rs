//! The Claude account pool (#1628): which seat a session runs on.
//!
//! The pool belongs to the old engine and both engines use it at once, so
//! this holds no rule of its own: `seat.py` asks the old engine's broker
//! (docs/claude-credential-pool.md), on the same files and locks. The owner
//! selects it with `--option account-pool=POOL_FILE` and
//! `--option account-pool-broker=PATH/account-pool.py`.

use std::io::{Read as _, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use daimon_adapter_kit::Args;
use daimon_core::model::RefusalReason;
use serde_json::{Value, json};

const SEAT: &str = include_str!("seat.py");
/// The variable that puts Claude on a seat.
const CONFIG_DIR: &str = "CLAUDE_CONFIG_DIR";
/// The broker checks logins one after another, each up to 8 s, and may copy a
/// long history.
const WAIT: Duration = Duration::from_secs(120);
/// How many window readings wait for the end of a turn.
const READINGS: usize = 64;

/// Why a session has no seat now, and when it may (milliseconds since the
/// epoch).
pub type Refusal = (RefusalReason, Option<u64>);

/// Where a session is, for the broker.
pub struct Session<'a> {
    pub native: &'a str,
    pub workspace: &'a Path,
    /// It has turns, so its history must exist.
    pub started: bool,
    /// Claude does nothing that its end would cut: it may move.
    pub idle: bool,
    /// A person wrote what it is about to answer (the pool's breaker).
    pub human: bool,
}

pub struct Pool {
    file: String,
    broker: String,
    home: String,
    /// The seat Claude runs on: its slot and its directory.
    seat: Option<(String, String)>,
    /// What the provider said of this seat's windows, not recorded yet.
    windows: Vec<Value>,
    /// The seat refused work until then (seconds since the epoch), also when
    /// the window has no name the pool knows.
    limit: Option<u64>,
}

/// Variables that would take Claude off the seat's own login, to a key, a
/// token or another provider.
fn pays_elsewhere(name: &str) -> bool {
    name.starts_with("ANTHROPIC_")
        || name.starts_with("CLAUDE_CODE_USE_")
        || name == "CLAUDE_CODE_OAUTH_TOKEN"
}

/// Runs `seat.py`; None when the pool could not answer.
fn ask(broker: &str, file: &str, request: &Value) -> Option<String> {
    let mut child = Command::new("/usr/bin/python3")
        .args(["-B", "-c", SEAT, broker, file])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let (mut input, mut output) = (child.stdin.take()?, child.stdout.take()?);
    let _ = input.write_all(request.to_string().as_bytes());
    drop(input);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = tx.send(output.read_to_string(&mut text).ok().map(|_| text));
    });
    let text = rx.recv_timeout(WAIT).ok().flatten();
    if text.is_none() {
        let _ = child.kill();
    }
    let done = child.wait().is_ok_and(|s| s.success());
    text.filter(|_| done)
}

impl Pool {
    /// The pool the owner selected, if any. The harness's environment then
    /// keeps only the seat's own way to pay.
    pub fn configured(args: &mut Args) -> Result<Option<Self>, String> {
        let file = args.option("account-pool").map(String::from);
        let broker = args.option("account-pool-broker").map(String::from);
        let (file, broker) = match (file, broker) {
            (None, None) => return Ok(None),
            (Some(f), Some(b)) => (f, b),
            _ => return Err("account-pool and account-pool-broker go together".into()),
        };
        let home = args.env.iter().find(|(k, _)| k == "HOME");
        let home = home.ok_or("the account pool needs --env HOME")?.1.clone();
        args.env.retain(|(k, _)| !pays_elsewhere(k));
        Ok(Some(Self {
            file,
            broker,
            home,
            seat: None,
            windows: Vec::new(),
            limit: None,
        }))
    }

    /// A `rate_limit_event`: the seat's window, for both engines.
    pub fn read(&mut self, info: &Value) {
        // Past its plan's quota a seat would be charged by use: it is out.
        let out = info["isUsingOverage"] == true || info["status"] == "rejected";
        let status = if out {
            &json!("rejected")
        } else {
            &info["status"]
        };
        // The reset of paid use says nothing of the plan's quota.
        let plan = out && info["rateLimitType"] != "overage";
        self.limit = info["resetsAt"].as_u64().filter(|_| plan);
        if self.windows.len() < READINGS {
            self.windows
                .push(json!({ "window": info["rateLimitType"], "status": status,
                "utilization": info["utilization"], "resetsAt": info["resetsAt"] }));
        }
    }

    fn request(&mut self, native: &str, take: &Value) -> Value {
        json!({ "native": native, "directory": self.seat.as_ref().map(|s| &s.1),
                "windows": std::mem::take(&mut self.windows), "limit": self.limit.take(), "take": take })
    }

    /// Records what the turn showed, without holding up its answer. A refusal
    /// is recorded at once: the next turn must know of it.
    pub fn record(&mut self, native: &str) {
        if self.windows.is_empty() && self.limit.is_none() {
            return;
        }
        let refused = self.limit.is_some();
        let request = self.request(native, &Value::Null);
        let (broker, file) = (self.broker.clone(), self.file.clone());
        let recording = std::thread::spawn(move || ask(&broker, &file, &request));
        if refused {
            let _ = recording.join();
        }
    }

    /// Takes the session's seat for a turn and puts it in the harness's
    /// environment, once what the provider said of it is recorded. Returns
    /// whether the seat is another one than before, and the history it holds.
    pub fn take(
        &mut self,
        args: &mut Args,
        session: &Session<'_>,
    ) -> Result<(bool, Option<String>), Refusal> {
        // Claude files a history under the directory it really runs in.
        let workspace = std::fs::canonicalize(session.workspace)
            .unwrap_or_else(|_| session.workspace.to_path_buf());
        let take = json!({ "home": self.home, "workspace": workspace, "started": session.started,
                           "idle": session.idle, "human": session.human });
        let request = self.request(session.native, &take);
        let answer: Value = ask(&self.broker, &self.file, &request)
            .and_then(|a| serde_json::from_str(&a).ok())
            .unwrap_or_else(|| json!({ "refused": "the account pool does not answer" }));
        let (Some(slot), Some(directory)) = (answer["slot"].as_str(), answer["directory"].as_str())
        else {
            let why = answer["refused"].as_str().unwrap_or("no directory");
            eprintln!("no Claude seat: {why}");
            let reset = answer["resetsAt"].as_u64().map(|s| s * 1000);
            return Err(if reset.is_some() || !session.idle {
                (RefusalReason::Quota, reset)
            } else {
                (RefusalReason::Unavailable, None)
            });
        };
        let seat = (slot.to_string(), directory.to_string());
        let moved = self.seat.as_ref() != Some(&seat);
        if moved {
            eprintln!("Claude seat: {slot}");
            args.env.retain(|(k, _)| k != CONFIG_DIR);
            args.env.push((CONFIG_DIR.into(), directory.into()));
            self.seat = Some(seat);
        }
        Ok((moved, answer["transcript"].as_str().map(String::from)))
    }
}
