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

use daimon_core::Core;
use daimon_core::error::CoreError;
use daimon_core::host::HostHandle;
use daimon_core::ids::{DeliveryId, Timestamp};
use daimon_core::model::{Delivery, DeliveryState, Phase, Surface};
use daimon_core::report::{PendingReports, Report};
use daimon_engine_flag::{
    ConversationKey, FlagError, GatewayDelivery, GatewayFile, JournalOutcome,
};

use crate::{Config, Flag, call, now};

/// What the Gateway is given for one delivery. A file travels as a file
/// (its bytes staged beside the flag store by [`hand`]), never as its name.
pub(crate) fn handed(
    config: &Config,
    d: &Delivery,
    asked_by: Option<serde_json::Value>,
) -> GatewayDelivery {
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
        asked_by,
        file: d.file.as_ref().map(|f| GatewayFile {
            name: f.name.clone(),
            media_type: f.media_type.clone(),
            sha256: f.digest.trim_start_matches("sha256:").to_owned(),
            bytes: f.bytes,
        }),
    }
}

/// What became of handing one delivery over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Handed {
    /// In the flag store, with its file: the Gateway has it, under this
    /// receipt (recorded in the core through [`Told`]).
    Published(String),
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
    // Also where the app reads it by its row: the core lets go of the bytes once
    // the delivery is settled.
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
            Ok(sha) if file.digest.trim_start_matches("sha256:") == sha => {}
            other => {
                eprintln!(
                    "daimon-entry: the file of delivery {} not staged: {other:?}",
                    d.id.0
                );
                return Handed::Transient;
            }
        }
    }
    if crate::submit::asked_here(&d.destination) {
        return Handed::Published("app-stream".into());
    }
    let home = config.conversation.id.clone();
    let said = d.clone();
    let Some(whose) = call(handle, move |core, _| {
        // Only what a turn says can be of somebody else.
        (said.turn.is_some()).then(|| crate::stream::asked_by(&core.observe(), &home, &said))
    }) else {
        return Handed::Transient;
    };
    let given = handed(config, d, whose.flatten());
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
    Handed::Published(receipt)
}

/// What the writer knows of one delivery and the core has not recorded yet
/// (`SabioAstra` r6 #1797-3): held in [`PendingReports`] from the moment it is
/// known until the core's record of it commits, so a failed record is
/// retried alone, never the hand-over, and a delivery the Gateway has is
/// never left `sending`.
#[derive(Debug, Clone)]
pub(crate) enum Told {
    /// The Gateway has it, under this receipt.
    Published(DeliveryId, String),
    /// Proven not handed: owed again.
    Unsent(DeliveryId),
    /// Other content holds its identity: uncertain, for the human.
    Unacknowledged(DeliveryId),
}

impl Report for Told {
    fn operation(&self) -> String {
        match self {
            Self::Published(id, _) => format!("published {}", id.0),
            Self::Unsent(id) => format!("unsent {}", id.0),
            Self::Unacknowledged(id) => format!("unacknowledged {}", id.0),
        }
    }

    fn record(&self, core: &mut Core, now: Timestamp) -> Result<(), CoreError> {
        match self {
            Self::Published(id, receipt) => core.delivery_published(now, id, Some(receipt.clone())),
            Self::Unsent(id) => core.delivery_unsent(now, id),
            Self::Unacknowledged(id) => core.delivery_unacknowledged(now, id),
        }
    }
}

/// Records every held result, oldest first. True when one is still held
/// (its record failed): nothing new is handed over until it lands. None when
/// the host is gone.
fn record(handle: &HostHandle, reports: &mut PendingReports<Told>) -> Option<bool> {
    if reports.is_empty() {
        return Some(false);
    }
    let mut held = std::mem::take(reports);
    let (back, failed) = call(handle, move |core, now| {
        let done = held.record(core, now);
        (held, done.failed)
    })?;
    *reports = back;
    if let Some((operation, e)) = failed {
        eprintln!("daimon-entry: {operation} not recorded yet: {e}");
    }
    Some(!reports.is_empty())
}

/// The journal keys of the work the Gateway handed over and waits on: a
/// heartbeat batch is reviewed there only once the core says what became of
/// its original (#1785).
const WAITED: &str = "heartbeat:";

/// What the Gateway is told of an original that no automatic step changes
/// any more. Only an answer is a review. An interrupted turn (a Stop, a
/// hold) dropped the work, maybe after some of it; only one that never
/// reached a harness is told as not run. Anything else may have had effects
/// and proves no review: kept unreviewed, never repeated
/// (`SabioAstra` r4 #1797-5).
pub(crate) fn outcome(phase: &Phase, reached: bool) -> JournalOutcome {
    match phase {
        Phase::Answered => JournalOutcome::Reviewed,
        Phase::Interrupted if !reached => JournalOutcome::NotRun,
        Phase::Interrupted => JournalOutcome::Dropped,
        _ => JournalOutcome::Unreviewed,
    }
}

/// Tells the Gateway the fate of every settled original it waits on, once
/// each (the store keeps the first anyway).
fn report_outcomes(handle: &HostHandle, flag: &Flag, told: &mut HashSet<String>) {
    let settled = call(handle, |core, _| core.settled_by_dedup(WAITED)).unwrap_or_default();
    for (conversation, dedup, phase, reached) in settled {
        if told.contains(&dedup) {
            continue;
        }
        let key = ConversationKey::new(conversation.as_str());
        if let Some(Ok(())) =
            flag.with(|s| s.record_outcome(&key, &dedup, outcome(&phase, reached), now()))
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
/// transient failure keeps it for the next pass, `SabioAstra` r3 #1797-4),
/// then the pending deliveries. True when something waits to be retried.
/// None when the host is gone.
fn pass(
    handle: &HostHandle,
    config: &Config,
    flag: &Flag,
    left: &mut Vec<Delivery>,
    reports: &mut PendingReports<Told>,
    told: &mut HashSet<String>,
) -> Option<bool> {
    report_outcomes(handle, flag, told);
    // What is known goes in first; while a result is held, nothing new is
    // handed over: what comes next may depend on it.
    if record(handle, reports)? {
        return Some(true);
    }
    let mut held = false;
    left.retain(|d| match hand(handle, config, flag, d) {
        Handed::Transient => {
            held = true;
            true
        }
        Handed::Published(receipt) => {
            reports.hold(Told::Published(d.id.clone(), receipt));
            false
        }
        Handed::Conflict => {
            reports.hold(Told::Unacknowledged(d.id.clone()));
            false
        }
    });
    if record(handle, reports)? {
        return Some(true);
    }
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
        let outcome = hand(handle, config, flag, &d);
        let transient = outcome == Handed::Transient;
        reports.hold(match outcome {
            Handed::Published(receipt) => Told::Published(d.id.clone(), receipt),
            // Never handed again: uncertain, for the human to settle.
            Handed::Conflict => Told::Unacknowledged(d.id.clone()),
            // Known not handed: owed again, first.
            Handed::Transient => Told::Unsent(d.id.clone()),
        });
        if record(handle, reports)? || transient {
            held = true;
            break;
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
    let mut reports = PendingReports::new();
    while let Some(held) = pass(handle, config, flag, &mut left, &mut reports, &mut told) {
        let timeout = if held {
            Duration::from_millis(500)
        } else {
            Duration::from_secs(1)
        };
        seen = wake.wait(seen, timeout);
    }
}

#[cfg(test)]
#[path = "../tests/unit/gateway.rs"]
mod tests;
