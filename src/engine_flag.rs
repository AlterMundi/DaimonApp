//! The engine flag in the old engine (core-spec §5 M4, ADR 0008).
//!
//! Every entry point of this engine (Telegram and TeleDaimon's owner-socket
//! admission, the web client's input submission, Matrix, mailbox and
//! heartbeat returns, session requests and the controller's dispatches,
//! controller calls, alert producers, the per-conversation stop) resolves
//! the conversation's owner from one per-conversation record in the shared
//! flag store before it accepts anything. Without an `[engine_flag]` section
//! nothing is opened and every conversation is this engine's, exactly as
//! before. With it, a conversation that was never moved is still this
//! engine's (the default owner is the old engine); during a handover, or
//! once another engine owns the conversation, the item goes to the durable
//! ingress journal instead, and this engine does not accept it.
//!
//! Entry points that retain their items in this engine's store (session
//! request instructions, returns, alerts) keep them retained when journaled
//! and retry them as before; the retry is accepted here only once this
//! engine owns the conversation again and took the journal item itself.

use std::path::PathBuf;
use std::sync::Mutex;

use anyhow::{Context, Result};
use daimon_engine_flag::{
    Admission, ConversationKey, EffectAdmission, Engine, EventKind, FlagStore, JournalEntry,
    Obligation, ObligationEvent,
};
pub(crate) use daimon_engine_flag::{EntryPoint, IngressKind};
use serde::Deserialize;
use serde_json::Value;

use crate::models::SessionKey;

tokio::task_local! {
    /// The conversation whose reserved journal item this task is applying.
    static APPLYING: SessionKey;
}

/// Runs `f` as the application of a journal item of conversation `k` that
/// this engine already reserved: the entry points it goes through accept
/// the item here instead of admitting it again (the reservation holds the
/// conversation's rest until the item is confirmed applied).
pub(crate) async fn applying<F: std::future::Future>(k: SessionKey, f: F) -> F::Output {
    APPLYING.scope(k, f).await
}

/// Confirms a direct admission when dropped (see `EngineFlag::confirm`).
pub(crate) struct ConfirmGuard<'a> {
    flag: &'a EngineFlag,
    admission: Option<u64>,
}

impl Drop for ConfirmGuard<'_> {
    fn drop(&mut self) {
        if let Some(admission) = self.admission {
            self.flag.confirm(admission);
        }
    }
}

/// The `[engine_flag]` section of the configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineFlagConfig {
    /// The flag store shared with the new engine and the handover driver.
    pub store: PathBuf,
    /// Conversations opted in to the flag (`CHAT:THREAD`; `*` for every
    /// one). A conversation is engaged when it is listed here, has an owner
    /// record or has a handover in progress; for any other conversation the
    /// flag is inert (M5 finding 5): no admission lease, no ledger
    /// mirroring, no reconciliation. A conversation must be listed before
    /// its first R2, so a direct admission granted just before `begin`
    /// holds the handover's rest.
    #[serde(default)]
    pub topics: Vec<String>,
    /// Requests across engines through the obligation ledger (session
    /// requests to a conversation another engine owns, consultations from
    /// it). Off (the default; the isolated start of #Rewrite,
    /// docs/core-rewrite-entry.md): such a request is refused before it is
    /// accepted, with the refusal visible to the requester.
    #[serde(default)]
    pub cross_engine: bool,
}

/// Where an entry point hands an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Route {
    /// Accept it here, as always. With the flag configured, the direct
    /// admission's id: the entry point releases exactly it when done.
    Here(Option<u64>),
    /// It is in the ingress journal for the owner; do not accept it here.
    Journaled,
}

/// The flag as this engine uses it.
pub(crate) struct EngineFlag {
    store: Option<Mutex<FlagStore>>,
    /// Opted-in conversations (`EngineFlagConfig::topics`).
    topics: std::collections::BTreeSet<String>,
    /// `EngineFlagConfig::cross_engine`.
    cross_engine: bool,
}

/// The flag's name for a topic.
/// A session request as an obligation of the ledger (one shape for its
/// acceptance, R2 and the emitter).
pub(crate) fn obligation(
    id: &str,
    caller: SessionKey,
    executor: SessionKey,
    instruction: &str,
    epoch: &str,
) -> Obligation {
    Obligation {
        id: id.into(),
        requester: key(caller),
        executor: key(executor),
        instruction: instruction.into(),
        author: serde_json::json!({"kind": "session_request", "session": caller}),
        state: "open".into(),
        epoch: epoch.into(),
    }
}

pub(crate) fn key(k: SessionKey) -> ConversationKey {
    ConversationKey::topic(k.chat_id, k.thread_id)
}

pub(crate) fn now() -> u64 {
    u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or(0)
}

impl EngineFlag {
    /// No flag: every conversation is this engine's.
    pub(crate) fn disabled() -> Self {
        Self {
            store: None,
            topics: std::collections::BTreeSet::new(),
            cross_engine: false,
        }
    }

    pub(crate) fn open(config: Option<&EngineFlagConfig>) -> Result<Self> {
        let Some(config) = config else {
            return Ok(Self::disabled());
        };
        let mut store =
            FlagStore::open(&config.store).context("Could not open the engine flag store")?;
        // This process starts: the handlers of an earlier one are gone and
        // can no longer write, so their direct admissions stop holding rest.
        store
            .release_engine_admissions(Engine::Old)
            .context("Could not release the earlier process's admissions")?;
        Ok(Self {
            store: Some(Mutex::new(store)),
            topics: config.topics.iter().cloned().collect(),
            cross_engine: config.cross_engine,
        })
    }

    pub(crate) fn enabled(&self) -> bool {
        self.store.is_some()
    }

    /// Whether requests across engines are taken (`cross_engine`).
    pub(crate) fn cross_engine(&self) -> bool {
        self.cross_engine
    }

    /// True when another engine owns the conversation (its record names it).
    pub(crate) fn foreign(&self, k: SessionKey) -> Result<bool> {
        Ok(self
            .with(|s| s.owner(&key(k)))?
            .is_some_and(|o| o.engine != Engine::Old))
    }

    /// True when a request from this engine to the conversation must be
    /// refused before it is accepted: another engine owns it and requests
    /// across engines are off.
    pub(crate) fn refuses_cross_engine(&self, k: SessionKey) -> Result<bool> {
        Ok(!self.cross_engine && self.foreign(k)?)
    }

    /// True when the flag applies to the conversation: opted in, an owner
    /// record or a handover in progress. Otherwise it is inert for it.
    pub(crate) fn engaged(&self, k: SessionKey) -> Result<bool> {
        self.engaged_key(&key(k))
    }

    fn engaged_key(&self, k: &ConversationKey) -> Result<bool> {
        if !self.enabled() {
            return Ok(false);
        }
        if self.topics.contains("*") || self.topics.contains(k.as_str()) {
            return Ok(true);
        }
        Ok(self.with(|s| s.engaged(k))?.unwrap_or(false))
    }

    /// True when any conversation is engaged (opted in, an owner record or
    /// a handover in progress): only then is there a ledger to keep.
    pub(crate) fn any_engaged(&self) -> Result<bool> {
        if !self.enabled() {
            return Ok(false);
        }
        if !self.topics.is_empty() {
            return Ok(true);
        }
        Ok(self.with(|s| s.any_engaged())?.unwrap_or(false))
    }

    /// An obligation is kept in the ledger only when one of its sides is
    /// engaged.
    fn obligation_engaged(&self, o: &Obligation) -> Result<bool> {
        Ok(self.engaged_key(&o.requester)? || self.engaged_key(&o.executor)?)
    }

    fn with<R>(
        &self,
        f: impl FnOnce(&mut FlagStore) -> Result<R, daimon_engine_flag::FlagError>,
    ) -> Result<Option<R>> {
        let Some(store) = &self.store else {
            return Ok(None);
        };
        let mut store = store
            .lock()
            .map_err(|_| anyhow::anyhow!("engine flag store poisoned"))?;
        Ok(Some(f(&mut store).context("Engine flag store failed")?))
    }

    /// Resolves the owner of the conversation for one ingress item. The
    /// payload is built only when the flag is configured.
    pub(crate) fn admit(
        &self,
        k: SessionKey,
        entry: EntryPoint,
        kind: IngressKind,
        dedup: &str,
        payload: impl FnOnce() -> Value,
    ) -> Result<Route> {
        if !self.engaged(k)? {
            return Ok(Route::Here(None));
        }
        // Applying this conversation's own reserved journal item: not a new
        // ingress item (admitting it again would journal it behind itself).
        if APPLYING
            .try_with(|applying| *applying == k)
            .unwrap_or(false)
        {
            return Ok(Route::Here(None));
        }
        let payload = payload();
        let admission =
            self.with(|s| s.admit(&key(k), Engine::Old, entry, kind, dedup, &payload, now()))?;
        Ok(match admission {
            None => Route::Here(None),
            Some(Admission::Direct { id: admission, .. }) => Route::Here(Some(admission)),
            Some(Admission::Journaled {
                seq,
                owner,
                handover,
                duplicate,
            }) => {
                tracing::info!(conversation = %key(k), seq, %owner, handover, duplicate, entry = entry.as_str(),
                    "Ingress journaled for the conversation's owning engine");
                Route::Journaled
            }
        })
    }

    /// A human stop: in one flag transaction a handover that has not
    /// flipped is aborted and the stop is admitted. `Here(id)` when this
    /// engine must stop it now: the admission holds any new handover's rest
    /// until the caller's guard releases it after the stop is applied;
    /// otherwise the stop is journaled for the owner.
    pub(crate) fn stop_first(
        &self,
        k: SessionKey,
        entry: EntryPoint,
        dedup: &str,
        payload: impl FnOnce() -> Value,
    ) -> Result<Route> {
        if !self.engaged(k)? {
            return Ok(Route::Here(None));
        }
        let payload = payload();
        let Some((_, admission)) =
            self.with(|s| s.stop_admit(&key(k), Engine::Old, entry, dedup, &payload, now()))?
        else {
            return Ok(Route::Here(None));
        };
        Ok(match admission {
            Admission::Direct { id, .. } => Route::Here(Some(id)),
            Admission::Journaled { seq, owner, .. } => {
                tracing::info!(conversation = %key(k), seq, %owner, entry = entry.as_str(),
                    "Stop journaled for the conversation's owning engine");
                Route::Journaled
            }
        })
    }

    /// True when this engine owns the conversation (always without a flag).
    /// Only an instant's reading: a route that produces an effect holds
    /// [`EngineFlag::try_direct`] instead (cross-check of 2026-12-13, item 2).
    #[cfg(test)]
    pub(crate) fn owns(&self, k: SessionKey) -> Result<bool> {
        Ok(self
            .with(|s| s.owner(&key(k)))?
            .is_none_or(|o| o.engine == Engine::Old))
    }

    /// Items this engine reserved and did not confirm applied (a crash
    /// between the reservation and its effect): applied again on start.
    pub(crate) fn unapplied(&self) -> Result<Vec<JournalEntry>> {
        Ok(self.with(|s| s.unapplied(Engine::Old))?.unwrap_or_default())
    }

    /// The item's effect is durable here.
    pub(crate) fn ack(&self, seq: u64) -> Result<()> {
        self.with(|s| s.ack(Engine::Old, seq))?;
        Ok(())
    }

    /// The entry point is done with an item it was admitted directly: a
    /// handover stops waiting for it. Returned by [`EngineFlag::confirm_on_drop`]
    /// so every path out of the entry point confirms.
    pub(crate) fn confirm(&self, admission: u64) {
        if let Err(error) = self.with(|s| s.release_direct(admission)) {
            tracing::warn!("Engine flag confirmation failed: {error:#}");
        }
    }

    /// Confirms the direct admission when the returned guard is dropped.
    pub(crate) fn confirm_on_drop(&self, route: Route) -> ConfirmGuard<'_> {
        let admission = match route {
            Route::Here(admission) => admission,
            Route::Journaled => None,
        };
        ConfirmGuard {
            flag: self,
            admission,
        }
    }

    /// A direct admission or nothing (an operation that cannot wait in
    /// the journal): `Here(Some(id))` when this engine owns the conversation,
    /// no handover is in progress and nothing of it waits; otherwise
    /// `Journaled` and nothing is recorded.
    pub(crate) fn try_direct(&self, k: SessionKey) -> Result<Route> {
        if !self.engaged(k)? {
            return Ok(Route::Here(None));
        }
        Ok(
            match self.with(|s| s.try_direct(&key(k), Engine::Old, now()))? {
                None => Route::Here(None),
                Some(Some(id)) => Route::Here(Some(id)),
                Some(None) => Route::Journaled,
            },
        )
    }

    /// Records a cross-session obligation and emits one event of it, as its
    /// executor (review r8): idempotent by ids.
    pub(crate) fn emit_obligation_event(
        &self,
        obligation: &Obligation,
        event_id: &str,
        kind: EventKind,
        body: &Value,
    ) -> Result<()> {
        if !self.obligation_engaged(obligation)? {
            return Ok(());
        }
        self.with(|s| {
            s.register_obligation(obligation, now())?;
            s.emit(&obligation.id, event_id, kind, body, Engine::Old, now())
        })?;
        Ok(())
    }

    /// One obligation of the ledger by its id (none without a flag).
    pub(crate) fn obligation(&self, id: &str) -> Result<Option<Obligation>> {
        Ok(self.with(|s| s.obligation(id))?.flatten())
    }

    /// Records an obligation this engine hands to the other one.
    pub(crate) fn register_obligation(&self, obligation: &Obligation) -> Result<()> {
        if !self.obligation_engaged(obligation)? {
            return Ok(());
        }
        self.with(|s| s.register_obligation(obligation, now()))?;
        Ok(())
    }

    /// Events this engine must deliver to requesting conversations it owns.
    pub(crate) fn pending_events(&self) -> Result<Vec<ObligationEvent>> {
        if !self.any_engaged()? {
            return Ok(Vec::new());
        }
        Ok(self
            .with(|s| s.pending_events(Engine::Old))?
            .unwrap_or_default())
    }

    /// Review r10: each side learns the other's withdrawals. Open obligations
    /// this store says are no longer current are withdrawn in the ledger;
    /// the ledger's withdrawn ones are withdrawn here. Run on every pass and
    /// right after a stop.
    /// Whether the ledger says the requester withdrew this obligation.
    pub(crate) fn withdrawn(&self, obligation: &str) -> Result<bool> {
        Ok(self
            .with(|s| s.obligation(obligation))?
            .flatten()
            .is_some_and(|o| o.state == "withdrawn"))
    }

    pub(crate) fn reconcile_withdrawals(&self, store: &crate::store::Store) -> Result<()> {
        if !self.any_engaged()? {
            return Ok(());
        }
        // Open requests of this store the ledger does not know yet (accepted
        // before it, or a registration that failed) come in by id (r11).
        for o in store.engine_flag_open_requests(None)? {
            self.register_obligation(&o)?;
        }
        let ids = |state: &str| -> Result<Vec<(String, ConversationKey)>> {
            Ok(self
                .with(|s| s.obligations_in(state))?
                .unwrap_or_default()
                .into_iter()
                .map(|o| (o.id, o.requester))
                .collect())
        };
        let open = ids("open")?;
        let withdrawn: Vec<String> = ids("withdrawn")?.into_iter().map(|(id, _)| id).collect();
        let open_ids: Vec<String> = open.iter().map(|(id, _)| id.clone()).collect();
        for id in store.engine_flag_reconcile_requests(&open_ids, &withdrawn)? {
            if let Some((_, requester)) = open.iter().find(|(o, _)| *o == id) {
                self.withdraw(requester, std::slice::from_ref(&id))?;
            }
        }
        Ok(())
    }

    /// The requester withdrew these obligations (its store says so).
    pub(crate) fn withdraw(&self, requester: &ConversationKey, ids: &[String]) -> Result<()> {
        for id in ids {
            self.with(|s| s.withdraw(requester, Some(id), now()))?;
        }
        Ok(())
    }

    /// Whether this engine may apply an event's effect to a requester it
    /// owns: the ledger orders its first admission against the requester's
    /// withdrawal (cross-check item 5).
    pub(crate) fn admit_effect(&self, event_id: &str) -> Result<EffectAdmission> {
        self.with(|s| s.admit_effect(event_id, Engine::Old, now()))?
            .context("Engine flag not configured")
    }

    /// The requester's receipt of an event (once; a second call returns the
    /// first receipt).
    pub(crate) fn deliver(&self, event_id: &str, receipt: &str) -> Result<()> {
        self.with(|s| s.deliver(event_id, Engine::Old, receipt, now()))?;
        Ok(())
    }

    /// The journal items waiting for this engine (after an aborted handover
    /// or a rollback), taken in order.
    pub(crate) fn claim(&self, limit: usize) -> Result<Vec<JournalEntry>> {
        Ok(self
            .with(|s| s.claim(Engine::Old, now(), limit))?
            .unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const K: SessionKey = SessionKey {
        chat_id: -1001,
        thread_id: 7,
    };

    #[test]
    fn without_a_flag_every_conversation_is_this_engines() {
        let f = EngineFlag::disabled();
        let route = f
            .admit(
                K,
                EntryPoint::Telegram,
                IngressKind::Human,
                "tg:1",
                || unreachable!(),
            )
            .unwrap();
        assert_eq!(route, Route::Here(None));
        assert!(f.owns(K).unwrap());
        assert_eq!(
            f.stop_first(K, EntryPoint::Telegram, "tg:2", || unreachable!())
                .unwrap(),
            Route::Here(None)
        );
    }

    #[test]
    fn with_a_flag_a_conversation_never_moved_stays_here_and_a_moved_one_is_journaled() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        // Opted in: a direct admission is leased, so it holds the rest of
        // a handover begun while it runs.
        let f = EngineFlag::open(Some(&EngineFlagConfig {
            store: path.clone(),
            topics: vec![key(K).as_str().to_string()],
            cross_engine: false,
        }))
        .unwrap();
        assert_eq!(
            f.admit(
                K,
                EntryPoint::Telegram,
                IngressKind::Human,
                "tg:1",
                || serde_json::json!({})
            )
            .unwrap(),
            Route::Here(Some(1))
        );
        // The driver begins moving it: from now on it is journaled.
        let mut driver = FlagStore::open(&path).unwrap();
        let h = driver.begin(&key(K), Engine::New, now(), 60_000).unwrap();
        assert_eq!(
            f.admit(
                K,
                EntryPoint::SessionRequest,
                IngressKind::Return,
                "instr:1",
                || serde_json::json!({})
            )
            .unwrap(),
            Route::Journaled
        );
        // A human stop aborts it: the conversation stays here and takes
        // what was journaled meanwhile, the stop after it (in order).
        assert_eq!(
            f.stop_first(K, EntryPoint::Telegram, "tg:2", || serde_json::json!({}))
                .unwrap(),
            Route::Journaled
        );
        assert!(driver.handover(&key(K)).unwrap().is_none(), "{}", h.id);
        let taken = f.claim(10).unwrap();
        assert_eq!(taken.len(), 2);
        assert_eq!(taken[0].conversation, key(K));
        // The journal loop confirms what it took (an instruction stays
        // retained in this engine's store, which retries it).
        for item in &taken {
            f.ack(item.seq).unwrap();
        }
        // Its own store retries the instruction: accepted here now.
        assert_eq!(
            f.admit(
                K,
                EntryPoint::SessionRequest,
                IngressKind::Return,
                "instr:1",
                || serde_json::json!({})
            )
            .unwrap(),
            Route::Here(Some(2))
        );
        assert!(f.owns(K).unwrap());
    }

    /// M5 finding 5: with a store and no owner record, no handover and no
    /// opt-in, the flag is inert: no admission lease, no obligation in the
    /// ledger, no pending event. The first owner record engages it for that
    /// conversation only.
    #[test]
    fn a_topic_of_the_new_engine_is_refused_cross_engine_requests_unless_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let rewrite = SessionKey {
            chat_id: -1001,
            thread_id: 77,
        };
        FlagStore::open(&path)
            .unwrap()
            .assign(&key(rewrite), Engine::New, now())
            .unwrap();
        for (cross_engine, refused) in [(false, true), (true, false)] {
            let f = EngineFlag::open(Some(&EngineFlagConfig {
                store: path.clone(),
                topics: Vec::new(),
                cross_engine,
            }))
            .unwrap();
            assert!(f.foreign(rewrite).unwrap());
            assert_eq!(f.refuses_cross_engine(rewrite).unwrap(), refused);
            // A topic of this engine is never refused.
            let ours = SessionKey {
                chat_id: -1001,
                thread_id: 78,
            };
            assert!(!f.refuses_cross_engine(ours).unwrap());
        }
    }

    #[test]
    fn without_an_owner_or_an_opt_in_the_flag_is_inert() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let f = EngineFlag::open(Some(&EngineFlagConfig {
            store: path.clone(),
            topics: Vec::new(),
            cross_engine: false,
        }))
        .unwrap();
        const OTHER: SessionKey = SessionKey {
            chat_id: -1001,
            thread_id: 9,
        };
        assert!(!f.any_engaged().unwrap());
        assert_eq!(
            f.admit(K, EntryPoint::Telegram, IngressKind::Human, "tg:1", || {
                unreachable!("inert: no payload is built")
            })
            .unwrap(),
            Route::Here(None)
        );
        assert_eq!(f.try_direct(K).unwrap(), Route::Here(None));
        assert_eq!(
            f.stop_first(K, EntryPoint::Telegram, "tg:2", || unreachable!())
                .unwrap(),
            Route::Here(None)
        );
        f.register_obligation(&obligation("req-1", K, OTHER, "instr-1", "epoch"))
            .unwrap();
        assert!(f.pending_events().unwrap().is_empty());
        let rows = |table: &str| -> i64 {
            let db = rusqlite::Connection::open(&path).unwrap();
            db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(rows("obligations"), 0, "no ledger row without an owner");
        assert_eq!(rows("admissions"), 0, "no admission lease without an owner");
        assert_eq!(rows("journal"), 0);

        // An owner record engages the flag for that conversation only.
        let mut driver = FlagStore::open(&path).unwrap();
        driver.assign(&key(K), Engine::Old, now()).unwrap();
        assert!(f.engaged(K).unwrap() && !f.engaged(OTHER).unwrap());
        f.register_obligation(&obligation("req-2", K, OTHER, "instr-2", "epoch"))
            .unwrap();
        f.register_obligation(&obligation("req-3", OTHER, OTHER, "instr-3", "epoch"))
            .unwrap();
        assert_eq!(rows("obligations"), 1, "only the engaged conversation's");
    }
}
