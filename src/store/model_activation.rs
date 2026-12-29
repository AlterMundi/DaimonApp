//! Temporary Claude model selections leave the ordinary topic preferences intact.
use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModelActivation {
    pub id: String,
    pub model: String,
    pub remaining: i64,
}

pub(super) fn activation_on(conn: &Connection, session: i64) -> Result<Option<ModelActivation>> {
    Ok(conn.query_row(
        "SELECT a.id,a.model,a.remaining FROM claude_model_activations a
         JOIN conversation_entry_generations g ON g.session_id=a.session_id AND g.generation=a.generation
         WHERE a.session_id=?1",
        [session],
        |r| Ok(ModelActivation { id: r.get(0)?, model: r.get(1)?, remaining: r.get(2)? }),
    ).optional()?)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ModelLaunch {
    pub standing_model: Option<String>,
    pub effort: Option<String>,
    pub activation: Option<ModelActivation>,
}

pub(crate) fn launch_on(conn: &Connection, session: i64) -> Result<ModelLaunch> {
    let (standing_model, effort) = conn.query_row(
        "SELECT selection_model,selection_effort FROM sessions WHERE id=?1 AND selection_harness='claude'",
        [session],
        |r| Ok((r.get(0)?, r.get(1)?)),
    ).optional()?.unwrap_or_default();
    Ok(ModelLaunch {
        standing_model,
        effort,
        activation: activation_on(conn, session)?,
    })
}

pub(super) fn reserve_on(
    conn: &Connection,
    session: i64,
    local: i64,
    expected: &ModelLaunch,
    charge: bool,
) -> Result<bool> {
    let current = launch_on(conn, session)?;
    if &current != expected {
        return Ok(false);
    }
    if charge && let Some(active) = current.activation.filter(|a| a.remaining > 0) {
        let reserved = conn.execute(
            "UPDATE turns SET model_activation=?3 WHERE id=?1 AND session_id=?2 AND status='running'
              AND model_activation IS NULL AND execution_generation=(
                SELECT generation FROM claude_model_activations WHERE id=?3)",
            params![local, session, active.id],
        )? == 1;
        if !reserved {
            return Ok(false);
        }
        conn.execute(
            "UPDATE claude_model_activations SET remaining=remaining-1 WHERE id=?1",
            [&active.id],
        )?;
    }
    Ok(true)
}

/// Only a definitive no-work outcome releases an exposure reservation, and
/// only while the same activation still exists in the same topic generation.
pub(super) fn refund_on(conn: &Connection, local: i64) -> Result<()> {
    conn.execute(
        "UPDATE claude_model_activations SET remaining=remaining+1
         WHERE id=(SELECT model_activation FROM turns WHERE id=?1 AND status='running')
           AND generation=(SELECT generation FROM conversation_entry_generations WHERE session_id=claude_model_activations.session_id)",
        [local],
    )?;
    conn.execute(
        "UPDATE turns SET model_activation=NULL WHERE id=?1 AND status='running'",
        [local],
    )?;
    Ok(())
}

impl Store {
    pub(crate) fn claude_model_launch(&self, session: i64) -> Result<ModelLaunch> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        launch_on(&conn, session)
    }

    pub(crate) fn activate_claude_model(
        &self,
        session: i64,
        model: &str,
        turns: i64,
    ) -> Result<()> {
        anyhow::ensure!(
            turns > 0 && model.starts_with("claude-fable-"),
            "A Fable model and positive turn count are required"
        );
        let conn = self.conn.lock().expect("store mutex poisoned");
        anyhow::ensure!(conn.execute(
            "INSERT OR REPLACE INTO claude_model_activations(session_id,generation,id,model,remaining)
             SELECT session_id,generation,?2,?3,?4 FROM conversation_entry_generations WHERE session_id=?1",
            params![session,Uuid::now_v7().to_string(),model,turns],
        )? == 1, "Current Claude topic binding unavailable");
        Ok(())
    }

    pub(crate) fn end_claude_model_activation(&self, session: i64, keep: bool) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let Some(active) = activation_on(&tx, session)? else {
            return Ok(false);
        };
        if active.remaining == 0 && !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM turns WHERE session_id=?1 AND model_activation=?2 AND status='running')",
            params![session,active.id], |r| r.get::<_,bool>(0),
        )? {
            return Ok(false);
        }
        if keep {
            tx.execute(
                "UPDATE sessions SET selection_harness='claude',selection_model=?2,
                selection_effort=CASE WHEN selection_harness='claude' THEN selection_effort END
                WHERE id=?1",
                params![session, active.model],
            )?;
        }
        tx.execute(
            "DELETE FROM claude_model_activations WHERE id=?1",
            [&active.id],
        )?;
        tx.commit()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporary_model_counts_exposure_and_preserves_later_choices() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults).unwrap();
        let start = |store: &Store| {
            store
                .record_turn_started(
                    session.id,
                    &TurnRequest {
                        session_key: key,
                        from_user_id: 100,
                        prompt: "Fixture turn".into(),
                        runtime_instructions: None,
                        attachments: vec![],
                        review_mode: None,
                        override_search_mode: None,
                    },
                )
                .unwrap()
        };
        let activation = |store: &Store| {
            store
                .claude_model_launch(session.id)
                .unwrap()
                .activation
                .unwrap()
        };
        let launch = |store: &Store| store.claude_model_launch(session.id).unwrap();
        let reserve = |store: &Store, local, expected: &ModelLaunch, charge| {
            reserve_on(
                &store.conn.lock().unwrap(),
                session.id,
                local,
                expected,
                charge,
            )
            .unwrap()
        };
        store
            .set_harness_selection(key, "claude", Some("opus"), Some("medium"))
            .unwrap();
        store
            .activate_claude_model(session.id, "claude-fable-5-2", 2)
            .unwrap();
        let active = launch(&store);
        let first = start(&store);
        store
            .set_harness_selection(key, "claude", None, Some("high"))
            .unwrap();
        assert!(!reserve(&store, first, &active, true));
        store
            .set_harness_selection(key, "claude", None, Some("medium"))
            .unwrap();
        assert!(reserve(&store, first, &active, false));
        assert_eq!(activation(&store).remaining, 2);
        assert!(reserve(&store, first, &active, true));
        assert!(!reserve(&store, first, &active, true));
        assert_eq!(activation(&store).remaining, 1);
        refund_on(&store.conn.lock().unwrap(), first).unwrap();
        refund_on(&store.conn.lock().unwrap(), first).unwrap();
        assert_eq!(activation(&store).remaining, 2);
        assert!(reserve(&store, first, &active, true));

        drop(store);
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let last = start(&store);
        assert!(reserve(&store, last, &launch(&store), true));
        assert_eq!(activation(&store).remaining, 0);
        assert_eq!(
            store.harness_selection(key, "claude").unwrap(),
            (Some("opus".into()), Some("medium".into()))
        );
        assert!(store.end_claude_model_activation(session.id, true).unwrap());
        assert_eq!(
            store.harness_selection(key, "claude").unwrap(),
            (Some("claude-fable-5-2".into()), Some("medium".into()))
        );

        store
            .set_harness_selection(key, "claude", Some("sonnet"), None)
            .unwrap();
        store
            .activate_claude_model(session.id, "claude-fable-5-2", 3)
            .unwrap();
        store
            .set_harness_selection(key, "claude", None, Some("high"))
            .unwrap();
        assert!(
            store
                .end_claude_model_activation(session.id, false)
                .unwrap()
        );
        assert_eq!(
            store.harness_selection(key, "claude").unwrap(),
            (Some("sonnet".into()), Some("high".into()))
        );
        store
            .activate_claude_model(session.id, "claude-fable-5-2", 4)
            .unwrap();
        let old = launch(&store);
        store
            .set_harness_selection(key, "claude", Some("opus"), None)
            .unwrap();
        assert!(launch(&store).activation.is_none());
        assert!(!reserve(&store, last, &old, true));
        refund_on(&store.conn.lock().unwrap(), last).unwrap();
        assert_eq!(
            store.harness_selection(key, "claude").unwrap(),
            (Some("opus".into()), Some("high".into()))
        );
    }
}
