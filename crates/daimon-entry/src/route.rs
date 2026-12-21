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

use daimon_core::host::HostHandle;
use daimon_core::ids::Timestamp;
use daimon_core::model::{Author, Route, RouteState, Surface};
use daimon_core::{Core, CoreError};
use daimon_engine_flag::{
    ConversationKey, Engine, EntryPoint, IngressKind, OwnedAdmission, Resolution,
};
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
///
/// A route to a conversation of this engine is handed on in two commits of
/// the core around one admission of the flag store (#1851 review): first
/// the destination and the item's key (`handing`), then the outcome. A
/// route left `handing` (a failed commit, a crash, a Stop in between) is
/// settled only by what that destination's journal holds under that key:
/// never resolved again, never sent elsewhere, never told it was not handed
/// on while the item is there.
pub(crate) fn hand_on(
    core: &mut Core,
    now: Timestamp,
    flag: &Flag,
    home: &str,
    name: &str,
    r: &Route,
) {
    let outcome = match &r.state {
        RouteState::Handing { target, key } => settle(core, now, flag, home, name, r, target, key),
        RouteState::Requested => choose(core, now, flag, home, name, r),
        _ => return,
    };
    if let Err(e) = outcome {
        eprintln!("daimon-entry: route {} not settled: {e}", r.id);
    }
}

/// A route not handed on yet: its destination, chosen once.
///
/// The selector is resolved once, in the whole catalog whoever owns the
/// conversation and whether it is moving (#1851 review r3), and the
/// conversation it names is pinned on the route before anything else: from
/// then on the route goes to that conversation or nowhere, whatever is
/// renamed or moves; its name is never resolved again. A title several
/// conversations share is refused; a conversation of another chat is
/// refused; one being moved waits; one of this engine is handed the item;
/// one of the old engine is asked, by its key, through the old Gateway. A
/// title the catalog does not know is asked of the old Gateway as it is,
/// and the ledger holds that consultation to this chat when it publishes it.
/// Every spelling of a key is read as that key first, including the old
/// Gateway's stable topic id `tN` of this chat ([`canonical_selector`]), so
/// a key the catalog has never seen is still pinned (#1851 review r5).
fn choose(
    core: &mut Core,
    now: Timestamp,
    flag: &Flag,
    home: &str,
    name: &str,
    r: &Route,
) -> Result<(), CoreError> {
    let selector = r
        .pinned
        .clone()
        .unwrap_or_else(|| canonical_selector(home, r.to.as_str()));
    let Some(Ok(resolved)) = flag.with(|s| s.resolve_conversation(&selector)) else {
        return Ok(());
    };
    let (to, owner, moving) = match resolved {
        Resolution::Ambiguous(n) => {
            return core.route_refused(
                now,
                &r.id,
                format!("{} names {n} conversations; name one by its key", r.to),
            );
        }
        Resolution::Unknown => {
            return match refusal_outside(home, r) {
                Some(why) => core.route_refused(now, &r.id, why),
                None => core
                    .route_through_consultation(now, &r.id, r.to.clone(), question(name, r))
                    .map(|_| ()),
            };
        }
        Resolution::One { key, owner, moving } => (key.as_str().to_string(), owner, moving),
    };
    if to == home {
        return core.route_refused(now, &r.id, "it names this conversation itself".into());
    }
    // Only a conversation of this chat, however it was named (#1851
    // review r2; docs/core-rewrite-entry.md, the same-chat rule).
    if !same_chat(home, &to) {
        return core.route_refused(now, &r.id, other_chat(&to));
    }
    // One route per human original and conversation, on either path and
    // however it was named (#1851 review r4): another route of the same
    // original already bound to this conversation decides it.
    if let Some(other) = already_routed(core, home, r, &to) {
        return core.route_refused(
            now,
            &r.id,
            format!("the message is already routed to {to} (route {other})"),
        );
    }
    if r.pinned.is_none() {
        core.route_pin(now, &r.id, to.clone())?;
    }
    if moving {
        // Decided once the move ends, for this same conversation.
        return Ok(());
    }
    if owner != Engine::New {
        return match refusal_outside(home, r) {
            Some(why) => core.route_refused(now, &r.id, why),
            None => core
                .route_through_consultation(
                    now,
                    &r.id,
                    daimon_core::ids::ConversationId::new(&to),
                    question(name, r),
                )
                .map(|_| ()),
        };
    }
    let key = key(home, r, &to);
    core.route_handing(now, &r.id, to.clone(), key.clone())?;
    settle(core, now, flag, home, name, r, &to, &key)
}

/// A route being handed on to `target` under `key`: admitted once the item
/// is in its journal (found there, or written now). After a Stop of this
/// conversation, recorded on the route by the Stop itself, nothing is
/// written, even after a Resume: an item found is still admitted (it is
/// there, and its target answers it), none found is withdrawn, which is
/// then true. The item is written only while the new engine owns the
/// target with no handover in progress, in the same transaction (#1851
/// review r2): during a handover it waits; a destination the old engine
/// owns proves nothing was written, and the route is open again.
#[allow(clippy::too_many_arguments)]
fn settle(
    core: &mut Core,
    now: Timestamp,
    flag: &Flag,
    home: &str,
    name: &str,
    r: &Route,
    target: &str,
    key: &str,
) -> Result<(), CoreError> {
    let to = ConversationKey::new(target);
    let receipt = receipt(key, target);
    let found = flag.with(|s| -> Result<bool, daimon_engine_flag::FlagError> {
        Ok(s.journal_applied(&to, key)?.is_some() || s.journal_outcome(&to, key)?.is_some())
    });
    match found {
        Some(Ok(true)) => return core.route_admitted(now, &r.id, receipt),
        Some(Ok(false)) => {}
        // Not known now: it stays as it is, for the next pass.
        _ => return Ok(()),
    }
    if r.withdrawn || core.stopped(&r.conversation) {
        return core.route_refused(
            now,
            &r.id,
            "the conversation was stopped before it was handed on".into(),
        );
    }
    // A destination chosen before this rule (or recovered from elsewhere)
    // is still held to it before anything is written.
    if !same_chat(home, target) {
        return core.route_refused(now, &r.id, other_chat(target));
    }
    // The one route this original keeps for this destination, on any path
    // (#1851 review r5): another route that asked it through the old
    // Gateway, or took it directly, already holds it.
    let claimed = flag.with(|s| {
        s.claim_route(
            home,
            &claim_original(r),
            target,
            r.id.as_str(),
            crate::now(),
        )
    });
    match claimed {
        Some(Ok(None)) => {}
        Some(Ok(Some(other))) => {
            return core.route_refused(
                now,
                &r.id,
                format!("the message is already routed to {target} (route {other})"),
            );
        }
        _ => return Ok(()),
    }
    let instruction = key.strip_prefix("instruction:").unwrap_or(key);
    let body = payload(home, name, r, instruction, key);
    let admitted = flag.with(|s| {
        s.admit_owned(
            &to,
            Engine::New,
            EntryPoint::SessionRequest,
            IngressKind::Return,
            key,
            &body,
            crate::now(),
        )
    });
    match admitted {
        Some(Ok(OwnedAdmission::Journaled { .. })) => core.route_admitted(now, &r.id, receipt),
        Some(Ok(OwnedAdmission::Owner(_))) => core.route_unsent(now, &r.id),
        // A handover of the target, or a store that cannot be read now: it
        // waits, as it is, for the next pass.
        _ => Ok(()),
    }
}

/// Another route of the same human original that is bound to conversation
/// `to` (a canonical key), on either path: pinned there (waiting, being
/// handed on, handed on, or asked of the old engine), or recorded before
/// pinning with that destination or item. A refused one binds nothing. The
/// one route an original keeps per conversation (#1851 review r4).
pub(crate) fn already_routed(core: &Core, home: &str, r: &Route, to: &str) -> Option<String> {
    let item = key(home, r, to);
    let written = receipt(&item, to);
    core.routes()
        .into_iter()
        .find(|o| {
            o.id != r.id
                && o.conversation == r.conversation
                && o.original == r.original
                && !matches!(o.state, RouteState::Refused { .. })
                && (o.pinned.as_deref() == Some(to)
                    || match &o.state {
                        RouteState::Handing { target, .. } => target == to,
                        RouteState::Admitted { receipt, .. } => *receipt == written,
                        _ => false,
                    })
        })
        .map(|o| o.id.as_str().to_string())
}

/// A route's selector with every spelling of a key read as that key, in
/// its canonical form (#1851 review r5): `CHAT:THREAD` however written, and
/// the old Gateway's stable topic id of this chat, `tN` (ASCII digits, with
/// or without a leading `#`), which the Gateway only ever reads as that
/// topic. Anything else is a title, as it is.
pub(crate) fn canonical_selector(home: &str, to: &str) -> String {
    let bare = to.trim().trim_start_matches('#');
    if let Some(key) = daimon_engine_flag::canonical_key(bare) {
        return key;
    }
    let thread = bare
        .strip_prefix('t')
        .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|n| n.parse::<i64>().ok());
    match (daimon_engine_flag::explicit_key(home), thread) {
        (Some((chat, _)), Some(thread)) => format!("{chat}:{thread}"),
        _ => to.to_string(),
    }
}

/// How a route's claim names its human original: as the ledger does, by
/// the message's identity (`tg:UPDATE`), so the old Gateway's claim of a
/// request standing on it is the same claim.
pub(crate) fn claim_original(r: &Route) -> String {
    r.source
        .clone()
        .unwrap_or_else(|| format!("original:{}", r.original.as_str()))
}

/// What an admitted route records of its item: its exact identity, compared
/// whole (never as a part of another key, #1851 review r2).
fn receipt(key: &str, target: &str) -> String {
    format!("journal item {key} of {target}")
}

/// Whether two conversation keys are topics of one chat; a key that names
/// no chat is not.
pub(crate) fn same_chat(home: &str, target: &str) -> bool {
    match (
        daimon_engine_flag::explicit_key(home),
        daimon_engine_flag::explicit_key(target),
    ) {
        (Some((a, _)), Some((b, _))) => a == b,
        _ => false,
    }
}

fn other_chat(target: &str) -> String {
    format!("{target} is a conversation of another chat; a route stays in this chat")
}

/// The key of a route's item in its destination's journal: one per
/// original and destination, so no retry, alias or second route of the same
/// original makes a second item there.
fn key(home: &str, r: &Route, target: &str) -> String {
    let plain = |s: &str| -> String {
        s.chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
            .collect()
    };
    format!(
        "instruction:route-{}-{}-{}",
        plain(home),
        plain(r.original.as_str()),
        plain(target)
    )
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
            "files_omitted": r.files,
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
    match r.files {
        0 => {}
        1 => text.push_str("\n\n[The message brought 1 file, which the route did not carry.]"),
        n => {
            let _ = write!(
                text,
                "\n\n[The message brought {n} files, which the route did not carry.]"
            );
        }
    }
    if let Some(note) = &r.note {
        let _ = write!(
            text,
            "\n\n[Note from #{name}, not the human's words: {note}]"
        );
    }
    text
}

/// Why the old engine cannot be asked with this route: a message that did
/// not come from Telegram (the old Gateway takes a routed request only on a
/// Telegram message of the human it can check against its own record,
/// `session_requests::take`), or an explicit key of another chat, which it
/// can only read as a title (as a consultation's, `ledger::unresolvable`).
fn refusal_outside(home: &str, r: &Route) -> Option<String> {
    if !r.source.as_deref().is_some_and(|s| s.starts_with("tg:")) {
        return Some(format!(
            "{} is not a conversation of this engine, and the old engine takes a routed message \
             only from Telegram; this one came from {}",
            r.to,
            serde_json::to_value(r.surface)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| "elsewhere".into())
        ));
    }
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
