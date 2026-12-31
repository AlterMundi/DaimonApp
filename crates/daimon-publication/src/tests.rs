//! The shared publication on a bare journal (no engine): the Matrix
//! verifier's fixture, commit before signature, repetition, conflicts, the
//! admission fence, confirmation and bounded retirement. The old engine's
//! store tests (`src/store/matrix/publication.rs`) run the same code through
//! its sessions; the entry's journey runs it through its owner socket.

use super::*;
use std::os::unix::fs::PermissionsExt as _;

fn ok<T, E: std::fmt::Debug>(r: Result<T, E>) -> T {
    r.unwrap_or_else(|e| panic!("{e:?}"))
}

const NOT_AFTER: i64 = 4_102_444_800_000;

fn fixture() -> Value {
    ok(serde_json::from_str(include_str!(
        "../../../tests/fixtures/matrix-publication-v1.json"
    )))
}

struct Rig {
    _dir: tempfile::TempDir,
    conn: Connection,
    cfg: PublicationConfig,
}

fn rig() -> Rig {
    let dir = ok(tempfile::tempdir());
    let key = dir.path().join("publication.key");
    ok(std::fs::write(&key, [b'p'; 32]));
    ok(std::fs::set_permissions(
        &key,
        std::fs::Permissions::from_mode(0o600),
    ));
    let mut conn = ok(Connection::open(dir.path().join("publications.sqlite")));
    assert_eq!(ok(init_standalone(&mut conn, "-1001:8")), 1);
    // Twice: an upgrade of an existing journal changes nothing.
    assert_eq!(ok(init_standalone(&mut conn, "-1001:8")), 1);
    Rig {
        cfg: PublicationConfig {
            surface_ref: "fixture:general-conversation".into(),
            audience: vec!["human:local:00000000-0000-4000-8000-000000000100".into()],
            signing_key_file: key,
        },
        conn,
        _dir: dir,
    }
}

fn request(cfg: &PublicationConfig, index: u32, count: u32) -> PublicationRequest {
    let binding = "a".repeat(64);
    PublicationRequest {
        schema: "dm.visibility.publication/v1".into(),
        publication_id: Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!("dm:visibility:{binding}:{NOT_AFTER}:{index}").as_bytes(),
        )
        .to_string(),
        binding_sha256: binding,
        not_after_ms: NOT_AFTER,
        surface_ref: cfg.surface_ref.clone(),
        audience: cfg.audience.clone(),
        part_index: index,
        part_count: count,
        text: format!("Exact part {index} 😀\n<not human speech>"),
    }
}

fn owner(binding: &str) -> Owner {
    Owner {
        human: 100,
        session: 1,
        binding: binding.into(),
    }
}

impl Rig {
    /// A commit as the entry asks it: its admission asks the hold.
    fn commit(&mut self, r: &PublicationRequest, at: i64) -> Result<Value> {
        commit(
            &mut self.conn,
            &self.cfg,
            r,
            Some(at),
            None,
            |_| Ok(owner("b1")),
            |tx| hold::admits(tx, 1, false),
        )
    }
    /// A commit as a writer of an earlier release asks it: the same shared
    /// commit with an admission that knows nothing of the hold.
    fn commit_unaware(&mut self, r: &PublicationRequest, at: i64) -> Result<Value> {
        commit(
            &mut self.conn,
            &self.cfg,
            r,
            Some(at),
            None,
            |_| Ok(owner("b1")),
            |_| Ok(()),
        )
    }
    fn rows(&self) -> i64 {
        ok(self.conn.query_row(
            "SELECT count(*) FROM conversation_matrix_publications",
            [],
            |r| r.get(0),
        ))
    }
}

#[test]
fn receipt_bytes_match_the_native_matrix_verifier_fixture() {
    let x = rig();
    let v = fixture();
    let r: PublicationRequest = ok(serde_json::from_value(v["request"].clone()));
    ok(r.validate(&x.cfg));
    assert_eq!(
        publication_digest(&v["request"]),
        v["receipt"]["request_sha256"]
    );
    let mut body = v["receipt"].clone();
    if let Some(map) = body.as_object_mut() {
        map.remove("signature");
    }
    assert_eq!(signed(&body, &ok(x.cfg.signer())), v["receipt"]);
    assert_eq!(ok(x.cfg.descriptor()), v["policy"]["publication"]);
}

#[test]
fn a_part_is_committed_before_it_is_signed_and_a_repeat_returns_the_same_receipt() {
    let mut x = rig();
    let r = request(&x.cfg, 0, 1);
    let receipt = ok(x.commit(&r, 1_000));
    assert_eq!(receipt["durable"], true);
    assert_eq!(receipt["sequence"], 1);
    assert_eq!(
        receipt["request_sha256"],
        publication_digest(&ok(serde_json::to_value(&r)))
    );
    let mut body = receipt.clone();
    let signature = body
        .as_object_mut()
        .and_then(|m| m.remove("signature"))
        .unwrap_or_default();
    ok(ring::signature::UnparsedPublicKey::new(
        &ring::signature::ED25519,
        ok(x.cfg.signer()).public_key().as_ref(),
    )
    .verify(
        canonical(&body).as_bytes(),
        &ok(URL_SAFE_NO_PAD.decode(signature.as_str().unwrap_or_default())),
    ));
    assert_eq!(ok(x.commit(&r, 2_000)), receipt);
    assert_eq!(ok(receipt_of(&x.conn, &x.cfg, &r.publication_id)), receipt);
    assert_eq!(x.rows(), 1);
    // The readable record and its page, current while the binding is.
    let found = ok(source(&x.conn, 100, 1, "b1", &r.publication_id)).unwrap_or_default();
    assert_eq!(
        (found["text"].as_str(), found["current"].as_bool()),
        (Some(r.text.as_str()), Some(true))
    );
    assert_eq!(found["observed_at"], "1970-01-01T00:00:01+00:00");
    let stale = ok(source(&x.conn, 100, 1, "b2", &r.publication_id)).unwrap_or_default();
    assert_eq!(stale["current"], false);
    let page = ok(page(&x.conn, 100, 1, 0, |id| {
        source(
            &x.conn,
            100,
            1,
            "b1",
            id.trim_start_matches("matrix-publication:"),
        )
    }));
    assert_eq!(page["items"][0]["preview"], r.text);
    assert_eq!(page["items"][0].get("text"), None);
}

fn receipt_of(conn: &Connection, cfg: &PublicationConfig, id: &str) -> Result<Value> {
    receipt(conn, 100, 1, cfg, id)
}

#[test]
fn conflicts_foreign_owners_paused_admission_and_expired_parts_refuse_without_a_row() {
    let mut x = rig();
    let r = request(&x.cfg, 0, 1);
    ok(x.commit(&r, 1_000));
    let mut changed = r.clone();
    changed.text = "Other words".into();
    assert!(x.commit(&changed, 1_000).is_err());
    let other_binding = commit(
        &mut x.conn,
        &x.cfg,
        &r,
        Some(1_000),
        None,
        |_| Ok(owner("b2")),
        |_| Ok(()),
    );
    assert!(other_binding.is_err());
    assert!(receipt(&x.conn, 200, 1, &x.cfg, &r.publication_id).is_err());
    let fresh = request(&x.cfg, 1, 2);
    let paused = commit(
        &mut x.conn,
        &x.cfg,
        &fresh,
        Some(1_000),
        None,
        |_| Ok(owner("b1")),
        |_| bail!("Publication admission is paused for this conversation"),
    );
    assert!(paused.is_err_and(|e| e.to_string().contains("paused")));
    assert!(x.commit(&fresh, NOT_AFTER).is_err());
    let mut foreign = request(&x.cfg, 0, 1);
    foreign.audience = vec!["human:local:someone-else".into()];
    assert!(x.commit(&foreign, 1_000).is_err());
    assert_eq!(x.rows(), 1);
}

#[test]
fn confirmed_copies_retire_after_a_day_and_never_come_back() {
    let mut x = rig();
    let r = request(&x.cfg, 0, 1);
    let receipt = ok(x.commit(&r, 1_000));
    let sha = receipt["request_sha256"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(confirm(&x.conn, 100, 1, &x.cfg, &r.publication_id, &"0".repeat(64)).is_err());
    let acked = ok(confirm(&x.conn, 100, 1, &x.cfg, &r.publication_id, &sha));
    assert_eq!(acked["publication_acknowledged"], true);
    // Repeating the acknowledgment changes nothing.
    ok(confirm(&x.conn, 100, 1, &x.cfg, &r.publication_id, &sha));
    // What a view is still owed is kept, however old.
    let owed = "INSERT INTO conversation_matrix_publication_owed
         SELECT sequence FROM conversation_matrix_publications";
    ok(x.conn.execute(owed, []));
    let tx = ok(x.conn.transaction());
    let late = Some(NOT_AFTER + RETAIN_MS + 1);
    assert_eq!(ok(retire(&tx, 100, 1, late))["retired"], 0);
    ok(tx.commit());
    ok(x.conn
        .execute("DELETE FROM conversation_matrix_publication_owed", []));
    // Not yet a day after the native deadline: kept.
    let tx = ok(x.conn.transaction());
    assert_eq!(ok(retire(&tx, 100, 1, Some(NOT_AFTER)))["retired"], 0);
    ok(tx.commit());
    let tx = ok(x.conn.transaction());
    assert_eq!(
        ok(retire(&tx, 100, 1, Some(NOT_AFTER + RETAIN_MS + 1)))["retired"],
        1
    );
    ok(tx.commit());
    assert_eq!(x.rows(), 0);
    // A clock rolled back cannot publish the retired request again.
    assert!(
        x.commit(&r, 1_000)
            .is_err_and(|e| e.to_string().contains("retired deadline"))
    );
}

#[test]
fn an_unacknowledged_multipart_group_is_completed_with_its_missing_part_only() {
    let mut x = rig();
    let first = request(&x.cfg, 0, 2);
    let second = request(&x.cfg, 1, 2);
    ok(x.commit(&first, 1_000));
    let completion = PublicationCompletion {
        schema: "dm.visibility.publication-completion/v1".into(),
        recovery_id: Uuid::new_v5(&Uuid::NAMESPACE_URL, b"fixture-recovery").to_string(),
        issued_at_ms: NOT_AFTER,
        expires_at_ms: NOT_AFTER + 60_000,
        request: second.clone(),
    };
    let done = ok(commit(
        &mut x.conn,
        &x.cfg,
        &second,
        Some(NOT_AFTER + 1),
        Some(&completion),
        |_| Ok(owner("b1")),
        |_| Ok(()),
    ));
    assert_eq!(done["publication_id"], second.publication_id);
    // A fresh part after the deadline is refused; the group is whole.
    assert!(x.commit(&request(&x.cfg, 0, 3), NOT_AFTER + 1).is_err());
    assert_eq!(x.rows(), 2);
}

#[test]
fn unsafe_custody_and_malformed_parts_refuse() {
    let x = rig();
    ok(std::fs::set_permissions(
        &x.cfg.signing_key_file,
        std::fs::Permissions::from_mode(0o644),
    ));
    assert!(x.cfg.signer().is_err());
    let mut r = request(&x.cfg, 0, 1);
    r.publication_id = Uuid::new_v5(&Uuid::NAMESPACE_URL, b"other").to_string();
    assert!(r.validate(&x.cfg).is_err());
    assert!(serde_json::from_str::<PublicationRequest>(r#"{"schema":"x","extra":1}"#).is_err());
}

#[test]
fn the_owner_commands_parse_as_the_gateway_control_socket_spells_them() {
    assert!(matches!(ok(Command::parse("status")), Command::Status));
    assert!(matches!(
        ok(Command::parse("completion-status")),
        Command::CompletionStatus
    ));
    assert!(matches!(ok(Command::parse("list 7")), Command::List(7)));
    assert!(matches!(
        ok(Command::parse(&format!("confirm {} {}", "u", "h"))),
        Command::Confirm { .. }
    ));
    assert!(Command::parse("confirm only-one").is_err());
    assert!(Command::parse("publish everything").is_err());
}

#[test]
fn times_read_as_chrono_writes_them() {
    assert_eq!(rfc3339(0).as_deref(), Some("1970-01-01T00:00:00+00:00"));
    assert_eq!(
        rfc3339(1_796_378_400_120).as_deref(),
        Some("2026-12-04T10:00:00.120+00:00")
    );
    assert_eq!(rfc3339(-1), None);
}

/// The durable publication hold (#1829 rollback): closed refuses every new
/// part, drain admits only a completion, repeats and receipts are served,
/// it survives reopening the journal, and only its own cutover lifts it.
#[test]
fn a_publication_hold_closes_and_drains_admission_and_only_its_cutover_lifts_it() {
    let mut x = rig();
    let first = request(&x.cfg, 0, 2);
    let second = request(&x.cfg, 1, 2);
    let receipt = ok(x.commit(&first, 1_000));
    let placed = ok(hold::acquire(
        &mut x.conn,
        1,
        "cutover-1829:r",
        "operator:test",
        5,
    ));
    assert_eq!(
        (placed["changed"].as_bool(), placed["hold"]["mode"].as_str()),
        (Some(true), Some("closed"))
    );
    assert_eq!(placed["hold"]["actor"], "operator:test");
    // Idempotent, keeping the first attribution; another cutover is refused.
    let again = ok(hold::acquire(
        &mut x.conn,
        1,
        "cutover-1829:r",
        "someone",
        9,
    ));
    assert_eq!(
        (again["changed"].as_bool(), &again["hold"]),
        (Some(false), &placed["hold"])
    );
    assert!(hold::acquire(&mut x.conn, 1, "cutover-1829:other", "operator:test", 9).is_err());
    let mut fresh = request(&x.cfg, 0, 1);
    fresh.binding_sha256 = "c".repeat(64);
    fresh.publication_id = Uuid::new_v5(
        &Uuid::NAMESPACE_URL,
        format!("dm:visibility:{}:{NOT_AFTER}:0", fresh.binding_sha256).as_bytes(),
    )
    .to_string();
    let e = x.commit(&fresh, 1_000).unwrap_err().to_string();
    assert!(e.contains("paused") && e.contains("cutover-1829:r"), "{e}");
    // Expired and unused: refused by the hold before the deadline is read.
    let e = x.commit(&fresh, NOT_AFTER + 1).unwrap_err().to_string();
    assert!(e.contains("paused"), "{e}");
    assert_eq!(ok(x.commit(&first, 1_000)), receipt, "a repeat is served");
    assert_eq!(
        ok(receipt_of(&x.conn, &x.cfg, &first.publication_id)),
        receipt
    );
    let completion = PublicationCompletion {
        schema: "dm.visibility.publication-completion/v1".into(),
        recovery_id: Uuid::new_v5(&Uuid::NAMESPACE_URL, b"fixture-recovery").to_string(),
        issued_at_ms: NOT_AFTER,
        expires_at_ms: NOT_AFTER + 60_000,
        request: second.clone(),
    };
    let complete = |x: &mut Rig| {
        commit(
            &mut x.conn,
            &x.cfg,
            &second,
            Some(NOT_AFTER + 1),
            Some(&completion),
            |_| Ok(owner("b1")),
            |tx| hold::admits(tx, 1, true),
        )
    };
    assert!(complete(&mut x).is_err(), "closed refuses a completion too");
    assert_eq!(x.rows(), 1);
    // Survives reopening the journal (a restart of its host).
    let path = ok(x.conn.path().map(PathBuf::from).ok_or("path"));
    x.conn = ok(Connection::open(&path));
    assert_eq!(ok(init_standalone(&mut x.conn, "-1001:8")), 1);
    assert_eq!(ok(hold::read(&x.conn, 1)), Some(placed["hold"].clone()));
    assert!(hold::set_mode(&mut x.conn, 1, "cutover-1829:other", true, 10).is_err());
    let drained = ok(hold::set_mode(&mut x.conn, 1, "cutover-1829:r", true, 10));
    assert_eq!(drained["hold"]["mode"], "drain");
    assert!(
        x.commit(&fresh, 1_000)
            .unwrap_err()
            .to_string()
            .contains("only completions")
    );
    assert_eq!(
        ok(complete(&mut x))["publication_id"],
        second.publication_id
    );
    ok(hold::set_mode(&mut x.conn, 1, "cutover-1829:r", false, 11));
    assert!(x.commit(&fresh, 1_000).is_err());
    let e = hold::release(&mut x.conn, 1, "cutover-1829:other").unwrap_err();
    assert!(e.to_string().contains("another operation"), "{e}");
    assert!(ok(hold::read(&x.conn, 1)).is_some());
    let lifted = ok(hold::release(&mut x.conn, 1, "cutover-1829:r"));
    assert_eq!(
        (lifted["changed"].as_bool(), lifted["hold"].is_null()),
        (Some(true), true)
    );
    assert_eq!(
        ok(hold::release(&mut x.conn, 1, "cutover-1829:r"))["changed"],
        false
    );
    ok(x.commit(&fresh, 1_000));
    assert_eq!(x.rows(), 3);
}

fn fresh_part(cfg: &PublicationConfig, tag: &str) -> PublicationRequest {
    let mut fresh = request(cfg, 0, 1);
    fresh.binding_sha256 = publication_digest(&json!(tag));
    fresh.publication_id = Uuid::new_v5(
        &Uuid::NAMESPACE_URL,
        format!("dm:visibility:{}:{NOT_AFTER}:0", fresh.binding_sha256).as_bytes(),
    )
    .to_string();
    fresh
}

/// `SabioAstra`'s review of #1862: a writer of an earlier release (147b6866)
/// knows nothing of the hold and committed a fresh part on a `closed`
/// journal. The journal now refuses that insert itself, for any writer,
/// and adds no row: through the shared commit with an unaware admission,
/// and through a bare INSERT as that release writes it. `drain` still lets a
/// completion through; after the hold is released at rest, the unaware
/// writer commits again (an ordinary downgrade works). Before the guard,
/// both unaware writes added a row.
#[test]
fn a_writer_that_ignores_the_hold_cannot_insert_while_it_is_held() {
    let mut x = rig();
    let first = request(&x.cfg, 0, 2);
    let second = request(&x.cfg, 1, 2);
    let receipt = ok(x.commit_unaware(&first, 1_000));
    ok(hold::acquire(
        &mut x.conn,
        1,
        "cutover-1829:d",
        "operator:test",
        5,
    ));
    let fresh = fresh_part(&x.cfg, "unaware");
    let e = x.commit_unaware(&fresh, 1_000).unwrap_err().to_string();
    assert!(e.contains("a publication hold holds it"), "{e}");
    let bare = |conn: &Connection, id: &str, completion: Option<&str>| {
        conn.execute(
            "INSERT INTO conversation_matrix_publications(publication_id,human_id,entry_session,binding,resource,receipt_key,request,request_sha256,committed_at_ms,not_after_ms,completion_json)
             VALUES(?1,100,1,'b1','r','k','{}','s',1,?2,?3)",
            params![id, NOT_AFTER, completion],
        )
    };
    assert!(bare(&x.conn, "bare-fresh", None).is_err());
    assert_eq!(x.rows(), 1, "nothing was added");
    assert_eq!(
        ok(x.commit_unaware(&first, 1_000)),
        receipt,
        "a repeat is served"
    );
    // Drain: an unaware fresh insert is still refused; a completion is not.
    ok(hold::set_mode(&mut x.conn, 1, "cutover-1829:d", true, 6));
    assert!(x.commit_unaware(&fresh, 1_000).is_err());
    assert!(bare(&x.conn, "bare-fresh", None).is_err());
    let completion = PublicationCompletion {
        schema: "dm.visibility.publication-completion/v1".into(),
        recovery_id: Uuid::new_v5(&Uuid::NAMESPACE_URL, b"fixture-recovery").to_string(),
        issued_at_ms: NOT_AFTER,
        expires_at_ms: NOT_AFTER + 60_000,
        request: second.clone(),
    };
    ok(commit(
        &mut x.conn,
        &x.cfg,
        &second,
        Some(NOT_AFTER + 1),
        Some(&completion),
        |_| Ok(owner("b1")),
        |_| Ok(()),
    ));
    assert_eq!(x.rows(), 2);
    ok(hold::release(&mut x.conn, 1, "cutover-1829:d"));
    ok(x.commit_unaware(&fresh, 1_000));
    assert_eq!(x.rows(), 3);
}

/// The old engine's store gets neither the hold table nor its guard: an
/// earlier release's continuity exporter refuses a table it does not know
/// (review of #1862). Only a standalone journal has them.
#[test]
fn only_a_standalone_journal_carries_the_hold() {
    let objects = |conn: &Connection| -> Vec<String> {
        let mut q = ok(conn.prepare(
            "SELECT name FROM sqlite_master WHERE name LIKE 'conversation_matrix_publication_hold%' ORDER BY name",
        ));
        ok(q.query_map([], |r| r.get(0)).and_then(Iterator::collect))
    };
    let mut store = ok(Connection::open_in_memory());
    ok(store.execute_batch(
        "CREATE TABLE sessions(id INTEGER PRIMARY KEY); INSERT INTO sessions VALUES(1);",
    ));
    ok(init(&mut store));
    assert!(objects(&store).is_empty(), "{:?}", objects(&store));
    let x = rig();
    assert_eq!(
        objects(&x.conn),
        [
            "conversation_matrix_publication_hold_guard",
            "conversation_matrix_publication_holds"
        ]
    );
}
