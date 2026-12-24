//! Owner-local publication in the existing Conversation store, before native egress.
//! No inference, Matrix transmission, new listener or human-input fabrication.
//!
//! The request and completion checks, the signing custody, the retained
//! journal and its retention are `daimon-publication`, shared with the new
//! core's entry (#1829). This store names the conversation (its session row
//! and native binding) and pauses admission while a Stop fences it or a
//! maintenance writer holds it.
use super::*;
#[cfg(test)]
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
#[cfg(test)]
use daimon_publication::{MAX_BYTES, RETAIN_MS, publication_digest, retire_on, signed};
use daimon_publication::{Owner, canonical_uuid};
pub use daimon_publication::{PublicationCompletion, PublicationConfig, PublicationRequest};
#[cfg(test)]
use ring::signature::KeyPair;

impl Store {
    pub(in crate::store) fn init_matrix_publications(&self) -> Result<()> {
        let mut database = self.conn.lock().expect("store mutex poisoned");
        daimon_publication::init(&mut database)
    }
    pub(crate) fn matrix_publication_complete(
        &self,
        human: i64,
        entry: SessionKey,
        cfg: &PublicationConfig,
        completion: &PublicationCompletion,
    ) -> Result<Value> {
        self.matrix_publication_commit_with_clock(
            human,
            entry,
            cfg,
            &completion.request,
            None,
            Some(completion),
        )
    }
    #[cfg(test)]
    fn matrix_publication_complete_at(
        &self,
        human: i64,
        entry: SessionKey,
        cfg: &PublicationConfig,
        completion: &PublicationCompletion,
        at: i64,
    ) -> Result<Value> {
        self.matrix_publication_commit_with_clock(
            human,
            entry,
            cfg,
            &completion.request,
            Some(at),
            Some(completion),
        )
    }
    pub(crate) fn matrix_publication_commit(
        &self,
        human: i64,
        entry: SessionKey,
        cfg: &PublicationConfig,
        request: &PublicationRequest,
    ) -> Result<Value> {
        self.matrix_publication_commit_with_clock(human, entry, cfg, request, None, None)
    }
    #[cfg(test)]
    fn matrix_publication_commit_at(
        &self,
        human: i64,
        entry: SessionKey,
        cfg: &PublicationConfig,
        request: &PublicationRequest,
        at: i64,
    ) -> Result<Value> {
        self.matrix_publication_commit_with_clock(human, entry, cfg, request, Some(at), None)
    }
    fn matrix_publication_commit_with_clock(
        &self,
        human: i64,
        entry: SessionKey,
        cfg: &PublicationConfig,
        request: &PublicationRequest,
        clock: Option<i64>,
        completion: Option<&PublicationCompletion>,
    ) -> Result<Value> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        daimon_publication::commit(
            &mut conn,
            cfg,
            request,
            clock,
            completion,
            |tx| {
                let (session, _) = super::super::presentation::entry_on(tx, human, entry)?;
                let binding = super::super::presentation::entry_binding(tx, human, entry, session)?;
                Ok(Owner {
                    human,
                    session,
                    binding,
                })
            },
            |tx| {
                anyhow::ensure!(
                    !super::super::stopping::fenced_on(tx, entry)?
                        && !super::super::maintenance_writer_held_on(tx, entry)?,
                    "Publication admission is paused for this conversation"
                );
                Ok(())
            },
        )
    }

    /// Trusted host only, after native journal confirmation has itself committed.
    /// This acknowledges visibility proof retention, never recipient delivery.
    pub(crate) fn matrix_publication_confirm(
        &self,
        human: i64,
        entry: SessionKey,
        cfg: &PublicationConfig,
        id: &str,
        sha: &str,
    ) -> Result<Value> {
        anyhow::ensure!(
            canonical_uuid(id) && daimon_publication::hash(sha),
            "Exact publication identity/hash required"
        );
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, _) = super::super::presentation::entry_on(&conn, human, entry)?;
        daimon_publication::confirm(&conn, human, session, cfg, id, sha)
    }
    pub(crate) fn matrix_publication_retire(&self, human: i64, entry: SessionKey) -> Result<Value> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let (session, _) = super::super::presentation::entry_on(&tx, human, entry)?;
        let retired = daimon_publication::retire(&tx, human, session, None)?;
        tx.commit()?;
        Ok(retired)
    }
    pub(crate) fn matrix_publication_receipt(
        &self,
        human: i64,
        entry: SessionKey,
        cfg: &PublicationConfig,
        id: &str,
    ) -> Result<Value> {
        anyhow::ensure!(canonical_uuid(id), "Canonical publication UUID required");
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, _) = super::super::presentation::entry_on(&conn, human, entry)?;
        daimon_publication::receipt(&conn, human, session, cfg, id)
    }
    /// Whether this store committed that publication, or a part of that group.
    pub(crate) fn matrix_publication_held(
        &self,
        human: i64,
        entry: SessionKey,
        name: &str,
    ) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, _) = super::super::presentation::entry_on(&conn, human, entry)?;
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM conversation_matrix_publications
             WHERE human_id=?1 AND entry_session=?2
               AND (publication_id=?3 OR json_extract(request,'$.binding_sha256')=?3))",
            (human, session, name),
            |r| r.get(0),
        )?)
    }
    pub(crate) fn matrix_publications(
        &self,
        human: i64,
        entry: SessionKey,
        after: i64,
    ) -> Result<Value> {
        anyhow::ensure!(after >= 0, "Nonnegative publication cursor required");
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, _) = super::super::presentation::entry_on(&conn, human, entry)?;
        daimon_publication::page(&conn, human, session, after, |id| {
            super::super::presentation::source_on(&conn, human, entry, id)
        })
    }
}
pub(in crate::store) fn source_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    id: &str,
) -> Result<Option<Value>> {
    anyhow::ensure!(canonical_uuid(id), "Canonical publication UUID required");
    let (session, _) = super::super::presentation::entry_on(conn, human, entry)?;
    let binding = super::super::presentation::entry_binding(conn, human, entry, session)?;
    daimon_publication::source(conn, human, session, &binding, id)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    #[test]
    fn receipt_bytes_match_the_native_matrix_verifier_fixture() {
        let (_dir, _store, _entry, cfg, _) = setup();
        let v: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/matrix-publication-v1.json"
        ))
        .unwrap();
        let r: PublicationRequest = serde_json::from_value(v["request"].clone()).unwrap();
        r.validate(&cfg).unwrap();
        assert_eq!(
            publication_digest(&v["request"]),
            v["receipt"]["request_sha256"]
        );
        let mut body = v["receipt"].clone();
        body.as_object_mut().unwrap().remove("signature");
        assert_eq!(signed(&body, &cfg.signer().unwrap()), v["receipt"]);
        assert_eq!(cfg.descriptor().unwrap(), v["policy"]["publication"]);
    }
    fn setup() -> (
        tempfile::TempDir,
        Store,
        SessionKey,
        PublicationConfig,
        PublicationRequest,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("publication.key");
        std::fs::write(&key, [b'p'; 32]).unwrap();
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
        let store = Store::open(
            &dir.path().join("app.sqlite"),
            &[100, 200],
            &crate::store::tests::defaults(),
        )
        .unwrap();
        let entry = SessionKey::new(100, Some(1));
        store
            .ensure_session(entry, 100, &crate::store::tests::defaults())
            .unwrap();
        let cfg = PublicationConfig {
            surface_ref: "fixture:general-conversation".into(),
            audience: vec!["human:local:00000000-0000-4000-8000-000000000100".into()],
            signing_key_file: key,
        };
        let binding = "a".repeat(64);
        let request = PublicationRequest {
            schema: "dm.visibility.publication/v1".into(),
            publication_id: Uuid::new_v5(
                &Uuid::NAMESPACE_URL,
                format!("dm:visibility:{binding}:4102444800000:0").as_bytes(),
            )
            .to_string(),
            binding_sha256: binding,
            not_after_ms: 4102444800000,
            surface_ref: cfg.surface_ref.clone(),
            audience: cfg.audience.clone(),
            part_index: 0,
            part_count: 1,
            text: "Complete attributed projection 😀\n<not human speech>".into(),
        };
        (dir, store, entry, cfg, request)
    }
    fn multipart(r: &PublicationRequest, index: u32) -> PublicationRequest {
        let mut part = r.clone();
        part.part_count = 2;
        part.part_index = index;
        part.publication_id = Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!(
                "dm:visibility:{}:{}:{index}",
                part.binding_sha256, part.not_after_ms
            )
            .as_bytes(),
        )
        .to_string();
        part.text = format!("Exact original part {index}");
        part
    }
    fn completion(request: PublicationRequest) -> PublicationCompletion {
        PublicationCompletion {
            schema: "dm.visibility.publication-completion/v1".into(),
            recovery_id: Uuid::new_v5(&Uuid::NAMESPACE_URL, b"fixture-publication-completion")
                .to_string(),
            issued_at_ms: request.not_after_ms,
            expires_at_ms: request.not_after_ms + 60000,
            request,
        }
    }
    /// The zero-write admission probe of the #1829 cutover: an expired,
    /// never-used request is refused before its deadline is read while the
    /// conversation is held, and reaches the deadline check otherwise.
    fn probe(
        store: &Store,
        entry: SessionKey,
        cfg: &PublicationConfig,
        r: &PublicationRequest,
    ) -> String {
        let error = store
            .matrix_publication_commit_at(100, entry, cfg, r, r.not_after_ms + 1)
            .unwrap_err()
            .to_string();
        let rows: i64 = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM conversation_matrix_publications",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 0, "the probe must never write");
        error
    }
    const PAUSED: &str = "Publication admission is paused for this conversation";
    const EXPIRED: &str = "Fresh publication deadline expired";
    #[test]
    fn maintenance_writer_hold_pauses_admission_until_its_own_cutover_releases_it() {
        let (_dir, store, entry, cfg, r) = setup();
        assert!(probe(&store, entry, &cfg, &r).contains(EXPIRED));
        store
            .maintenance_writer_hold_acquire(entry, "cutover-1829:t", "owner-socket:human:100", 1)
            .unwrap();
        assert!(probe(&store, entry, &cfg, &r).contains(PAUSED));
        // A mismatched id is refused and leaves the hold and the pause in place.
        let refused = store
            .maintenance_writer_hold_release(entry, "cutover-1829:other")
            .unwrap_err();
        assert!(refused.to_string().contains("belongs to another operation"));
        assert!(store.maintenance_writer_held(entry).unwrap());
        assert!(probe(&store, entry, &cfg, &r).contains(PAUSED));
        let released = store
            .maintenance_writer_hold_release(entry, "cutover-1829:t")
            .unwrap();
        assert_eq!(
            (released["changed"].clone(), released["hold"].clone()),
            (json!(true), Value::Null)
        );
        assert_eq!(
            store.bot_state_value("native_writer_hold:100:1").unwrap(),
            None
        );
        assert!(probe(&store, entry, &cfg, &r).contains(EXPIRED));
        // Idempotent: a repeated release after a lost reply succeeds unchanged.
        let again = store
            .maintenance_writer_hold_release(entry, "cutover-1829:t")
            .unwrap();
        assert_eq!(again["changed"], false);
    }
    #[test]
    fn maintenance_writer_hold_release_leaves_a_human_stop_in_place() {
        let (_dir, store, entry, cfg, r) = setup();
        let document = json!({"id":"stop-fixture","scope":"topic","targets":[{"key":{"chat_id":100,"thread_id":1}}]}).to_string();
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO stop_operations(id,human,nonce,phase,document) VALUES('stop-fixture',100,'n','stopped',?1)",
                [&document],
            )
            .unwrap();
        let before: (String, String) = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT phase,document FROM stop_operations WHERE id='stop-fixture'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            store.stop_holding(entry).unwrap().as_deref(),
            Some("stop-fixture")
        );
        store
            .maintenance_writer_hold_acquire(entry, "cutover-1829:t", "owner-socket:human:100", 1)
            .unwrap();
        store
            .maintenance_writer_hold_release(entry, "cutover-1829:t")
            .unwrap();
        assert!(!store.maintenance_writer_held(entry).unwrap());
        let after: (String, String) = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT phase,document FROM stop_operations WHERE id='stop-fixture'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(after, before);
        assert_eq!(
            store.stop_holding(entry).unwrap().as_deref(),
            Some("stop-fixture")
        );
        // The Stop alone still pauses publication after the hold is gone.
        assert!(probe(&store, entry, &cfg, &r).contains(PAUSED));
    }
    #[test]
    fn completion_adds_only_missing_original_part_and_preserves_lifetime() {
        let (_dir, store, entry, cfg, r) = setup();
        let first = multipart(&r, 0);
        let second = multipart(&r, 1);
        let initial = store
            .matrix_publication_commit_at(100, entry, &cfg, &first, r.not_after_ms - 1)
            .unwrap();
        assert!(
            store
                .matrix_publication_commit_at(100, entry, &cfg, &second, r.not_after_ms + 1)
                .is_err()
        );
        let request = completion(second.clone());
        let proof = store
            .matrix_publication_complete_at(100, entry, &cfg, &request, request.issued_at_ms + 1)
            .unwrap();
        assert_eq!(proof["publication_id"], second.publication_id);
        assert_eq!(proof["committed_at_ms"], request.issued_at_ms + 1);
        assert_eq!(
            proof["request_sha256"],
            publication_digest(&serde_json::to_value(&second).unwrap())
        );
        // A lost acknowledgment reads this same exact proof even after the finite window.
        assert_eq!(
            store
                .matrix_publication_complete_at(
                    100,
                    entry,
                    &cfg,
                    &request,
                    request.expires_at_ms + 1
                )
                .unwrap(),
            proof
        );
        assert_eq!(
            store
                .matrix_publication_receipt(100, entry, &cfg, &first.publication_id)
                .unwrap(),
            initial
        );
        let conn = store.conn.lock().unwrap();
        let rows: (i64, i64, String) = conn.query_row("SELECT count(*),min(not_after_ms),max(completion_json) FROM conversation_matrix_publications", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        assert_eq!(rows.0, 2);
        assert_eq!(rows.1, r.not_after_ms);
        let retained: Value = serde_json::from_str(&rows.2).unwrap();
        assert_eq!(retained["recovery_id"], request.recovery_id);
    }
    #[test]
    fn incomplete_group_remains_pinned_across_unrelated_retirement() {
        let (_dir, store, entry, cfg, r) = setup();
        let first = multipart(&r, 0);
        let second = multipart(&r, 1);
        store
            .matrix_publication_commit_at(100, entry, &cfg, &first, r.not_after_ms - 1)
            .unwrap();
        // An unrelated completed group can advance the global fence without
        // retiring this unacknowledged group's anchor or original request.
        {
            let conn = store.conn.lock().unwrap();
            conn.execute("DELETE FROM conversation_matrix_publication_retention", [])
                .unwrap();
            // The predecessor writer omits the added floor column. Its default
            // must preserve new protected groups through rollback and reopening.
            conn.execute("INSERT INTO conversation_matrix_publication_retention(human_id,entry_session,retired_deadline_ms) VALUES(100,1,?1)", [r.not_after_ms + 1000]).unwrap();
        }
        store.init_matrix_publications().unwrap();
        let request = completion(second);
        assert!(
            store
                .matrix_publication_complete_at(
                    100,
                    entry,
                    &cfg,
                    &request,
                    request.issued_at_ms + 1
                )
                .is_ok()
        );
    }
    #[test]
    fn completion_cannot_refresh_the_selected_control_for_remaining_parts() {
        let (_dir, store, entry, cfg, r) = setup();
        let mut first = multipart(&r, 0);
        let mut second = multipart(&r, 1);
        let mut third = multipart(&r, 2);
        for part in [&mut first, &mut second, &mut third] {
            part.part_count = 3;
        }
        store
            .matrix_publication_commit_at(100, entry, &cfg, &first, r.not_after_ms - 1)
            .unwrap();
        let request = completion(second);
        let at = request.issued_at_ms + 1;
        store
            .matrix_publication_complete_at(100, entry, &cfg, &request, at)
            .unwrap();
        let mut remaining = completion(third);
        remaining.issued_at_ms += 1;
        remaining.expires_at_ms += 1;
        assert!(
            store
                .matrix_publication_complete_at(100, entry, &cfg, &remaining, at + 1)
                .is_err()
        );
        remaining.issued_at_ms -= 1;
        remaining.expires_at_ms -= 1;
        assert!(
            store
                .matrix_publication_complete_at(100, entry, &cfg, &remaining, at + 1)
                .is_ok()
        );
    }

    #[test]
    fn retired_acknowledged_prefix_cannot_be_recreated_from_unacknowledged_suffix() {
        let (_dir, store, entry, cfg, r) = setup();
        let first = multipart(&r, 0);
        let second = multipart(&r, 1);
        let receipt = store
            .matrix_publication_commit_at(100, entry, &cfg, &first, r.not_after_ms - 1)
            .unwrap();
        store
            .matrix_publication_commit_at(100, entry, &cfg, &second, r.not_after_ms - 1)
            .unwrap();
        store
            .matrix_publication_confirm(
                100,
                entry,
                &cfg,
                &first.publication_id,
                receipt["request_sha256"].as_str().unwrap(),
            )
            .unwrap();
        let at = r.not_after_ms + RETAIN_MS + 1;
        {
            let conn = store.conn.lock().unwrap();
            assert_eq!(retire_on(&conn, 100, 1, at).unwrap(), 1);
        }
        assert!(
            store
                .matrix_publication_receipt(100, entry, &cfg, &first.publication_id)
                .is_err()
        );
        let mut request = completion(first);
        request.issued_at_ms = at;
        request.expires_at_ms = at + 60000;
        assert!(
            store
                .matrix_publication_complete_at(100, entry, &cfg, &request, at + 1)
                .is_err()
        );
    }
    #[test]
    fn upgrade_keeps_legacy_deleted_prefix_behind_its_original_retirement_floor() {
        let (dir, store, entry, cfg, r) = setup();
        let first = multipart(&r, 0);
        let second = multipart(&r, 1);
        store
            .matrix_publication_commit_at(100, entry, &cfg, &second, r.not_after_ms - 1)
            .unwrap();
        // A predecessor could leave only an unacknowledged suffix after partial
        // ACK retirement, without the new surviving group fence.
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE conversation_matrix_publication_retention SET retired_deadline_ms=?1",
                [r.not_after_ms],
            )
            .unwrap();
            conn.execute_batch("DROP TRIGGER conversation_matrix_group_ack; ALTER TABLE conversation_matrix_publications DROP COLUMN group_ack_ms;
                ALTER TABLE conversation_matrix_publication_retention DROP COLUMN completion_floor_ms;").unwrap();
        }
        drop(store);
        let store = Store::open(
            &dir.path().join("app.sqlite"),
            &[100, 200],
            &crate::store::tests::defaults(),
        )
        .unwrap();
        let mut request = completion(first);
        request.issued_at_ms += RETAIN_MS + 1;
        request.expires_at_ms = request.issued_at_ms + 60000;
        assert!(
            store
                .matrix_publication_complete_at(
                    100,
                    entry,
                    &cfg,
                    &request,
                    request.issued_at_ms + 1
                )
                .is_err()
        );
    }

    #[test]
    fn interrupted_ack_migration_rolls_back_and_retries_the_complete_protection() {
        let (dir, store, entry, cfg, r) = setup();
        let first = multipart(&r, 0);
        let second = multipart(&r, 1);
        let receipt = store
            .matrix_publication_commit_at(100, entry, &cfg, &first, r.not_after_ms - 1)
            .unwrap();
        store
            .matrix_publication_commit_at(100, entry, &cfg, &second, r.not_after_ms - 1)
            .unwrap();
        store
            .matrix_publication_confirm(
                100,
                entry,
                &cfg,
                &first.publication_id,
                receipt["request_sha256"].as_str().unwrap(),
            )
            .unwrap();
        store.conn.lock().unwrap().execute_batch("DROP TRIGGER conversation_matrix_group_ack; ALTER TABLE conversation_matrix_publications DROP COLUMN group_ack_ms;
            ALTER TABLE conversation_matrix_publication_retention DROP COLUMN completion_floor_ms;
            CREATE TRIGGER fixture_migration_failure BEFORE UPDATE ON conversation_matrix_publications
            BEGIN SELECT RAISE(ABORT,'fixture interrupted ACK backfill'); END;").unwrap();
        drop(store);
        let path = dir.path().join("app.sqlite");
        assert!(Store::open(&path, &[100, 200], &crate::store::tests::defaults()).is_err());
        let conn = Connection::open(&path).unwrap();
        let has_column: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('conversation_matrix_publications') WHERE name='group_ack_ms')", [], |r| r.get(0)).unwrap();
        assert!(
            !has_column,
            "Failed migration must not commit its schema marker before backfill"
        );
        conn.execute_batch("DROP TRIGGER fixture_migration_failure")
            .unwrap();
        drop(conn);
        let store = Store::open(&path, &[100, 200], &crate::store::tests::defaults()).unwrap();
        let at = r.not_after_ms + RETAIN_MS + 1;
        assert_eq!(
            retire_on(&store.conn.lock().unwrap(), 100, 1, at).unwrap(),
            1
        );
        let mut request = completion(first);
        request.issued_at_ms = at;
        request.expires_at_ms = at + 60000;
        assert!(
            store
                .matrix_publication_complete_at(100, entry, &cfg, &request, at + 1)
                .is_err()
        );
    }

    #[test]
    fn predecessor_ack_writer_cannot_bypass_group_fence_after_code_rollback() {
        let (_dir, store, entry, cfg, r) = setup();
        let first = multipart(&r, 0);
        let second = multipart(&r, 1);
        store
            .matrix_publication_commit_at(100, entry, &cfg, &first, r.not_after_ms - 1)
            .unwrap();
        store
            .matrix_publication_commit_at(100, entry, &cfg, &second, r.not_after_ms - 1)
            .unwrap();
        let at = r.not_after_ms + RETAIN_MS + 1;
        {
            let conn = store.conn.lock().unwrap();
            // Exact predecessor code changes only the acknowledged row. The
            // installed trigger must preserve its fence on the surviving suffix.
            conn.execute("UPDATE conversation_matrix_publications SET confirmed_at_ms=1 WHERE publication_id=?1", [&first.publication_id]).unwrap();
            assert_eq!(retire_on(&conn, 100, 1, at).unwrap(), 1);
        }
        let mut request = completion(first);
        request.issued_at_ms = at;
        request.expires_at_ms = at + 60000;
        assert!(
            store
                .matrix_publication_complete_at(100, entry, &cfg, &request, at + 1)
                .is_err()
        );
    }

    #[test]
    fn completion_cannot_create_a_fresh_or_retired_or_foreign_group() {
        let (_dir, store, entry, cfg, r) = setup();
        let first = multipart(&r, 0);
        let second = multipart(&r, 1);
        let mut request = completion(second.clone());
        let at = request.issued_at_ms + 1;
        assert!(
            store
                .matrix_publication_complete_at(100, entry, &cfg, &request, at)
                .is_err()
        );
        store
            .matrix_publication_commit_at(100, entry, &cfg, &first, r.not_after_ms - 1)
            .unwrap();
        assert!(
            store
                .matrix_publication_complete_at(200, entry, &cfg, &request, at)
                .is_err()
        );
        request.expires_at_ms += 1;
        assert!(
            store
                .matrix_publication_complete_at(100, entry, &cfg, &request, at)
                .is_err()
        );
        request.expires_at_ms -= 1;
        assert!(
            store
                .matrix_publication_complete_at(100, entry, &cfg, &request, request.expires_at_ms)
                .is_err()
        );
        // Any confirmed part proves this whole native obligation was completed;
        // a missing row can be retired, never permission to recreate it.
        store
            .matrix_publication_confirm(
                100,
                entry,
                &cfg,
                &first.publication_id,
                &publication_digest(&serde_json::to_value(&first).unwrap()),
            )
            .unwrap();
        assert!(
            store
                .matrix_publication_complete_at(100, entry, &cfg, &request, at)
                .is_err()
        );
    }

    #[test]
    fn commit_then_signature_reopens_and_repeated_commit_keeps_one_publication() {
        let (dir, store, entry, cfg, r) = setup();
        let receipt = store
            .matrix_publication_commit(100, entry, &cfg, &r)
            .unwrap();
        assert_eq!(receipt["durable"], true);
        let mut body = receipt.clone();
        let sig = body.as_object_mut().unwrap().remove("signature").unwrap();
        ring::signature::UnparsedPublicKey::new(
            &ring::signature::ED25519,
            cfg.signer().unwrap().public_key().as_ref(),
        )
        .verify(
            body.to_string().as_bytes(),
            &URL_SAFE_NO_PAD.decode(sig.as_str().unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(
            receipt["request_sha256"],
            publication_digest(&serde_json::to_value(&r).unwrap())
        );
        assert_eq!(
            store
                .matrix_publication_commit(100, entry, &cfg, &r)
                .unwrap(),
            receipt
        );
        drop(store);
        let reopened = Store::open(
            &dir.path().join("app.sqlite"),
            &[100, 200],
            &crate::store::tests::defaults(),
        )
        .unwrap();
        assert_eq!(
            reopened
                .matrix_publication_receipt(100, entry, &cfg, &r.publication_id)
                .unwrap(),
            receipt
        );
        let page = reopened.matrix_publications(100, entry, 0).unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert!(page["items"][0]["revision"].as_str().is_some());
        let feed = reopened
            .interaction_presentation_page_publications(
                100,
                entry,
                0,
                0,
                Some(0),
                Some(0),
                Some(0),
                Some(0),
                false,
            )
            .unwrap();
        assert_eq!(feed["items"][0]["kind"], "matrix_visibility");
        assert!(feed["items"][0]["observed_at"].as_str().is_some());
        assert_eq!(
            reopened
                .interaction_presentation_page_publications(
                    100,
                    entry,
                    0,
                    0,
                    Some(0),
                    Some(0),
                    Some(0),
                    Some(feed["cursor"]["publications"].as_i64().unwrap()),
                    false
                )
                .unwrap()["items"],
            json!([])
        );

        let conn = reopened.conn.lock().unwrap();
        assert_eq!(
            source_on(&conn, 100, entry, &r.publication_id)
                .unwrap()
                .unwrap()["text"],
            r.text
        );
        assert_eq!(
            conn.query_row("SELECT count(*) FROM turns", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    #[test]
    fn foreign_owner_scope_changed_content_and_binding_refuse_without_new_row() {
        let (_dir, store, entry, cfg, r) = setup();
        store
            .matrix_publication_commit(100, entry, &cfg, &r)
            .unwrap();
        assert!(store.matrix_publications(200, entry, 0).is_err());
        let mut wrong = r.clone();
        wrong.audience = vec!["fixture:other-human".into()];
        assert!(
            store
                .matrix_publication_commit(100, entry, &cfg, &wrong)
                .is_err()
        );
        wrong = r.clone();
        wrong.surface_ref = "fixture:other-conversation".into();
        assert!(
            store
                .matrix_publication_commit(100, entry, &cfg, &wrong)
                .is_err()
        );
        wrong = r.clone();
        wrong.text = "Different content under the same ID".into();
        assert!(
            store
                .matrix_publication_commit(100, entry, &cfg, &wrong)
                .is_err()
        );
        store.clear_session_conversation(entry).unwrap();
        assert!(
            store
                .matrix_publication_commit(100, entry, &cfg, &r)
                .is_err()
        );
        assert_eq!(
            store.matrix_publications(100, entry, 0).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    #[test]
    fn uncommitted_and_over_capacity_publications_never_receive_a_signature() {
        let (_dir, store, entry, cfg, r) = setup();
        assert!(
            store
                .matrix_publication_receipt(100, entry, &cfg, &r.publication_id)
                .is_err()
        );
        {
            let conn = store.conn.lock().unwrap();
            conn.execute_batch("CREATE TRIGGER fixture_no_commit BEFORE INSERT ON conversation_matrix_publications BEGIN SELECT RAISE(ABORT,'fixture storage refusal');END;").unwrap();
        }
        assert!(
            store
                .matrix_publication_commit(100, entry, &cfg, &r)
                .is_err()
        );
        assert_eq!(
            store.matrix_publications(100, entry, 0).unwrap()["items"],
            json!([])
        );
        {
            let conn = store.conn.lock().unwrap();
            conn.execute_batch("DROP TRIGGER fixture_no_commit")
                .unwrap();
            let session = super::super::super::presentation::entry_on(&conn, 100, entry)
                .unwrap()
                .0;
            conn.execute("INSERT INTO conversation_matrix_publications(publication_id,human_id,entry_session,binding,resource,receipt_key,request,request_sha256,committed_at_ms,not_after_ms)
             VALUES('fixture-capacity',100,?1,'','','',json_object('fixture',hex(zeroblob(?2/2))),'',1,1)",params![session,MAX_BYTES]).unwrap();
        }
        assert!(
            store
                .matrix_publication_commit(100, entry, &cfg, &r)
                .is_err()
        );
    }
    #[test]
    fn retirement_is_bounded_preserves_unknown_and_fences_expired_republication() {
        let (_dir, store, entry, cfg, template) = setup();
        let at = Utc::now().timestamp_millis();
        let deadline = at + 60_000;
        let mut originals = Vec::new();
        for i in 0..66 {
            let mut r = template.clone();
            r.binding_sha256 = format!("{:x}", Sha256::digest(format!("fixture:{i}")));
            r.not_after_ms = deadline;
            r.publication_id = Uuid::new_v5(
                &Uuid::NAMESPACE_URL,
                format!("dm:visibility:{}:{deadline}:0", r.binding_sha256).as_bytes(),
            )
            .to_string();
            let proof = store
                .matrix_publication_commit_at(100, entry, &cfg, &r, at)
                .unwrap();
            if i < 65 {
                assert!(
                    store
                        .matrix_publication_confirm(
                            100,
                            entry,
                            &cfg,
                            &r.publication_id,
                            &"0".repeat(64)
                        )
                        .is_err()
                );
                assert!(
                    store
                        .matrix_publication_confirm(
                            200,
                            entry,
                            &cfg,
                            &r.publication_id,
                            proof["request_sha256"].as_str().unwrap()
                        )
                        .is_err()
                );
                store
                    .matrix_publication_confirm(
                        100,
                        entry,
                        &cfg,
                        &r.publication_id,
                        proof["request_sha256"].as_str().unwrap(),
                    )
                    .unwrap();
            }
            originals.push(r);
        }
        let retire = |now| {
            let mut conn = store.conn.lock().unwrap();
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .unwrap();
            let (session, _) =
                super::super::super::presentation::entry_on(&tx, 100, entry).unwrap();
            let n = retire_on(&tx, 100, session, now).unwrap();
            tx.commit().unwrap();
            n
        };
        assert_eq!(retire(deadline + RETAIN_MS - 1), 0);
        assert_eq!(retire(deadline + RETAIN_MS), 64);
        assert_eq!(retire(deadline + RETAIN_MS), 1);
        assert_eq!(retire(deadline + RETAIN_MS), 0);
        assert!(
            store
                .matrix_publication_receipt(100, entry, &cfg, &originals[65].publication_id)
                .is_ok()
        );
        // A lost acknowledgment stays recoverable even after deadline/retention.
        assert!(
            store
                .matrix_publication_commit_at(
                    100,
                    entry,
                    &cfg,
                    &originals[65],
                    deadline + RETAIN_MS
                )
                .is_ok()
        );
        assert!(
            store
                .matrix_publication_commit_at(100, entry, &cfg, &originals[0], deadline + RETAIN_MS)
                .is_err()
        );
        // Even a wall-clock rollback cannot recreate a forgotten exact request.
        assert!(
            store
                .matrix_publication_commit_at(100, entry, &cfg, &originals[0], at)
                .is_err()
        );
        let mut changed = originals[0].clone();
        changed.not_after_ms += 1;
        assert!(
            store
                .matrix_publication_commit_at(100, entry, &cfg, &changed, at)
                .is_err()
        );
        changed.publication_id = Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!(
                "dm:visibility:{}:{}:0",
                changed.binding_sha256, changed.not_after_ms
            )
            .as_bytes(),
        )
        .to_string();
        let fresh = store
            .matrix_publication_commit_at(100, entry, &cfg, &changed, at)
            .unwrap();
        assert_eq!(fresh["sequence"], 67);
        let conn = store.conn.lock().unwrap();
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM conversation_matrix_publication_retention",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM conversation_matrix_publications",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            2
        );
    }

    #[test]
    fn unsafe_signing_custody_unknown_fields_and_malformed_part_refuse() {
        let (_dir, store, entry, cfg, r) = setup();
        let mut value = serde_json::to_value(&r).unwrap();
        value["arbitrary_command"] = json!("ignored?");
        assert!(serde_json::from_value::<PublicationRequest>(value).is_err());
        let mut wrong = r.clone();
        wrong.part_count = 0;
        assert!(
            store
                .matrix_publication_commit(100, entry, &cfg, &wrong)
                .is_err()
        );
        std::fs::set_permissions(
            &cfg.signing_key_file,
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert!(
            store
                .matrix_publication_commit(100, entry, &cfg, &r)
                .is_err()
        );
    }
}
