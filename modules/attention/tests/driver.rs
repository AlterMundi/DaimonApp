//! The shared driver against the real core (#1823, design §5, §9.1, §10.2):
//! sources, gate, backlog, batching and outcomes, all in the
//! conversation's module record.

#![allow(missing_docs)]

#[path = "../../../crates/daimon-core/tests/common/mod.rs"]
mod common;

use common::{Sim, c};
use daimon_attention::config::{BacklogLimits, BatchLimits, Projection, Severity};
use daimon_attention::driver::{self, MODULE, Stepped};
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
    Rig {
        s,
        sid,
        dir,
        config,
    }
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

    fn step_with(&mut self, obs: &[Observation]) -> Stepped {
        let t = self.s.t();
        let r = driver::step(&mut self.s.core, t, &self.config, 0, obs, None).unwrap();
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

/// #1797's semantics: a batch a Stop or a hold interrupted is dropped and
/// offered again (a new admission); one left uncertain frees the slot, is
/// kept unreconciled and raised, never offered again nor dismissed by age.
#[test]
fn dropped_batches_return_and_uncertain_ones_are_kept_unreconciled() {
    let mut r = rig(&["incidents"]);
    write(&r.dir, "incidents", &[("i1", "warning", "open")]);
    r.step().admitted.expect("a1");
    let first = r.body().pending.unwrap();
    r.serve(TurnResult::Interrupted {
        cause: InterruptCause::Hold,
        parts: Vec::new(),
    });
    let s = r.step();
    assert_eq!(s.settled.unwrap().review, Review::Dropped);
    let again = r.body().pending.expect("offered again");
    assert_eq!(again.id, first.id, "the same membership");
    assert_eq!(again.admission, 2);
    assert_ne!(again.dedup, first.dedup);
    // Uncertain: the slot is freed, the batch kept, nothing resent.
    r.serve(TurnResult::Uncertain);
    let s = r.step();
    assert_eq!(s.settled.unwrap().review, Review::Unreviewed);
    let body = r.body();
    assert!(body.pending.is_none());
    assert_eq!(body.unreconciled.len(), 1);
    r.s.advance(10 * 60_000);
    assert!(r.step().admitted.is_none(), "never resent");
    assert_eq!(r.health()["state"], "degraded");
    let originals = r.s.obs().originals;
    assert!(
        originals.iter().all(|o| o.outcome != "resolved"),
        "never dismissed"
    );
    // The next change is offered.
    write(&r.dir, "incidents", &[("i1", "critical", "open")]);
    assert!(r.step().admitted.is_some());
}

/// Design §5.4: the wake budget refuses a new batch above it; the backlog
/// keeps the work and health says throttled.
#[test]
fn the_wake_budget_throttles_new_batches() {
    let mut r = rig(&["incidents"]);
    r.config.max_wakes_per_hour = 1;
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
    let t = r.s.t();
    driver::step(&mut r.s.core, t, &r.config, 2, &[], None).unwrap();
    write(&r.dir, "incidents", &[("i1", "warning", "open")]);
    let obs = r.read();
    let t = r.s.t();
    let refused = driver::step(&mut r.s.core, t, &r.config, 1, &obs, None);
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
    r.step().admitted.expect("the first slot at once");
    for _ in 0..10 {
        r.s.advance(1_000);
        r.step();
    }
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
