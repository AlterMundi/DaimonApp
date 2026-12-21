//! The shared driver against the real core (#1823, design §5, §9.1, §10.2):
//! sources, gate, backlog, batching and outcomes, all in the
//! conversation's module record.

#![allow(missing_docs)]

#[path = "../../../crates/daimon-core/tests/common/mod.rs"]
mod common;

use common::{Sim, c};
use daimon_attention::config::{BacklogLimits, BatchLimits, Projection, Severity};
use daimon_attention::driver::{self, MODULE, Snapshot, Stepped};
use daimon_attention::source::{Observation, Read, ReportFile, Source};
use daimon_attention::state::{Body, Review};
use daimon_attention::{AttentionConfig, SourceConfig, SourceKind};
use daimon_core::CoreError;
use daimon_core::engine::ModuleRefusal;
use daimon_core::ids::SessionId;
use daimon_core::model::{InterruptCause, TurnResult};
use serde_json::json;

struct Rig {
    s: Sim,
    sid: SessionId,
    dir: tempfile::TempDir,
    config: AttentionConfig,
}

fn report(id: &str, path: &std::path::Path) -> SourceConfig {
    SourceConfig {
        id: id.into(),
        kind: SourceKind::ReportFile {
            path: path.to_path_buf(),
            pointers: vec!["/incidents".into()],
            projection: Projection::IncidentSet,
        },
        min_severity: None,
        remind_after_ms: None,
        every_crossing: false,
        instructions_version: Some("sha256:abc".into()),
        instructions_bytes: None,
    }
}

fn rig(sources: &[&str]) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Sim::new();
    let sid = s.conversation("t", "alpha");
    let config = AttentionConfig {
        conversation: "t".into(),
        interval_ms: 1_000,
        stuck_after_ms: 60_000,
        offer_within_ms: None,
        source_failing_after_ms: None,
        max_wakes_per_hour: 12,
        batch: BatchLimits::default(),
        backlog: BacklogLimits::default(),
        provenance: None,
        transfer_required: false,
        sources: sources
            .iter()
            .map(|id| report(id, &dir.path().join(format!("{id}.json"))))
            .collect(),
    };
    config.validate().unwrap();
    for id in sources {
        write(&dir, id, &[]);
    }
    let mut r = Rig {
        s,
        sid,
        dir,
        config,
    };
    r.prepare(0);
    r
}

/// Writes a report of incidents `(id, severity, state)`.
fn write(dir: &tempfile::TempDir, source: &str, incidents: &[(&str, &str, &str)]) {
    let list: Vec<_> = incidents
        .iter()
        .map(|(id, sev, state)| {
            json!({"producer_id": "p", "incident_id": id, "severity": sev,
                   "processing_state": state, "summary": format!("{id} is {sev}")})
        })
        .collect();
    std::fs::write(
        dir.path().join(format!("{source}.json")),
        json!({ "incidents": list }).to_string(),
    )
    .unwrap();
}

impl Rig {
    fn read(&self) -> Vec<Observation> {
        driver::sources(&self.config)
            .iter_mut()
            .map(|r| r.poll(self.s.now))
            .collect()
    }

    fn step(&mut self) -> Stepped {
        let obs = self.read();
        self.step_with(&obs)
    }

    fn prepare(&mut self, epoch: u64) {
        let t = self.s.t();
        driver::prepare(&mut self.s.core, t, &self.config, epoch).unwrap();
    }

    fn snap(&self) -> Snapshot {
        driver::snapshot(&self.s.core, &self.config, 0).unwrap()
    }

    fn step_with(&mut self, obs: &[Observation]) -> Stepped {
        let snap = self.snap();
        self.step_at(snap, obs)
    }

    fn step_at(&mut self, snap: Snapshot, obs: &[Observation]) -> Stepped {
        let t = self.s.t();
        let r = driver::step(&mut self.s.core, t, &self.config, snap, obs, None).unwrap();
        self.s.drain();
        r
    }

    fn body(&self) -> Body {
        let r = self.s.core.module_record(&c("t"), MODULE).unwrap();
        serde_json::from_value(r.body).unwrap()
    }

    fn pending_keys(&self) -> Vec<String> {
        self.body()
            .pending
            .map(|b| b.members.into_iter().map(|m| m.key).collect())
            .unwrap_or_default()
    }

    /// Serves the pending batch's turn with `result`.
    fn serve(&mut self, result: TurnResult) {
        let sid = self.sid.clone();
        let (turn, _) = self.s.start(&sid);
        self.s.outcome(&sid, &turn, result);
    }

    fn answer(&mut self) {
        self.serve(TurnResult::Completed {
            parts: vec![daimon_core::model::ResultPart {
                text: "seen".into(),
                audience: None,
            }],
            files: Vec::new(),
        });
    }

    fn health(&self) -> serde_json::Value {
        daimon_attention::health::health(
            &self.s.core,
            daimon_core::ids::Timestamp(self.s.now),
            &self.config,
        )
    }
}

#[test]
fn a_report_change_is_one_batch_reviewed_once_and_not_offered_again() {
    let mut r = rig(&["incidents"]);
    assert!(r.step().admitted.is_none(), "nothing open yet");
    write(&r.dir, "incidents", &[("i1", "warning", "open")]);
    let stepped = r.step();
    let (_, original) = stepped.admitted.expect("a batch");
    let keys = r.pending_keys();
    assert_eq!(keys.len(), 1);
    assert!(keys[0].ends_with(":e1:t1"), "{keys:?}");
    let text = r.s.original(&original);
    assert_eq!(text.author.to_string_lossy(), "attention");
    r.answer();
    let stepped = r.step();
    assert_eq!(stepped.settled.unwrap().review, Review::Reviewed);
    assert!(r.body().pending.is_none());
    // The same report again: nothing new.
    assert!(r.step().admitted.is_none());
    assert_eq!(r.health()["state"], "healthy", "{}", r.health());
}

trait Lossy {
    fn to_string_lossy(&self) -> String;
}

impl Lossy for daimon_core::model::Author {
    fn to_string_lossy(&self) -> String {
        match self {
            daimon_core::model::Author::Module { name } => name.clone(),
            other => format!("{other:?}"),
        }
    }
}

/// Design §10.2: warning → critical → warning inside one episode is t1,
/// t2, t3; a clearance then a reopening is a new episode.
#[test]
fn transitions_within_an_episode_never_reuse_a_key() {
    let mut r = rig(&["incidents"]);
    let mut seen = Vec::new();
    for (sev, state) in [
        ("warning", "open"),
        ("critical", "open"),
        ("warning", "open"),
        ("warning", "resolved"),
        ("warning", "open"),
    ] {
        write(&r.dir, "incidents", &[("i1", sev, state)]);
        r.step().admitted.expect("offered");
        seen.extend(r.pending_keys());
        r.answer();
        r.step();
    }
    let tails: Vec<&str> = seen.iter().map(|k| &k[k.rfind(":e").unwrap()..]).collect();
    assert_eq!(tails, [":e1:t1", ":e1:t2", ":e1:t3", ":e1:t4", ":e2:t1"]);
}

/// Design §9.1: a truncated or failed read never clears an item; a
/// complete read without it does.
#[test]
fn only_a_complete_read_clears_an_item() {
    let mut r = rig(&["incidents"]);
    write(&r.dir, "incidents", &[("i1", "warning", "open")]);
    r.step();
    r.answer();
    r.step();
    let path = r.dir.path().join("incidents.json");
    std::fs::write(
        &path,
        r#"{"truncated": true, "incidents": [{"incident_id": "other"}]}"#,
    )
    .unwrap();
    let s = r.step();
    let keys = r.pending_keys();
    assert!(
        keys.iter().all(|k| !k.contains(":i1:")),
        "i1 cleared by a truncated read: {keys:?} {s:?}"
    );
    if s.admitted.is_some() {
        r.answer();
        r.step();
    }
    std::fs::write(&path, "not json").unwrap();
    assert!(r.step().admitted.is_none(), "a failed read clears nothing");
    assert_eq!(r.body().sources["incidents"].health.failures, 1);
    write(&r.dir, "incidents", &[]);
    r.step().admitted.expect("the clearance is offered");
    assert!(r.pending_keys().iter().any(|k| k.contains(":i1:e1:t2")));
}

/// One pending batch: changes while it is unsettled wait in the backlog,
/// coalesced by item, and drain fairly across sources once it settles.
#[test]
fn changes_wait_behind_the_pending_batch_and_drain_fairly() {
    let mut r = rig(&["a", "b"]);
    write(&r.dir, "a", &[("a1", "warning", "open")]);
    r.step().admitted.expect("first");
    // While pending: a changes twice (coalesced), b opens three items.
    write(&r.dir, "a", &[("a1", "critical", "open")]);
    r.step();
    write(&r.dir, "a", &[("a1", "notice", "open")]);
    write(
        &r.dir,
        "b",
        &[
            ("b1", "warning", "open"),
            ("b2", "warning", "open"),
            ("b3", "warning", "open"),
        ],
    );
    assert!(r.step().admitted.is_none(), "one pending batch");
    let backlog = r.body().backlog;
    assert_eq!(
        backlog.iter().filter(|o| o.source == "a").count(),
        1,
        "the newer change of a1 replaced the older one"
    );
    r.answer();
    r.step().admitted.expect("the next batch");
    let keys = r.pending_keys();
    assert_eq!(keys.len(), 4);
    // Round robin: b first (a began the last batch), then a, then b, b.
    assert!(
        keys[0].contains(":b:") && keys[1].contains(":a:"),
        "{keys:?}"
    );
    assert!(keys[1].ends_with(":e1:t3"), "the newest number: {keys:?}");
}

/// Design §9.1, §10.2: a full share retains nothing more of its source and
/// signals a gap once it has room.
#[test]
fn a_full_share_records_a_gap_and_signals_it() {
    let mut r = rig(&["incidents"]);
    r.config.backlog = BacklogLimits {
        max_items: 2,
        max_bytes: 64 * 1024,
    };
    r.prepare(0);
    write(&r.dir, "incidents", &[("first", "warning", "open")]);
    r.step().admitted.expect("pending");
    let many: Vec<(String, &str, &str)> = (0..5)
        .map(|i| (format!("i{i}"), "warning", "open"))
        .collect();
    let refs: Vec<(&str, &str, &str)> = many.iter().map(|(a, b, c)| (a.as_str(), *b, *c)).collect();
    write(&r.dir, "incidents", &refs);
    r.step();
    let body = r.body();
    assert_eq!(body.backlog.len(), 2);
    assert_eq!(body.sources["incidents"].gap.as_ref().unwrap().count, 4);
    assert!(
        r.health()["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x == "backlog_full:incidents")
    );
    r.answer();
    r.step();
    r.answer();
    r.step();
    let body = r.body();
    assert!(
        body.pending
            .iter()
            .flat_map(|b| &b.members)
            .chain(&body.backlog)
            .any(|o| o.key.contains(":gap:")),
        "the gap is offered"
    );
}

/// #1797's labels with review #1855 §1: an interrupted batch is
/// "dropped" but kept unreconciled (an interruption does not prove no work
/// ran); an uncertain one frees the slot and is kept too; neither is
/// offered again nor dismissed by age.
#[test]
fn interrupted_and_uncertain_batches_are_kept_unreconciled() {
    let mut r = rig(&["incidents"]);
    write(&r.dir, "incidents", &[("i1", "warning", "open")]);
    r.step().admitted.expect("a batch");
    r.serve(TurnResult::Interrupted {
        cause: InterruptCause::Hold,
        parts: Vec::new(),
    });
    let s = r.step();
    assert_eq!(s.settled.unwrap().review, Review::Dropped);
    assert!(
        s.admitted.is_none(),
        "never offered again on an interruption alone"
    );
    assert_eq!(r.body().unreconciled.len(), 1);
    write(&r.dir, "incidents", &[("i1", "critical", "open")]);
    r.step().admitted.expect("the next change");
    r.serve(TurnResult::Uncertain);
    let s = r.step();
    assert_eq!(s.settled.unwrap().review, Review::Unreviewed);
    let body = r.body();
    assert!(body.pending.is_none());
    assert_eq!(body.unreconciled.len(), 2);
    r.s.advance(10 * 60_000);
    assert!(r.step().admitted.is_none(), "never resent");
    assert_eq!(r.health()["state"], "degraded");
    let originals = r.s.obs().originals;
    assert!(
        originals.iter().all(|o| o.outcome != "resolved"),
        "never dismissed"
    );
}

/// Design §5.4: the wake budget refuses a new batch above it; the backlog
/// keeps the work and health says throttled.
#[test]
fn the_wake_budget_throttles_new_batches() {
    let mut r = rig(&["incidents"]);
    r.config.max_wakes_per_hour = 1;
    r.prepare(0);
    write(&r.dir, "incidents", &[("i1", "warning", "open")]);
    r.step().admitted.expect("the one wake");
    r.answer();
    r.step();
    write(&r.dir, "incidents", &[("i1", "critical", "open")]);
    let s = r.step();
    assert!(s.throttled && s.admitted.is_none());
    assert_eq!(r.body().backlog.len(), 1);
    assert_eq!(r.health()["state"], "throttled");
    r.s.advance(driver::WAKE_WINDOW_MS);
    assert!(r.step().admitted.is_some(), "the window passed");
}

/// Design §9.2: a step under an older ownership epoch writes nothing.
#[test]
fn a_stale_epoch_writes_nothing() {
    let mut r = rig(&["incidents"]);
    // A newer owner wrote at epoch 2.
    let snap = Snapshot {
        epoch: 2,
        ..r.snap()
    };
    r.step_at(snap, &[]);
    write(&r.dir, "incidents", &[("i1", "warning", "open")]);
    let obs = r.read();
    let t = r.s.t();
    let snap = Snapshot {
        epoch: 1,
        ..r.snap()
    };
    let refused = driver::step(&mut r.s.core, t, &r.config, snap, &obs, None);
    assert!(matches!(
        refused,
        Err(driver::StepError::Core(CoreError::ModuleRefused(
            ModuleRefusal::StaleOwnership { .. }
        )))
    ));
    assert!(r.body().pending.is_none());
}

/// A schedule offers the slot it is in, never the ones it missed.
#[test]
fn a_schedule_never_bursts_after_downtime() {
    let mut r = rig(&[]);
    r.config.sources.push(SourceConfig {
        id: "beat".into(),
        kind: SourceKind::Schedule {
            every_ms: Some(1_000),
            utc_slots: Vec::new(),
            text: "look around".into(),
        },
        min_severity: None,
        remind_after_ms: None,
        every_crossing: false,
        instructions_version: None,
        instructions_bytes: None,
    });
    r.prepare(0);
    r.step().admitted.expect("the first slot at once");
    // Down for ten slots: only the current one is produced.
    r.s.advance(10_000);
    r.step();
    let body = r.body();
    assert_eq!(
        body.backlog.iter().filter(|o| o.source == "beat").count(),
        1,
        "only the current slot waits"
    );
}

/// Design §10.2 and §5.6: a report file cannot promise every crossing; a
/// severity floor filters items.
#[test]
fn configuration_refuses_what_it_cannot_honour() {
    let mut r = rig(&["incidents"]);
    r.config.sources[0].every_crossing = true;
    assert!(r.config.validate().is_err());
    r.config.sources[0].every_crossing = false;
    r.config.sources[0].min_severity = Some(Severity::Critical);
    r.prepare(0);
    write(&r.dir, "incidents", &[("i1", "warning", "open")]);
    assert!(r.step().admitted.is_none(), "below the floor");
    write(&r.dir, "incidents", &[("i1", "critical", "open")]);
    assert!(r.step().admitted.is_some());
}

/// Pausing stops new batches (sources are still read); resuming needs the
/// current generation.
#[test]
fn pause_and_resume_follow_the_generation() {
    let mut r = rig(&["incidents"]);
    let t = r.s.t();
    let generation = driver::control(&mut r.s.core, t, &r.config, 0, true, None).unwrap();
    write(&r.dir, "incidents", &[("i1", "warning", "open")]);
    assert!(r.step().admitted.is_none(), "paused");
    assert_eq!(r.body().backlog.len(), 1, "still read and retained");
    assert_eq!(r.health()["state"], "paused");
    let t = r.s.t();
    assert!(driver::control(&mut r.s.core, t, &r.config, 0, false, Some(generation - 1)).is_err());
    let t = r.s.t();
    driver::control(&mut r.s.core, t, &r.config, 0, false, Some(generation)).unwrap();
    assert!(r.step().admitted.is_some());
}

/// A failed observation counts as a failure, never an empty read.
#[test]
fn a_failed_observation_is_a_failure() {
    let mut r = rig(&["incidents"]);
    let o = Observation {
        source: "incidents".into(),
        at: r.s.now,
        read: Read::Failed {
            reason: "gone".into(),
        },
    };
    r.step_with(&[o]);
    let h = &r.body().sources["incidents"].health;
    assert_eq!((h.failures, h.reason.as_deref()), (1, Some("gone")));
    let _ = ReportFile::of(&r.config.sources[0])
        .unwrap()
        .id()
        .to_string();
}

// ---- review #1855: each blocker as a regression ----------------------

fn charges(r: &Rig) -> usize {
    r.s.core
        .module_record(&c("t"), MODULE)
        .unwrap()
        .charges
        .len()
}

/// §1: a turn interrupted after it ran a tool and wrote partial text: the
/// membership is never executed again, and no second wake is charged.
#[test]
fn an_interrupted_batch_that_ran_a_tool_is_not_executed_or_charged_again() {
    let mut r = rig(&["incidents"]);
    write(&r.dir, "incidents", &[("i1", "warning", "open")]);
    r.step().admitted.expect("a batch");
    let sid = r.sid.clone();
    let (turn, _) = r.s.start(&sid);
    r.s.event(
        &sid,
        daimon_core::contract::AdapterEvent::Outcome {
            turn,
            result: TurnResult::Interrupted {
                cause: InterruptCause::Requested,
                parts: vec![daimon_core::model::ResultPart {
                    text: "half done".into(),
                    audience: None,
                }],
            },
            ran_tool: Some(true),
            stopped_early: None,
        },
    );
    for _ in 0..3 {
        assert!(r.step().admitted.is_none(), "executed again");
    }
    assert_eq!(charges(&r), 1, "a second wake was charged");
    assert_eq!(r.s.obs().originals.len(), 1);
    assert_eq!(r.body().unreconciled[0].members.len(), 1);
}

/// §1: with one member per batch, A interrupted while B waits: B goes, and
/// A is never admitted again against its interrupted original.
#[test]
fn an_interrupted_batch_is_not_readmitted_after_the_next_one() {
    let mut r = rig(&["incidents"]);
    r.config.batch.max_items = 1;
    r.prepare(0);
    write(&r.dir, "incidents", &[("a", "warning", "open")]);
    r.step().admitted.expect("A");
    write(
        &r.dir,
        "incidents",
        &[("a", "warning", "open"), ("b", "warning", "open")],
    );
    r.step();
    r.serve(TurnResult::Interrupted {
        cause: InterruptCause::Hold,
        parts: Vec::new(),
    });
    r.step().admitted.expect("B");
    assert!(r.pending_keys()[0].contains(":b:"));
    r.answer();
    for _ in 0..3 {
        assert!(r.step().admitted.is_none(), "A admitted again");
    }
    assert_eq!(r.s.obs().originals.len(), 2);
}

/// §1: an uncertain batch a human later resolves is no longer unreconciled.
#[test]
fn a_later_human_resolution_settles_an_unreconciled_batch() {
    let mut r = rig(&["incidents"]);
    write(&r.dir, "incidents", &[("i1", "warning", "open")]);
    let (_, original) = r.step().admitted.expect("a batch");
    r.serve(TurnResult::Uncertain);
    r.step();
    assert_eq!(r.body().unreconciled.len(), 1);
    let t = r.s.t();
    r.s.core
        .resolve(t, &original, daimon_core::model::ResolveAction::Settled)
        .unwrap();
    r.step();
    let body = r.body();
    assert!(body.unreconciled.is_empty(), "{:?}", body.unreconciled);
    assert_eq!(body.outcomes.last().unwrap().review, Review::Resolved);
    assert!(
        !r.health()["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x == "unreconciled")
    );
}

/// §1: unreconciled batches keep their whole membership; at the bound no
/// new batch is admitted instead of forgetting the oldest.
#[test]
fn unreconciled_batches_are_never_forgotten_and_cap_admission() {
    let mut r = rig(&["incidents"]);
    r.config.max_wakes_per_hour = 1024;
    r.prepare(0);
    let bound = daimon_attention::state::MAX_UNRECONCILED;
    for i in 0..=bound {
        write(
            &r.dir,
            "incidents",
            &[(&format!("i{i}"), "warning", "open")],
        );
        let s = r.step();
        if i == bound {
            assert!(s.admitted.is_none(), "admitted past the bound");
            break;
        }
        s.admitted.expect("a batch");
        r.serve(TurnResult::Uncertain);
        // The worker is replaced after each uncertain turn.
        let sid = r.sid.clone();
        r.s.exit(&sid);
        r.s.boot(&sid);
        r.step();
    }
    let body = r.body();
    assert_eq!(body.unreconciled.len(), bound);
    assert!(
        body.unreconciled[0].members[0].contains(":i0:"),
        "the first membership is kept"
    );
    assert!(
        r.health()["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x == "unreconciled_full")
    );
}

/// §2: a poll captured before a configuration change cannot restore the
/// old configuration or admit a removed source.
#[test]
fn a_stale_poll_cannot_restore_an_older_configuration() {
    let mut r = rig(&["a", "b"]);
    write(&r.dir, "b", &[("x", "warning", "open")]);
    let old = r.config.clone();
    let snap = r.snap();
    let obs = r.read();
    // The source b is removed and the new configuration adopted at epoch 3.
    r.config.sources.retain(|s| s.id != "b");
    r.prepare(3);
    let new_digest = r.config.digest();
    let t = r.s.t();
    // The old poll with the old configuration: nothing is adopted.
    let refused = driver::step(
        &mut r.s.core,
        t,
        &old,
        Snapshot { epoch: 3, ..snap },
        &obs,
        None,
    );
    assert!(
        matches!(refused, Err(driver::StepError::Unprepared)),
        "{refused:?}"
    );
    // The old poll with the current configuration: stale, discarded.
    let t = r.s.t();
    let s = driver::step(
        &mut r.s.core,
        t,
        &r.config,
        Snapshot { epoch: 3, ..snap },
        &obs,
        None,
    )
    .unwrap();
    assert!(s.stale && !s.committed);
    let record = r.s.core.module_record(&c("t"), MODULE).unwrap();
    assert_eq!(record.config_digest, new_digest);
    assert!(
        record.pending_batch.is_none(),
        "the removed source was admitted"
    );
}

/// §2: a poll that spans a pause and a resume admits nothing it read.
#[test]
fn a_poll_spanning_pause_and_resume_is_discarded() {
    let mut r = rig(&["incidents"]);
    write(&r.dir, "incidents", &[("i1", "warning", "open")]);
    let snap = r.snap();
    let obs = r.read();
    let t = r.s.t();
    let g = driver::control(&mut r.s.core, t, &r.config, 0, true, None).unwrap();
    let t = r.s.t();
    driver::control(&mut r.s.core, t, &r.config, 0, false, Some(g)).unwrap();
    let s = r.step_at(snap, &obs);
    assert!(s.stale && s.admitted.is_none());
}

/// §2: a source removed by a configuration change keeps its state and
/// backlog, raised until reconciled.
#[test]
fn a_removed_source_keeps_its_state_and_backlog() {
    let mut r = rig(&["a", "b"]);
    write(&r.dir, "a", &[("a1", "warning", "open")]);
    r.step().admitted.expect("a1");
    write(&r.dir, "b", &[("b1", "warning", "open")]);
    r.step();
    assert_eq!(r.body().backlog.len(), 1);
    r.config.sources.retain(|s| s.id != "b");
    r.prepare(0);
    let body = r.body();
    assert!(body.sources.contains_key("b"));
    assert_eq!(body.backlog.len(), 1);
    assert!(
        r.health()["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x == "retired_source:b")
    );
    r.answer();
    r.step();
    assert!(
        r.body().pending.is_none(),
        "a retired source's work is not offered"
    );
}

/// §3: an incident that leaves the report (absence) and returns identical is
/// a new episode, offered.
#[test]
fn an_identical_incident_that_returns_after_absence_is_offered() {
    let mut r = rig(&["incidents"]);
    write(&r.dir, "incidents", &[("x", "warning", "open")]);
    r.step().admitted.expect("opened");
    r.answer();
    r.step();
    write(&r.dir, "incidents", &[]);
    r.step().admitted.expect("cleared");
    r.answer();
    r.step();
    write(&r.dir, "incidents", &[("x", "warning", "open")]);
    r.step().admitted.expect("reopened");
    assert!(
        r.pending_keys()[0].ends_with(":e2:t1"),
        "{:?}",
        r.pending_keys()
    );
    assert_eq!(r.health()["sources"]["incidents"]["open_items"], 1);
}

/// §3: keys never repeat: not after 256 other closed items evict X, not
/// after the source is removed and restored.
#[test]
fn keys_never_repeat_after_eviction_or_a_restored_source() {
    let mut r = rig(&["incidents"]);
    r.config.max_wakes_per_hour = 1024;
    r.prepare(0);
    let mut keys = std::collections::BTreeSet::new();
    let mut offer = |r: &mut Rig| {
        if r.step().admitted.is_some() {
            for k in r.pending_keys() {
                assert!(keys.insert(k.clone()), "repeated key {k}");
            }
            r.answer();
            r.step();
        }
    };
    write(&r.dir, "incidents", &[("x", "warning", "open")]);
    offer(&mut r);
    write(&r.dir, "incidents", &[("x", "warning", "resolved")]);
    offer(&mut r);
    // 400 other closed items are tracked after it: x is evicted.
    for round in 0..2 {
        let many: Vec<String> = (0..200).map(|i| format!("o{round}-{i}")).collect();
        let refs: Vec<(&str, &str, &str)> = many
            .iter()
            .map(|i| (i.as_str(), "info", "resolved"))
            .collect();
        write(&r.dir, "incidents", &refs);
        r.s.advance(1_000);
        offer(&mut r);
    }
    let st = &r.body().sources["incidents"];
    assert!(
        !st.items.keys().any(|k| k.ends_with("\nx")),
        "{} {:?}",
        st.items.len(),
        st.health
    );
    write(&r.dir, "incidents", &[("x", "critical", "open")]);
    offer(&mut r);
    // Removed and restored.
    let full = r.config.clone();
    r.config.sources.clear();
    r.prepare(0);
    r.config = full;
    r.prepare(0);
    write(&r.dir, "incidents", &[("x", "warning", "open")]);
    offer(&mut r);
    assert!(keys.len() >= 3, "{keys:?}");
}

/// §3: different parts never encode alike; two slots never share a key.
#[test]
fn parts_and_slots_are_unambiguous() {
    use daimon_attention::gate::part;
    assert_ne!(part("a\tb"), part("a_b"));
    assert_ne!(part("a:b"), part("a%3Ab"));
    assert!(part(&"x".repeat(200)).starts_with("%h"));
    let mut r = rig(&[]);
    r.config.sources.push(SourceConfig {
        id: "beat".into(),
        kind: SourceKind::Schedule {
            every_ms: Some(250),
            utc_slots: Vec::new(),
            text: "look around".into(),
        },
        min_severity: None,
        remind_after_ms: None,
        every_crossing: false,
        instructions_version: None,
        instructions_bytes: None,
    });
    r.prepare(0);
    r.s.now = 10_000;
    r.step().admitted.expect("the slot at 10,000");
    r.s.now = 10_250;
    r.step();
    let body = r.body();
    let pending = &body.pending.as_ref().unwrap().members[0].key;
    let waiting = &body.backlog[0].key;
    assert!(pending.ends_with(":slot:10000") && waiting.ends_with(":slot:10250"));
}

/// §3: behind a pending opening, change, clear, reopen and change keep
/// their order; a change never replaces across an episode or a latched event.
#[test]
fn coalescing_keeps_episodes_and_order() {
    let mut r = rig(&["incidents"]);
    write(&r.dir, "incidents", &[("x", "warning", "open")]);
    r.step().admitted.expect("opened");
    for (sev, state) in [
        ("critical", "open"),
        ("critical", "resolved"),
        ("warning", "open"),
        ("critical", "open"),
    ] {
        write(&r.dir, "incidents", &[("x", sev, state)]);
        r.step();
    }
    let tails: Vec<String> = r
        .body()
        .backlog
        .iter()
        .map(|o| o.key[o.key.rfind(":e").unwrap()..].to_string())
        .collect();
    assert_eq!(tails, [":e1:t2", ":e1:t3", ":e2:t1", ":e2:t2"]);
}

/// §3: an entry of the incident list without an id, or a truncated report
/// with an explicit resolution, clears nothing and says the read is partial.
#[test]
fn a_partial_read_never_clears() {
    let mut r = rig(&["incidents"]);
    write(&r.dir, "incidents", &[("x", "warning", "open")]);
    r.step();
    r.answer();
    r.step();
    let path = r.dir.path().join("incidents.json");
    std::fs::write(&path, r#"{"incidents": [{"summary": "no id"}]}"#).unwrap();
    assert!(
        r.step().admitted.is_none(),
        "x cleared by a malformed entry"
    );
    assert_eq!(r.health()["sources"]["incidents"]["state"], "partial");
    std::fs::write(
        &path,
        r#"{"truncated": true, "incidents": [{"producer_id": "p", "incident_id": "x", "processing_state": "resolved"}]}"#,
    )
    .unwrap();
    assert!(
        r.step().admitted.is_none(),
        "x cleared by a truncated resolution"
    );
    assert!(
        r.body().sources["incidents"]
            .items
            .values()
            .any(|i| i.id == "x" && i.open)
    );
}

fn big_report(dir: &tempfile::TempDir, source: &str, n: usize) {
    let list: Vec<_> = (0..n)
        .map(|i| json!({"producer_id": "p", "incident_id": format!("{i:0>120}"), "processing_state": "open"}))
        .collect();
    std::fs::write(
        dir.path().join(format!("{source}.json")),
        json!({ "incidents": list }).to_string(),
    )
    .unwrap();
}

/// §4: valid reports whose states together would exceed the record: the
/// one over its share is refused and said so; the others progress and the
/// record is written.
#[test]
fn a_source_over_its_share_is_refused_without_blocking_the_others() {
    let mut r = rig(&["big", "small"]);
    big_report(&r.dir, "big", 256);
    write(&r.dir, "small", &[("s1", "warning", "open")]);
    r.step().admitted.expect("small still offered");
    let body = r.body();
    assert!(
        body.sources["big"]
            .health
            .reason
            .as_deref()
            .unwrap()
            .starts_with("over capacity")
    );
    assert!(body.sources["big"].items.is_empty());
    assert!(r.pending_keys()[0].contains(":small:"));
    let bytes = serde_json::to_vec(&r.s.core.module_record(&c("t"), MODULE).unwrap().body)
        .unwrap()
        .len();
    assert!(bytes <= daimon_attention::config::RECORD_BUDGET);
}

/// §4: a larger replacement that would outgrow the share is a gap, never
/// an overflow; a gap fits an empty share whatever its source id.
#[test]
fn shares_hold_after_replacement_and_gaps_always_fit() {
    let id = "s".repeat(64);
    let mut r = rig(&[id.as_str()]);
    r.config.backlog = BacklogLimits {
        max_items: 4,
        max_bytes: 1024,
    };
    r.prepare(0);
    write(&r.dir, &id, &[("x", "warning", "open")]);
    r.step().admitted.expect("opened");
    write(&r.dir, &id, &[("x", "critical", "open")]);
    r.step();
    // A change whose summary is large: it would grow the share past 1 KiB.
    let path = r.dir.path().join(format!("{id}.json"));
    std::fs::write(
        &path,
        json!({"incidents": [{"producer_id": "p", "incident_id": "x", "severity": "notice",
            "processing_state": "open", "summary": "y".repeat(500), "detail": "z".repeat(900)}]})
        .to_string(),
    )
    .unwrap();
    r.step();
    let body = r.body();
    let bytes: usize = body
        .backlog
        .iter()
        .map(daimon_attention::state::Occurrence::bytes)
        .sum();
    assert!(bytes <= 1024, "{bytes}");
    assert!(body.sources[&id].gap.is_some());
    r.answer();
    r.step();
    let body = r.body();
    assert!(
        body.pending
            .iter()
            .flat_map(|b| &b.members)
            .chain(&body.backlog)
            .any(|o| o.key.contains(":gap:")),
        "the gap never entered"
    );
}

/// §4: a 70,000-character field is attached whole (valid JSON, every
/// byte), the text says so, and the prompt stays within its bound.
#[test]
fn large_evidence_is_attached_whole_and_the_prompt_is_bounded() {
    let mut r = rig(&["incidents"]);
    let stage = r.dir.path().join("staging");
    let store = r.dir.path().join("store");
    let pinner = driver::DirPinner {
        staging: stage.clone(),
        store: store.clone(),
    };
    let entry = json!({"producer_id": "p", "incident_id": "x", "processing_state": "open",
        "summary": "big", "detail": "d".repeat(70_000)});
    std::fs::write(
        r.dir.path().join("incidents.json"),
        json!({"incidents": [entry]}).to_string(),
    )
    .unwrap();
    let obs = r.read();
    let snap = r.snap();
    let t = r.s.t();
    let (_, original) = driver::step(&mut r.s.core, t, &r.config, snap, &obs, Some(&pinner))
        .unwrap()
        .admitted
        .expect("a batch");
    r.s.drain();
    let view = r.s.original(&original);
    assert!(
        view.text.len() <= r.config.batch.max_inline_bytes,
        "{}",
        view.text.len()
    );
    assert!(view.text.contains("whole evidence attached"));
    let digest = r.body().pending.unwrap().members[0]
        .pinned
        .clone()
        .unwrap()
        .0;
    let hex = digest.strip_prefix("sha256:").unwrap();
    let whole: serde_json::Value =
        serde_json::from_slice(&std::fs::read(store.join(hex)).unwrap()).unwrap();
    assert_eq!(whole, entry, "the attachment is the whole entry");
}

/// §4: a step the core refuses leaves no staged evidence behind.
#[test]
fn a_refused_step_leaves_no_staged_evidence() {
    let mut r = rig(&["incidents"]);
    let stage = r.dir.path().join("staging");
    let pinner = driver::DirPinner {
        staging: stage.clone(),
        store: r.dir.path().join("store"),
    };
    let newer = Snapshot {
        epoch: 2,
        ..r.snap()
    };
    r.step_at(newer, &[]);
    std::fs::write(
        r.dir.path().join("incidents.json"),
        json!({"incidents": [{"producer_id": "p", "incident_id": "x", "detail": "d".repeat(40_000)}]})
            .to_string(),
    )
    .unwrap();
    let obs = r.read();
    let older = Snapshot {
        epoch: 1,
        ..r.snap()
    };
    let t = r.s.t();
    assert!(driver::step(&mut r.s.core, t, &r.config, older, &obs, Some(&pinner)).is_err());
    let left = std::fs::read_dir(stage.join("t")).map_or(0, Iterator::count);
    assert_eq!(left, 0, "staged evidence left behind");
}

// ---- Review #1855 r2: each finding as a regression test. ----

fn pinner_in(r: &Rig) -> driver::DirPinner {
    driver::DirPinner {
        staging: r.dir.path().join("staging"),
        store: r.dir.path().join("store"),
    }
}

fn step_pinned(r: &mut Rig, pinner: &driver::DirPinner) -> Stepped {
    let obs = r.read();
    let snap = r.snap();
    let t = r.s.t();
    let s = driver::step(&mut r.s.core, t, &r.config, snap, &obs, Some(pinner)).unwrap();
    r.s.drain();
    s
}

fn record_bytes(r: &Rig) -> usize {
    serde_json::to_vec(&r.s.core.module_record(&c("t"), MODULE).unwrap().body)
        .unwrap()
        .len()
}

fn files_under(dir: &std::path::Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| {
            if e.path().is_dir() {
                files_under(&e.path())
            } else {
                1
            }
        })
        .sum()
}

/// r2 §1: ten report files of nine open items with 3,150-character details
/// while a pending batch settles. The step commits within the record: the
/// settlement is recorded, every source's state progresses, what does not
/// fit is a gap of its source, and draining offers everything or its gap.
#[test]
fn ten_full_sources_progress_within_the_record_while_a_batch_settles() {
    let ids: Vec<String> = (0..10).map(|i| format!("s{i}")).collect();
    let mut all: Vec<&str> = ids.iter().map(String::as_str).collect();
    all.push("z");
    let mut r = rig(&all);
    r.config.max_wakes_per_hour = 1024;
    r.prepare(0);
    write(&r.dir, "z", &[("blocker", "warning", "open")]);
    r.step().admitted.expect("the pending batch");
    for id in &ids {
        let list: Vec<_> = (0..9)
            .map(|k| {
                json!({"producer_id": "p", "incident_id": format!("i{k}"), "severity": "warning",
                       "processing_state": "open", "summary": "short", "detail": "d".repeat(3_150)})
            })
            .collect();
        std::fs::write(
            r.dir.path().join(format!("{id}.json")),
            json!({ "incidents": list }).to_string(),
        )
        .unwrap();
    }
    r.answer();
    let revision = r.snap().revision;
    let s = r.step();
    assert!(s.committed, "the step commits");
    assert_eq!(s.settled.expect("settled").review, Review::Reviewed);
    assert!(r.snap().revision > revision, "the revision advanced");
    assert!(record_bytes(&r) <= daimon_attention::config::RECORD_BUDGET);
    let body = r.body();
    for id in &ids {
        let st = &body.sources[id];
        assert_eq!(st.items.len(), 9, "{id} progressed");
        let kept = body
            .backlog
            .iter()
            .chain(body.pending.iter().flat_map(|b| &b.members))
            .filter(|o| &o.source == id)
            .count() as u64;
        let lost = st.gap.as_ref().map_or(0, |g| g.count);
        assert_eq!(kept + lost, 9, "{id}: every occurrence kept or a gap");
    }
    for _ in 0..80 {
        if r.body().pending.is_some() {
            r.answer();
        }
        r.s.advance(1_000);
        r.step();
        assert!(record_bytes(&r) <= daimon_attention::config::RECORD_BUDGET);
    }
    let body = r.body();
    assert!(body.pending.is_none() && body.backlog.is_empty(), "drained");
    assert!(
        body.sources.values().all(|s| s.gap.is_none()),
        "every gap was offered"
    );
}

/// r2 §2: a null member makes the read partial; it never turns the field
/// into a whole value nor clears a present incident. Only a complete read
/// without it clears it.
#[test]
fn a_malformed_member_never_clears_a_present_incident() {
    let mut r = rig(&["incidents"]);
    write(&r.dir, "incidents", &[("x", "warning", "open")]);
    r.step().admitted.expect("x opened");
    r.answer();
    r.step();
    let path = r.dir.path().join("incidents.json");
    let x = json!({"producer_id": "p", "incident_id": "x", "severity": "warning",
                   "processing_state": "open", "summary": "x is warning"});
    std::fs::write(&path, json!({"incidents": [x, null]}).to_string()).unwrap();
    assert!(r.step().admitted.is_none(), "nothing offered");
    let open = |r: &Rig| {
        r.body().sources["incidents"]
            .items
            .values()
            .filter(|i| i.open)
            .count()
    };
    assert_eq!(open(&r), 1, "{:?}", r.body().sources["incidents"].items);
    assert!(
        r.health()["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x == "source_partial:incidents"),
        "{}",
        r.health()
    );
    // The field held a collection: alone, a null is still a malformed one.
    std::fs::write(&path, json!({"incidents": [null]}).to_string()).unwrap();
    assert!(r.step().admitted.is_none());
    assert_eq!(open(&r), 1);
    // A complete read without it clears it.
    std::fs::write(&path, json!({"incidents": []}).to_string()).unwrap();
    r.step().admitted.expect("the clearance");
    assert_eq!(open(&r), 0);
}

/// r2 §2: receiving scope `q` with producer `a#b` and scope `q#a` with
/// producer `b` are two incidents, tracked and offered apart.
#[test]
fn structured_identities_never_collide() {
    let mut r = rig(&["incidents"]);
    std::fs::write(
        r.dir.path().join("incidents.json"),
        json!({"incidents": [
            {"receiving_scope": "q", "producer_id": "a#b", "incident_id": "X"},
            {"receiving_scope": "q#a", "producer_id": "b", "incident_id": "X"},
            {"producer_id": "p", "incident_id": "a\nb"},
            {"producer_id": "p\na", "incident_id": "b"}
        ]})
        .to_string(),
    )
    .unwrap();
    r.step().admitted.expect("a batch");
    assert_eq!(r.body().sources["incidents"].items.len(), 4);
    assert_eq!(r.pending_keys().len(), 4, "{:?}", r.pending_keys());
}

fn digest_like() -> String {
    format!("sha256:{}", "a".repeat(64))
}

fn four_long_sources() -> Rig {
    let ids: Vec<String> = ["a", "b", "c", "d"].iter().map(|l| l.repeat(64)).collect();
    let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    let mut r = rig(&refs);
    for s in &mut r.config.sources {
        s.instructions_version = Some(digest_like());
    }
    r.config.validate().unwrap();
    r.prepare(0);
    r
}

fn sized_entry(detail: usize) -> serde_json::Value {
    json!({"incidents": [{"producer_id": "p", "incident_id": "x", "severity": "warning",
        "processing_state": "open", "summary": "s", "detail": "d".repeat(detail)}]})
}

/// r2 §3: four 64-byte source names with ordinary SHA-256 versions and
/// four members each eight bytes below its share: the assembled prompt,
/// first member included, stays within `max_inline_bytes`.
#[test]
fn the_assembled_prompt_stays_within_its_limit() {
    let mut probe = four_long_sources();
    let id = probe.config.sources[0].id.clone();
    std::fs::write(
        probe.dir.path().join(format!("{id}.json")),
        sized_entry(0).to_string(),
    )
    .unwrap();
    probe.step().admitted.expect("probe");
    let base = probe.body().pending.unwrap().members[0].text.len();
    let mut r = four_long_sources();
    let share = r.config.share();
    let detail = share - 8 - base;
    for s in r.config.sources.clone() {
        std::fs::write(
            r.dir.path().join(format!("{}.json", s.id)),
            sized_entry(detail).to_string(),
        )
        .unwrap();
    }
    let (_, original) = r.step().admitted.expect("a batch");
    let members = r.body().pending.unwrap().members;
    assert_eq!(members.len(), 4);
    assert!(members.iter().all(|m| m.text.len() == share - 8));
    let text = r.s.original(&original).text;
    assert!(
        text.len() <= r.config.batch.max_inline_bytes,
        "{} > {}",
        text.len(),
        r.config.batch.max_inline_bytes
    );
}

/// r2 §3: an instruction version is a bounded digest-like token: a
/// 17,000-character one is refused at load.
#[test]
fn an_unbounded_instruction_version_is_refused() {
    let mut r = rig(&["incidents"]);
    r.config.sources[0].instructions_version = Some("v".repeat(17_000));
    assert!(r.config.validate().is_err());
    r.config.sources[0].instructions_version = Some("sha256:a b".into());
    assert!(r.config.validate().is_err());
    r.config.sources[0].instructions_version = Some(digest_like());
    assert!(r.config.validate().is_ok());
}

fn big_entry() -> serde_json::Value {
    json!({"producer_id": "p", "incident_id": "x", "processing_state": "open",
        "severity": "critical", "summary": "big", "detail": "d".repeat(70_000)})
}

/// r2 §4: evidence is in the content store before the original that names
/// it exists. A hand-over that fails holds the member, said in health, and
/// nothing is offered promising it; after a restart with the store
/// writable, the next step hands it over and only then admits it.
#[test]
fn evidence_is_handed_over_before_its_original_and_a_failure_waits() {
    let mut r = rig(&["incidents"]);
    let pinner = pinner_in(&r);
    std::fs::write(&pinner.store, b"not a directory").unwrap();
    std::fs::write(
        r.dir.path().join("incidents.json"),
        json!({"incidents": [big_entry()]}).to_string(),
    )
    .unwrap();
    let s = step_pinned(&mut r, &pinner);
    assert!(
        s.admitted.is_none(),
        "never offered promising unreadable evidence"
    );
    assert!(r.s.obs().originals.is_empty());
    assert!(
        r.health()["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x == "held:incidents"),
        "{}",
        r.health()
    );
    assert_eq!(r.body().backlog.len(), 1, "the member waits");
    // A restart: a new pinner over the same directories, the store fixed.
    std::fs::remove_file(&pinner.store).unwrap();
    let pinner = pinner_in(&r);
    r.s.advance(1_000);
    let (_, original) = step_pinned(&mut r, &pinner).admitted.expect("now admitted");
    let view = r.s.original(&original);
    assert!(view.text.contains("whole evidence attached"));
    let digest = r.body().pending.unwrap().members[0]
        .pinned
        .clone()
        .unwrap()
        .0;
    let hex = digest.strip_prefix("sha256:").unwrap();
    let whole: serde_json::Value =
        serde_json::from_slice(&std::fs::read(pinner.store.join(hex)).unwrap()).unwrap();
    assert_eq!(whole, big_entry());
    assert!(r.health()["sources"]["incidents"]["held"].is_null());
}

/// r2 §4: staged evidence lost before its offer is never promised: the
/// member says it was not kept and carries no attachment.
#[test]
fn lost_staged_evidence_is_never_promised() {
    let mut r = rig(&["incidents", "other"]);
    let pinner = pinner_in(&r);
    write(&r.dir, "other", &[("blocker", "warning", "open")]);
    step_pinned(&mut r, &pinner).admitted.expect("blocker");
    std::fs::write(
        r.dir.path().join("incidents.json"),
        json!({"incidents": [big_entry()]}).to_string(),
    )
    .unwrap();
    step_pinned(&mut r, &pinner);
    assert!(r.body().backlog[0].pinned.is_some(), "staged, waiting");
    std::fs::remove_dir_all(&pinner.staging).unwrap();
    r.answer();
    let (_, original) = step_pinned(&mut r, &pinner).admitted.expect("admitted");
    let view = r.s.original(&original);
    assert!(
        !view.text.contains("whole evidence attached"),
        "{}",
        view.text
    );
    assert!(view.text.contains("was not kept"));
    assert!(
        r.body()
            .pending
            .unwrap()
            .members
            .iter()
            .all(|m| m.pinned.is_none())
    );
}

/// r2 §4: one staging directory shared by two conversations: a step of one
/// never reclaims what the other staged.
#[test]
fn reclaim_never_touches_another_conversations_staging() {
    let mut r = rig(&["incidents", "other"]);
    let pinner = pinner_in(&r);
    write(&r.dir, "other", &[("blocker", "warning", "open")]);
    step_pinned(&mut r, &pinner).admitted.expect("blocker");
    std::fs::write(
        r.dir.path().join("incidents.json"),
        json!({"incidents": [big_entry()]}).to_string(),
    )
    .unwrap();
    step_pinned(&mut r, &pinner);
    assert_eq!(files_under(&pinner.staging), 1, "t staged its evidence");
    // A second conversation with its own configuration, the same pinner.
    r.s.conversation("u", "beta");
    let mut u = r.config.clone();
    u.conversation = "u".into();
    u.sources.truncate(1);
    let t = r.s.t();
    driver::prepare(&mut r.s.core, t, &u, 0).unwrap();
    let snap = driver::snapshot(&r.s.core, &u, 0).unwrap();
    let t = r.s.t();
    driver::step(&mut r.s.core, t, &u, snap, &[], Some(&pinner)).unwrap();
    assert_eq!(files_under(&pinner.staging), 1, "u reclaimed t's staging");
}

/// r2 §5: an operator re-offer offers the members whole: severity, the
/// source's text, the original task and the evidence, as a new original
/// that says it is offered again.
#[test]
fn an_operator_reoffer_offers_the_members_whole() {
    let mut r = rig(&["incidents"]);
    let pinner = pinner_in(&r);
    std::fs::write(
        r.dir.path().join("incidents.json"),
        json!({"incidents": [big_entry()]}).to_string(),
    )
    .unwrap();
    let (batch, first) = step_pinned(&mut r, &pinner).admitted.expect("a batch");
    let pin = |r: &Rig| r.body().pending.unwrap().members[0].pinned.clone();
    let first_pin = pin(&r);
    assert!(first_pin.is_some());
    r.serve(TurnResult::Interrupted {
        cause: InterruptCause::Requested,
        parts: Vec::new(),
    });
    step_pinned(&mut r, &pinner);
    assert_eq!(r.body().unreconciled.len(), 1);
    let generation =
        r.s.core
            .module_record(&c("t"), MODULE)
            .unwrap()
            .control_generation;
    let t = r.s.t();
    driver::reconcile(
        &mut r.s.core,
        t,
        &r.config,
        0,
        &batch,
        true,
        generation,
        Some(&pinner),
    )
    .unwrap();
    r.s.advance(1_000);
    let (_, again) = step_pinned(&mut r, &pinner)
        .admitted
        .expect("offered again");
    assert_ne!(again, first, "a new original, not the core's retry");
    let view = r.s.original(&again);
    assert!(
        view.text.contains("Offered again by the operator"),
        "{}",
        view.text
    );
    assert!(view.text.contains("[critical]"), "{}", view.text);
    assert!(view.text.contains("opened"));
    assert!(view.text.contains("whole evidence attached"));
    assert_eq!(pin(&r), first_pin, "the same evidence");
    assert!(r.body().unreconciled.is_empty());
}

/// r2 §5: a re-offer is refused, with nothing changed, after a later human
/// resolution of its original or when its members were not kept; one whose
/// item has closed since offers nothing again.
#[test]
fn a_reoffer_checks_resolution_and_refuses_what_it_cannot_offer_whole() {
    let mut r = rig(&["incidents"]);
    write(&r.dir, "incidents", &[("x", "critical", "open")]);
    let (batch, original) = r.step().admitted.expect("a batch");
    r.serve(TurnResult::Uncertain);
    r.step();
    let generation = |r: &Rig| {
        r.s.core
            .module_record(&c("t"), MODULE)
            .unwrap()
            .control_generation
    };
    // Its members were not kept (no evidence store): refused, unchanged.
    let g = generation(&r);
    let t = r.s.t();
    assert!(driver::reconcile(&mut r.s.core, t, &r.config, 0, &batch, true, g, None).is_err());
    assert_eq!(r.body().unreconciled.len(), 1);
    // A later human resolution: refused, the next step settles it.
    let t = r.s.t();
    r.s.core
        .resolve(t, &original, daimon_core::model::ResolveAction::Settled)
        .unwrap();
    let t = r.s.t();
    assert!(driver::reconcile(&mut r.s.core, t, &r.config, 0, &batch, false, g, None).is_err());
    assert_eq!(r.body().unreconciled.len(), 1);
    r.step();
    assert!(r.body().unreconciled.is_empty());

    // An item closed since: nothing of it is offered again.
    let mut r = rig(&["incidents"]);
    let pinner = pinner_in(&r);
    write(&r.dir, "incidents", &[("y", "critical", "open")]);
    let (batch, _) = step_pinned(&mut r, &pinner).admitted.expect("a batch");
    r.serve(TurnResult::Uncertain);
    step_pinned(&mut r, &pinner);
    write(&r.dir, "incidents", &[("y", "critical", "resolved")]);
    step_pinned(&mut r, &pinner)
        .admitted
        .expect("the clearance");
    let g = generation(&r);
    let t = r.s.t();
    driver::reconcile(
        &mut r.s.core,
        t,
        &r.config,
        0,
        &batch,
        true,
        g,
        Some(&pinner),
    )
    .unwrap();
    let body = r.body();
    assert!(body.backlog.iter().all(|o| o.again.is_none()));
    assert_eq!(body.outcomes.last().unwrap().phase, "resolved_since");
}

// ---- #1823 P5: liveness invariants at read time (design §9.5) ---------

fn violations(r: &Rig) -> Vec<(String, Option<String>, u64)> {
    let h = r.health();
    assert_eq!(
        h["liveness"]["schema"], "daimon.attention-liveness/v1",
        "{h}"
    );
    assert_eq!(h["liveness"]["checked_at"], r.s.now, "{h}");
    h["liveness"]["violations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            (
                v["invariant"].as_str().unwrap().to_string(),
                v["subject"].as_str().map(str::to_string),
                v["since"].as_u64().unwrap(),
            )
        })
        .collect()
}

/// Steps every `every` ms for `total` ms (the producer alive meanwhile).
fn live_for(r: &mut Rig, total: u64, every: u64) {
    let end = r.s.now + total;
    while r.s.now < end {
        r.s.advance(every);
        r.step();
    }
}

/// Invariant 1: a producer that stops ticking is raised from the committed
/// tick alone (health needs no tick thread), and clears once it ticks.
#[test]
fn a_stalled_producer_is_raised_at_read_time_and_clears_when_it_ticks() {
    let mut r = rig(&["incidents"]);
    r.step();
    let ticked = r.body().last_tick_at;
    assert!(violations(&r).is_empty(), "{}", r.health());
    r.s.advance(3 * r.config.interval_ms - 100);
    assert!(violations(&r).is_empty(), "inside 3 x interval");
    r.s.advance(200);
    assert_eq!(
        violations(&r),
        vec![("producer_stale".into(), Some("tick".into()), ticked)]
    );
    assert_eq!(r.health()["state"], "degraded");
    r.step();
    assert!(violations(&r).is_empty(), "{}", r.health());
}

/// Invariant 2: an occurrence retained behind a pending batch past its
/// bound is raised with when it was retained; never while paused.
#[test]
fn a_retained_occurrence_waiting_past_its_bound_is_raised_but_not_while_paused() {
    let mut r = rig(&["incidents"]);
    r.config.offer_within_ms = Some(5_000);
    r.prepare(0);
    write(&r.dir, "incidents", &[("i1", "warning", "open")]);
    assert!(r.step().admitted.is_some());
    write(
        &r.dir,
        "incidents",
        &[("i1", "warning", "open"), ("i2", "critical", "open")],
    );
    r.step();
    let retained = r.body().backlog[0].observed_at;
    live_for(&mut r, 4_000, 1_000);
    assert!(violations(&r).is_empty(), "{}", r.health());
    live_for(&mut r, 2_000, 1_000);
    assert_eq!(
        violations(&r),
        vec![("backlog_waiting".into(), Some("incidents".into()), retained)]
    );
    let t = r.s.t();
    driver::control(&mut r.s.core, t, &r.config, 0, true, None).unwrap();
    assert!(violations(&r).is_empty(), "paused: {}", r.health());
    assert_eq!(r.health()["state"], "paused");
}

/// Invariant 3: admitted work no turn began on is raised as no progress;
/// once its turn runs and still does not settle, as unsettled.
#[test]
fn admitted_work_without_progress_then_unsettled_is_raised_with_its_admission() {
    let mut r = rig(&["incidents"]);
    write(&r.dir, "incidents", &[("i1", "warning", "open")]);
    r.step();
    let pending = r.body().pending.unwrap();
    let bound = r.config.stuck_after_ms;
    live_for(&mut r, bound + 1_000, 2_000);
    assert_eq!(
        violations(&r),
        vec![(
            "admitted_without_progress".into(),
            Some(pending.id.clone()),
            pending.admitted_at
        )]
    );
    let sid = r.sid.clone();
    let _ = r.s.start(&sid);
    assert_eq!(
        violations(&r),
        vec![(
            "attention_unsettled".into(),
            Some(pending.id),
            pending.admitted_at
        )]
    );
}

/// Invariant 4: a source failing past ten minutes, since its first failure.
#[test]
fn a_source_failing_past_ten_minutes_is_raised_since_its_first_failure() {
    let mut r = rig(&["incidents"]);
    let failed = |r: &Rig| Observation {
        source: "incidents".into(),
        at: r.s.now,
        read: Read::Failed {
            reason: "gone".into(),
        },
    };
    let o = failed(&r);
    r.step_with(&[o]);
    let since = r.body().sources["incidents"].health.failing_since.unwrap();
    let end = r.s.now + daimon_attention::health::FAILING_AFTER_MS + 1_000;
    while r.s.now < end {
        r.s.advance(2_000);
        let o = failed(&r);
        r.step_with(&[o]);
    }
    assert_eq!(
        violations(&r),
        vec![("source_failing".into(), Some("incidents".into()), since)]
    );
    r.step();
    assert!(violations(&r).is_empty(), "a whole read clears it");
}
