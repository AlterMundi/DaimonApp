//! Explicit owner carry of one heartbeat producer to a new integrating entry.
//! The general conversation can move to another session (a new topic). The
//! producer, its resource account, review contract and lane controls move with
//! it in one transaction; counters, cursors and accounting are kept. Returns
//! already reserved on the previous session stay there: nothing is replayed.
use super::*;

const MAX_GENERATION: u64 = 9_007_199_254_740_991;

fn control_on(conn: &Connection, human: i64, session: i64) -> Result<Option<Control>> {
    conn.query_row(
        "SELECT value FROM bot_state WHERE key=?1",
        [format!("heartbeat_control:{human}:{session}")],
        |r| r.get::<_, String>(0),
    )
    .optional()?
    .map(|raw| serde_json::from_str(&raw).map_err(Into::into))
    .transpose()
}

fn save_control_on(conn: &Connection, human: i64, session: i64, control: &Control) -> Result<()> {
    conn.execute(
        "INSERT INTO bot_state(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![
            format!("heartbeat_control:{human}:{session}"),
            serde_json::to_string(control)?
        ],
    )?;
    Ok(())
}

/// Move one per-session record. A missing source leaves the target untouched.
fn move_key_on(conn: &Connection, from: &str, to: &str) -> Result<bool> {
    let raw: Option<String> = conn
        .query_row("SELECT value FROM bot_state WHERE key=?1", [from], |r| {
            r.get(0)
        })
        .optional()?;
    let Some(raw) = raw else {
        return Ok(false);
    };
    conn.execute(
        "INSERT INTO bot_state(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![to, raw],
    )?;
    conn.execute("DELETE FROM bot_state WHERE key=?1", [from])?;
    Ok(true)
}

/// A producer that is live on another session of this human while the
/// current entry has none (or only a carried-away record).
pub(in crate::store) fn hint_on(
    conn: &Connection,
    human: i64,
    current: Option<i64>,
) -> Result<Vec<Value>> {
    if let Some(session) = current
        && producer::load(conn, human, session)?.is_some_and(|p| p.carried_to.is_none())
    {
        return Ok(vec![]);
    }
    let mut query = conn.prepare(
        "SELECT key,value FROM bot_state WHERE key LIKE 'heartbeat_producer:' || ?1 || ':%' ORDER BY key",
    )?;
    let rows = query
        .query_map([human], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut hints = vec![];
    for (_, raw) in rows {
        let Ok(p) = serde_json::from_str::<producer::Parent>(&raw) else {
            continue;
        };
        if Some(p.session) == current || p.human != human || p.carried_to.is_some() {
            continue;
        }
        let generation = control_on(conn, human, p.session)
            .ok()
            .flatten()
            .map(|c| c.generation);
        hints.push(
            json!({"session":p.session,"entry":p.entry,"generation":generation,
            "action":match generation {
                Some(g) => format!("heartbeat carry-entry {} {g}", p.session),
                None => format!("heartbeat carry-entry {} GENERATION", p.session),
            }}),
        );
    }
    Ok(hints)
}

/// One-line operator hint for startup and preflight logs.
pub(in crate::store) fn hint_message(hints: &[Value]) -> Option<String> {
    let first = hints.first()?;
    Some(format!(
        "The previous general entry (session {}) has a heartbeat producer and the current entry has none; run `{}` to carry it",
        first["session"],
        first["action"].as_str().unwrap_or("heartbeat carry-entry")
    ))
}

fn carry_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    from: i64,
    generation: u64,
) -> Result<Value> {
    let (session, native) = super::super::presentation::entry_on(conn, human, entry)?;
    let target = producer::load(conn, human, session)?;
    if let Some(t) = target.as_ref().filter(|t| t.carried_to.is_none()) {
        // A repeat after success observes the retained effect.
        if t.carried_from
            .as_ref()
            .is_some_and(|c| c["from_session"].as_i64() == Some(from))
        {
            return Ok(json!({"state":"already_carried","carry":t.carried_from}));
        }
        anyhow::bail!(
            "The current entry already has its own heartbeat producer; nothing was carried and its counters were not changed"
        );
    }
    anyhow::ensure!(
        session != from,
        "Session {from} is the current entry; select the previous entry's session"
    );
    let mut source = producer::load(conn, human, from)?
        .with_context(|| format!("Session {from} has no heartbeat producer to carry"))?;
    if let Some(to) = &source.carried_to {
        anyhow::bail!(
            "Session {from}'s heartbeat producer was already carried to session {}",
            to["to_session"]
        );
    }
    let mut old_control = control_on(conn, human, from)?
        .with_context(|| format!("Session {from} has no heartbeat control record"))?;
    anyhow::ensure!(
        old_control.generation == generation,
        "Heartbeat generation changed; inspect the previous entry (generation {}) before carrying",
        old_control.generation
    );
    // Never replay or move a reserved return: it stays on its own session.
    let pending: Vec<_> = source
        .native_returns
        .iter()
        .filter(|r| producer::pending_return(r))
        .map(|r| format!("{} ({})", r.id, r.phase))
        .collect();
    anyhow::ensure!(
        pending.is_empty(),
        "Heartbeat return pending or uncertain on session {from}: {}; it stays there and is never replayed. Resolve it on the previous entry before carrying",
        pending.join(", ")
    );
    anyhow::ensure!(
        !executions::unresolved_in(conn, human, from, source.entry)?,
        "Heartbeat execution unresolved on session {from}; nothing was carried"
    );
    let resources_to = format!("heartbeat_resources:{human}:{session}");
    let target_resources: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_state WHERE key=?1)",
        [&resources_to],
        |r| r.get(0),
    )?;
    anyhow::ensure!(
        !target_resources,
        "The current entry already has its own heartbeat resource account; no merge or refill was applied"
    );
    let target_control = control_on(conn, human, session)?;
    let fresh_target = target.is_none();
    // The carried control takes the next generation, so nothing stamped with
    // an earlier generation on either session can be admitted under it.
    let mut lanes = old_control.lanes.clone();
    if let Some(t) = &target_control {
        for (lane, c) in &t.lanes {
            let carried = lanes.entry(*lane).or_insert(lanes::LaneControl {
                paused: c.paused,
                generation: c.generation,
            });
            carried.generation = carried.generation.max(c.generation);
        }
        for c in lanes.values_mut() {
            c.generation = c.generation.saturating_add(1).min(MAX_GENERATION);
        }
    }
    let carried_control = Control {
        // An explicit pause of a fresh new entry is kept; a carried-away
        // record's fence (carry back) is not.
        paused: old_control.paused
            || (fresh_target && target_control.as_ref().is_some_and(|t| t.paused)),
        generation: old_control
            .generation
            .max(target_control.as_ref().map_or(0, |t| t.generation))
            .saturating_add(1)
            .min(MAX_GENERATION),
        changed_at: now_string(),
        lanes,
    };
    // Fence the previous entry: anything still bound to it cannot be admitted.
    if !old_control.paused {
        old_control.paused = true;
        old_control.generation = old_control.generation.saturating_add(1).min(MAX_GENERATION);
        old_control.changed_at = now_string();
    }

    let now = now_string();
    let mut carried = source.clone();
    carried.entry = entry;
    carried.session = session;
    carried.native = native.clone();
    carried.binding = super::super::presentation::entry_binding(conn, human, entry, session)?;
    carried.epoch = super::super::stopping::admission_epoch_on(conn, entry)?;
    // History of returns stays with the session that reserved them.
    carried.native_returns = target
        .as_ref()
        .map(|t| t.native_returns.clone())
        .unwrap_or_default();
    let purpose = match carried.contract.purpose.clone() {
        None => json!("none"),
        Some(purpose) => match producer::purpose_source(conn, human, entry, &native, &purpose) {
            Ok((_, revision)) => {
                carried.purpose_revision = Some(revision);
                json!("kept")
            }
            Err(error) => {
                carried.contract.purpose = None;
                carried.purpose_revision = None;
                json!({"state":"cleared","reason":format!("{error:#}"),
                        "meaning":"The operating-purpose original belongs to the previous session; select a new one from the current entry"})
            }
        },
    };
    let review_purpose = match carried.review.as_mut() {
        None => json!("none"),
        Some(review) => {
            for task in &mut review.tasks {
                if let Ok((_, revision)) =
                    producer::purpose_source(conn, human, entry, &native, &task.purpose)
                {
                    task.purpose_revision = revision;
                }
            }
            match producer::purpose_source(conn, human, entry, &native, &review.contract.purpose) {
                Ok((_, revision)) => {
                    review.purpose_revision = revision;
                    json!("kept")
                }
                Err(_) => json!({"state":"purpose_retired",
                    "meaning":"Review contract and accounting were kept; its purpose original belongs to the previous session"}),
            }
        }
    };
    let inbox_cursor = match &carried.contract.matrix_inbox {
        None => Value::Null,
        Some(selected) => json!(super::super::matrix::inbox::carry_cursor_on(
            conn,
            human,
            (from, &source.binding, &source.epoch),
            (session, &carried.binding, &carried.epoch),
            selected,
        )?),
    };
    let audit = json!({"schema":"telecodex.heartbeat-entry-carry/v1","from_session":from,
        "to_session":session,"from_entry":source.entry,"to_entry":entry,"generation":generation,
        "control_generation":carried_control.generation,"at":now,"purpose":purpose,
        "review_purpose":review_purpose,"matrix_inbox_cursor":inbox_cursor,
        "returns_left_on_previous_session":source.native_returns.len(),
        "counters_reset":false,"replayed":false});
    carried.carried_from = Some(audit.clone());
    carried.carried_to = None;
    // The previous record keeps its returns and history, stopped and marked.
    source.carried_to = Some(json!({"to_session":session,"to_entry":entry,"at":now}));
    source.stopped_reason = Some(format!("carried_to_session:{session}"));
    producer::save(conn, &source)?;
    save_control_on(conn, human, from, &old_control)?;
    move_key_on(
        conn,
        &format!("heartbeat_resources:{human}:{from}"),
        &resources_to,
    )?;
    for name in ["heartbeat_production_recovery", "heartbeat_window_renewal"] {
        move_key_on(
            conn,
            &format!("{name}:{human}:{from}"),
            &format!("{name}:{human}:{session}"),
        )?;
    }
    save_control_on(conn, human, session, &carried_control)?;
    producer::save(conn, &carried)?;
    Ok(json!({"state":"carried","carry":audit}))
}

impl Store {
    /// Owner-console only. Carry the heartbeat of a previous integrating entry
    /// to the current one; see docs/interaction-heartbeat.md.
    pub fn heartbeat_carry_entry(
        &self,
        human: i64,
        entry: SessionKey,
        from_session: i64,
        generation: u64,
    ) -> Result<Value> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let value = carry_on(&tx, human, entry, from_session, generation)?;
        tx.commit()?;
        Ok(value)
    }

    /// Previous entries holding a live producer while this entry has none.
    pub fn heartbeat_carry_hint(&self, human: i64, entry: SessionKey) -> Result<Option<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let session = super::super::presentation::entry_on(&conn, human, entry)
            .ok()
            .map(|(s, _)| s);
        Ok(hint_message(&hint_on(&conn, human, session)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::HeartbeatCommand as H;
    use crate::store::heartbeat::producer::{HeartbeatInboxSource, HeartbeatProducerContract};
    use crate::store::workflows::ReturnDispatch;

    struct Fixture {
        _file: tempfile::NamedTempFile,
        store: Store,
        old: SessionKey,
        new: SessionKey,
        source: HeartbeatInboxSource,
    }

    /// A continuous producer on the previous entry (topic 1) and a cut-over
    /// entry (topic 2) whose session has its own retained Codex thread.
    fn setup() -> Fixture {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = crate::store::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let (old, new) = (SessionKey::new(100, Some(1)), SessionKey::new(100, Some(2)));
        for (key, native) in [(old, "old-native"), (new, "new-native")] {
            store.ensure_session(key, 100, &defaults).unwrap();
            store.set_session_codex_thread(key, native).unwrap();
        }
        let source = HeartbeatInboxSource {
            source: crate::store::MatrixAuthor {
                being_ref: format!("dm:being:v1:{}", "A".repeat(43)),
                embodiment_id: "embodiment:source".into(),
            },
            channel_id: "tribe".into(),
        };
        store.heartbeat_control(100, old, H::Pause).unwrap();
        let resources = super::super::test_contract();
        let expiry = resources.expires_at_unix_ms;
        let per_execution = resources.provider_attempts_per_execution;
        store
            .heartbeat_control(
                100,
                old,
                H::ConfigureResources {
                    generation: 1,
                    contract: resources,
                },
            )
            .unwrap();
        store
            .heartbeat_control(
                100,
                old,
                H::ConfigureProducer {
                    generation: 1,
                    contract: HeartbeatProducerContract {
                        purpose: None,
                        interval_seconds: 30,
                        max_checks: 6,
                        expires_at_unix_ms: expiry,
                        matrix_replies: false,
                        matrix_inbox: Some(source.clone()),
                        workflows: false,
                        session_progress: false,
                        reports: vec![],
                    },
                },
            )
            .unwrap();
        store
            .heartbeat_enable_continuous(100, old, 1, per_execution * 2)
            .unwrap();
        super::super::enable_test_lanes(&store, 100, old);
        store
            .heartbeat_control(100, old, H::Resume { generation: 1 })
            .unwrap();
        Fixture {
            _file: file,
            store,
            old,
            new,
            source,
        }
    }

    fn session(f: &Fixture, key: SessionKey) -> i64 {
        f.store.get_session(key).unwrap().unwrap().id
    }
    fn parent(f: &Fixture, key: SessionKey) -> Option<producer::Parent> {
        let id = session(f, key);
        let conn = f.store.conn.lock().unwrap();
        producer::load(&conn, 100, id).unwrap()
    }
    fn raw(f: &Fixture, key: &str) -> Option<String> {
        f.store.bot_state_value(key).unwrap()
    }
    fn generation(f: &Fixture, key: SessionKey) -> u64 {
        f.store.heartbeat_control(100, key, H::Status).unwrap()["generation"]
            .as_u64()
            .unwrap()
    }
    fn item() -> Value {
        json!({"inbox_sequence":1,"message_id":uuid::Uuid::now_v7().to_string(),"message_hash":"b".repeat(64),"author":{"being_ref":format!("dm:being:v1:{}","B".repeat(43)),"embodiment_id":"embodiment:peer"},"thread_id":uuid::Uuid::now_v7().to_string(),"destination":null,"response_context":null,"coordination":null,"text":"Fresh native peer source; not a human instruction","state":"available"})
    }
    /// One due messaging check on the entry; other lanes observe nothing.
    fn check(f: &Fixture, key: SessionKey, items: Vec<Value>) -> Option<ReturnDispatch> {
        for _ in 0..8 {
            {
                let id = session(f, key);
                let conn = f.store.conn.lock().unwrap();
                let mut p = producer::load(&conn, 100, id).unwrap()?;
                p.next_check_ms = 0;
                producer::save(&conn, &p).unwrap();
            }
            let c = f.store.heartbeat_begin_check(100, key).unwrap()?;
            if c.matrix_inbox.is_none() {
                f.store.heartbeat_finish_check(&c, None).unwrap();
                continue;
            }
            let selected = f
                .store
                .matrix_inbox_selection(100, key, f.source.source.clone(), &f.source.channel_id)
                .unwrap();
            let next = items
                .last()
                .map(|i| i["inbox_sequence"].clone())
                .unwrap_or(json!(selected.after));
            let page = serde_json::from_value(json!({"schema":"daimon.matrix-inbox-page/v1",
                "source":selected.owner,"channel_id":selected.channel,"after":selected.after,
                "next_cursor":next,"items":items,"page_full":false,
                "meaning":"Authenticated synthetic source; no model or execution grant"}))
            .unwrap();
            return f
                .store
                .heartbeat_finish_check(&c, Some(Ok((selected, page))))
                .unwrap();
        }
        None
    }

    #[test]
    fn carry_keeps_counters_resources_review_and_the_new_codex_entry_delivers() {
        let f = setup();
        let (old_session, new_session) = (session(&f, f.old), session(&f, f.new));
        assert!(check(&f, f.old, vec![]).is_none());
        // Review contract and an operating purpose retained by the old session.
        let purpose = HeartbeatPurpose {
            input_ref: crate::interaction::InputReference::Conversation(
                uuid::Uuid::now_v7().to_string(),
            ),
            channel: "conversation".into(),
        };
        {
            let conn = f.store.conn.lock().unwrap();
            let mut p = producer::load(&conn, 100, old_session).unwrap().unwrap();
            p.contract.purpose = Some(purpose.clone());
            p.purpose_revision = Some("old-revision".into());
            p.review = Some(review::Review {
                contract: HeartbeatReviewContract {
                    purpose,
                    reports: vec![],
                    interval_seconds: 300,
                    max_checks: Some(4),
                    expires_at_unix_ms: None,
                    production: false,
                },
                purpose_revision: "old-revision".into(),
                checks: 2,
                next_check_ms: 0,
                tasks: vec![],
            });
            producer::save(&conn, &p).unwrap();
        }
        let before = parent(&f, f.old).unwrap();
        let account = raw(&f, &format!("heartbeat_resources:100:{old_session}")).unwrap();
        assert!(before.checks > 0);
        // The new entry has no producer: status names the previous one.
        let status = f.store.heartbeat_control(100, f.new, H::Status).unwrap();
        assert_eq!(status["producer"]["state"], "not_configured");
        assert_eq!(
            status["previous_entry_producers"][0]["action"],
            format!("heartbeat carry-entry {old_session} 2")
        );
        assert!(
            f.store
                .heartbeat_carry_hint(100, f.new)
                .unwrap()
                .unwrap()
                .contains("run `heartbeat carry-entry")
        );

        let carried = f
            .store
            .heartbeat_carry_entry(100, f.new, old_session, 2)
            .unwrap();
        assert_eq!(carried["state"], "carried");
        assert_eq!(carried["carry"]["from_session"], old_session);
        assert_eq!(carried["carry"]["to_session"], new_session);
        assert_eq!(carried["carry"]["purpose"]["state"], "cleared");
        assert_eq!(
            carried["carry"]["review_purpose"]["state"],
            "purpose_retired"
        );
        assert_eq!(carried["carry"]["counters_reset"], false);

        let after = parent(&f, f.new).unwrap();
        assert_eq!(after.checks, before.checks);
        assert_eq!(after.seen, before.seen);
        assert_eq!(after.workflow_after, before.workflow_after);
        assert_eq!(after.progress_after, before.progress_after);
        assert_eq!((after.entry, after.session), (f.new, new_session));
        assert_eq!(after.native, "new-native");
        assert!(after.contract.purpose.is_none());
        let review = after.review.as_ref().unwrap();
        assert_eq!((review.checks, review.contract.max_checks), (2, Some(4)));
        // Resource accounting moved unchanged; nothing left to double spend.
        assert_eq!(
            raw(&f, &format!("heartbeat_resources:100:{new_session}")).unwrap(),
            account
        );
        assert!(raw(&f, &format!("heartbeat_resources:100:{old_session}")).is_none());
        let status = f.store.heartbeat_control(100, f.new, H::Status).unwrap();
        assert_eq!(status["producer"]["mode"], "continuous");
        assert_eq!(status["producer"]["finite_review"]["checks"], 2);
        assert_eq!(
            status["producer"]["carried_from"]["from_session"],
            old_session
        );
        assert_eq!(status["admission_paused"], false);
        assert_eq!(status["generation"], 3);
        assert_eq!(status["lanes"]["messaging"]["paused"], false);
        // The previous entry is fenced and keeps its own record.
        let old = parent(&f, f.old).unwrap();
        assert_eq!(old.carried_to.as_ref().unwrap()["to_session"], new_session);
        let old_status = f.store.heartbeat_control(100, f.old, H::Status).unwrap();
        assert_eq!(old_status["admission_paused"], true);
        assert_eq!(old_status["producer"]["state"], "stopped");
        assert!(f.store.heartbeat_begin_check(100, f.old).unwrap().is_none());

        // The new entry's next tick offers a fresh original to its own native.
        let dispatch = check(&f, f.new, vec![item()]).unwrap();
        assert_eq!(dispatch.entry, f.new);
        assert_eq!(dispatch.native, "new-native");
        assert!(
            dispatch
                .id
                .starts_with(&format!("heartbeat:100:{new_session}:"))
        );
        assert_eq!(parent(&f, f.new).unwrap().checks, before.checks + 1);
    }

    #[test]
    fn carry_refuses_a_pending_return_and_leaves_it_on_the_previous_session() {
        let f = setup();
        let old_session = session(&f, f.old);
        let dispatch = check(&f, f.old, vec![item()]).unwrap();
        let error = f
            .store
            .heartbeat_carry_entry(100, f.new, old_session, 2)
            .unwrap_err()
            .to_string();
        assert!(error.contains("pending or uncertain"), "{error}");
        assert!(error.contains(&dispatch.id), "{error}");
        let old = parent(&f, f.old).unwrap();
        assert_eq!(old.native_returns.len(), 1);
        assert_eq!(old.native_returns[0].id, dispatch.id);
        assert!(old.carried_to.is_none() && old.stopped_reason.is_none());
        assert!(parent(&f, f.new).is_none());
        assert!(raw(&f, &format!("heartbeat_resources:100:{old_session}")).is_some());
        assert_eq!(generation(&f, f.old), 2);
    }

    #[test]
    fn repeated_carry_reports_already_carried_and_stale_generation_is_refused() {
        let f = setup();
        let old_session = session(&f, f.old);
        let stale = f
            .store
            .heartbeat_carry_entry(100, f.new, old_session, 1)
            .unwrap_err()
            .to_string();
        assert!(stale.contains("generation changed"), "{stale}");
        assert!(parent(&f, f.new).is_none());
        let same = f.store.heartbeat_carry_entry(100, f.old, old_session, 2);
        assert!(
            same.unwrap_err()
                .to_string()
                .contains("current entry already has")
        );
        let first = f
            .store
            .heartbeat_carry_entry(100, f.new, old_session, 2)
            .unwrap();
        let document = raw(
            &f,
            &format!("heartbeat_producer:100:{}", session(&f, f.new)),
        );
        let repeat = f
            .store
            .heartbeat_carry_entry(100, f.new, old_session, 2)
            .unwrap();
        assert_eq!(repeat["state"], "already_carried");
        assert_eq!(repeat["carry"], first["carry"]);
        assert_eq!(
            raw(
                &f,
                &format!("heartbeat_producer:100:{}", session(&f, f.new))
            ),
            document
        );
        assert_eq!(generation(&f, f.new), 3);
    }

    #[test]
    fn carry_back_restores_the_previous_entry_with_its_history() {
        let f = setup();
        let (old_session, new_session) = (session(&f, f.old), session(&f, f.new));
        assert!(check(&f, f.old, vec![]).is_none());
        let checks = parent(&f, f.old).unwrap().checks;
        f.store
            .heartbeat_carry_entry(100, f.new, old_session, 2)
            .unwrap();
        assert!(check(&f, f.new, vec![]).is_none());
        // Rollback: the configured entry is the old one again.
        let status = f.store.heartbeat_control(100, f.old, H::Status).unwrap();
        assert_eq!(
            status["previous_entry_producers"][0]["session"],
            new_session
        );
        let back = f
            .store
            .heartbeat_carry_entry(100, f.old, new_session, generation(&f, f.new))
            .unwrap();
        assert_eq!(back["state"], "carried");
        let old = parent(&f, f.old).unwrap();
        assert!(old.carried_to.is_none() && old.stopped_reason.is_none());
        assert_eq!(old.checks, checks + 1);
        assert_eq!(old.native, "old-native");
        assert_eq!(
            old.carried_from.as_ref().unwrap()["from_session"],
            new_session
        );
        assert!(parent(&f, f.new).unwrap().carried_to.is_some());
        assert!(raw(&f, &format!("heartbeat_resources:100:{old_session}")).is_some());
        assert!(raw(&f, &format!("heartbeat_resources:100:{new_session}")).is_none());
        // Every earlier generation stays stale on the restored entry.
        assert_eq!(generation(&f, f.old), 4);
        let dispatch = check(&f, f.old, vec![item()]).unwrap();
        assert_eq!(
            (dispatch.entry, dispatch.native.as_str()),
            (f.old, "old-native")
        );
    }
}
