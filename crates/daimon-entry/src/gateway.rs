//! Answers in DaimonApp, through the old Gateway (#1785).
//!
//! The Gateway is the app's backend: this entry cannot publish there. An
//! original that came from the app (a web or voice submission, or the
//! human's message routed here from the app) has a `Surface::Web` return
//! address, so the core writes its answer as deliveries on that surface. This
//! loop hands each one to the Gateway through the flag store both share
//! (`FlagStore::hand_to_gateway`, keyed by the core's delivery id), then
//! records the publication with that store's receipt. The Gateway shows the
//! pending ones in the app, where its audio client speaks them, and records
//! its own receipt (`FlagStore::gateway_delivered`).
//!
//! Exactly once: `sending` is durable before the hand-over, the hand-over is
//! idempotent by the delivery id, and a delivery left `sending` or
//! `uncertain` by a crash is handed again at the next start (ignored if it
//! was already there) and published.

use std::fmt::Write as _;
use std::time::Duration;

use daimon_core::host::HostHandle;
use daimon_core::model::{Delivery, DeliveryState, Surface};
use daimon_engine_flag::{ConversationKey, GatewayDelivery};

use crate::{Config, Flag, call, now};

/// What the Gateway is given for one delivery.
pub(crate) fn handed(config: &Config, d: &Delivery) -> GatewayDelivery {
    let mut text = d.text.clone();
    if let Some(file) = &d.file {
        // The app gets the text; a file stays in the conversation's topic.
        if !text.is_empty() {
            text.push('\n');
        }
        let _ = write!(text, "[file: {}]", file.name);
    }
    GatewayDelivery {
        id: d.id.0.clone(),
        conversation: ConversationKey::new(&config.conversation.id),
        surface: "web".into(),
        destination: d.destination.conversation.clone(),
        message: d.destination.message.clone(),
        text,
        part: d.part,
        parts: d.parts,
        receipt: None,
    }
}

/// Hands one delivery that is `sending` (or left so by a crash) to the
/// Gateway and records its publication. False when the store refused it.
fn hand(handle: &HostHandle, config: &Config, flag: &Flag, d: &Delivery) -> bool {
    let given = handed(config, d);
    let receipt = match flag.with(|s| s.hand_to_gateway(&given, now())) {
        Some(Ok(receipt)) => receipt,
        failed => {
            eprintln!(
                "daimon-entry: delivery {} not handed to the Gateway: {failed:?}",
                d.id.0
            );
            return false;
        }
    };
    let id = d.id.clone();
    matches!(
        call(handle, move |core, now| core.delivery_published(
            now,
            &id,
            Some(receipt)
        )),
        Some(Ok(()))
    )
}

/// The loop: woken by every core change.
pub(crate) fn run(handle: &HostHandle, config: &Config, flag: &Flag) {
    let Some(wake) = call(handle, |core, _| core.wake()) else {
        return;
    };
    // A crash after `sending` and before the publication: hand them again.
    let left = call(handle, |core, _| {
        core.observe()
            .deliveries
            .into_iter()
            .filter(|d| d.destination.surface == Surface::Web)
            .filter(|d| {
                matches!(
                    d.state,
                    DeliveryState::Sending { .. } | DeliveryState::Uncertain { .. }
                )
            })
            .collect::<Vec<_>>()
    })
    .unwrap_or_default();
    for d in &left {
        hand(handle, config, flag, d);
    }
    let mut seen = wake.seen();
    loop {
        let pending =
            call(handle, |core, _| core.pending_deliveries(Surface::Web)).unwrap_or_default();
        let mut held = false;
        for d in pending {
            let id = d.id.clone();
            match call(handle, move |core, now| core.delivery_sending(now, &id)) {
                Some(Ok(())) => {}
                Some(Err(e)) => {
                    eprintln!("daimon-entry: delivery {} not marked sending: {e}", d.id.0);
                    held = true;
                    continue;
                }
                None => return,
            }
            if !hand(handle, config, flag, &d) {
                // Known not handed: owed again, first.
                let id = d.id.clone();
                let _ = call(handle, move |core, now| core.delivery_unsent(now, &id));
                held = true;
                break;
            }
        }
        let timeout = if held {
            Duration::from_millis(500)
        } else {
            Duration::from_secs(1)
        };
        seen = wake.wait(seen, timeout);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use daimon_core::ids::{DeliveryId, Timestamp};
    use daimon_core::model::{Audience, DeliveryKind, ReturnAddress};
    use serde_json::json;

    #[test]
    fn the_gateway_gets_the_core_delivery_id_and_its_app_address() {
        let config: Config = serde_json::from_value(json!({
            "dir": "/tmp/x", "adapter": {"program": "a", "profile": "p"},
            "conversation": {"id": "100:8", "name": "Rewrite", "harness": "h"},
            "flag_store": "/tmp/f", "telegram": "http://127.0.0.1:1/bot", "status": "127.0.0.1:0",
            "ready_file": "/tmp/r", "human": "100", "being": "b", "embodiment": "e"
        }))
        .unwrap_or_else(|e| panic!("{e}"));
        let d = Delivery {
            id: DeliveryId::new("e-d1"),
            conversation: None,
            turn: None,
            covers: Vec::new(),
            destination: ReturnAddress {
                surface: Surface::Web,
                conversation: "100:1".into(),
                message: Some("input-1".into()),
            },
            audience: Audience::Everyone,
            part: 0,
            parts: 1,
            kind: DeliveryKind::Answer,
            text: "hola".into(),
            file: None,
            state: DeliveryState::Pending,
            created_at: Timestamp(1),
            late: None,
            said: None,
        };
        let g = handed(&config, &d);
        assert_eq!(
            (
                g.id.as_str(),
                g.conversation.as_str(),
                g.destination.as_str()
            ),
            ("e-d1", "100:8", "100:1")
        );
        assert_eq!(g.message.as_deref(), Some("input-1"));
        assert_eq!(g.text, "hola");
    }
}
