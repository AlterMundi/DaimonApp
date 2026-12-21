//! Routes of human originals (#1826): this conversation (the general) hands
//! a human's message to another conversation, which answers it as the
//! human's.
//!
//! The core records each route from its own record of the original
//! (`Core::pending_routes`); this pass hands it on after the commit, on the
//! core's thread and under a direct admission of this conversation, so
//! behind any item of its journal not applied yet (a Stop):
//!
//! - **New engine.** When the flag store names the target as a conversation
//!   the new engine owns (`conversation_named`, the same rule as a direct
//!   consultation, #1778), the route is one item of the target's journal,
//!   admitted as the old engine's bridge admits a routed instruction
//!   (`routing::dispatch`): the human's words, the human, where they came
//!   from (this conversation, its name, the surface and origin of the
//!   message) and, for a message of the app, its `web` return. The target's
//!   ingress (`ingress::routed`) answers it in its own topic, or in the app.
//!   The admission is idempotent under the route's key: one handed on again
//!   after a crash finds its own item, so a route is never uncertain.
//! - **Old engine.** Any other target is asked through the old Gateway as a
//!   visible request standing on the human's message (an outside
//!   consultation, #1728), which the Gateway checks against its own record of
//!   that message. Its answer returns here as the consultation's return.
//!
//! However it ends, the core tells this conversation once: its receipt.

use std::fmt::Write as _;

use daimon_core::Core;
use daimon_core::host::HostHandle;
use daimon_core::ids::Timestamp;
use daimon_core::model::{Author, Route, Surface};
use daimon_engine_flag::{Admission, ConversationKey, Engine, EntryPoint, IngressKind};
use serde_json::{Value, json};

use crate::{Config, Flag, call, ledger};

/// One pass: every route of this conversation not handed on yet.
pub(crate) fn pass(handle: &HostHandle, config: &Config) {
    let Some(flag) = ledger::shared() else {
        return;
    };
    let home = config.conversation.id.clone();
    let name = config.conversation.name.clone();
    let _ = call(handle, move |core, now| {
        let pending: Vec<Route> = core
            .pending_routes()
            .into_iter()
            .filter(|r| r.conversation.as_str() == home)
            .collect();
        if pending.is_empty() {
            return;
        }
        let key = ConversationKey::new(&home);
        let Some(Ok(Some(admission))) =
            flag.with(|s| s.try_direct(&key, Engine::New, crate::now()))
        else {
            // Something of this conversation waits in its journal (a Stop):
            // the routes wait behind it.
            return;
        };
        for r in &pending {
            hand_on(core, now, &flag, &home, &name, r);
        }
        let _ = flag.with(|s| s.release_direct(admission));
    });
}

/// Hands one route on, or refuses it; a store that cannot be read now
/// leaves it for the next pass.
fn hand_on(core: &mut Core, now: Timestamp, flag: &Flag, home: &str, name: &str, r: &Route) {
    let Some(Ok(named)) = flag.with(|s| s.conversation_named(r.to.as_str())) else {
        return;
    };
    let outcome = match named {
        Some((to, _)) if to.as_str() == home => {
            core.route_refused(now, &r.id, "it names this conversation itself".into())
        }
        Some((to, to_name)) => {
            let instruction = instruction(home, r);
            let dedup = format!("instruction:{instruction}");
            let body = payload(home, name, r, &instruction, &dedup);
            let admitted = flag.with(|s| {
                s.admit(
                    &to,
                    Engine::Old,
                    EntryPoint::SessionRequest,
                    IngressKind::Return,
                    &dedup,
                    &body,
                    crate::now(),
                )
            });
            match admitted {
                Some(Ok(Admission::Journaled { seq, .. })) => core.route_admitted(
                    now,
                    &r.id,
                    format!("item {seq} of the journal of #{to_name}, {to}"),
                ),
                // The old engine owns it since it was named: nothing was
                // journaled; the next pass asks it through the old engine.
                Some(Ok(Admission::Direct { id, .. })) => {
                    let _ = flag.with(|s| s.release_direct(id));
                    return;
                }
                _ => return,
            }
        }
        None => match unresolvable(home, r) {
            Some(why) => core.route_refused(now, &r.id, why),
            None => core
                .route_through_consultation(now, &r.id, question(name, r))
                .map(|_| ()),
        },
    };
    if let Err(e) = outcome {
        eprintln!("daimon-entry: route {} not settled: {e}", r.id);
    }
}

/// The route's instruction id: stable, from this conversation and the route.
fn instruction(home: &str, r: &Route) -> String {
    let plain: String = home
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .collect();
    format!("route-{plain}-{}", r.id)
}

fn surface_name(s: Surface) -> Value {
    serde_json::to_value(s).unwrap_or(Value::Null)
}

/// The journal item of a route to a conversation of the new engine: the
/// shape the old engine's bridge journals for a routed instruction
/// (`new_core::telegram_route`, `new_core::web_return`).
pub(crate) fn payload(home: &str, name: &str, r: &Route, instruction: &str, dedup: &str) -> Value {
    let author = match &r.author {
        Author::Human { id } => Value::String(id.0.clone()),
        _ => Value::Null,
    };
    let mut body = json!({
        "instruction": instruction, "dedup": dedup, "text": r.text, "author": author,
        "route": {
            "from": home, "from_name": name, "surface": surface_name(r.surface),
            "origin": {"surface": surface_name(r.origin.surface),
                       "conversation": r.origin.conversation, "message": r.origin.message},
            "note": r.note, "source": r.source, "route": r.id.as_str(),
        },
    });
    // A message of the app is answered in the app, where it was written.
    if r.origin.surface == Surface::Web {
        body["return"] = json!({"surface": "web", "conversation": r.origin.conversation,
                                "message": r.origin.message});
    }
    body
}

/// What the old engine's topic is asked: the human's message as received,
/// said to be routed, with the note apart.
fn question(name: &str, r: &Route) -> String {
    let who = match &r.author {
        Author::Human { id } => format!("the human {id}"),
        _ => "the human".into(),
    };
    let at = match r.surface {
        Surface::Web => "in the app",
        Surface::Matrix => "in Tribu",
        _ => "on Telegram",
    };
    let mut text = format!(
        "[Route from #{name}: a message of {who}, as they wrote it {at} in #{name}, routed to you \
         to answer for the human. This request is shown in your topic; answer it there.]\n\n{}",
        r.text
    );
    if let Some(note) = &r.note {
        let _ = write!(
            text,
            "\n\n[Note from #{name}, not the human's words: {note}]"
        );
    }
    text
}

/// Why the old engine cannot be asked with this route's target: an explicit
/// key of another chat, which it can only read as a title (as a
/// consultation's, `ledger::unresolvable`).
fn unresolvable(home: &str, r: &Route) -> Option<String> {
    let (chat, thread) = daimon_engine_flag::explicit_key(r.to.as_str())?;
    let ours = daimon_engine_flag::explicit_key(home).map(|(c, _)| c);
    (ours != Some(chat)).then(|| {
        format!(
            "{chat}:{thread} names a conversation of another chat that is not one of this \
             engine's, and the old engine cannot resolve it as that key"
        )
    })
}

#[cfg(test)]
#[path = "../tests/unit/route.rs"]
mod tests;
