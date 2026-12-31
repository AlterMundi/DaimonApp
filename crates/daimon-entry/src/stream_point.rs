//! Where the app's stream of this conversation starts (#1918).
//!
//! The app shows its rows in the order they were written, so a topic given
//! `app_stream` after it served for a while must not write its past: it
//! would be the app's newest rows. The point is the core's own sequence when
//! the stream was first switched on, with what was open then, kept as one
//! record of the core's store (`Core::set_mark`) before the first row. No
//! clock is part of it.
//!
//! - **Told**: what got its id since; what was open (messages not finished,
//!   deliveries not acknowledged and the others of their turns); and the
//!   messages those cover or that were worked on since, so an answer always
//!   comes with its question. What was settled before stays readable in the
//!   topic and in this store.
//! - **Decided once.** The first start writes the point down, then asks the
//!   app: it is a first activation only if the app has no row of this
//!   conversation. If it has, the record was lost; a record that is not whole
//!   is lost too. Then nothing is written, `/v1/health` says why, and the
//!   conversation serves. It is never read as "from the beginning".
//! - A point that cannot be written, or looked for, is tried again, and no
//!   row goes out before it is there. The conversation serves meanwhile, so
//!   what the core commits from then on takes the point along in the same
//!   transaction (`Core::owe_mark`): a restart finds it with the work that
//!   was closed after it, never a later one in its place.
//! - **It names its conversation**, as the app's keys do: the point of
//!   another one (a directory used again, or copied) is refused.
//! - **The way out** is the operator's, on the status port with the
//!   `control_secret`: `POST /v1/app-stream` `{}` says how it stands;
//!   `{again, reason}` starts it again, `again` `after_last` (what is newer
//!   than the last row the app has) or `here` (only what comes and what is
//!   open now). Also `daimon-entry app-stream <config.json> [--again
//!   after-last|here --reason TEXT]`.

use std::collections::{BTreeSet, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use daimon_core::Core;
use daimon_core::host::HostHandle;
use daimon_core::ids::Timestamp;
use daimon_core::model::{DeliveryState, Phase};
use daimon_core::observe::Observation;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::operator::{answer, ask, authorized};
use crate::stream::number;
use crate::{call, http};

const MARK: &str = "app-stream";
/// From where an answer always has its own row, or a name.
const ANSWERS: &str = "app-stream-answers";
const PATH: &str = "/v1/app-stream";

/// The point, as kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Point {
    /// Whose stream: the scope of its keys in the app (`HUMAN/CHAT:THREAD/`).
    pub of: String,
    /// The first number told; never 0.
    pub first: u64,
    /// The ids of what was open.
    pub open: BTreeSet<String>,
    /// The app had no row of this conversation, or an operator decided it.
    pub confirmed: bool,
    /// Why an operator started it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<String>,
}

impl Point {
    fn read(raw: &str, of: &str, sequence: u64) -> Result<Self, String> {
        let lost = |e: String| format!("the record of where the stream starts is not valid: {e}");
        let point: Self = serde_json::from_str(raw).map_err(|e| lost(e.to_string()))?;
        if point.of != of {
            return Err(format!(
                "the record of where the stream starts is of another conversation: {}, and this is {of}",
                point.of
            ));
        }
        if point.first == 0 || point.first > sequence + 1 {
            return Err(lost(format!(
                "{} is no point of this conversation",
                point.first
            )));
        }
        Ok(point)
    }

    /// From the next id on, with what is open in this observation.
    pub(crate) fn after(of: &str, sequence: u64, obs: &Observation) -> Self {
        let waits = |s: &DeliveryState| {
            matches!(
                s,
                DeliveryState::Pending
                    | DeliveryState::Sending { .. }
                    | DeliveryState::Uncertain { .. }
            )
        };
        let turns: HashSet<_> = obs
            .deliveries
            .iter()
            .filter(|d| waits(&d.state))
            .filter_map(|d| d.turn.as_ref())
            .collect();
        let deliveries = obs
            .deliveries
            .iter()
            .filter(|d| waits(&d.state) || d.turn.as_ref().is_some_and(|t| turns.contains(t)));
        let originals = obs.originals.iter().filter(|o| {
            matches!(
                o.phase,
                Phase::Queued | Phase::Submitting | Phase::Accepted | Phase::RetainedUnsent { .. }
            )
        });
        Self {
            of: of.to_string(),
            first: sequence + 1,
            open: originals
                .map(|o| o.id.0.clone())
                .chain(deliveries.map(|d| d.id.0.clone()))
                .collect(),
            confirmed: false,
            again: None,
        }
    }

    fn since(&self, id: &str) -> bool {
        number(id).is_some_and(|n| n >= self.first)
    }

    /// Whether it is of this point on, or was open then.
    pub(crate) fn told(&self, id: &str) -> bool {
        self.since(id) || self.open.contains(id)
    }

    /// Leaves in the observation what the stream tells.
    pub(crate) fn keep(&self, obs: &mut Observation) {
        let (since, told) = (|id: &str| self.since(id), |id: &str| self.told(id));
        obs.deliveries.retain(|d| told(&d.id.0));
        let covered: HashSet<_> = obs.deliveries.iter().flat_map(|d| &d.covers).collect();
        obs.originals.retain(|o| {
            told(&o.id.0) || covered.contains(&o.id) || o.attempts.iter().any(|a| since(&a.turn.0))
        });
    }

    /// From where the answers are told as this release tells them: its first
    /// start with this conversation. One that an earlier release told, or left
    /// out, stays so: it would be the app's newest, and nobody waits for it.
    fn of_answers(core: &mut Core, now: Timestamp, of: &str) -> Self {
        let found = core.mark(ANSWERS);
        if let Ok(Some(raw)) = &found
            && let Ok(point) = Self::read(raw, of, core.sequence())
        {
            return point;
        }
        let mut point = Self::after(of, core.sequence(), &core.observe());
        point.confirmed = true;
        let raw = serde_json::to_string(&point).unwrap_or_default();
        match found {
            // There may be one: this one never replaces it.
            Err(e) => eprintln!(
                "daimon-entry: app_stream: from where the answers are told is not read: {e}"
            ),
            Ok(_) => {
                if core.set_mark(now, ANSWERS, raw.clone()).is_err() {
                    core.owe_mark(ANSWERS, raw);
                }
            }
        }
        point
    }

    fn save(&self, core: &mut Core, now: Timestamp) -> Result<(), String> {
        let raw = serde_json::to_string(self).map_err(|e| e.to_string())?;
        core.set_mark(now, MARK, raw)
            .map_err(|e| format!("where the stream starts is not written yet: {e}"))
    }

    /// Taken along by what the core commits from here on.
    fn owe(&self, core: &mut Core) -> Result<(), String> {
        let raw = serde_json::to_string(self).map_err(|e| e.to_string())?;
        core.owe_mark(MARK, raw);
        Ok(())
    }
}

/// The ids the app has rows of, of this conversation.
pub(crate) type Told = Result<BTreeSet<String>, String>;

/// The entry is stopping: the core answers nothing more.
#[derive(Debug)]
pub(crate) struct Stopping;

/// How the stream stands.
#[derive(Debug)]
struct Standing {
    /// The point, unless it is lost.
    point: Option<Arc<Point>>,
    /// The core holds it as it is here.
    saved: bool,
    /// Why nothing is written, if nothing is.
    why: Option<String>,
    /// The record was not read: whether there is one is not known.
    unread: bool,
    /// What the app's side lacks for the rows to go in.
    waits: Option<String>,
}

impl Standing {
    fn at(point: Option<Point>, saved: bool, why: Option<String>) -> Self {
        Self {
            point: point.map(Arc::new),
            saved,
            why,
            unread: false,
            waits: None,
        }
    }

    /// By the record the core holds.
    fn kept(raw: &str, of: &str, core: &Core) -> Self {
        match Point::read(raw, of, core.sequence()) {
            Err(e) => Self::at(None, false, Some(e)),
            Ok(point) => Self::at(Some(point), true, None),
        }
    }
}

fn unread(e: impl std::fmt::Display) -> String {
    format!("the record of where the stream starts is not read: {e}")
}

/// Decides whether the stream may be written, and from where.
#[derive(Debug)]
pub(crate) struct Switch {
    /// Whose stream ([`Point::of`]).
    of: String,
    standing: Mutex<Standing>,
    /// From where the answers are told as this release tells them.
    pub(crate) answers: Arc<Point>,
}

impl Switch {
    /// At the start, before anything is served: the point kept, or this one.
    pub(crate) fn open(core: &mut Core, now: Timestamp, of: &str) -> Self {
        let answers = Arc::new(Point::of_answers(core, now, of));
        let found = core.mark(MARK);
        let standing = if let Ok(Some(raw)) = &found {
            Standing::kept(raw, of, core)
        } else {
            let point = Point::after(of, core.sequence(), &core.observe());
            let failed = match &found {
                // There may be one: this one never replaces it.
                Err(e) => Some(unread(e)),
                Ok(_) => point.save(core, now).err(),
            };
            let owed = failed.as_ref().map(|_| point.owe(core));
            let why = owed.and_then(Result::err).or_else(|| failed.clone());
            let mut standing = Standing::at(Some(point), failed.is_none(), why);
            standing.unread = found.is_err();
            standing
        };
        Self {
            of: of.to_string(),
            standing: Mutex::new(standing),
            answers,
        }
    }

    fn standing(&self) -> MutexGuard<'_, Standing> {
        self.standing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The point to write from, once it is kept and the app's side agrees.
    /// `told` reads the ids the app has of this conversation.
    pub(crate) fn ready(
        self: &Arc<Self>,
        handle: &HostHandle,
        told: impl FnOnce() -> Told,
    ) -> Result<Option<Arc<Point>>, Stopping> {
        let point = {
            let now = self.standing();
            let Some(point) = now.point.clone() else {
                return Ok(None);
            };
            if now.saved && point.confirmed {
                return Ok(Some(point));
            }
            point
        };
        // The app is asked with nothing held; the core's thread alone
        // changes the point, so an operator's decision is never undone.
        let told = if point.confirmed {
            Ok(BTreeSet::new())
        } else {
            told()
        };
        let switch = self.clone();
        call(handle, move |core, now| switch.settle(core, now, told)).ok_or(Stopping)
    }

    pub(crate) fn settle(&self, core: &mut Core, at: Timestamp, told: Told) -> Option<Arc<Point>> {
        let mut now = self.standing();
        if now.unread {
            match core.mark(MARK) {
                Err(e) => {
                    now.why = Some(unread(e));
                    return None;
                }
                Ok(Some(raw)) => *now = Standing::kept(&raw, &self.of, core),
                Ok(None) => now.unread = false,
            }
        }
        let point = now.point.clone()?;
        let mut decided = Point::clone(&point);
        let refused = if point.confirmed {
            None
        } else {
            match told {
                Ok(ids) if ids.is_empty() => {
                    decided.confirmed = true;
                    None
                }
                Ok(_) => Some("the app already has rows of this conversation, and the record of where its stream starts is lost".into()),
                Err(e) => Some(format!("the app's store is not read: {e}")),
            }
        };
        let mut why = refused;
        if !now.saved || decided != *point {
            match decided.save(core, at) {
                Ok(()) => {
                    now.point = Some(Arc::new(decided));
                    now.saved = true;
                }
                Err(e) => why = Some(e),
            }
        }
        if let Some(new) = why.as_ref().filter(|w| now.why.as_ref() != Some(w)) {
            eprintln!("daimon-entry: app_stream writes nothing: {new}");
        }
        now.why = why;
        now.point.clone().filter(|_| now.why.is_none())
    }

    /// How the last write went: `None`, or what it waits for.
    pub(crate) fn waits(&self, what: Option<String>) {
        self.standing().waits = what;
    }

    /// What `/v1/health` says of it.
    pub(crate) fn health(&self) -> Value {
        let now = self.standing();
        let unasked = "the app has not been asked yet";
        match (now.why.as_ref().or(now.waits.as_ref()), &now.point) {
            (Some(why), _) => json!({ "ok": false, "writes_nothing": why }),
            (None, Some(point)) if point.confirmed => json!({ "ok": true, "first": point.first }),
            (None, _) => json!({ "ok": false, "writes_nothing": unasked }),
        }
    }

    /// Starts it again by an operator's decision: from here, or after the
    /// last row the app has, never earlier.
    pub(crate) fn again(
        &self,
        core: &mut Core,
        at: Timestamp,
        told: BTreeSet<String>,
        here: bool,
        reason: String,
    ) -> Result<u64, (u16, String)> {
        let sequence = core.sequence();
        let obs = core.observe();
        let mut point = Point::after(&self.of, sequence, &obs);
        if !here {
            let last = told.iter().filter_map(|id| number(id)).max();
            let last = last.ok_or((
                409,
                "the app has no row to go on from: start it here".into(),
            ))?;
            if last > sequence {
                return Err((
                    409,
                    format!(
                        "the app has rows up to {last} and this core only gave {sequence}: another copy of this conversation wrote them"
                    ),
                ));
            }
            point.first = last + 1;
            // What the app already shows gets its end: the rest of an answer
            // it has a part of, a message settled since.
            let rest = obs.deliveries.iter().filter(|d| {
                let turn = d.turn.as_ref().is_some_and(|t| told.contains(&t.0));
                turn || d.covers.iter().any(|o| told.contains(&o.0))
            });
            point.open.extend(rest.map(|d| d.id.0.clone()));
            point.open.extend(told);
        }
        (point.confirmed, point.again) = (true, Some(reason));
        point.save(core, at).map_err(|e| (503, e))?;
        let first = point.first;
        *self.standing() = Standing::at(Some(point), true, None);
        Ok(first)
    }
}

/// The control of the status port; `None`: not this one. `told` reads what
/// the app has.
pub(crate) fn serve(
    handle: &HostHandle,
    switch: Option<&Arc<Switch>>,
    told: impl FnOnce() -> Told,
    secret: Option<&str>,
    req: &http::Request,
) -> Option<(u16, String)> {
    if (req.method.as_str(), req.path.as_str()) != ("POST", PATH) {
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
    let Some(switch) = switch else {
        return Some(answer(409, "the entry has no app_stream"));
    };
    let (here, reason) = match request(&req.body) {
        Err(e) => return Some(answer(400, &e)),
        Ok(None) => return Some((200, switch.health().to_string())),
        Ok(Some(asked)) => asked,
    };
    let told = match told() {
        Ok(told) => told,
        Err(e) => return Some(answer(503, &format!("the app's store is not read: {e}"))),
    };
    let switch = switch.clone();
    let done = call(handle, move |core, now| {
        switch.again(core, now, told, here, reason)
    });
    Some(match done {
        Some(Ok(first)) => (200, json!({ "ok": true, "first": first }).to_string()),
        Some(Err((status, e))) => answer(status, &e),
        None => answer(503, "the entry is stopping"),
    })
}

/// `{}` asks (`None`); `again` and `reason` together start it again.
fn request(body: &[u8]) -> Result<Option<(bool, String)>, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Asked {
        again: Option<String>,
        reason: Option<String>,
    }
    let asked: Asked = serde_json::from_slice(body).map_err(|e| e.to_string())?;
    let reason = asked.reason.as_deref().map(str::trim).unwrap_or_default();
    let here = match asked.again.as_deref() {
        None if asked.reason.is_none() => return Ok(None),
        Some("here") => true,
        Some("after_last") => false,
        _ => return Err("again is after_last or here".into()),
    };
    if reason.is_empty() {
        return Err("starting it again names a reason".into());
    }
    Ok(Some((here, reason.to_string())))
}

/// `daimon-entry app-stream ...`: 0 done, 1 refused or failed, 2 a bad
/// invocation.
pub(crate) fn cli(args: &[String]) -> i32 {
    match invocation(args).and_then(|(config, body)| ask(config, PATH, &body)) {
        Ok(out) => {
            println!("{out}");
            0
        }
        Err((code, e)) => {
            eprintln!("daimon-entry app-stream: {e}");
            code
        }
    }
}

fn invocation(args: &[String]) -> Result<(&String, Value), (i32, String)> {
    let usage = || {
        let usage =
            "usage: daimon-entry app-stream <config.json> [--again after-last|here --reason TEXT]";
        (2, usage.to_string())
    };
    let (path, rest) = args.split_first().ok_or_else(usage)?;
    let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
    let body = match rest[..] {
        [] => json!({}),
        ["--again", again, "--reason", reason] => {
            json!({ "again": again.replace('-', "_"), "reason": reason })
        }
        _ => return Err(usage()),
    };
    request(body.to_string().as_bytes()).map_err(|e| (2, e))?;
    Ok((path, body))
}

#[cfg(test)]
#[path = "../tests/unit/stream_point.rs"]
mod tests;
