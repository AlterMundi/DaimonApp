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
use std::time::{Duration, Instant};

use daimon_adapter_kit::{Args, UsageWindow};
use daimon_core::model::RefusalReason;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const SEAT: &str = include_str!("seat.py");
/// The variable that puts Claude on a seat.
const CONFIG_DIR: &str = "CLAUDE_CONFIG_DIR";
/// The broker checks logins one after another, each up to 8 s, and may copy a
/// long history.
const WAIT: Duration = Duration::from_secs(120);
/// To record a reading, and for a turn that ended to see that it was.
const RECORD: Duration = Duration::from_secs(20);
const SETTLE: Duration = Duration::from_secs(5);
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
    /// Claude has subagents or commands in the background, or is inside a
    /// native turn of its own (one its background work woke): an early move
    /// waits until it is not.
    pub busy: bool,
    /// A person wrote what it is about to answer (the pool's breaker).
    pub human: bool,
}

/// What the provider said of an account and the pool has not confirmed yet, as
/// it came: the broker alone says what it means. The account's name is opaque
/// and stays with it where the pool names its slots anew or moves it.
#[derive(Clone, Serialize, Deserialize)]
struct Reading {
    account: String,
    id: String,
    #[serde(rename = "reading")]
    said: Value,
    /// When it was read (seconds since the epoch).
    at: u64,
    /// Until when the account is out by it, once the broker said so.
    until: Option<u64>,
    /// The pool was asked to record it, and answered or failed.
    #[serde(skip)]
    told: bool,
}

/// An account that is out `until` then: all that an earlier release of this
/// adapter reads, and it refuses a file with anything else in it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Out {
    account: String,
    until: u64,
}

/// A move that is due while Claude works (#1794): its work is cut, the
/// session moves, and the work is taken up again on the new seat.
pub struct Cut {
    /// `headroom` (an early move, past the pool's threshold) or `quota` (the
    /// seat is out).
    pub why: String,
    /// The slots, as the pool names them (never the account).
    pub from: String,
    pub to: String,
}

/// The seat a turn takes.
pub struct Taken {
    /// Claude must start again: another seat, or its work was cut.
    pub moved: bool,
    /// The history the seat holds.
    pub transcript: Option<String>,
    /// How much of the seat's plan is used.
    pub usage: Vec<UsageWindow>,
}

/// Where Claude runs.
#[derive(PartialEq, Eq)]
struct Seat {
    slot: String,
    directory: String,
    account: String,
}

pub struct Pool {
    file: String,
    broker: String,
    home: String,
    seat: Option<Seat>,
    /// What the pool has not confirmed that it recorded, and what an earlier
    /// release of the adapter left the same way.
    readings: Vec<Reading>,
    out: Vec<Out>,
    /// Where they are kept for the session's next worker: `kept` has the
    /// readings; `seat_out` has the accounts that are out, by them too, for an
    /// earlier release, which reads that file alone.
    kept: PathBuf,
    seat_out: PathBuf,
    /// Tells the pool of the readings as they come, and what it answers.
    teller: mpsc::Sender<Reading>,
    answers: mpsc::Receiver<(Vec<String>, Value)>,
    /// The last turn got no seat while Claude worked: its message comes again.
    held_up: bool,
}

/// The plan's windows, as the provider and the pool name them.
fn minutes(window: &str) -> Option<u64> {
    match window {
        "five_hour" => Some(300),
        "seven_day" => Some(10_080),
        _ => None,
    }
}

/// What a file of the session keeps: nothing where there is none.
fn read<T: serde::de::DeserializeOwned>(file: &Path) -> Result<Vec<T>, String> {
    match std::fs::read_to_string(file) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.to_string()),
    }
}

/// Where the file cannot be replaced it is written over: half of it reads as
/// broken, never as nothing.
fn write(file: &Path, all: &Value) -> std::io::Result<()> {
    let (all, new) = (all.to_string(), file.with_extension("tmp"));
    std::fs::write(&new, &all)
        .and_then(|()| std::fs::rename(&new, file))
        .or_else(|_| std::fs::write(file, &all))
}

/// How much of a window is used, in percent: all of it where it was refused
/// without saying.
fn used(window: &Value) -> Option<f64> {
    let used = window["utilization"].as_f64().map(|u| u * 100.0);
    used.or((window["status"] == "rejected").then_some(100.0))
}

/// The plan's windows a `rate_limit_event` tells of. It says how much of each
/// is used in `unifiedWindows`, and in its own fields only near a limit; an
/// earlier version had those fields alone.
pub fn told(info: &Value) -> Vec<UsageWindow> {
    let of =
        |name: &str, w: &Value| UsageWindow::now(minutes(name), used(w), w["resetsAt"].as_u64());
    match info["unifiedWindows"].as_object() {
        Some(all) => all.iter().filter_map(|(name, w)| of(name, w)).collect(),
        None => (info["rateLimitType"]
            .as_str()
            .and_then(|name| of(name, info)))
        .into_iter()
        .collect(),
    }
}

/// What the pool knows of the seat's windows, from every session on it.
fn usage(windows: &Value) -> Vec<UsageWindow> {
    let mut all: Vec<UsageWindow> = windows
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, w)| {
            Some(UsageWindow {
                minutes: minutes(name)?,
                used_percent: used(w),
                resets_at: w["resetsAt"].as_u64()?,
                seen_at: w["observedAt"].as_u64()?,
            })
        })
        .collect();
    all.sort_by_key(|w| w.minutes);
    all
}

/// Variables that would take Claude off the seat's own login, to a key, a
/// token or another provider.
fn pays_elsewhere(name: &str) -> bool {
    name.starts_with("ANTHROPIC_")
        || name.starts_with("CLAUDE_CODE_USE_")
        || name == "CLAUDE_CODE_OAUTH_TOKEN"
}

/// Runs `seat.py`; None when the pool could not answer.
fn ask(broker: &str, file: &str, request: &Value, wait: Duration) -> Option<Value> {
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
    let text = rx.recv_timeout(wait).ok().flatten();
    if text.is_none() {
        let _ = child.kill();
    }
    let done = child.wait().is_ok_and(|s| s.success());
    serde_json::from_str(&text.filter(|_| done)?).ok()
}

/// Tells the pool of the readings as they come, one process at a time with all
/// that came meanwhile. It ends with the `Pool`.
fn teller(
    broker: String,
    file: String,
) -> (mpsc::Sender<Reading>, mpsc::Receiver<(Vec<String>, Value)>) {
    let ((tell, told), (answer, answers)) = (mpsc::channel::<Reading>(), mpsc::channel());
    std::thread::spawn(move || {
        while let Ok(first) = told.recv() {
            let all: Vec<Reading> = std::iter::once(first).chain(told.try_iter()).collect();
            let request = json!({ "readings": all, "out": [], "take": null });
            let said = ask(&broker, &file, &request, RECORD).unwrap_or(Value::Null);
            let ids = all.into_iter().map(|r| r.id).collect();
            if answer.send((ids, said)).is_err() {
                return;
            }
        }
    });
    (tell, answers)
}

impl Pool {
    /// The slot of the seat it runs on, as the pool names it.
    pub fn slot(&self) -> Option<&str> {
        self.seat.as_ref().map(|s| s.slot.as_str())
    }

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
        let at = |name: &str| args.state_dir.join(format!("{name}-{native}.json"));
        let (kept, seat_out) = (at("seat-readings"), at("seat-out"));
        let (teller, answers) = teller(broker.clone(), file.clone());
        Ok(Some(Self {
            file,
            broker,
            home,
            seat: None,
            readings: Vec::new(),
            out: Vec::new(),
            kept,
            seat_out,
            teller,
            answers,
            held_up: false,
        }))
    }

    /// A `rate_limit_event`: what the provider said of the seat goes to the
    /// pool now, for both engines, without holding up the turn. It is kept
    /// until the pool confirms it, and told again before the next turn.
    pub fn read(&mut self, info: &Value) {
        let Some(Seat { account, .. }) = &self.seat else {
            return;
        };
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let reading = Reading {
            account: account.clone(),
            id: crate::new_id(),
            said: info.clone(),
            at,
            until: None,
            told: false,
        };
        self.readings.push(reading.clone());
        self.answered();
        self.keeps();
        let _ = self.teller.send(reading);
    }

    /// At the end of a turn: what the provider said in it is recorded before
    /// the session is at rest, where the pool can. Where it cannot, both files
    /// say what is not: this release tells it before the next turn, and so does
    /// an earlier one that takes over here.
    pub fn settle(&mut self) {
        let end = Instant::now() + SETTLE;
        self.answered();
        while self.readings.iter().any(|r| !r.told) {
            let left = end.saturating_duration_since(Instant::now());
            match self.answers.recv_timeout(left) {
                Ok((ids, answer)) => self.took(&ids, &answer),
                Err(_) => break,
            }
        }
        if self.readings.is_empty() {
            return self.keeps();
        }
        self.keeps();
        let left = end.saturating_duration_since(Instant::now());
        if !left.is_zero() {
            self.tell(&Value::Null, left);
        }
        if !self.readings.is_empty() {
            eprintln!("the pool did not record what the seat reported; it is kept");
        }
    }

    /// What the pool answered meanwhile.
    fn answered(&mut self) {
        let all: Vec<_> = self.answers.try_iter().collect();
        for (ids, answer) in all {
            self.took(&ids, &answer);
        }
    }

    /// Forgets what the pool confirmed, and learns what the rest means.
    fn took(&mut self, ids: &[String], answer: &Value) {
        let has = |list: &str, what: Value| {
            (answer[list].as_array()).is_some_and(|all| all.contains(&what))
        };
        self.readings.retain(|r| !has("recorded", json!(r.id)));
        self.out.retain(|o| !has("recordedOut", json!(o)));
        for r in self.readings.iter_mut().filter(|r| ids.contains(&r.id)) {
            r.told = true;
            r.until = answer["until"][&r.id].as_u64().or(r.until);
        }
    }

    /// Takes over what an earlier worker of the session could not tell the
    /// pool. Only a session that never had a seat has no file.
    fn recall(&mut self) -> Result<(), String> {
        for r in read::<Reading>(&self.kept)? {
            if self.readings.iter().all(|mine| mine.id != r.id) {
                self.readings.push(r);
            }
        }
        for o in read::<Out>(&self.seat_out)? {
            // What a reading of this release says there is that reading's.
            if !self.accounts_out().contains(&o) {
                self.out.push(o);
            }
        }
        Ok(())
    }

    /// The accounts that are out and the pool does not know it: once each, as
    /// an earlier release reads them.
    fn accounts_out(&self) -> Vec<Out> {
        let mut all = self.out.clone();
        for r in &self.readings {
            let (account, Some(until)) = (&r.account, r.until) else {
                continue;
            };
            match all.iter_mut().find(|o| o.account == *account) {
                Some(o) => o.until = o.until.max(until),
                None => all.push(Out {
                    account: account.clone(),
                    until,
                }),
            }
        }
        all
    }

    /// The next worker of the session must know it too. An account that is out
    /// by a reading is named there no longer than the reading is kept.
    fn keep(&self) -> std::io::Result<()> {
        write(&self.seat_out, &json!(self.accounts_out()))?;
        write(&self.kept, &json!(self.readings))
    }

    /// `keep`, where what is not kept is told once more, which changes nothing.
    fn keeps(&self) {
        if let Err(e) = self.keep() {
            eprintln!("what the seat reported: {e}");
        }
    }

    /// Asks the broker for a seat, once it has what the provider said and it has
    /// not confirmed yet. None when the pool did not answer.
    fn tell(&mut self, take: &Value, wait: Duration) -> Option<Value> {
        self.answered();
        let request = json!({ "readings": self.readings, "out": self.out, "take": take });
        let answer = ask(&self.broker, &self.file, &request, wait)?;
        let ids: Vec<String> = self.readings.iter().map(|r| r.id.clone()).collect();
        self.took(&ids, &answer);
        self.keeps();
        Some(answer)
    }

    /// Takes the session's seat for a turn and puts it in the harness's
    /// environment, once what the provider said of it is recorded. Returns
    /// whether Claude must start again, and the history the seat holds.
    ///
    /// Called at a turn boundary only. Where a move is due while Claude works,
    /// `cut` ends Claude with its background work first (#1794), once what
    /// ran is kept: where it cannot be, nothing is cut and the turn is
    /// refused before work. The seat is
    /// then asked for again, for a Claude that runs nothing, and the history
    /// is copied only once no process writes it.
    pub fn take(
        &mut self,
        args: &mut Args,
        session: &Session<'_>,
        cut: impl FnOnce(&Cut) -> Result<(), String>,
    ) -> Result<Taken, Refusal> {
        // Claude files a history under the directory it really runs in.
        let workspace = std::fs::canonicalize(session.workspace)
            .unwrap_or_else(|_| session.workspace.to_path_buf());
        // A person's message ends the broker's open alerts of the session, also
        // the one that its move is held up (#1666). One that only comes again
        // must not: the broker is told nothing of who wrote it.
        let human = (!self.held_up || session.idle || !session.human).then_some(session.human);
        self.held_up = false;
        let take = json!({ "native": session.native, "home": self.home, "workspace": workspace, "started": session.started,
                           "idle": session.idle, "busy": session.busy, "human": human });
        let mut answer = self.answer(&take);
        let mut was_cut = false;
        if let (Some(why), Some(to)) = (answer["cut"].as_str(), answer["to"].as_str()) {
            let from = answer["from"].as_str().unwrap_or("its seat");
            let c = Cut {
                why: why.into(),
                from: from.into(),
                to: to.into(),
            };
            eprintln!(
                "rotating seat: {} on {} -> {}; its work is cut and resumed",
                if c.why == "quota" {
                    "quota exhausted"
                } else {
                    "quota nearly used"
                },
                c.from,
                c.to
            );
            if let Err(e) = cut(&c) {
                // What runs could not be kept: nothing is ended for the move,
                // and the turn gets no seat until it can be.
                eprintln!("no Claude seat: the work a move would cut cannot be kept: {e}");
                self.held_up = !session.idle;
                return Err((RefusalReason::Unavailable, None));
            }
            was_cut = true;
            // The breaker counted this turn already: the second ask leaves it out.
            let again = json!({ "native": session.native, "home": self.home, "workspace": workspace,
                                "started": session.started, "idle": true, "busy": false, "human": null });
            answer = self.answer(&again);
        }
        let text = |field: &str| answer[field].as_str().map(String::from);
        let (Some(slot), Some(directory), Some(account)) =
            (text("slot"), text("directory"), text("account"))
        else {
            let why = answer["refused"].as_str().unwrap_or("no directory");
            eprintln!("no Claude seat: {why}");
            self.held_up = !session.idle && !was_cut;
            let reset = answer["resetsAt"].as_u64().map(|s| s * 1000);
            return Err(if reset.is_some() || !session.idle {
                (RefusalReason::Quota, reset)
            } else {
                (RefusalReason::Unavailable, None)
            });
        };
        // What this seat may report must have where to stay before it runs.
        let unrecorded = self.readings.iter().any(|r| r.account == account)
            || self.out.iter().any(|o| o.account == account);
        if let Err(e) = self.keep() {
            eprintln!("no Claude seat: {}: {e}", self.kept.display());
            return Err((RefusalReason::Unavailable, None));
        }
        if unrecorded {
            eprintln!("no Claude seat: the pool did not record what {slot} reported");
            return Err((RefusalReason::Unavailable, None));
        }
        let seat = Seat {
            slot,
            directory,
            account,
        };
        let moved = self.seat.as_ref() != Some(&seat);
        if moved {
            eprintln!("Claude seat: {}", seat.slot);
            args.env.retain(|(k, _)| k != CONFIG_DIR);
            args.env.push((CONFIG_DIR.into(), seat.directory.clone()));
            self.seat = Some(seat);
        }
        Ok(Taken {
            moved: moved || was_cut,
            transcript: answer["transcript"].as_str().map(String::from),
            usage: usage(&answer["windows"]),
        })
    }

    /// The broker's answer for a seat, or why there is none.
    fn answer(&mut self, take: &Value) -> Value {
        match self.recall() {
            Ok(()) => self
                .tell(take, WAIT)
                .unwrap_or_else(|| json!({ "refused": "the account pool does not answer" })),
            Err(e) => {
                eprintln!("which seats are out: {}: {e}", self.kept.display());
                json!({ "refused": "what is known of the seats cannot be read" })
            }
        }
    }
}
