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

use std::time::Duration;

use std::collections::HashSet;

use daimon_core::host::HostHandle;
use daimon_core::model::{Delivery, DeliveryState, Phase, Surface};
use daimon_engine_flag::{
    ConversationKey, FlagError, GatewayDelivery, GatewayFile, JournalOutcome,
};

use crate::{Config, Flag, call, now};

/// What the Gateway is given for one delivery. A file travels as a file
/// (its bytes staged beside the flag store by [`hand`]), never as its name.
pub(crate) fn handed(config: &Config, d: &Delivery) -> GatewayDelivery {
    GatewayDelivery {
        id: d.id.0.clone(),
        conversation: ConversationKey::new(&config.conversation.id),
        surface: "web".into(),
        destination: d.destination.conversation.clone(),
        message: d.destination.message.clone(),
        text: d.text.clone(),
        part: d.part,
        parts: d.parts,
        receipt: None,
        file: d.file.as_ref().map(|f| GatewayFile {
            name: f.name.clone(),
            media_type: f.media_type.clone(),
            sha256: f.digest.trim_start_matches("sha256:").to_owned(),
            bytes: f.bytes,
        }),
    }
}

/// What became of handing one delivery over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Handed {
    /// In the flag store, with its file, and recorded published.
    Published,
    /// Not handed now (the store or the file could not be written): tried
    /// again.
    Transient,
    /// The store holds other content under this delivery's identity: never
    /// handed again; it stays uncertain for the human.
    Conflict,
}

/// Hands one delivery that is `sending` (or left so by a crash) to the
/// Gateway: its file's bytes first, then the delivery, then its publication.
fn hand(handle: &HostHandle, config: &Config, flag: &Flag, d: &Delivery) -> Handed {
    let given = handed(config, d);
    if let Some(file) = &d.file {
        let digest = file.digest.clone();
        let bytes = match call(handle, move |core, _| core.file(&digest)) {
            Some(Ok(Some(bytes))) => bytes,
            other => {
                eprintln!(
                    "daimon-entry: the bytes of delivery {} are not here: {other:?}",
                    d.id.0
                );
                return Handed::Transient;
            }
        };
        match daimon_engine_flag::stage_gateway_file(&config.flag_store, &bytes) {
            Ok(sha) if given.file.as_ref().is_some_and(|f| f.sha256 == sha) => {}
            other => {
                eprintln!(
                    "daimon-entry: the file of delivery {} not staged: {other:?}",
                    d.id.0
                );
                return Handed::Transient;
            }
        }
    }
    let receipt = match flag.with(|s| s.hand_to_gateway(&given, now())) {
        Some(Ok(receipt)) => receipt,
        Some(Err(FlagError::DeliveryConflict(..))) => {
            eprintln!(
                "daimon-entry: delivery {} conflicts with another under its identity; left uncertain",
                d.id.0
            );
            return Handed::Conflict;
        }
        failed => {
            eprintln!(
                "daimon-entry: delivery {} not handed to the Gateway: {failed:?}",
                d.id.0
            );
            return Handed::Transient;
        }
    };
    let id = d.id.clone();
    match call(handle, move |core, now| {
        core.delivery_published(now, &id, Some(receipt))
    }) {
        Some(Ok(())) => Handed::Published,
        _ => Handed::Transient,
    }
}

/// The journal keys of the work the Gateway handed over and waits on: a
/// heartbeat batch is reviewed there only once the core says what became of
/// its original (#1785).
const WAITED: &str = "heartbeat:";

/// What the Gateway is told of an original that no automatic step changes
/// any more. Only an answer is a review. An interrupted turn (a Stop, a
/// hold) dropped the work: it is offered again. Anything else may have had
/// effects and proves no review: kept unreviewed, never repeated
/// (SabioAstra r4 #1797-5).
pub(crate) fn outcome(phase: &Phase) -> JournalOutcome {
    match phase {
        Phase::Answered => JournalOutcome::Reviewed,
        Phase::Interrupted => JournalOutcome::Dropped,
        _ => JournalOutcome::Unreviewed,
    }
}

/// Tells the Gateway the fate of every settled original it waits on, once
/// each (the store keeps the first anyway).
fn report_outcomes(handle: &HostHandle, flag: &Flag, told: &mut HashSet<String>) {
    let settled = call(handle, |core, _| core.settled_by_dedup(WAITED)).unwrap_or_default();
    for (conversation, dedup, phase) in settled {
        if told.contains(&dedup) {
            continue;
        }
        let key = ConversationKey::new(conversation.as_str());
        if let Some(Ok(())) = flag.with(|s| s.record_outcome(&key, &dedup, outcome(&phase), now()))
        {
            told.insert(dedup);
        }
    }
}

/// The Web deliveries a crash left `sending` (or uncertain) after it handed
/// them: handed again until each is (an idempotent hand-over).
fn left_over(handle: &HostHandle) -> Vec<Delivery> {
    call(handle, |core, _| {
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
    .unwrap_or_default()
}

/// One pass: the outcomes the Gateway waits on, what a crash left (a
/// transient failure keeps it for the next pass, SabioAstra r3 #1797-4),
/// then the pending deliveries. True when something waits to be retried.
/// None when the host is gone.
fn pass(
    handle: &HostHandle,
    config: &Config,
    flag: &Flag,
    left: &mut Vec<Delivery>,
    told: &mut HashSet<String>,
) -> Option<bool> {
    report_outcomes(handle, flag, told);
    let mut held = false;
    left.retain(|d| match hand(handle, config, flag, d) {
        Handed::Transient => {
            held = true;
            true
        }
        Handed::Published | Handed::Conflict => false,
    });
    let pending = call(handle, |core, _| core.pending_deliveries(Surface::Web))?;
    for d in pending {
        let id = d.id.clone();
        match call(handle, move |core, now| core.delivery_sending(now, &id))? {
            Ok(()) => {}
            Err(e) => {
                eprintln!("daimon-entry: delivery {} not marked sending: {e}", d.id.0);
                held = true;
                continue;
            }
        }
        let id = d.id.clone();
        match hand(handle, config, flag, &d) {
            Handed::Published => {}
            Handed::Conflict => {
                // Never handed again: uncertain, for the human to settle.
                let _ = call(handle, move |core, now| {
                    core.delivery_unacknowledged(now, &id)
                });
            }
            Handed::Transient => {
                // Known not handed: owed again, first.
                let _ = call(handle, move |core, now| core.delivery_unsent(now, &id));
                held = true;
                break;
            }
        }
    }
    Some(held)
}

/// The loop: woken by every core change.
pub(crate) fn run(handle: &HostHandle, config: &Config, flag: &Flag) {
    let Some(wake) = call(handle, |core, _| core.wake()) else {
        return;
    };
    let mut left = left_over(handle);
    let mut seen = wake.seen();
    let mut told = HashSet::new();
    while let Some(held) = pass(handle, config, flag, &mut left, &mut told) {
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

    /// SabioAstra r3 #1797-4: a Web delivery a crash left `sending` is handed
    /// again after the restart; when that fails (the flag store unavailable)
    /// it is kept and handed at the next pass, not forgotten.
    #[test]
    fn a_delivery_left_sending_is_retried_until_handed() {
        use daimon_core::host::{Host, Launcher};
        use daimon_core::ids::{HarnessName, SessionId, SystemClock};
        use daimon_core::{Core, Store};
        use daimon_engine_flag::{Engine, FlagStore};
        use std::sync::{Arc, Mutex};
        struct NoHarness;
        impl Launcher for NoHarness {
            fn command(&self, _: &SessionId, _: &HarnessName) -> Option<std::process::Command> {
                None
            }
        }
        let dir = std::env::temp_dir().join(format!("entry-gateway-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let config: Config = serde_json::from_value(json!({
            "dir": dir, "adapter": {"program": "a", "profile": "p"},
            "conversation": {"id": "100:8", "name": "Rewrite", "harness": "h"},
            "flag_store": dir.join("flag.sqlite"), "telegram": "http://127.0.0.1:1/bot",
            "status": "127.0.0.1:0", "ready_file": dir.join("ready"),
            "human": "100", "being": "b", "embodiment": "e"
        }))
        .unwrap();
        let mut store = FlagStore::open(&config.flag_store).unwrap();
        store
            .assign(&ConversationKey::new("100:8"), Engine::New, 1)
            .unwrap();
        let flag = Arc::new(crate::Flag(Mutex::new(store)));
        let (tx, rx) = std::sync::mpsc::channel();
        let host_config = config.clone();
        std::thread::spawn(move || {
            let mut core = Core::open(
                Store::memory().unwrap(),
                crate::core_config(&host_config),
                Timestamp::now(),
            )
            .unwrap();
            crate::prepare(&mut core, &host_config, None).unwrap();
            let mut host = Host::new(core, Box::new(NoHarness), Box::new(SystemClock));
            let _ = tx.send(host.handle());
            let _ = host.run(|| false);
        });
        let handle = rx.recv().unwrap();
        let web = ReturnAddress {
            surface: Surface::Web,
            conversation: "100:1".into(),
            message: Some("in-1".into()),
        };
        call(&handle, move |core, now| {
            core.notify(now, web, "hola".into())
        })
        .unwrap()
        .unwrap();
        let id = call(&handle, |core, _| core.pending_deliveries(Surface::Web)).unwrap()[0]
            .id
            .clone();
        let sending = id.clone();
        call(&handle, move |core, now| {
            core.delivery_sending(now, &sending)
        })
        .unwrap()
        .unwrap();
        // The restart finds it sending; the flag store is unavailable.
        let mut left = left_over(&handle);
        assert_eq!(left.len(), 1);
        let poisoner = flag.clone();
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.0.lock().unwrap();
            panic!("poison the flag store");
        })
        .join();
        let mut told = HashSet::new();
        assert_eq!(
            pass(&handle, &config, &flag, &mut left, &mut told),
            Some(true)
        );
        assert_eq!(left.len(), 1, "kept for the next pass");
        // Available again: handed at the next pass and published.
        flag.0.clear_poison();
        assert_eq!(
            pass(&handle, &config, &flag, &mut left, &mut told),
            Some(false)
        );
        assert!(left.is_empty());
        let state = call(&handle, move |core, _| {
            core.observe()
                .deliveries
                .into_iter()
                .find(|d| d.id == id)
                .map(|d| d.state)
        })
        .unwrap();
        assert!(
            matches!(state, Some(DeliveryState::Published { .. })),
            "{state:?}"
        );
        let rows = flag
            .with(|s| s.gateway_pending(10))
            .unwrap()
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text, "hola");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SabioAstra r3 #1797-4: a file is handed as a file (name, type,
    /// digest and size), not as its name in the text.
    #[test]
    fn a_file_is_handed_as_a_file() {
        let config: Config = serde_json::from_value(json!({
            "dir": "/tmp/x", "adapter": {"program": "a", "profile": "p"},
            "conversation": {"id": "100:8", "name": "Rewrite", "harness": "h"},
            "flag_store": "/tmp/f", "telegram": "http://127.0.0.1:1/bot", "status": "127.0.0.1:0",
            "ready_file": "/tmp/r", "human": "100", "being": "b", "embodiment": "e"
        }))
        .unwrap();
        let file: daimon_core::model::TurnFile = serde_json::from_value(json!({
            "path": "/w/r.pdf", "name": "r.pdf", "media_type": "application/pdf", "bytes": 3,
            "digest": format!("sha256:{}", "a".repeat(64))
        }))
        .unwrap_or_else(|e| panic!("{e}"));
        let d = Delivery {
            id: DeliveryId::new("e-f1"),
            conversation: None,
            turn: None,
            covers: Vec::new(),
            destination: ReturnAddress {
                surface: Surface::Web,
                conversation: "100:1".into(),
                message: None,
            },
            audience: Audience::Everyone,
            part: 0,
            parts: 1,
            kind: DeliveryKind::Answer,
            text: String::new(),
            file: Some(file),
            state: DeliveryState::Pending,
            created_at: Timestamp(1),
            late: None,
            said: None,
        };
        let g = handed(&config, &d);
        assert_eq!(g.text, "", "no file name pretends to be the file");
        let f = g.file.unwrap();
        assert_eq!((f.name.as_str(), f.sha256.len(), f.bytes), ("r.pdf", 64, 3));
    }

    /// #1785: a batch whose turn was interrupted (a Stop) is offered again;
    /// only an answered one is reviewed. Unanswered, uncertain and
    /// reconciliation keep their uncertainty (SabioAstra r4 #1797-5).
    #[test]
    fn only_an_answer_is_a_review() {
        use daimon_core::ids::TurnId;
        use daimon_core::model::InterruptCause;
        assert_eq!(outcome(&Phase::Interrupted), JournalOutcome::Dropped);
        assert_eq!(outcome(&Phase::Answered), JournalOutcome::Reviewed);
        assert_eq!(
            outcome(&Phase::Unanswered {
                turn: TurnId::new("t")
            }),
            JournalOutcome::Unreviewed
        );
        assert_eq!(
            outcome(&Phase::Uncertain {
                since: Timestamp(1),
                told: true
            }),
            JournalOutcome::Unreviewed
        );
        assert_eq!(
            outcome(&Phase::Reconciliation {
                cause: InterruptCause::QuotaAfterWork { observed_spend: 1 }
            }),
            JournalOutcome::Unreviewed
        );
    }
}
