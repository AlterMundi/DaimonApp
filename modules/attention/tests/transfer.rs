//! Obligation transfer (#1823 P3, design §9.4, review #1857): an inventory
//! imported into the module record offline, verified exactly, and exported
//! back whole; bound to the conversation, the held producer, its
//! generation, binding, the owner revision and the configured sources.

#![allow(missing_docs)]

#[path = "../../../crates/daimon-core/tests/common/mod.rs"]
mod common;

use common::{Sim, c};
use daimon_attention::config::{BacklogLimits, BatchLimits, Projection};
use daimon_attention::driver::{self, DirPinner, MODULE, Pinner, StepError, Stepped};
use daimon_attention::source::Read;
use daimon_attention::state::Body;
use daimon_attention::transfer::{self, Binding};
use daimon_attention::{AttentionConfig, SourceConfig, SourceKind};
use daimon_core::ids::SessionId;
use daimon_core::model::{InterruptCause, TurnResult};
use serde_json::{Value, json};

struct Rig {
    s: Sim,
    sid: SessionId,
    dir: tempfile::TempDir,
    config: AttentionConfig,
    pinner: DirPinner,
}

fn source(dir: &tempfile::TempDir, pointer: &str, remind: Option<u64>) -> SourceConfig {
    SourceConfig {
        id: "incidents".into(),
        kind: SourceKind::ReportFile {
            path: dir.path().join("r.json"),
            pointers: vec![pointer.into()],
            projection: Projection::IncidentSet,
        },
        min_severity: None,
        remind_after_ms: remind,
        every_crossing: false,
        instructions_version: None,
        instructions_bytes: None,
    }
}

fn config_of(dir: &tempfile::TempDir, pointer: &str, remind: Option<u64>) -> AttentionConfig {
    let config = AttentionConfig {
        conversation: "t".into(),
        interval_ms: 1_000,
        stuck_after_ms: 60_000,
        max_wakes_per_hour: 12,
        batch: BatchLimits::default(),
        backlog: BacklogLimits::default(),
        provenance: Some("the test (original o1)".into()),
        transfer_required: true,
        sources: vec![source(dir, pointer, remind)],
    };
    config.validate().unwrap();
    config
}

fn rig_with(remind: Option<u64>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Sim::new();
    let sid = s.conversation("t", "alpha");
    s.advance(100_000_000);
    let config = config_of(&dir, "/incidents", remind);
    let pinner = DirPinner {
        staging: dir.path().join("staging"),
        store: dir.path().join("store"),
    };
    let r = Rig {
        s,
        sid,
        dir,
        config,
        pinner,
    };
    r.report(&[("x", "warning", "")]);
    r
}

fn rig() -> Rig {
    rig_with(None)
}

fn binding(rev: u64) -> Binding {
    Binding {
        producer: "old".into(),
        generation: 1,
        binding: "b".into(),
        owner_revision: rev,
    }
}

fn no_files(_: &str) -> Result<Vec<u8>, String> {
    Err("no files".into())
}

impl Rig {
    /// Writes the report: incidents `(id, severity, detail)`.
    fn report(&self, incidents: &[(&str, &str, &str)]) {
        let list: Vec<_> = incidents
            .iter()
            .map(|(id, sev, detail)| {
                json!({"producer_id": "p", "incident_id": id, "severity": sev,
                       "processing_state": "open", "summary": format!("{id} is {sev}"),
                       "detail": detail})
            })
            .collect();
        std::fs::write(
            self.dir.path().join("r.json"),
            json!({ "incidents": list }).to_string(),
        )
        .unwrap();
    }

    /// The significant revision of item `x` as the report says now.
    fn revision(&self) -> String {
        let mut sources = driver::sources(&self.config);
        let Read::Items { items, .. } = sources[0].poll(self.s.now).read else {
            panic!("unread");
        };
        items[0].revision()
    }

    /// An inventory with item `x` open at `severity`, last offered at the
    /// report's current revision.
    fn inventory(&self, over: &[(&str, Value)]) -> Value {
        let mut inv = json!({"schema": transfer::SCHEMA, "conversation": "t", "producer": "old",
            "generation": 1, "binding": "b", "next_seq": 50,
            "sources": {"incidents": {"items": [
                {"scope": "/incidents#-#p", "id": "x", "revision": self.revision(), "open": true,
                 "severity": "warning", "episode": 1, "transition": 1,
                 "opened_at": self.s.now - 3_600_000}]}},
            "unreconciled": [{"batch": "old1", "dedup": "heartbeat:old1", "members": ["k1"],
                "size": 1, "pins": [], "review": "unreviewed", "phase": "uncertain",
                "admitted_at": 1, "settled_at": 2}]});
        for (k, v) in over {
            inv[*k] = v.clone();
        }
        inv
    }

    fn import(
        &mut self,
        inv: &Value,
        rev: u64,
    ) -> Result<daimon_attention::state::Transfer, StepError> {
        let t = self.s.t();
        transfer::import(
            &mut self.s.core,
            t,
            &self.config,
            inv.to_string().as_bytes(),
            &binding(rev),
            &no_files,
            &self.pinner,
        )
    }

    fn verify(&mut self, inv: &Value, rev: u64) -> transfer::Verified {
        let t = self.s.t();
        transfer::verify(
            &mut self.s.core,
            t,
            &self.config,
            inv.to_string().as_bytes(),
            &binding(rev),
            &self.pinner,
        )
        .unwrap()
    }

    fn proven(&mut self, inv: &Value) {
        self.import(inv, 3).unwrap();
        assert!(self.verify(inv, 3).clean);
    }

    fn step(&mut self) -> Result<Stepped, StepError> {
        let obs: Vec<_> = driver::sources(&self.config)
            .iter_mut()
            .map(|r| r.poll(self.s.now))
            .collect();
        let snap = driver::snapshot(&self.s.core, &self.config, 3)?;
        let t = self.s.t();
        let r = driver::step(
            &mut self.s.core,
            t,
            &self.config,
            snap,
            &obs,
            Some(&self.pinner),
        );
        self.s.drain();
        r
    }

    fn body(&self) -> Body {
        serde_json::from_value(self.s.core.module_record(&c("t"), MODULE).unwrap().body).unwrap()
    }

    fn record(&self) -> daimon_core::model::ModuleRecord {
        self.s.core.module_record(&c("t"), MODULE).unwrap()
    }

    fn pause(&mut self) -> u64 {
        let t = self.s.t();
        driver::control(&mut self.s.core, t, &self.config, 3, true, None).unwrap()
    }

    fn give_back(&mut self, g: u64) -> u64 {
        let t = self.s.t();
        transfer::give_back(&mut self.s.core, t, &self.config, 3, g).unwrap()
    }

    fn export(&mut self, generation: u64) -> transfer::Exported {
        let t = self.s.t();
        transfer::export(
            &mut self.s.core,
            t,
            &self.config,
            3,
            "new",
            generation,
            "b",
            &self.pinner,
        )
        .unwrap()
    }

    fn interrupt(&mut self) {
        let sid = self.sid.clone();
        let (turn, _) = self.s.start(&sid);
        self.s.outcome(
            &sid,
            &turn,
            TurnResult::Interrupted {
                cause: InterruptCause::Requested,
                parts: Vec::new(),
            },
        );
    }
}

fn refused(r: Result<daimon_attention::state::Transfer, StepError>, needle: &str) {
    match r {
        Err(StepError::Refused(why)) => assert!(why.contains(needle), "{why}"),
        other => panic!("expected a refusal naming {needle:?}, got {other:?}"),
    }
}

// ---- review #1857 §1: a refused import changes nothing ----------------------

/// Her probe: imported and verified at owner revision 3, then the pointer
/// changed. The import under the changed configuration is refused, the
/// record is exactly as it was, and no receipt authorizes the changed feed.
#[test]
fn a_refused_import_under_a_changed_feed_changes_nothing() {
    let mut r = rig();
    let inv = r.inventory(&[]);
    r.proven(&inv);
    let before = r.record();
    let changed = config_of(&r.dir, "/new_feed", None);
    let t = r.s.t();
    let refusal = transfer::import(
        &mut r.s.core,
        t,
        &changed,
        inv.to_string().as_bytes(),
        &binding(3),
        &no_files,
        &r.pinner,
    );
    assert!(refusal.is_err());
    assert_eq!(r.record(), before, "a refused import wrote");
    let receipt = transfer::receipt(&r.s.core, &changed).unwrap();
    assert!(
        !receipt.active(&changed.sources_digest()),
        "the receipt authorizes the changed feed"
    );
    // The changed configuration's driver refuses to write under it.
    r.config = changed;
    let t = r.s.t();
    driver::prepare(&mut r.s.core, t, &r.config, 3).unwrap();
    assert!(matches!(r.step(), Err(StepError::Refused(_))));
}

#[test]
fn an_inventory_names_every_configured_source_once() {
    let mut r = rig();
    refused(
        r.import(&r.inventory(&[("sources", json!({}))]), 3),
        "no baseline for source incidents",
    );
    let item = r.inventory(&[])["sources"]["incidents"]["items"][0].clone();
    refused(
        r.import(
            &r.inventory(&[(
                "sources",
                json!({"incidents": {"items": [item.clone(), item]}}),
            )]),
            3,
        ),
        "named twice",
    );
    assert!(r.s.core.module_record(&c("t"), MODULE).is_none());
}

/// Her probe: a 40,000-byte offer imported and verified cleanly and made a
/// 40,164-byte prompt against 16,384. Work outside the bounds is refused.
#[test]
fn work_outside_the_bounds_is_refused() {
    let mut r = rig();
    let big = json!([{"key": "attention:incidents:n7:x", "source": "incidents",
        "kind": "changed", "text": "y".repeat(40_000), "observed_at": 1}]);
    refused(r.import(&r.inventory(&[("offers", big)]), 3), "share");
    let behind = json!([{"key": "attention:incidents:n70:x", "source": "incidents",
        "kind": "changed", "text": "fits", "observed_at": 1}]);
    refused(r.import(&r.inventory(&[("offers", behind)]), 3), "behind");
    assert!(r.s.core.module_record(&c("t"), MODULE).is_none());
}

#[test]
fn verify_compares_every_field_and_the_sources() {
    let mut r = rig();
    let inv = r.inventory(&[]);
    r.import(&inv, 3).unwrap();
    assert!(!r.verify(&inv, 4).clean, "another owner revision");
    let other = r.inventory(&[("next_seq", json!(51))]);
    assert!(!r.verify(&other, 3).clean, "another document");
    // A record whose item differs from the inventory in any field (here
    // only its severity) is not verified.
    let mut body = r.body();
    for item in body
        .sources
        .get_mut("incidents")
        .unwrap()
        .items
        .values_mut()
    {
        item.severity = Some(daimon_attention::config::Severity::Critical);
    }
    let rec = r.record();
    let t = r.s.t();
    r.s.core
        .commit_module(
            t,
            daimon_core::engine::ModuleCommit {
                conversation: c("t"),
                module: MODULE.into(),
                expect: daimon_core::engine::ModuleExpect {
                    record_revision: rec.revision,
                    ownership_epoch: 3,
                    config_digest: rec.config_digest.clone(),
                    control_generation: rec.control_generation,
                    pending_batch: None,
                },
                ownership_epoch: 3,
                set: daimon_core::engine::ModuleSet {
                    config_digest: rec.config_digest.clone(),
                    control_generation: rec.control_generation,
                    pending_batch: None,
                    body: serde_json::to_value(&body).unwrap(),
                },
                original: None,
                charge: None,
            },
        )
        .unwrap();
    let v = r.verify(&inv, 3);
    assert!(!v.clean);
    assert!(
        v.discrepancies
            .iter()
            .any(|d| d.contains("source incidents")),
        "{v:?}"
    );
}

// ---- review #1857 §2: the first poll loses nothing -------------------------

/// Her probe: the warning baseline imported, critical on the first poll.
#[test]
fn a_change_between_the_export_and_the_first_read_is_offered() {
    let mut r = rig();
    let inv = r.inventory(&[]);
    r.proven(&inv);
    r.report(&[("x", "critical", "")]);
    let stepped = r.step().unwrap();
    stepped.admitted.expect("the change is offered");
    let b = r.body();
    let key = &b.pending.as_ref().unwrap().members[0].key;
    assert!(key.contains(":n51:") && key.ends_with(":e1:t2"), "{key}");
}

#[test]
fn an_unchanged_baseline_stays_silent() {
    let mut r = rig();
    let inv = r.inventory(&[]);
    r.proven(&inv);
    for _ in 0..3 {
        assert!(
            r.step().unwrap().admitted.is_none(),
            "the baseline was offered"
        );
        r.s.advance(2_000);
    }
    assert_eq!(
        r.body().unreconciled.len(),
        1,
        "the unknown outcome is carried"
    );
}

/// Her probe: a missing opening instant became zero and made an immediate
/// 24-hour reminder. It is required, and the reminders carried count.
#[test]
fn no_reminder_is_offered_early() {
    let mut r = rig_with(Some(86_400_000));
    let mut inv = r.inventory(&[]);
    inv["sources"]["incidents"]["items"][0]
        .as_object_mut()
        .unwrap()
        .remove("opened_at");
    assert!(
        r.import(&inv, 3).is_err(),
        "an item without its opening instant"
    );
    let inv = r.inventory(&[]);
    r.proven(&inv);
    assert!(r.step().unwrap().admitted.is_none(), "an early reminder");
    r.s.advance(86_400_000);
    assert!(
        r.step().unwrap().admitted.is_some(),
        "the reminder when due"
    );
}

// ---- review #1857 §3: obligations travel whole, both ways ------------------

/// Her probe: paused, a 70,000-character detail observed, given back and
/// exported: the file existed only in staging and the offer kept only its
/// key, source and text. Now everything travels, and a second move works.
#[test]
fn a_reverse_transfer_carries_every_obligation_and_a_second_move_works() {
    let mut r = rig();
    let inv = r.inventory(&[]);
    r.proven(&inv);
    // Unresolved work: a batch interrupted after it may have run.
    r.report(&[("x", "critical", "")]);
    r.step().unwrap().admitted.expect("offered");
    r.interrupt();
    r.step().unwrap();
    let g = r.pause();
    // A paused backlog with evidence too large to fold.
    r.report(&[("x", "warning", &"d".repeat(70_000))]);
    r.step().unwrap();
    let held = r.body();
    assert_eq!(held.unreconciled.len(), 2);
    assert!(held.backlog.iter().any(|o| o.pinned.is_some()));
    r.give_back(g);
    let out = r.export(2);
    let exported: transfer::Inventory = serde_json::from_slice(&out.bytes).unwrap();
    assert!(exported.paused);
    assert_eq!(exported.offers, held.backlog, "offers whole");
    assert_eq!(
        exported.unreconciled, held.unreconciled,
        "unreconciled whole"
    );
    assert!(!exported.attachments.is_empty());
    for a in &exported.attachments {
        assert!(out.files.contains_key(&a.digest), "{a:?} not carried");
    }
    assert!(exported.charges.len() == 1, "the window's wake charge");

    // The other engine (a second core) takes it: imported with its files,
    // verified exactly.
    let mut o = rig();
    o.config = r.config.clone();
    let back = String::from_utf8(out.bytes.clone()).unwrap();
    let back: Value = serde_json::from_str(&back).unwrap();
    let files = out.files.clone();
    let read = move |d: &str| files.get(d).cloned().ok_or_else(|| "absent".to_string());
    let b = Binding {
        producer: "new".into(),
        generation: 2,
        binding: "b".into(),
        owner_revision: 3,
    };
    let t = o.s.t();
    transfer::import(
        &mut o.s.core,
        t,
        &o.config,
        &out.bytes,
        &b,
        &read,
        &o.pinner,
    )
    .unwrap();
    let t = o.s.t();
    let v = transfer::verify(&mut o.s.core, t, &o.config, &out.bytes, &b, &o.pinner).unwrap();
    assert!(v.clean, "{v:?}");
    assert_eq!(o.body().backlog, held.backlog);
    assert!(o.body().paused);

    // Back here, a forward inventory at generation 3 that does not retire
    // the export is refused, the work kept; one that does replaces it.
    let mut forward = back.clone();
    forward["producer"] = json!("old");
    forward["generation"] = json!(3);
    let b3 = Binding {
        generation: 3,
        ..binding(3)
    };
    let files = out.files.clone();
    let read = move |d: &str| files.get(d).cloned().ok_or_else(|| "absent".to_string());
    let t = r.s.t();
    let refused_forward = transfer::import(
        &mut r.s.core,
        t,
        &r.config,
        forward.to_string().as_bytes(),
        &b3,
        &read,
        &r.pinner,
    );
    assert!(refused_forward.is_err());
    assert_eq!(
        r.body().backlog,
        held.backlog,
        "the given-back work was dropped"
    );
    forward["retires"] = json!(out.digest);
    let t = r.s.t();
    transfer::import(
        &mut r.s.core,
        t,
        &r.config,
        forward.to_string().as_bytes(),
        &b3,
        &read,
        &r.pinner,
    )
    .unwrap();
    let t = r.s.t();
    let v = transfer::verify(
        &mut r.s.core,
        t,
        &r.config,
        forward.to_string().as_bytes(),
        &b3,
        &r.pinner,
    )
    .unwrap();
    assert!(v.clean, "{v:?}");
}

/// A file the work names that is no longer kept refuses the export by
/// name: the reverse inventory never promises what it cannot carry.
#[test]
fn an_export_that_cannot_carry_its_files_is_refused() {
    let mut r = rig();
    let inv = r.inventory(&[]);
    r.proven(&inv);
    let g = r.pause();
    r.report(&[("x", "critical", &"d".repeat(70_000))]);
    r.step().unwrap();
    assert!(r.body().backlog.iter().any(|o| o.pinned.is_some()));
    r.give_back(g);
    std::fs::remove_dir_all(&r.pinner.staging).unwrap();
    let _ = std::fs::remove_dir_all(&r.pinner.store);
    let t = r.s.t();
    let e = transfer::export(&mut r.s.core, t, &r.config, 3, "new", 2, "b", &r.pinner)
        .expect_err("exported without its evidence");
    assert!(e.to_string().contains("cannot be carried"), "{e}");
}

// ---- review #1857 §4: a given-back receipt never authorizes again -----------

#[test]
fn a_given_back_receipt_never_verifies_or_writes_again() {
    let mut r = rig();
    let inv = r.inventory(&[]);
    r.proven(&inv);
    let g = r.pause();
    let g = r.give_back(g);
    assert!(!r.verify(&inv, 3).clean, "the old document verified again");
    // Her split probe: resume at the next generation, then a fresh step,
    // both under the given-back receipt.
    let t = r.s.t();
    assert!(matches!(
        driver::control(&mut r.s.core, t, &r.config, 3, false, Some(g)),
        Err(StepError::Refused(_))
    ));
    assert!(matches!(r.step(), Err(StepError::Refused(_))));
    // And the import of the same work again is refused while it is held.
    refused(r.import(&inv, 3), "given back");
}

// ---- review #1857 §5: the instructions themselves reach the turn -----------

#[test]
fn a_batch_attaches_its_sources_exact_instructions() {
    let mut r = rig();
    let text = b"Look at the incidents; tell the human only if critical.";
    let version = daimon_attention::config::instructions_version(text);
    r.config.sources[0].instructions_version = Some(version.clone());
    r.config.sources[0].instructions_bytes = Some(text.len() as u64);
    let inv = r.inventory(&[]);
    r.proven(&inv);
    r.report(&[("x", "critical", "")]);
    // Not in the content store: the source waits, said so.
    assert!(r.step().unwrap().admitted.is_none());
    assert!(
        r.body().sources["incidents"]
            .health
            .held
            .as_deref()
            .is_some_and(|h| h.contains("instructions"))
    );
    std::fs::create_dir_all(&r.pinner.store).unwrap();
    std::fs::write(
        r.pinner.store.join(version.trim_start_matches("sha256:")),
        text,
    )
    .unwrap();
    r.step().unwrap().admitted.expect("offered");
    let sid = r.sid.clone();
    let (_, inputs) = r.s.start(&sid);
    let attached: Vec<_> = inputs.iter().flat_map(|i| i.attachments.clone()).collect();
    assert!(
        attached
            .iter()
            .any(|a| a.digest == version && a.bytes == text.len() as u64),
        "{attached:?}"
    );
    assert!(r.pinner.content("t", &version).is_ok());
}

#[test]
fn the_authority_resolves_to_a_retained_human_original() {
    let mut s = Sim::new();
    s.conversation("t", "alpha");
    let id = s.say("t", "keep watching the incidents for me");
    assert!(s.core.human_original(&c("t"), id.as_str()).is_some());
    assert!(s.core.human_original(&c("u"), id.as_str()).is_none());
    assert!(s.core.human_original(&c("t"), "nothing").is_none());
    let module = s.module("t", "a module's return");
    assert!(s.core.human_original(&c("t"), module.as_str()).is_none());
}

/// The old engine's export (#1823 P6b, the shared fixture
/// `tests/fixtures/attention-transfer`) imports here whole and verifies
/// clean: the module's own projection of the same report agrees with every
/// item's revision (nothing the old producer offered is offered again),
/// the unknown batch is unreconciled whole, and the inbox member's
/// obligations are this record's (the offered original unreconciled in
/// that batch, the uncertain reply never sent again, the counts passed).
#[test]
fn the_old_engines_export_matches_this_projection() {
    use daimon_attention::inbox::{Handling, ReplyState};
    let mut r = rig();
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/attention-transfer");
    std::fs::copy(fixtures.join("report.json"), r.dir.path().join("r.json")).unwrap();
    let owner = daimon_attention::config::InboxOwner {
        being_ref: format!("dm:being:v1:{}", "A".repeat(43)),
        embodiment_id: "embodiment:source".into(),
    };
    r.config.sources.push(SourceConfig {
        id: "tribe".into(),
        kind: SourceKind::MatrixInbox {
            command: vec!["/bin/false".into()],
            owner,
            channel_id: "tribe".into(),
            timeout_ms: 1_000,
            exclude: Vec::new(),
        },
        min_severity: None,
        remind_after_ms: None,
        every_crossing: true,
        instructions_version: None,
        instructions_bytes: None,
    });
    r.config.validate().unwrap();
    let text = std::fs::read_to_string(fixtures.join("old-export.json"))
        .unwrap()
        .replace("CONVERSATION", "t")
        .replace("BINDING", "b");
    let mut inv: Value = serde_json::from_str(&text).unwrap();
    // The old test normalizes the export instant to 0.
    for item in inv["sources"]["incidents"]["items"].as_array_mut().unwrap() {
        if item["open"] == json!(true) {
            item["opened_at"] = json!(r.s.now - 1_000);
        }
    }
    r.import(&inv, 3).unwrap();
    assert!(r.verify(&inv, 3).clean);
    let b = r.body();
    let inbox = b.sources["tribe"].inbox.as_ref().unwrap();
    assert_eq!((inbox.cursor, inbox.own, inbox.excluded), (6, 1, 1));
    let handling: Vec<_> = inbox.messages.values().map(|m| m.handling).collect();
    assert_eq!(
        handling,
        vec![
            Handling::Unreconciled,
            Handling::Waiting,
            Handling::Reviewed
        ]
    );
    assert!(inbox.messages.values().any(|m| {
        m.reply
            .as_ref()
            .is_some_and(|r| matches!(r.state, ReplyState::Uncertain { .. }))
    }));
    assert_eq!(b.unreconciled.len(), 1);
    let stepped = r.step().unwrap();
    let b = r.body();
    assert!(
        b.backlog.iter().all(|o| o.source != "incidents")
            && b.pending
                .iter()
                .flat_map(|p| p.members.iter())
                .all(|o| o.source != "incidents"),
        "the old engine's baseline was offered again: {:?} {:?}",
        b.backlog,
        stepped.admitted
    );
    assert_eq!(b.sources["incidents"].items.len(), 2);
}
