//! What `/pending` tells the paired human: what waits for them in the
//! conversation, the same text on Telegram and in the app (the ingress' one
//! command path), read from the core's own records.
//!
//! The old engine lists two things, with buttons: the questions its harness
//! asks, and the tasks a turn declares for the person. The core records
//! neither: a daimon asks in its answers. Its records of the same meaning are
//! the commissions that are blocked (each was shown to the person once), a
//! Stop or the loop brake that only the person lifts, and, apart as the old
//! engine's receipts to inspect, what was not confirmed: messages with no
//! certain outcome and answers that may not have arrived. The list says what
//! it leaves out, and each line says the way out.

use daimon_core::Core;
use daimon_core::ids::ConversationId;
use daimon_core::model::{Audience, DeliveryKind, ReturnAddress, Surface};
use daimon_core::segment::shortened;

use crate::Config;
use crate::settings::Chosen;

/// How much of each text is shown, in Telegram's units.
const SHOWN: usize = 160;
/// The most lines of each part, so that the answer fits one message.
const LINES: usize = 5;

/// What waits for the person, for an answer read at `reply`.
pub(crate) fn text(core: &Core, config: &Config, chosen: &Chosen, reply: &ReturnAddress) -> String {
    let id = ConversationId::new(&config.conversation.id);
    let name = chosen.name.as_deref().unwrap_or(&config.conversation.name);
    let seen = core.observe().conversations;
    let view = seen.iter().find(|c| c.id == id);
    let cut = |text: &str| shortened(text.trim(), SHOWN, "…").replace('\n', " ");

    let mut waits: Vec<String> = core
        .blocked_commissions(&id)
        .iter()
        .map(|b| {
            let shown = shortened(b, 2 * SHOWN, "…").replace('\n', " ");
            format!("{shown} (answer it here)")
        })
        .collect();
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

    let mut lines = vec![format!("Waiting for you in {name}: {}", waits.len())];
    lines.extend(listed(waits));
    lines.push(format!("\nNot confirmed: {}", unconfirmed.len()));
    lines.extend(listed(unconfirmed));
    lines.push(
        "\nWhat the daimon asks you in its answers is not listed: this engine keeps no record of it apart. Answer it by writing here."
            .into(),
    );
    lines.join("\n")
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
