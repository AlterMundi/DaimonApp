//! The Matrix body this conversation signs as (F11): when its binding cannot
//! be verified the conversation goes on, and nothing goes out signed as that
//! body, memory writes included.
//!
//! The adapter kit checks it, at each native start, before each call of a tool
//! that signs, and every few seconds while a harness runs (`body` in
//! `mcp-servers.json`, `adapters/kit/src/servers.rs`). This module does the
//! rest of the entry's part: the harness starts again at rest when the verdict
//! changed (its context and its tools are of the verdict it started with), and
//! the publications and `/status` ask here. One cause of the machine loses
//! it in every topic at once, so nothing is sent for the loss alone: only a
//! person who writes here once it has lasted is told, once, and then of its
//! end. The alert to operations is alerts.rs, with the same grace
//! ([`Known::failing`]). While no harness runs the adapter is asked instead.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use daimon_core::error::CoreError;
use daimon_core::host::HostHandle;
use daimon_core::ids::ConversationId;
use daimon_core::model::Author;
use serde_json::Value;

use crate::{Config, Reports, call, ingress};

const EVERY: Duration = Duration::from_secs(2);
/// What the core keeps the state told last under.
const TOLD: &str = "matrix-body";
/// Where the adapter reports it.
const REPORT: &str = "mcp-servers.json";
const VERIFIED: &str = "verified";
const LOST: &str = "unverified";
/// How often the adapter is asked while no harness runs (ms).
const ASKED_EVERY: u64 = 30_000;
/// In both languages, as the core knows no conversation's language.
const LOST_TEXT: &str = "[Por ahora no puedo guardar recuerdos ni leer o enviar mensajes de la tribu: falta comprobar mi firma. Lo demás sigue igual. Vuelve solo, y te aviso acá.]\n\
[For now I cannot keep memories, nor read or send messages of the tribe: my signature is not verified. The rest goes on as usual. It comes back by itself, and I tell you here.]";
const BACK_TEXT: &str = "[Ya puedo guardar recuerdos y leer y enviar mensajes de la tribu otra vez.]\n\
[I can keep memories and read and send messages of the tribe again.]";

/// What the running harness's adapter says of the body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Body {
    /// Why it is not verified now; None: it is.
    pub unverified: Option<String>,
    /// The harness started with the other verdict.
    pub stale: bool,
    /// Which body its owner selected.
    pub embodiment: Option<String>,
}

/// None: no adapter reported since it was started, or its owner selected no
/// Matrix body for it.
pub(crate) fn read(reports: &Reports) -> Option<Body> {
    of(&reports.latest(REPORT)?)
}

pub(crate) fn of(report: &Value) -> Option<Body> {
    let started = report.get("body")?;
    let now = started.get("now");
    let is = now.unwrap_or(started);
    let reason = || {
        is["reason"]
            .as_str()
            .unwrap_or("no reason given")
            .to_owned()
    };
    Some(Body {
        unverified: (is["state"] != VERIFIED).then(reason),
        stale: now.is_some(),
        embodiment: started["embodiment_id"].as_str().map(str::to_owned),
    })
}

/// What is seen at one look of the adapters.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Seen {
    /// When the one started last was started.
    started: Option<SystemTime>,
    /// A worker has its session open now.
    serves: bool,
    /// What the one started last reported since then.
    report: Option<Value>,
}

impl Seen {
    fn now(handle: &HostHandle, reports: &Reports) -> Option<Self> {
        let serves = call(handle, |core, _| core.serves())?;
        Some(Self {
            started: reports.started(),
            serves,
            report: reports.latest(REPORT),
        })
    }

    /// The report of a harness that runs. One that ended says nothing of now.
    fn report(&self) -> Option<&Value> {
        self.report.as_ref().filter(|_| self.serves)
    }
}

/// How the body stands, as this entry last heard it: from the adapter while a
/// harness runs, and by asking it (`--check-body`) while none does.
#[derive(Debug, Default)]
pub(crate) struct Known {
    stands: Stands,
    /// When the adapter was asked last (ms).
    asked: Option<u64>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) enum Stands {
    /// Nothing was heard since this entry started.
    #[default]
    Unknown,
    /// Its owner selected no body.
    Without,
    Verified,
    /// Not verified: since when (ms), and why.
    Lost(u64, String),
}

impl Known {
    fn is(&mut self, body: Option<&Body>, now: u64) {
        self.stands = match (body.map(|b| &b.unverified), &self.stands) {
            (None, _) => Stands::Without,
            (Some(None), _) => Stands::Verified,
            (Some(Some(why)), Stands::Lost(since, _)) => Stands::Lost(*since, why.clone()),
            (Some(Some(why)), _) => Stands::Lost(now, why.clone()),
        };
    }

    /// The harness that runs says how it stands, whatever was known before.
    fn hears(&mut self, seen: &Seen, now: u64) {
        if let Some(report) = seen.report() {
            self.is(of(report).as_ref(), now);
        }
    }

    /// Whether the adapter is asked now: only while no harness that runs says
    /// it, and until it is known to be verified. One that starts will say it.
    fn asks(&mut self, seen: &Seen, now: u64) -> bool {
        let open = match self.stands {
            Stands::Unknown => seen.report().is_none(),
            Stands::Lost(..) => !seen.serves,
            Stands::Without | Stands::Verified => false,
        };
        let due = open && (self.asked).is_none_or(|at| now.saturating_sub(at) >= ASKED_EVERY);
        if due {
            self.asked = Some(now);
        }
        due
    }

    /// The answer to a question asked when `before` was seen. It is nothing
    /// if by now (`after`) a harness was started, or reported.
    fn answered(&mut self, before: &Seen, after: &Seen, body: Option<&Body>, now: u64) {
        if before == after {
            self.is(body, now);
        } else {
            self.hears(after, now);
        }
    }

    pub fn stands(&self) -> Stands {
        self.stands.clone()
    }

    /// Why it is not verified, for the alert: once that lasted `grace` ms, as
    /// at every start of the machine it is lost for some minutes. `open`: the
    /// reason of the episode in progress, which stays until it is known to be
    /// over.
    pub fn failing(&self, open: Option<&str>, now: u64, grace: u64) -> Option<String> {
        match &self.stands {
            Stands::Unknown => open.map(str::to_owned),
            // With none selected there is nothing to repair.
            Stands::Without | Stands::Verified => None,
            Stands::Lost(since, why) => {
                let lasts = now.saturating_sub(*since) >= grace;
                (open.is_some() || lasts).then(|| why.clone())
            }
        }
    }

    /// The notice that is due in this conversation, with the state it leaves
    /// told: the loss, once, when `wrote` says that its person wrote here since
    /// a moment (ms) in which it had lasted `grace` ms; and that it is verified
    /// again, only where the loss was told. That its owner selects none any
    /// more is not that.
    fn notice(
        &self,
        told: Option<&str>,
        grace: u64,
        wrote: impl FnOnce(u64) -> bool,
    ) -> Option<(&'static str, &'static str)> {
        let told = told == Some(LOST);
        match &self.stands {
            Stands::Lost(since, _) if !told && wrote(since.saturating_add(grace)) => {
                Some((LOST, LOST_TEXT))
            }
            Stands::Verified if told => Some((VERIFIED, BACK_TEXT)),
            _ => None,
        }
    }
}

/// How long the body is not verified before anybody is told.
pub(crate) fn grace(config: &Config) -> u64 {
    let seconds = config.alerts.as_ref().map(|a| a.body_after_seconds);
    seconds.unwrap_or_else(crate::alerts::body_after) * 1000
}

pub(crate) fn stands(reports: &Reports) -> Stands {
    let known = reports.body.lock();
    known.map_or(Stands::Unknown, |known| known.stands())
}

/// For the life of the entry: follows the adapter's reports, asks while no
/// harness runs, and tells the person who writes here what does not work.
/// `ask`: what the adapter of the conversation's harness says of the body now.
pub(crate) fn watch(
    handle: &HostHandle,
    config: &Config,
    reports: &Arc<Reports>,
    ask: impl Fn(&str) -> Result<Option<Body>, String>,
) {
    let (home, grace) = (ingress::home(config, None), grace(config));
    loop {
        std::thread::sleep(EVERY);
        let (conv, now) = (ConversationId::new(&config.conversation.id), now());
        let Some(seen) = Seen::now(handle, reports) else {
            continue;
        };
        let stale = seen.report().and_then(of).is_some_and(|body| body.stale);
        let asks = reports.body.lock().is_ok_and(|mut known| {
            known.hears(&seen, now);
            known.asks(&seen, now)
        });
        if asks {
            let id = conv.clone();
            let harness = call(handle, move |core, _| {
                let seen = core.observe().conversations.into_iter();
                seen.filter(|c| c.id == id).find_map(|c| c.harness)
            });
            let harness = harness
                .flatten()
                .unwrap_or_else(|| config.conversation.harness.clone());
            if let Ok(body) = ask(&harness)
                && let Some(after) = Seen::now(handle, reports)
                && let Ok(mut known) = reports.body.lock()
            {
                known.answered(&seen, &after, body.as_ref(), now);
            }
        }
        let (home, reports) = (home.clone(), reports.clone());
        let done = call(handle, move |core, now| {
            if stale {
                core.restart_at_rest(now, &conv)?;
            }
            let told = core.told_state(TOLD)?;
            let wrote = |since: u64| {
                now.0 >= since
                    && (core.observe().originals.iter()).any(|o| {
                        o.conversation == conv
                            && matches!(o.author, Author::Human { .. })
                            && o.receipts.reception.0 >= since
                    })
            };
            let due = (reports.body.lock().ok())
                .and_then(|known| known.notice(told.as_deref(), grace, wrote));
            match due {
                Some((is, text)) => core.notify_quietly(now, home, text.into(), (TOLD, is)),
                None => Ok::<_, CoreError>(()),
            }
        });
        if let Some(Err(e)) = done {
            eprintln!("daimon-entry: the Matrix body's state is not told yet: {e}");
        }
    }
}

fn now() -> u64 {
    daimon_core::ids::Timestamp::now().0
}

#[cfg(test)]
#[path = "../tests/unit/binding.rs"]
mod tests;
