//! One current/previous fixed-action receipt, using the existing owner journal.
//! An unresolved invocation is never another queued job or an automatic retry.
use super::*;
use crate::interaction::OwnerActionPurpose;
use sha2::{Digest, Sha256};

fn key(purpose: OwnerActionPurpose, human: i64, session: i64) -> String {
    format!("{}:{human}:{session}", purpose.journal_name())
}
fn input_key(purpose: OwnerActionPurpose, human: i64, session: i64) -> String {
    format!("{}_input:{human}:{session}", purpose.journal_name())
}

fn terminal(phase: &Value) -> bool {
    matches!(phase.as_str(), Some("observed" | "superseded_unconfirmed"))
}

const MAX_PROJECTION_SUPERSESSIONS: usize = 16;

fn supersessions(record: &Value) -> impl Iterator<Item = &Value> {
    record["superseded"]
        .as_object()
        .map(|_| &record["superseded"])
        .into_iter()
        .chain(
            record["supersession_history"]
                .as_array()
                .into_iter()
                .flatten(),
        )
}

fn load(conn: &Connection, key: &str) -> Result<Value> {
    let raw: Option<String> = conn
        .query_row("SELECT value FROM bot_state WHERE key=?1", [key], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(raw
        .map(|s| serde_json::from_str(&s))
        .transpose()?
        .unwrap_or_else(|| json!({})))
}

fn save(conn: &Connection, key: &str, value: &Value) -> Result<()> {
    let raw = serde_json::to_string(value)?;
    anyhow::ensure!(
        raw.len() <= 32768,
        "Private projection receipt exceeds bound"
    );
    conn.execute("INSERT INTO bot_state(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![key,raw])?;
    Ok(())
}

impl Store {
    pub(crate) fn private_projection_status(
        &self,
        purpose: OwnerActionPurpose,
        human: i64,
        entry: SessionKey,
        native: &str,
    ) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, actual) = super::super::presentation::entry_on(&conn, human, entry)?;
        anyhow::ensure!(actual == native, "Private projection owner changed");
        let mut record = load(&conn, &key(purpose, human, session))?;
        if purpose == OwnerActionPurpose::Projection {
            let history = supersessions(&record).cloned().collect();
            record["supersessions"] = Value::Array(history);
        }
        record["input_retained"] = json!(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM bot_state WHERE key=?1)",
            [input_key(purpose, human, session)],
            |row| row.get::<_, bool>(0)
        )?);
        Ok(record)
    }

    /// Host-only recovery bytes: never included in the model-facing status.
    pub(crate) fn private_projection_input(
        &self,
        purpose: OwnerActionPurpose,
        human: i64,
        entry: SessionKey,
        native: &str,
        invocation: &str,
    ) -> Result<(Value, String)> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, actual) = super::super::presentation::entry_on(&conn, human, entry)?;
        anyhow::ensure!(actual == native, "Projection recovery owner changed");
        let record = load(&conn, &key(purpose, human, session))?;
        anyhow::ensure!(
            record["current"]["invocation"] == invocation && !terminal(&record["current"]["phase"]),
            "Exact unresolved projection required"
        );
        let raw: String = conn.query_row(
            "SELECT value FROM bot_state WHERE key=?1",
            [input_key(purpose, human, session)],
            |row| row.get(0),
        )?;
        anyhow::ensure!(
            raw.len() <= 2 * 1024 * 1024
                && record["current"]["snapshot"] == format!("{:x}", Sha256::digest(raw.as_bytes())),
            "Retained projection input does not match invocation"
        );
        Ok((record["current"].clone(), raw))
    }

    /// One bounded host-only adapter binding for the unresolved invocation.
    /// It is not part of model-facing status and never selects another action.
    pub(crate) fn private_projection_inspection_adapter(
        &self,
        purpose: OwnerActionPurpose,
        human: i64,
        entry: SessionKey,
        native: &str,
        invocation: &str,
        fallback_json: &str,
    ) -> Result<String> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let (session, actual) = super::super::presentation::entry_on(&tx, human, entry)?;
        anyhow::ensure!(actual == native, "Inspection adapter owner changed");
        let record = load(&tx, &key(purpose, human, session))?;
        let current = &record["current"];
        anyhow::ensure!(
            current["invocation"] == invocation && !terminal(&current["phase"]),
            "Exact unresolved inspection adapter required"
        );
        let storage = format!("{}_adapter:{human}:{session}", purpose.journal_name());
        let held = load(&tx, &storage)?;
        let json = if held["invocation"] == invocation {
            held["configuration_json"]
                .as_str()
                .context("Retained adapter missing")?
        } else {
            fallback_json
        };
        anyhow::ensure!(
            json.len() <= 16000
                && current["descriptor"] == format!("{:x}", Sha256::digest(json.as_bytes())),
            "Original adapter binding unavailable; preserve invocation"
        );
        anyhow::ensure!(
            serde_json::from_str::<Value>(json)?.is_object(),
            "Adapter configuration must be an object"
        );
        let owned = json.to_owned();
        if held["invocation"] != invocation {
            save(
                &tx,
                &storage,
                &json!({"invocation":invocation,"configuration_json":owned}),
            )?;
        }
        tx.commit()?;
        Ok(owned)
    }

    /// Returns retained evidence unless a new action was atomically claimed.
    /// The remaining deadline belongs to the already reserved physical execution.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn private_projection_claim(
        &self,
        purpose: OwnerActionPurpose,
        human: i64,
        entry: SessionKey,
        native: &str,
        physical: &str,
        local_turn: i64,
        journal_deadline: Option<i64>,
        return_id: &str,
        batch_revision: &str,
        task_id: &str,
        task_revision: &str,
        descriptor: &str,
        snapshot: &str,
        reconciliation: &str,
        snapshot_json: &str,
    ) -> Result<Value> {
        anyhow::ensure!(
            snapshot_json.len() <= 2 * 1024 * 1024
                && format!("{:x}", Sha256::digest(snapshot_json.as_bytes())) == snapshot,
            "Bounded exact recovery input required"
        );
        serde_json::from_str::<Value>(snapshot_json)?;
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let (p, index) =
            producer::load_return(&tx, return_id)?.context("Unknown heartbeat return")?;
        let r = &p.native_returns[index];
        anyhow::ensure!(
            p.human == human && p.entry == entry && p.native == native && producer::bound(&tx, &p)?,
            "Private projection owner retired"
        );
        // A Claude-served owner entry runs its heartbeat as a general delivery,
        // whose physical identity is `claude-delivery:<local>`, while its
        // controller calls carry the Claude worker's own turn id. The adapter
        // supplies the local turn (tool arguments cannot), so that local turn
        // proves the same physical execution; every check below still applies.
        //
        // While that delivery runs, its return is still `submitting` with no
        // native turn: the delivery settles both only at its terminal, after
        // the turn that reviews the batch has ended. As `heartbeat_reported`
        // reviews a batch inside its delivery turn, the claim accepts the
        // return carried by this running delivery; the execution check below
        // still requires `claude-delivery:<local>` as its physical turn.
        let delivery = format!("claude-delivery:{local_turn}");
        let in_delivery =
            r.local == Some(local_turn) && r.phase == "submitting" && r.native_turn.is_none();
        let physical = if r.local == Some(local_turn)
            && (in_delivery || r.native_turn.as_deref() == Some(delivery.as_str()))
        {
            delivery.as_str()
        } else {
            physical
        };
        // A batch the new core holds has no execution of this engine: its
        // physical turn is the flag journal. The caller has read there that the
        // conversation took it and has not settled it (`journal_deadline`), which
        // stands for the running execution; every other check still applies.
        let journaled = journal_deadline.is_some();
        let in_journal = r.phase == bridge::JOURNALED
            && r.reported_revision.is_none()
            && r.native_turn.as_deref() == Some(physical);
        anyhow::ensure!(
            (journaled && in_journal
                || !journaled && in_delivery
                || !journaled
                    && r.native_turn.as_deref() == Some(physical)
                    && r.phase.starts_with("accepted"))
                && r.envelope["revision"] == batch_revision,
            "Private projection requires its current accepted return"
        );
        let activation = r
            .attention_activation
            .as_ref()
            .context("Missing Reports activation")?;
        anyhow::ensure!(
            activation.lane == HeartbeatLane::Reports
                && lanes::current_on(&tx, human, entry, activation)?
                && generation_current_on(
                    &tx,
                    human,
                    entry,
                    r.attention_generation
                        .context("Missing heartbeat generation")?
                )?,
            "Private projection Reports lane paused or changed"
        );
        let offers: Vec<producer::Offer> = serde_json::from_value(r.envelope["offers"].clone())?;
        let offer = offers
            .iter()
            .find(|o| o.key == format!("review-task:{task_id}") && o.revision == task_revision)
            .context("Projection task not offered at this revision")?;
        anyhow::ensure!(
            review::task_current(&tx, &p, offer)?,
            "Projection purpose retired"
        );
        let deadline = if let Some(deadline) = journal_deadline {
            anyhow::ensure!(
                deadline > Utc::now().timestamp_millis(),
                "Projection allocation expired"
            );
            deadline
        } else {
            let local = r.local.context("Missing heartbeat execution")?;
            let running: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM turns WHERE id=?1 AND session_id=?2 AND from_user_id=?3 AND status='running')", params![local,p.session,human], |row| row.get(0))?;
            anyhow::ensure!(running, "Projection local execution already ended");
            let execution = executions::load(&tx, local)?.context("Missing heartbeat owner")?;
            let deadline = execution["inference_allowance"]["deadline_unix_ms"]
                .as_i64()
                .context("Missing execution deadline")?;
            anyhow::ensure!(
                execution["phase"] == "owned"
                    && execution["local"] == local
                    && execution["native"] == native
                    && execution["generation"] == r.attention_generation.unwrap()
                    && execution["activation"] == serde_json::to_value(activation)?
                    && execution["owner"].is_null()
                    && execution["physical"] == physical
                    && execution["source"] == return_id
                    && deadline > Utc::now().timestamp_millis(),
                "Projection execution no longer active"
            );
            deadline
        };
        let storage = key(purpose, human, p.session);
        let previous = load(&tx, &storage)?;
        if !previous["current"].is_null() {
            let current = &previous["current"];
            // Neither a lost ACK nor another periodic return retries an unknown effect.
            if current["return_id"] == return_id
                || !terminal(&current["phase"])
                || (current["descriptor"] == descriptor && current["snapshot"] == snapshot)
                || supersessions(&previous).any(|retired| {
                    retired["return_id"] == return_id
                        || retired["snapshot"] == snapshot
                        || (retired["supersession"]["state"] == "existing_projection_verified"
                            && retired["supersession"]["source_sha256"] == snapshot)
                })
            {
                return Ok(json!({"claimed":false,"current":current}));
            }
        }
        let digest = |v: &str| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit());
        anyhow::ensure!(
            [descriptor, snapshot, reconciliation]
                .iter()
                .all(|s| digest(s)),
            "Exact projection digests required"
        );
        let invocation = format!(
            "{:x}",
            Sha256::digest(format!(
                "{return_id}\0{physical}\0{descriptor}\0{snapshot}\0{reconciliation}"
            ))
        );
        let current = json!({"invocation":invocation,"phase":"prepared_effect_unknown","return_id":return_id,"physical":physical,"descriptor":descriptor,"snapshot":snapshot,"reconciliation":reconciliation,"deadline_unix_ms":deadline});
        let mut record = previous;
        let prior = std::mem::replace(&mut record["current"], current);
        record["previous"] = prior;
        save(&tx, &storage, &record)?;
        // One input is committed atomically with its intent and remains only
        // while that invocation is unresolved. Normal snapshot edits cannot
        // erase the bytes needed after a lost command/response confirmation.
        tx.execute("INSERT INTO bot_state(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",params![input_key(purpose,human,p.session),snapshot_json])?;
        tx.commit()?;
        Ok(json!({"claimed":true,"current":record["current"]}))
    }

    /// Retire an expired attempt without treating an unmatched readback as publication.
    pub(crate) fn private_projection_supersede(
        &self,
        human: i64,
        entry: SessionKey,
        native: &str,
        invocation: &str,
        proof: Value,
    ) -> Result<()> {
        let purpose = OwnerActionPurpose::Projection;
        let verified = proof["state"] == "existing_projection_verified"
            && proof["checkpoint_matches"] == true
            && ["artifact_ref", "version_ref"]
                .into_iter()
                .all(|key| proof[key].as_str().is_some_and(|value| !value.is_empty()));
        let unmatched = proof["state"] == "projection_not_matched"
            && proof["phase"] == "unconfirmed"
            && proof["original_invocation_execution"] == "not_established"
            && proof["artifact_ref"].is_null()
            && proof["version_ref"].is_null();
        anyhow::ensure!(
            serde_json::to_vec(&proof)?.len() <= 4096
                && proof["verification_only"] == true
                && proof["source_sha256"].as_str().is_some_and(|digest| {
                    digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
                && (verified || unmatched),
            "An exact readback of a newer projection snapshot is required"
        );
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let (session, actual) = super::super::presentation::entry_on(&tx, human, entry)?;
        anyhow::ensure!(actual == native, "Projection owner changed");
        let storage = key(purpose, human, session);
        let mut record = load(&tx, &storage)?;
        let current = &record["current"];
        anyhow::ensure!(
            current["invocation"] == invocation
                && current["phase"] == "unconfirmed"
                && current["deadline_unix_ms"]
                    .as_i64()
                    .is_some_and(|deadline| deadline <= Utc::now().timestamp_millis())
                && proof["source_sha256"] != current["snapshot"]
                && (!verified
                    || record["previous"]["outcome"]["version_ref"]
                        .as_str()
                        .is_none_or(|version| proof["version_ref"] != version))
                && supersessions(&record).count() < MAX_PROJECTION_SUPERSESSIONS
                && !supersessions(&record).any(|retired| retired["invocation"] == invocation)
                && invocation.len() == 64
                && invocation.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "Exact expired uncertainty and available recovery storage required"
        );
        // Move, never drop, the exact original bytes and adapter in this transaction.
        for name in ["input", "adapter"] {
            let from = format!("private_projection_{name}:{human}:{session}");
            let to = format!("private_projection_superseded_{name}:{human}:{session}:{invocation}");
            anyhow::ensure!(
                tx.execute(
                    "UPDATE bot_state SET key=?1 WHERE key=?2",
                    params![to, from]
                )? == 1,
                "Original projection evidence must be retained"
            );
        }
        record["current"]["phase"] = json!("superseded_unconfirmed");
        record["current"]["supersession"] = proof;
        let retired = record["current"].clone();
        if record["supersession_history"].is_null() {
            record["supersession_history"] = json!([]);
        }
        record["supersession_history"]
            .as_array_mut()
            .context("Projection supersession history is invalid")?
            .push(retired);
        save(&tx, &storage, &record)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn private_projection_finish(
        &self,
        purpose: OwnerActionPurpose,
        human: i64,
        entry: SessionKey,
        native: &str,
        invocation: &str,
        outcome: Value,
    ) -> Result<()> {
        anyhow::ensure!(
            serde_json::to_vec(&outcome)?.len() <= 4096
                && matches!(outcome["phase"].as_str(), Some("observed" | "unconfirmed")),
            "Bounded projection outcome required"
        );
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let (session, actual) = super::super::presentation::entry_on(&tx, human, entry)?;
        anyhow::ensure!(
            actual == native,
            "Projection owner changed; preserve retained intent"
        );
        let storage = key(purpose, human, session);
        let mut record = load(&tx, &storage)?;
        anyhow::ensure!(
            record["current"]["invocation"] == invocation,
            "Projection invocation changed"
        );
        if terminal(&record["current"]["phase"]) {
            // A late failed inspection cannot downgrade an already verified fact.
            return Ok(());
        }
        if outcome["phase"] == "observed" {
            record["current"]["original_execution_outcome"] = record["current"]["outcome"].clone();
            tx.execute(
                "DELETE FROM bot_state WHERE key=?1",
                [input_key(purpose, human, session)],
            )?;
            tx.execute(
                "DELETE FROM bot_state WHERE key=?1",
                [format!(
                    "{}_adapter:{human}:{session}",
                    purpose.journal_name()
                )],
            )?;
        }
        record["current"]["phase"] = outcome["phase"].clone();
        record["current"]["outcome"] = outcome;
        save(&tx, &storage, &record)?;
        tx.commit()?;
        Ok(())
    }
}
