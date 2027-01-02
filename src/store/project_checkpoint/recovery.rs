//! Read-only cold-start projection of one explicitly selected shadow revision.
use super::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Selection {
    pub workspace: String,
    pub projects: Vec<CheckoutSelection>,
    pub effects: Vec<Uuid>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CheckoutSelection {
    pub project: Uuid,
    pub repository: Uuid,
    pub revision: i64,
    pub checkout: PathBuf,
}

impl CheckoutSelection {
    fn selector(&self) -> LinkSelector<'_> {
        LinkSelector {
            project: Some(self.project),
            repository: Some(self.repository),
            commit: None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Recovery {
    folder: PathBuf,
    selection: Selection,
    checkpoints: Vec<ProjectCheckpoint>,
    effects: Vec<Value>,
}

fn effect_on(
    conn: &Connection,
    session: i64,
    topic: SessionKey,
    human: i64,
    id: Uuid,
) -> Result<Value> {
    let original = interaction::instruction_on(conn, &id.to_string(), human)?
        .filter(|original| original.target == topic && original.target_session == session)
        .context("Original effect is outside this topic")?;
    let mut receipt = None;
    if original.phase == crate::interaction::TransportPhase::Accepted {
        let mut query = conn.prepare(
            "SELECT d.doc,r.id,t.status FROM interaction_delivery_requests members
             JOIN interaction_request_links original ON original.request_id=members.request_id
             JOIN interaction_deliveries d ON d.id=members.delivery_id
             JOIN interaction_results r ON r.id=d.result_id JOIN turns t ON t.id=r.local_turn
             WHERE original.instruction_id=?1 AND d.human_id=?2 AND t.session_id=?3 AND t.from_user_id=?2
               AND EXISTS(SELECT 1 FROM json_each(r.claim,'$.covered') WHERE value=?1)
             ORDER BY r.rowid DESC LIMIT 32",
        )?;
        let mut rows = query.query(params![id.to_string(), human, session])?;
        while let Some(row) = rows.next()? {
            let delivery: crate::interaction::Delivery =
                serde_json::from_str(&row.get::<_, String>(0)?)?;
            let (current, correction) = routing::delivery_freshness(conn, &delivery)?;
            if delivery.target == topic && current && !correction {
                let result: String = row.get(1)?;
                let terminal = row.get::<_, String>(2)? == "completed";
                receipt = Some((result, delivery.completed && terminal));
                break;
            }
        }
    }
    // A canonical result confirms a retained return, never an external
    // side effect asserted in its text.
    let request_completed = receipt.as_ref().is_some_and(|(_, completed)| *completed);
    Ok(json!({
        "original": id, "transport": original.phase, "result": receipt.as_ref().map(|(result, _)| result),
        "requestCompleted": request_completed,
        "disposition": if receipt.is_some() { "result_retained" } else { "unresolved" }
    }))
}

pub(in crate::store) fn paired_source_on(
    conn: &Connection,
    original: &crate::interaction::Instruction,
) -> Result<bool> {
    if session_requests::author_on(conn, &original.input_id)?.is_some() {
        return Ok(false);
    }
    let source = routing::source_on(conn, &original.id, original.human_id)?;
    if source.channel == "conversation" {
        let input = conversation_inputs::read_on(conn, &source.event_id, original.human_id)?;
        return Ok(input.paired_actor && !input.retired && input.tribu_source.is_none());
    }
    if source.channel.starts_with("telegram:") {
        return Ok(
            routed_portable::telegram_original_epoch(conn, &source, original.target)?.is_some(),
        );
    }
    Ok(false)
}

fn inspect_recovery(
    conn: &Connection,
    key: SessionKey,
    entry: SessionKey,
    human: i64,
    selection: Selection,
) -> Result<Recovery> {
    let (session, folder) = workspace_on(conn, key, human, &selection.workspace)?;
    let checkpoints = selection
        .projects
        .iter()
        .map(|selected| {
            checkpoint_on(
                conn,
                key,
                entry,
                human,
                session,
                &selection.workspace,
                selected.selector(),
            )?
            .filter(|checkpoint| checkpoint.revision == selected.revision)
            .context("Recovery selection is no longer current for this repository")
        })
        .collect::<Result<Vec<_>>>()?;
    let effects = selection
        .effects
        .iter()
        .map(|id| effect_on(conn, session, key, human, *id))
        .collect::<Result<Vec<_>>>()?;
    Ok(Recovery {
        folder,
        selection,
        checkpoints,
        effects,
    })
}

impl Store {
    pub(in crate::store) fn init_codex_project_lineage(&self) -> Result<()> {
        self.conn
            .lock()
            .expect("store mutex poisoned")
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS codex_project_lineage(
                session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                generation TEXT NOT NULL, previous_native TEXT NOT NULL,
                successor_native TEXT NOT NULL UNIQUE, instruction TEXT NOT NULL UNIQUE,
                local_turn INTEGER NOT NULL UNIQUE, sealed INTEGER NOT NULL,
                PRIMARY KEY(session_id,generation,previous_native)
             );",
            )?;
        Ok(())
    }

    /// Called only by existing paired-human startup paths. It never dispatches
    /// or writes another copy of an original effect.
    pub(crate) fn project_startup(
        &self,
        key: SessionKey,
        entry: SessionKey,
        human: i64,
    ) -> ProjectStartup {
        let inspect = || {
            let conn = self.conn.lock().expect("store mutex poisoned");
            recovery_on(&conn, key, entry, human)
        };
        let selected = match inspect() {
            Ok(Some(selected)) => selected,
            Ok(None) => {
                return ProjectStartup {
                    selected: false,
                    witness: None,
                };
            }
            Err(_) => {
                return ProjectStartup {
                    selected: true,
                    witness: None,
                };
            }
        };
        let valid = selected
            .checkpoints
            .iter()
            .zip(&selected.selection.projects)
            .all(|(checkpoint, checkout)| {
                verify_checkout(
                    &selected.folder,
                    &selected.selection.workspace,
                    &checkout.checkout,
                    &checkpoint.delta.link,
                )
                .is_ok()
            })
            && matches!(inspect(), Ok(Some(current)) if current == selected);
        ProjectStartup {
            selected: true,
            witness: valid.then_some(selected),
        }
    }
}

/// Read-only lineage. It does not make an old native binding a current writer.
pub(in crate::store) fn ancestor_session_on(
    conn: &Connection,
    key: SessionKey,
    human: i64,
    native: &str,
) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT s.id FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id
         JOIN conversation_entry_generations g ON g.session_id=s.id
         JOIN codex_project_lineage p ON p.session_id=s.id AND p.generation=g.generation
         WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND u.allowed=1
           AND s.force_fresh_thread=0 AND p.previous_native=?4 AND p.sealed=1",
            params![key.chat_id, key.thread_id, human, native],
            |row| row.get(0),
        )
        .optional()?)
}

fn selected_on(conn: &Connection, key: SessionKey, human: i64) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT r.doc FROM project_checkpoint_recovery r JOIN sessions s ON s.id=r.session_id
         JOIN users u ON u.tg_user_id=s.creator_user_id
         WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND u.allowed=1",
            params![key.chat_id, key.thread_id, human],
            |row| row.get(0),
        )
        .optional()?)
}

fn recovery_on(
    conn: &Connection,
    key: SessionKey,
    entry: SessionKey,
    human: i64,
) -> Result<Option<Recovery>> {
    selected_on(conn, key, human)?
        .map(|raw| inspect_recovery(conn, key, entry, human, serde_json::from_str(&raw)?))
        .transpose()
}

#[derive(PartialEq, Eq)]
pub(crate) struct ProjectStartup {
    selected: bool,
    witness: Option<Recovery>,
}

impl ProjectStartup {
    pub(crate) fn context(&self) -> Option<String> {
        if !self.selected {
            return None;
        }
        if let Some(selected) = &self.witness {
            let context = verified_context(selected);
            if context.len() <= 8 * 1024 {
                return Some(context);
            }
        }
        Some(json!({
            "kind":"gateway_project_recovery", "status":"unavailable",
            "guidance":"The selected project evidence could not be revalidated. Keep earlier effects unresolved and inspect their original receipts before any new work."
        }).to_string())
    }

    pub(crate) fn is_verified(&self) -> bool {
        self.witness
            .as_ref()
            .is_some_and(|selected| verified_context(selected).len() <= 8 * 1024)
    }

    pub(in crate::store) fn successor_reservation_on(
        &self,
        conn: &Connection,
        entry: SessionKey,
        original: &crate::interaction::Instruction,
    ) -> Result<Option<crate::interaction::CodexSuccessorReservation>> {
        use crate::interaction::{CodexSuccessorReservation, TransportPhase};
        let Some(refusal) = original.codex_recovery_refusal.as_ref() else {
            return Ok(None);
        };
        if original.phase != TransportPhase::RetainedUnsent
            || original.local_turn != Some(refusal.local_turn)
            || original.native_turn.is_some()
            || !self.is_verified()
            || !self.current_on(conn, entry, original)?
        {
            return Ok(None);
        }
        let context = self.context().context("Verified checkpoint unavailable")?;
        let digest = format!("{:x}", Sha256::digest(context.as_bytes()));
        if digest != refusal.checkpoint_sha256 {
            return Ok(None);
        }
        let binding = execution::binding_on(conn, original.target, original.human_id)?;
        if !binding.is_some_and(|binding| {
            binding.execution.native_session.as_deref() == Some(&refusal.previous_native)
        }) {
            return Ok(None);
        }
        if let Some(retained) = original.codex_successor_reservation.as_ref()
            && retained.previous_native == refusal.previous_native
            && retained.checkpoint_sha256 == digest
        {
            return Ok(Some(retained.clone()));
        }
        Ok(Some(CodexSuccessorReservation {
            id: Uuid::now_v7(),
            previous_native: refusal.previous_native.clone(),
            checkpoint_sha256: digest,
            creation_turn: None,
            candidate_native: None,
        }))
    }

    pub(in crate::store) fn current_on(
        &self,
        conn: &Connection,
        entry: SessionKey,
        original: &crate::interaction::Instruction,
    ) -> Result<bool> {
        if !paired_source_on(conn, original)? {
            return Ok(false);
        }
        if let Some(expected) = &self.witness {
            return Ok(
                recovery_on(conn, original.target, entry, original.human_id)?.as_ref()
                    == Some(expected),
            );
        }
        Ok(selected_on(conn, original.target, original.human_id)?.is_some() == self.selected)
    }
}

fn verified_context(selected: &Recovery) -> String {
    let repositories = selected
        .checkpoints
        .iter()
        .zip(&selected.selection.projects)
        .map(|(checkpoint, checkout)| {
            let mut repository = json!({
                "revision": checkout.revision,
                "link": checkpoint.delta.link,
                "checkout": checkout.checkout,
                "sources": checkpoint.delta.sources
            });
            if let Some(work) = &checkpoint.delta.work {
                repository["work"] = json!(work);
            }
            repository
        })
        .collect::<Vec<_>>();
    json!({
        "kind":"gateway_project_recovery", "status":"verified","repositories":repositories,
        "effectReceipts":selected.effects,
        "guidance":"Use these original references to continue the selected projects. Unresolved effects stay unresolved. Never dispatch an old original from this checkpoint."
    }).to_string()
}
