//! What `/pending` tells the paired human: what waits for them in the
//! conversation, the same text on Telegram and in the app (the ingress' one
//! command path), read from the core's own records.
//!
//! What waits is the commissions that are blocked, one kind of line for all:
//! what the daimon opened for the person, and what it asked of others or left
//! running that needs somebody (each was shown to the person once). Each has
//! its number, also the older ones, and `/pending done NUMBER` takes it off with
//! no turn of the model ([`done`]). Then a Stop or the loop brake, which only
//! the person lifts, and, apart, the requests the daimon holds until their
//! conditions hold, with what each waits for, and what was not confirmed: messages with no
//! certain outcome and answers that may not have arrived. The native
//! questions of a harness, which the old engine lists with buttons, are not
//! recorded: the list says so.

use daimon_core::engine::{Blocked, HeldRequest};
use daimon_core::ids::{ConversationId, Timestamp};
use daimon_core::model::{Audience, DeliveryKind, ReturnAddress, Surface};
use daimon_core::segment::shortened;
use daimon_core::{Core, CoreError};

use crate::Config;
use crate::settings::Chosen;

/// How much of each text is shown, in Telegram's units.
const SHOWN: usize = 160;
/// How many of each part are told in full.
const LINES: usize = 5;
/// How much of an older one that waits is shown beside its number.
const SHORT: usize = 60;

/// What waits for the person, for an answer read at `reply`.
pub(crate) fn text(core: &Core, config: &Config, chosen: &Chosen, reply: &ReturnAddress) -> String {
    let id = ConversationId::new(&config.conversation.id);
    let name = chosen.name.as_deref().unwrap_or(&config.conversation.name);
    let seen = core.observe().conversations;
    let view = seen.iter().find(|c| c.id == id);
    let cut = |text: &str| shortened(text.trim(), SHOWN, "…").replace('\n', " ");

    let items = core.blocked_commissions(&id);
    let mut waits = Vec::new();
    if view.is_some_and(|c| c.stopped) {
        waits.push("The conversation is stopped: /resume continues it.".to_string());
    }
    if let Some(pause) = view.and_then(|c| c.loop_paused.as_ref()) {
        waits.push(format!(
            "The loop brake holds it until your next message: {}",
            cut(&pause.reason)
        ));
    }

    // A text goes back only where it was written or sent: what was said in
    // the app, or to one person, is not repeated in the Topic.
    let mut unconfirmed = Vec::new();
    for o in core.unsettled_messages(&id, &crate::human(config)) {
        let what = if here(&o.return_address, &o.audience, reply) {
            format!("Your message «{}»", cut(&o.text))
        } else {
            format!("A message you sent from {}", place(o.surface))
        };
        unconfirmed.push(format!(
            "{what}: it is not known whether it was done, or its answer could not be shown. Nothing repeats it; send it again if you still want it."
        ));
    }
    for d in core.uncertain_deliveries(&id) {
        let kind = match d.kind {
            DeliveryKind::File => "A file",
            DeliveryKind::Notice => "A notice",
            DeliveryKind::Answer | DeliveryKind::Progress => "An answer",
        };
        let what = if here(&d.destination, &d.audience, reply) {
            format!("{kind} «{}»", cut(&d.text))
        } else {
            format!("{kind} sent to {}", place(d.destination.surface))
        };
        unconfirmed.push(format!(
            "{what}: it may not have arrived. It is not sent again by itself; ask for it here if you do not see it."
        ));
    }

    let count = items.len() + waits.len();
    let mut lines = vec![format!("Waiting for you in {name}: {count}")];
    lines.extend(waits.into_iter().map(|w| format!("- {w}")));
    lines.extend(numbered(&items));
    if !items.is_empty() {
        lines.push("Answer here, or take one off with /pending done NUMBER.".into());
    }
    let held = core.held_requests(&id);
    if !held.is_empty() {
        lines.push(format!(
            "\nHeld until something happens: {} (nothing to do; to withdraw one, tell the daimon)",
            held.len()
        ));
        let line = |h: HeldRequest| {
            let (what, waits) = (cut(&h.what), cut(&h.awaited));
            let (id, until) = (h.id, h.until);
            format!("{what}: sent once {waits}, or not at all after {until} (commission {id})")
        };
        lines.extend(listed(held.into_iter().map(line).collect()));
    }
    lines.push(format!("\nNot confirmed: {}", unconfirmed.len()));
    lines.extend(listed(unconfirmed));
    lines.push(
        "\nWhat the daimon only asks in an answer is not listed: answer it by writing here.".into(),
    );
    lines.join("\n")
}

/// `/pending done ITEM`: takes it off the person's list, and says so.
pub(crate) fn done(
    core: &mut Core,
    now: Timestamp,
    conv: &ConversationId,
    item: &str,
) -> Result<String, CoreError> {
    Ok(core.take_off(now, conv, item)?.map_or_else(
        || {
            let item = shortened(item, SHOWN, "…");
            format!("Nothing was changed: no {item} waits for you here. /pending lists what does.")
        },
        |b| {
            let what = shortened(&b.what, SHOWN, "…").replace('\n', " ");
            format!(
                "Taken off your list: {}. {what}. The daimon learns it with its next turn.",
                b.number
            )
        },
    ))
}

/// Whether a text of that address and audience may be repeated at `reply`.
fn here(address: &ReturnAddress, audience: &Audience, reply: &ReturnAddress) -> bool {
    *audience == Audience::Everyone
        && (address.surface, &address.conversation) == (reply.surface, &reply.conversation)
}

fn place(surface: Surface) -> &'static str {
    match surface {
        Surface::Telegram => "Telegram",
        Surface::Web => "the app",
        other => other.client(),
    }
}

/// What can be taken off, newest first: each with its number, so that none
/// is out of reach; the reason of the newest [`LINES`] alone.
fn numbered(items: &[Blocked]) -> Vec<String> {
    let cut = |text: &str, most| shortened(text.trim(), most, "…").replace('\n', " ");
    let line = |(i, b): (usize, &Blocked)| {
        if i < LINES {
            let (what, why) = (cut(&b.what, SHOWN), cut(&b.why, SHOWN));
            format!("- {}. {what}: {why}", b.number)
        } else {
            format!("- {}. {}", b.number, cut(&b.what, SHORT))
        }
    };
    items.iter().rev().enumerate().map(line).collect()
}

/// The newest [`LINES`] of them, and how many are older.
fn listed(mut items: Vec<String>) -> Vec<String> {
    let older = items.len().saturating_sub(LINES);
    let mut out: Vec<String> = items.drain(older..).map(|i| format!("- {i}")).collect();
    if older > 0 {
        out.push(format!("- and {older} older"));
    }
    out
}

#[cfg(test)]
#[path = "../tests/unit/pending.rs"]
mod tests;
