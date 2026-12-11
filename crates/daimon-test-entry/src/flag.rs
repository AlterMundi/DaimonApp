//! The engine flag in the test entry (core-spec M4). With a `flag` section
//! in its configuration the entry runs as one engine (`old` or `new`) beside
//! another entry that runs as the other one, both reading the same flag
//! store. Then every entry point resolves the owner of the conversation
//! before it accepts anything:
//!
//! - Telegram, web messages, web controls and returns are admitted through
//!   the flag: accepted here when this engine owns the conversation and no
//!   handover is in progress, journaled otherwise;
//! - a human stop goes to the flag first (it aborts a handover that has not
//!   flipped), then to the owner;
//! - a controller call is refused unless this engine owns the conversation.
//!
//! A background loop takes this engine's journal items, converges each
//! conversation on the owner the flag names (activate a copy this engine
//! now owns, retire one it gave away, release a handover hold left by an
//! aborted handover) and carries consultation returns for conversations
//! that moved to the other engine. The driver of a handover (R2/R3) uses
//! the `/v1/handover/...` routes for the engine-side steps and the
//! `daimon-engine-flag` command for the flag steps.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use daimon_core::engine::{ConversationBundle, Incoming};
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConsultationId, ConversationId, Timestamp};
use daimon_core::model::{Audience, Author, InputKind, ReturnAddress, Surface};
use daimon_engine_flag::{Admission, ConversationKey, Engine, FlagStore, JournalEntry};
pub(crate) use daimon_engine_flag::{EntryPoint, IngressKind};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Config, bad, call, control, ok, receive, telegram_item, web_incoming};

/// The owner name a conversation carries in this core while it runs here.
pub(crate) const LOCAL: &str = "test-entry";
/// The owner name of a copy this core gave away.
const MOVED: &str = "moved";
/// A handover hold's reason names its handover after this prefix.
const HOLD_REASON: &str = "handover ";

/// The `flag` section of the configuration.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct FlagConfig {
    /// The flag store shared with the other engine.
    store: PathBuf,
    /// The engine this entry runs as: `old` or `new`.
    engine: String,
    /// Names this engine the owner of every configured conversation that
    /// has no owner record yet (a conversation created here).
    #[serde(default)]
    assign: bool,
}

/// The flag as this entry uses it.
pub(crate) struct Flag {
    store: Mutex<FlagStore>,
    me: Engine,
    counter: AtomicU64,
}

fn now() -> u64 {
    Timestamp::now().0
}

fn key(conv: &str) -> ConversationKey {
    ConversationKey::new(conv)
}

impl Flag {
    pub(crate) fn open(cfg: &FlagConfig, config: &Config) -> Result<Self, String> {
        let mut store = FlagStore::open(&cfg.store).map_err(|e| e.to_string())?;
        let me = Engine::parse(&cfg.engine).map_err(|e| e.to_string())?;
        if cfg.assign {
            for c in &config.conversations {
                // A conversation that already has an owner keeps it.
                let _ = store.assign(&key(&c.id), me, now());
            }
        }
        Ok(Self {
            store: Mutex::new(store),
            me,
            counter: AtomicU64::new(0),
        })
    }

    fn with<R>(&self, f: impl FnOnce(&mut FlagStore) -> R) -> Option<R> {
        self.store.lock().ok().map(|mut s| f(&mut s))
    }

    /// A dedup key for an item the transport gives no identity to.
    pub(crate) fn unique(&self, prefix: &str) -> String {
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        format!("{prefix}:{}:{}:{n}", self.me, now())
    }

    /// True when this engine owns the conversation now.
    pub(crate) fn owns(&self, conv: &str) -> bool {
        self.with(|s| s.owner(&key(conv)).map(|o| o.engine == self.me))
            .and_then(Result::ok)
            .unwrap_or(false)
    }

    /// Admits one ingress item: Ok(true) means "accept it here now, then
    /// [`Flag::confirm`]"; Ok(false) means it is durably in the journal; an
    /// error means nobody can tell the owner and nothing was recorded (the
    /// caller reports the error, the transport delivers the item again).
    pub(crate) fn try_admit(
        &self,
        conv: &str,
        entry: EntryPoint,
        kind: IngressKind,
        dedup: &str,
        payload: &Value,
    ) -> Result<bool, String> {
        match self.with(|s| s.admit(&key(conv), self.me, entry, kind, dedup, payload, now())) {
            Some(Ok(Admission::Direct { .. })) => Ok(true),
            Some(Ok(Admission::Journaled { .. })) => Ok(false),
            Some(Err(e)) => Err(e.to_string()),
            None => Err("engine flag store unavailable".into()),
        }
    }

    /// As [`Flag::try_admit`], for entry points whose transport delivers
    /// again what was not accepted (an error is logged and nothing accepted).
    pub(crate) fn admit(
        &self,
        conv: &str,
        entry: EntryPoint,
        kind: IngressKind,
        dedup: &str,
        payload: &Value,
    ) -> bool {
        self.try_admit(conv, entry, kind, dedup, payload)
            .unwrap_or_else(|e| {
                eprintln!("engine flag: admit failed: {e}");
                false
            })
    }

    /// The entry point accepted (or refused) an item admitted directly: a
    /// handover stops waiting for it.
    pub(crate) fn confirm(&self, conv: &str) {
        let _ = self.with(|s| s.release_direct(&key(conv), self.me));
    }

    /// A human stop: first the flag (a handover that has not flipped is
    /// aborted), then the owner. True when this engine must stop it now;
    /// otherwise the stop was journaled for the owner.
    pub(crate) fn stop_first(
        &self,
        conv: &str,
        entry: EntryPoint,
        dedup: &str,
        payload: &Value,
    ) -> bool {
        match self.with(|s| s.stop(&key(conv), now())) {
            Some(Ok(outcome)) if outcome.owner().engine == self.me => true,
            Some(Ok(_)) => {
                let _ = self.admit(conv, entry, IngressKind::Control, dedup, payload);
                false
            }
            Some(Err(e)) => {
                eprintln!("engine flag: stop failed: {e}");
                false
            }
            None => false,
        }
    }
}

/// A return owed to the conversation from outside this core.
pub(crate) fn apply_return(
    handle: &HostHandle,
    conv: &str,
    body: &Value,
) -> Result<Option<String>, String> {
    let text = body["text"].as_str().unwrap_or_default().to_string();
    if let Some(cid) = body["consultation"].as_str() {
        let cid = ConsultationId::new(cid);
        return call(handle, move |core, now| {
            core.receive_consultation_return(now, &cid, text)
        })
        .ok_or("host gone")?
        .map(|r| r.map(|o| o.0))
        .map_err(|e| e.to_string());
    }
    let incoming = Incoming {
        conversation: ConversationId::new(conv),
        author: Author::Module {
            name: "session_request".into(),
        },
        surface: Surface::Internal,
        kind: InputKind::Text,
        text,
        attachments: Vec::new(),
        return_address: ReturnAddress {
            surface: Surface::Internal,
            conversation: conv.to_string(),
            message: None,
        },
        audience: Audience::Everyone,
        dedup: body["dedup"].as_str().map(str::to_string),
    };
    receive(handle, incoming).map(|o| Some(o.0))
}

/// Applies one journal item; true when its effect is durable here (an
/// original accepted, a control done) or it is refused for good (an item
/// with no content). A transient failure returns false: the item stays
/// reserved and unconfirmed, and is applied again.
fn apply(handle: &HostHandle, config: &Config, e: &JournalEntry, originals_only: bool) -> bool {
    let conv = e.conversation.as_str();
    match (e.entry, e.kind) {
        (EntryPoint::Telegram, kind) => {
            let Some((c, item)) = telegram_item(config, &e.payload) else {
                eprintln!(
                    "engine flag: journal item {} is not a Telegram update of a known conversation; refused",
                    e.seq
                );
                return true;
            };
            // The old engine journals a typed stop order inside a message
            // as a control: it is the human's stop of the conversation.
            let item = match item {
                crate::TelegramItem::Original(_) if kind == IngressKind::Control => {
                    crate::TelegramItem::Command("stop".into())
                }
                other => other,
            };
            match item {
                crate::TelegramItem::Command(_) if originals_only => true,
                crate::TelegramItem::Command(command) => {
                    crate::telegram_command_applied(handle, &c, &command)
                }
                crate::TelegramItem::Original(incoming) => receive(handle, *incoming).is_ok(),
            }
        }
        (_, IngressKind::Human) => {
            let incoming = web_incoming(conv, &e.payload);
            if incoming.text.trim().is_empty() && incoming.attachments.is_empty() {
                eprintln!(
                    "engine flag: journal item {} carries no content; refused",
                    e.seq
                );
                return true;
            }
            receive(handle, incoming).is_ok()
        }
        (_, IngressKind::Return) => apply_return(handle, conv, &e.payload).is_ok(),
        (_, IngressKind::Control) if !originals_only => {
            let id = ConversationId::new(conv);
            let op = e.payload["op"].as_str().unwrap_or_default().to_string();
            let objective = e.payload["objective"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            matches!(
                call(handle, move |core, now| control(
                    core, now, &id, &op, objective
                )),
                Some(Ok(()))
            )
        }
        (_, IngressKind::Control) => true,
    }
}

/// Makes this core match the owner the flag names for one conversation.
fn converge(handle: &HostHandle, flag: &Flag, conv: &str) {
    let Some(Ok((owner, handover))) = flag.with(|s| {
        let k = key(conv);
        s.owner(&k).and_then(|o| s.handover(&k).map(|h| (o, h)))
    }) else {
        return;
    };
    let me = flag.me;
    let id = ConversationId::new(conv);
    let current = handover.as_ref().map(|h| h.id.clone());
    let _ = call(handle, move |core, now| {
        let holds = core.holds_of(&id);
        let dormant = holds
            .iter()
            .any(|h| h.owner == daimon_core::engine::DORMANT_HOLD);
        // A hold placed for a handover that is no longer in progress (a
        // stop, an expired lease or a restarted driver aborted it).
        let orphans: Vec<_> = holds
            .iter()
            .filter(|h| h.owner == daimon_core::engine::HANDOVER_HOLD)
            .filter(|h| {
                h.reason
                    .strip_prefix(HOLD_REASON)
                    .is_some_and(|hid| !hid.is_empty() && Some(hid) != current.as_deref())
            })
            .map(|h| h.id.clone())
            .collect();
        let retired = core.is_retired(&id, LOCAL);
        if owner.engine == me {
            match handover {
                // Ours and settled: a copy left dormant by the flip is
                // activated; a hold left by an aborted handover is released.
                None if dormant || retired => core.activate_conversation(now, &id, LOCAL),
                // The holds go, and the worker ended for the handover comes back.
                _ if !orphans.is_empty() => core.release_handover(now, &id),
                _ => Ok(()),
            }
        } else {
            match handover {
                // Being imported here: stays dormant until the flip.
                Some(h) if h.to == me => Ok(()),
                _ if !retired => core.retire_conversation(now, &id, MOVED),
                _ => Ok(()),
            }
        }
    });
}

/// The entry's flag loop: take journal items, converge, carry returns.
pub(crate) fn run(handle: &HostHandle, config: &Config, flag: &Flag) {
    // After a restart: apply again what this engine reserved and did not
    // confirm (a crash between the reservation and the effect); the dedup
    // keys make originals harmless to apply twice, and controls are
    // idempotent (stop, resume, pause, the same objective).
    let pending = flag
        .with(|s| s.unapplied(flag.me))
        .and_then(Result::ok)
        .unwrap_or_default();
    for e in &pending {
        if apply(handle, config, e, false) {
            let _ = flag.with(|s| s.ack(flag.me, e.seq));
        }
    }
    let crash_marker =
        std::env::var_os("DAIMON_TEST_CRASH_AFTER_CLAIM").map(std::path::PathBuf::from);
    let mut forwarded: BTreeSet<String> = BTreeSet::new();
    loop {
        std::thread::sleep(Duration::from_millis(40));
        for c in &config.conversations {
            converge(handle, flag, &c.id);
        }
        let taken = flag
            .with(|s| s.claim(flag.me, now(), 50))
            .and_then(Result::ok)
            .unwrap_or_default();
        // Test hook (journeys): die once right after a reservation, before
        // its effect.
        if let Some(marker) = crash_marker
            .as_ref()
            .filter(|m| !taken.is_empty() && !m.exists())
        {
            let _ = std::fs::write(marker, b"crashed after claim");
            std::process::exit(9);
        }
        // Items an earlier pass could not apply are tried again first.
        let retry = flag
            .with(|s| s.unapplied(flag.me))
            .and_then(Result::ok)
            .unwrap_or_default();
        for e in retry
            .iter()
            .filter(|r| !taken.iter().any(|t| t.seq == r.seq))
            .chain(&taken)
        {
            if apply(handle, config, e, false) {
                let _ = flag.with(|s| s.ack(flag.me, e.seq));
            }
        }
        let returns = call(handle, |core, _| core.outbound_returns(LOCAL)).unwrap_or_default();
        for r in returns {
            let dedup = format!("return:{}", r.consultation);
            if forwarded.contains(&dedup) {
                continue;
            }
            let payload = json!({ "consultation": r.consultation, "text": r.text, "dedup": dedup });
            if !flag.admit(
                r.conversation.as_str(),
                EntryPoint::SessionRequest,
                IngressKind::Return,
                &dedup,
                &payload,
            ) {
                forwarded.insert(dedup);
            }
        }
    }
}

/// The engine-side steps of a handover, for its driver.
pub(crate) fn handover(handle: &HostHandle, op: &str, body: &Value) -> (u16, String) {
    let conv = ConversationId::new(body["conversation"].as_str().unwrap_or_default());
    let r: Option<Result<Value, String>> = match op {
        // R2: place a hold on the outgoing engine.
        "hold" => {
            let reason = format!(
                "{HOLD_REASON}{}",
                body["handover"].as_str().unwrap_or_default()
            );
            call(handle, move |core, now| {
                core.hold_for_handover(now, &conv, &reason)
                    .map(|h| json!({ "hold": h }))
                    .map_err(|e| e.to_string())
            })
        }
        // R2: rest and the external writer's evidence.
        "rest" => call(handle, move |core, _| {
            let rest = core.rest(&conv).map_err(|e| e.to_string())?;
            let writer = core.writer_yield(&conv).map_err(|e| e.to_string())?;
            Ok(json!({ "rest": rest, "at_rest": rest.at_rest(), "writer": writer }))
        }),
        // R2: take the writer's evidence and end the worker (refused without
        // evidence: the conversation stays).
        "end-writer" => call(handle, move |core, now| {
            core.end_writer(now, &conv)
                .map_err(|e| e.to_string())
                .and_then(|w| serde_json::to_value(w).map_err(|e| e.to_string()))
        }),
        "probe" => call(handle, move |core, now| {
            core.probe(now, &conv)
                .map(|()| json!({}))
                .map_err(|e| e.to_string())
        }),
        "export" => call(handle, move |core, _| {
            core.export_conversation(&conv)
                .map_err(|e| e.to_string())
                .and_then(|b| serde_json::to_value(b).map_err(|e| e.to_string()))
        }),
        "import" | "verify" => {
            let bundle: Result<ConversationBundle, _> = serde_json::from_value(body.clone());
            let Ok(bundle) = bundle else {
                return bad("bad bundle");
            };
            let import = op == "import";
            call(handle, move |core, now| {
                if import {
                    core.import_conversation(now, &bundle)
                        .map(|h| json!({ "hold": h }))
                        .map_err(|e| e.to_string())
                } else {
                    core.verify_conversation(&bundle)
                        .map(|d| json!({ "clean": d.is_empty(), "discrepancies": d }))
                        .map_err(|e| e.to_string())
                }
            })
        }
        _ => return bad("unknown handover step"),
    };
    match r {
        Some(Ok(v)) => ok(&v),
        Some(Err(e)) => bad(e),
        None => bad("host gone"),
    }
}
