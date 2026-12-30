//! The operator's pause of the conversation's goal for a finite time (the old
//! engine's `goal maintenance`), on the status port beside the renewal
//! (operator.rs) and authenticated the same way (`control_secret`).
//!
//! - `POST /v1/goal-pause` `{id, reason, seconds}`: pauses the active goal and
//!   records, in the same commit, who asked, why, until when and at which
//!   revision. The turn that runs goes on to its end. It goes on by itself at
//!   the deadline, also after a restart.
//! - `POST /v1/goal-pause` `{id, restore: true}`: goes on before the deadline.
//! - `POST /v1/goal-pause` `{id}`: how it stands.
//! - `daimon-entry goal-pause <config.json> --id ID [--reason TEXT --for
//!   SECONDS | --restore]`: the same request to the running entry.
//!
//! Only its own pause is lifted: a goal that anybody changed since is left as
//! it is (`superseded`). The same `id` again changes nothing, and with another
//! reason or time is refused. One pause at a time; the topic is told both ways.

use std::time::Duration;

use daimon_core::host::HostHandle;
use daimon_core::ids::{ConversationId, Timestamp};
use daimon_core::model::GoalStatus;
use daimon_core::{Core, CoreError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::operator::{answer, ask, authorized, operator, status_of};
use crate::{Config, call, http, ingress};

const EVERY: Duration = Duration::from_secs(1);
/// What the core keeps the journal under.
const JOURNAL: &str = "goal-pauses";
const LONGEST: u64 = 3600;
/// The pauses that are over and stay readable.
const KEPT: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Paused,
    Restored,
    /// Somebody changed the goal meanwhile: theirs stands.
    Superseded,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Pause {
    id: String,
    reason: String,
    seconds: u64,
    paused_at: Timestamp,
    until: Timestamp,
    /// The goal's revision as this pause left it.
    revision: u64,
    state: State,
    ended_at: Option<Timestamp>,
}

fn journal(core: &Core) -> Result<Vec<Pause>, CoreError> {
    let Some(kept) = core.mark(JOURNAL)? else {
        return Ok(Vec::new());
    };
    serde_json::from_str(&kept).map_err(|e| {
        CoreError::Rejected(format!("the journal of goal pauses is not readable: {e}"))
    })
}

fn write(core: &mut Core, now: Timestamp, mut pauses: Vec<Pause>) -> Result<(), CoreError> {
    let over = pauses.len().saturating_sub(KEPT);
    pauses.drain(..over);
    let kept = serde_json::to_string(&pauses).map_err(|e| CoreError::Rejected(e.to_string()))?;
    core.set_mark(now, JOURNAL, kept)
}

fn tell(
    core: &mut Core,
    now: Timestamp,
    conv: &ConversationId,
    text: String,
) -> Result<(), CoreError> {
    let home = ingress::home_of(core, conv);
    core.notify(now, home, text)
}

/// What the operator asked.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Asked {
    id: String,
    reason: Option<String>,
    seconds: Option<u64>,
    #[serde(default)]
    restore: bool,
}

fn serve_one(
    core: &mut Core,
    now: Timestamp,
    conv: &ConversationId,
    a: &Asked,
) -> Result<Value, CoreError> {
    let refused = |why: String| Err(CoreError::Rejected(why));
    let mut pauses = journal(core)?;
    let known = pauses.iter().position(|p| p.id == a.id);
    let (reason, seconds) = match (&a.reason, a.seconds, a.restore) {
        (Some(reason), Some(seconds), false) => (reason, seconds),
        (None, None, restore) => {
            let Some(n) = known else {
                return refused(format!("no pause {}", a.id));
            };
            if restore {
                end(core, now, conv, &mut pauses, n)?;
            }
            return Ok(json!(pauses[n]));
        }
        _ => {
            return refused("a pause has its reason and its seconds, and a restore neither".into());
        }
    };
    if let Some(p) = known.map(|n| &pauses[n]) {
        return if (&p.reason, p.seconds) == (reason, seconds) {
            Ok(json!(p))
        } else {
            refused(format!("{} is another pause: nothing was changed", a.id))
        };
    }
    if reason.trim().is_empty() || !(1..=LONGEST).contains(&seconds) {
        return refused(format!(
            "a pause has a reason and lasts 1 to {LONGEST} seconds"
        ));
    }
    if let Some(p) = pauses.iter().find(|p| p.state == State::Paused) {
        return refused(format!("the pause {} is not over yet", p.id));
    }
    let Some(goal) = core.goal(conv).cloned() else {
        return refused("the conversation has no goal: nothing to pause".into());
    };
    if goal.status != GoalStatus::Active || goal.braked.is_some() {
        return refused("its goal is not going on: nothing to pause".into());
    }
    let key = format!("goal-pause:{}", a.id);
    let recorded = core.apply_once(now, &key, |core, now| {
        core.pause_goal(now, conv, &operator())?;
        let revision = core.goal(conv).map_or(0, |g| g.revision);
        let until = now.plus(seconds * 1000);
        let p = Pause {
            id: a.id.clone(),
            reason: reason.clone(),
            seconds,
            paused_at: now,
            until,
            revision,
            state: State::Paused,
            ended_at: None,
        };
        pauses.push(p.clone());
        write(core, now, pauses)?;
        let text = format!(
            "The operator paused this conversation's goal for {seconds} s: {reason}. It goes on by itself."
        );
        tell(core, now, conv, text)?;
        Ok(p)
    })?;
    match recorded {
        Some(p) => Ok(json!(p)),
        // Its record was dropped with the oldest.
        None => refused(format!("{} was used before: nothing was changed", a.id)),
    }
}

/// Ends one pause: the goal goes on, unless somebody changed it since.
fn end(
    core: &mut Core,
    now: Timestamp,
    conv: &ConversationId,
    pauses: &mut [Pause],
    n: usize,
) -> Result<(), CoreError> {
    if pauses[n].state != State::Paused {
        return Ok(());
    }
    let own = core
        .goal(conv)
        .is_some_and(|g| g.status == GoalStatus::Paused && g.revision == pauses[n].revision);
    pauses[n].state = if own {
        State::Restored
    } else {
        State::Superseded
    };
    pauses[n].ended_at = Some(now);
    let after = pauses.to_vec();
    core.apply_once(
        now,
        &format!("goal-pause-over:{}", pauses[n].id),
        |core, now| {
            if own {
                core.resume_goal(now, conv, operator())?;
                let text = if core.stopped(conv) {
                    "The operator's pause is over. This conversation is stopped, and its goal with it: it goes on after /resume."
                } else {
                    "The operator's pause is over: this conversation's goal goes on."
                };
                tell(core, now, conv, text.into())?;
            }
            write(core, now, after)
        },
    )
    .map(drop)
}

/// The pause that is not over, for who goes down to an earlier release.
pub(crate) fn open(core: &Core) -> Result<Option<String>, CoreError> {
    let open = journal(core)?
        .into_iter()
        .find(|p| p.state == State::Paused);
    Ok(open.map(|p| p.id))
}

/// Ends what is due, for the life of the entry.
pub(crate) fn watch(handle: &HostHandle, config: &Config) {
    let conv = ConversationId::new(&config.conversation.id);
    loop {
        let conv = conv.clone();
        let done = call(handle, move |core, now| {
            let mut pauses = journal(core)?;
            let due = |p: &Pause| p.state == State::Paused && p.until <= now;
            match pauses.iter().position(due) {
                Some(n) => end(core, now, &conv, &mut pauses, n),
                None => Ok(()),
            }
        });
        if let Some(Err(e)) = done {
            eprintln!("daimon-entry: a pause of the goal is not over yet: {e}");
        }
        std::thread::sleep(EVERY);
    }
}

/// The control of the status port; `None`: not this control.
pub(crate) fn serve(
    handle: &HostHandle,
    conversation: &str,
    secret: Option<&str>,
    req: &http::Request,
) -> Option<(u16, String)> {
    if (req.method.as_str(), req.path.as_str()) != ("POST", "/v1/goal-pause") {
        return None;
    }
    let Some(secret) = secret else {
        return Some(answer(
            404,
            "operator controls are off: the entry has no control_secret",
        ));
    };
    if !authorized(secret, req.authorization.as_deref()) {
        return Some(answer(401, "not authorized"));
    }
    let asked: Asked = match serde_json::from_slice(&req.body) {
        Ok(asked) => asked,
        Err(e) => return Some(answer(400, &format!("not a pause of the goal: {e}"))),
    };
    if asked.id.trim().is_empty() || asked.id.len() > 128 {
        return Some(answer(400, "a pause has an id of its own"));
    }
    let conv = ConversationId::new(conversation);
    let got = call(handle, move |core, now| serve_one(core, now, &conv, &asked));
    Some(match got {
        Some(Ok(pause)) => (200, pause.to_string()),
        Some(Err(e)) => answer(status_of(&e), &e.to_string()),
        None => answer(503, "the entry is stopping"),
    })
}

/// `daimon-entry goal-pause ...`: 0 done, 1 refused, 2 a bad invocation.
pub(crate) fn cli(args: &[String]) -> i32 {
    let asked = || {
        let (path, rest) = args.split_first()?;
        let mut body = json!({});
        let mut rest = rest.iter();
        while let Some(flag) = rest.next() {
            match flag.as_str() {
                "--id" => body["id"] = json!(rest.next()?),
                "--reason" => body["reason"] = json!(rest.next()?),
                "--for" => body["seconds"] = json!(rest.next()?.parse::<u64>().ok()?),
                "--restore" => body["restore"] = json!(true),
                _ => return None,
            }
        }
        body["id"].is_string().then_some((path, body))
    };
    let Some((path, body)) = asked() else {
        eprintln!(
            "usage: daimon-entry goal-pause <config.json> --id ID [--reason TEXT --for SECONDS | --restore]"
        );
        return 2;
    };
    match ask(path, "/v1/goal-pause", &body) {
        Ok(out) => {
            println!("{out}");
            0
        }
        Err((code, e)) => {
            eprintln!("daimon-entry goal-pause: {e}");
            code
        }
    }
}
