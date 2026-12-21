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
        max_wakes_per_hour: 12,
        batch: BatchLimits::default(),
        backlog: BacklogLimits::default(),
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
    let left = std::fs::read_dir(&stage).map_or(0, Iterator::count);
    assert_eq!(left, 0, "staged evidence left behind");
}
