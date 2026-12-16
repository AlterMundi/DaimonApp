//! The Claude account pool (#1628): which seat a session runs on.
//!
//! The pool belongs to the old engine and both engines use it at once, so
//! this holds no rule of its own: `seat.py` asks the old engine's broker
//! (docs/claude-credential-pool.md), on the same files and locks. The owner
//! selects it with `--option account-pool=POOL_FILE` and
//! `--option account-pool-broker=PATH/account-pool.py`.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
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

/// The longest window of a plan: after it, whatever was used up is back.
const PLAN: u64 = 7 * 24 * 3600;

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
    /// The seat is out `until` then (seconds since the epoch), and the pool
    /// has not recorded it yet: its `directory`, for `seat.py`.
    out: Option<Value>,
    /// Where `out` is kept for the session's next worker.
    kept: PathBuf,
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
    pub fn configured(args: &mut Args, native: &str) -> Result<Option<Self>, String> {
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
        let kept = args.state_dir.join(format!("seat-out-{native}.json"));
        let out = std::fs::read_to_string(&kept).ok();
        let out = out.and_then(|text| serde_json::from_str(&text).ok());
        Ok(Some(Self {
            file,
            broker,
            home,
            seat: None,
            windows: Vec::new(),
            out,
            kept,
        }))
    }

    /// A `rate_limit_event`: the seat's window, for both engines. True when
    /// the seat is on paid use, which the pool must know at once.
    pub fn read(&mut self, info: &Value) -> bool {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let mut seen = json!({ "window": info["rateLimitType"], "status": info["status"],
            "utilization": info["utilization"], "resetsAt": info["resetsAt"] });
        // The reset of paid use says nothing of the plan's quota.
        let mut until = info["resetsAt"]
            .as_u64()
            .filter(|at| *at > now && info["rateLimitType"] != "overage");
        // Past its plan's quota a seat would be charged by use: it is out,
        // also when nothing says until when.
        let paid = info["isUsingOverage"] == true;
        if paid {
            until = until.or(Some(now + PLAN));
            seen["status"] = json!("rejected");
            seen["resetsAt"] = json!(until);
        }
        if let (Some(until), Some((_, directory)), true) =
            (until, &self.seat, paid || info["status"] == "rejected")
        {
            let before = self.out.as_ref().and_then(|o| o["until"].as_u64());
            self.out =
                Some(json!({ "directory": directory, "until": until.max(before.unwrap_or(0)) }));
            self.keep();
        }
        if self.windows.len() < READINGS {
            self.windows.push(seen);
        }
        paid
    }

    /// The next worker of the session must know it too.
    fn keep(&self) {
        let kept = match &self.out {
            Some(out) => {
                let new = self.kept.with_extension("tmp");
                std::fs::write(&new, out.to_string())
                    .and_then(|()| std::fs::rename(&new, &self.kept))
            }
            None if self.kept.exists() => std::fs::remove_file(&self.kept),
            None => Ok(()),
        };
        if let Err(e) = kept {
            eprintln!("the limit of the seat: {e}");
        }
    }

    /// Gives the broker what the provider said, and forgets it only once the
    /// broker has it. None when the pool did not answer.
    fn tell(&mut self, take: &Value) -> Option<Value> {
        let answer = ask(&self.broker, &self.file, &self.request(take))?;
        let answer = serde_json::from_str(&answer).ok()?;
        self.windows.clear();
        if self.out.take().is_some() {
            self.keep();
        }
        Some(answer)
    }

    fn request(&self, take: &Value) -> Value {
        json!({ "directory": self.seat.as_ref().map(|s| &s.1), "windows": self.windows,
                "out": self.out, "take": take })
    }

    /// Records what the turn showed, without holding up its answer. A seat
    /// that is out is recorded at once: the next turn must know of it.
    pub fn record(&mut self) {
        if self.out.is_some() {
            if self.tell(&Value::Null).is_none() {
                eprintln!("the pool did not record that the seat is out; it is kept");
            }
        } else if !self.windows.is_empty() {
            let request = self.request(&Value::Null);
            self.windows.clear();
            let (broker, file) = (self.broker.clone(), self.file.clone());
            std::thread::spawn(move || ask(&broker, &file, &request));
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
        let take = json!({ "native": session.native, "home": self.home, "workspace": workspace, "started": session.started,
                           "idle": session.idle, "human": session.human });
        let answer = self
            .tell(&take)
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
