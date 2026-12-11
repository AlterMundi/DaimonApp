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
use daimon_engine_flag::{Admission, ConversationKey, Engine, FlagStore, JournalEntry};
pub(crate) use daimon_engine_flag::{EntryPoint, IngressKind};
use serde::Deserialize;
use serde_json::Value;

use crate::models::SessionKey;

/// Confirms a direct admission when dropped (see `EngineFlag::confirm`).
pub(crate) struct ConfirmGuard<'a> {
    flag: &'a EngineFlag,
    key: SessionKey,
}

impl Drop for ConfirmGuard<'_> {
    fn drop(&mut self) {
        if self.flag.enabled() {
            self.flag.confirm(self.key);
        }
    }
}

/// The `[engine_flag]` section of the configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineFlagConfig {
    /// The flag store shared with the new engine and the handover driver.
    pub store: PathBuf,
}

/// Where an entry point hands an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Route {
    /// Accept it here, as always.
    Here,
    /// It is in the ingress journal for the owner; do not accept it here.
    Journaled,
}

/// The flag as this engine uses it.
pub(crate) struct EngineFlag {
    store: Option<Mutex<FlagStore>>,
}

/// The flag's name for a topic.
pub(crate) fn key(k: SessionKey) -> ConversationKey {
    ConversationKey::topic(k.chat_id, k.thread_id)
}

fn now() -> u64 {
    u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or(0)
}

impl EngineFlag {
    /// No flag: every conversation is this engine's.
    pub(crate) fn disabled() -> Self {
        Self { store: None }
    }

    pub(crate) fn open(config: Option<&EngineFlagConfig>) -> Result<Self> {
        let Some(config) = config else {
            return Ok(Self::disabled());
        };
        let store =
            FlagStore::open(&config.store).context("Could not open the engine flag store")?;
        Ok(Self {
            store: Some(Mutex::new(store)),
        })
    }

    pub(crate) fn enabled(&self) -> bool {
        self.store.is_some()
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
        if !self.enabled() {
            return Ok(Route::Here);
        }
        let payload = payload();
        let admission =
            self.with(|s| s.admit(&key(k), Engine::Old, entry, kind, dedup, &payload, now()))?;
        Ok(match admission {
            None | Some(Admission::Direct { .. }) => Route::Here,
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

    /// A human stop: first the flag (a handover that has not flipped is
    /// aborted and the conversation stays here), then the owner. `Here` when
    /// this engine must stop it now; otherwise the stop is journaled.
    pub(crate) fn stop_first(
        &self,
        k: SessionKey,
        entry: EntryPoint,
        dedup: &str,
        payload: impl FnOnce() -> Value,
    ) -> Result<Route> {
        let Some(outcome) = self.with(|s| s.stop(&key(k), now()))? else {
            return Ok(Route::Here);
        };
        if outcome.owner().engine == Engine::Old {
            return Ok(Route::Here);
        }
        self.admit(k, entry, IngressKind::Control, dedup, payload)
    }

    /// True when this engine owns the conversation (always without a flag).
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
    pub(crate) fn confirm(&self, k: SessionKey) {
        if let Err(error) = self.with(|s| s.release_direct(&key(k), Engine::Old)) {
            tracing::warn!("Engine flag confirmation failed: {error:#}");
        }
    }

    /// Confirms the direct admission when the returned guard is dropped.
    pub(crate) fn confirm_on_drop(&self, k: SessionKey) -> ConfirmGuard<'_> {
        ConfirmGuard { flag: self, key: k }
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
        assert_eq!(route, Route::Here);
        assert!(f.owns(K).unwrap());
        assert_eq!(
            f.stop_first(K, EntryPoint::Telegram, "tg:2", || unreachable!())
                .unwrap(),
            Route::Here
        );
    }

    #[test]
    fn with_a_flag_a_conversation_never_moved_stays_here_and_a_moved_one_is_journaled() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let f = EngineFlag::open(Some(&EngineFlagConfig {
            store: path.clone(),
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
            Route::Here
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
        // what was journaled meanwhile.
        assert_eq!(
            f.stop_first(K, EntryPoint::Telegram, "tg:2", || serde_json::json!({}))
                .unwrap(),
            Route::Here
        );
        assert!(driver.handover(&key(K)).unwrap().is_none(), "{}", h.id);
        let taken = f.claim(10).unwrap();
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].conversation, key(K));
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
            Route::Here
        );
        assert!(f.owns(K).unwrap());
    }
}
