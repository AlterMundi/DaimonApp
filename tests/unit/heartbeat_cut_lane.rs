//! A restart cuts the batch of one lane while it is handed to a Claude-served
//! general, and another lane waits (#2035 with #2052). What is proven unsent is
//! tried again, once; what may have arrived is not, and ends by order; nothing
//! holds any lane without an incident that says which order ends it.
use super::inbox_tests::{Stall, new_incident, resume_reports};
use super::*;
use crate::store::HeartbeatCommand as H;

#[derive(Clone, Copy, Debug, PartialEq)]
enum CutAt {
    /// Its turn had begun; no worker had the batch.
    Queued,
    /// The worker proved that it wrote nothing, and only the delivery says so.
    Unwritten,
    /// The same, and its execution says so too.
    UnwrittenExecution,
    /// It was committed to the native session.
    Sending,
}

struct Cut {
    x: Stall,
    batch: ReturnDispatch,
    delivery: String,
}

const REPORT: &str = "report:disks";

fn request(entry: SessionKey) -> crate::models::TurnRequest {
    crate::models::TurnRequest {
        session_key: entry,
        from_user_id: 100,
        prompt: "Batch".into(),
        runtime_instructions: None,
        attachments: vec![],
        review_mode: None,
        override_search_mode: None,
    }
}

impl Cut {
    /// The Reports batch is cut; a Messaging batch proven unsent waits.
    fn new(at: CutAt) -> Self {
        let mut x = Stall::new(true);
        x.run(2);
        assert_eq!(x.batches.len(), 2, "one of each lane");
        let find = |x: &Stall| {
            x.batches
                .iter()
                .find(|b| b.output.contains(REPORT))
                .cloned()
        };
        let batch = find(&x).unwrap();
        x.edit(|p| {
            for r in &mut p.native_returns {
                (r.attempts, r.local) = (1, None);
                r.retry_after = Some(0);
                if r.id == batch.id {
                    r.phase = "reserved".into();
                }
            }
        });
        x.s.conn
            .lock()
            .unwrap()
            .execute(
                "DELETE FROM bot_state WHERE key LIKE 'heartbeat_execution:%'",
                [],
            )
            .unwrap();
        let s = &x.s;
        let harness = crate::execution::Harness::Claude;
        let (record, _) = s
            .general_delivery_capture(
                100,
                x.e,
                "heartbeat_attention",
                &batch.id,
                1,
                harness,
                "Batch",
            )
            .unwrap();
        let delivery = record.id;
        assert!(s.general_delivery_queue(&delivery).unwrap());
        let local = s.general_delivery_begin(&delivery, &request(x.e)).unwrap();
        s.workflow_native_link_fresh(&batch.id, local).unwrap();
        s.workflow_native_submitting(&batch.id).unwrap();
        let physical = format!("claude-delivery:{local}");
        if at != CutAt::Queued {
            let native = Uuid::new_v4().to_string();
            let prepared =
                json!({"native_session_id":native,"native_session_scope":"a".repeat(64)});
            assert!(
                s.general_delivery_expose(&delivery, local, &json!({}), &prepared)
                    .unwrap()
            );
            s.heartbeat_native_started(local, &physical).unwrap();
            if at != CutAt::Sending {
                let outcome = json!({"phase":"not_submitted","sessionId":native,
                    "reason":"console_draft_not_submitted"});
                let phase = s
                    .general_delivery_finish(&delivery, local, &outcome)
                    .unwrap();
                assert_eq!(phase, "retained_unsent");
            }
            if at == CutAt::UnwrittenExecution {
                s.heartbeat_native_unwritten(local, &physical).unwrap();
            }
        }
        x.s.release_instance_lock().unwrap();
        let path = x._files.0.path().to_path_buf();
        x.s = Store::open(&path, &[100], &crate::store::tests::defaults()).unwrap();
        // From now on what is offered gets through, and mail keeps coming.
        (x.repaired, x.news) = (0, 5);
        Self { x, batch, delivery }
    }
    fn returned(&self, id: &str) -> WorkflowReturn {
        let p = self.x.parent();
        p.native_returns.into_iter().find(|r| r.id == id).unwrap()
    }
    fn waiting(&self) -> String {
        let other = self.x.batches.iter().find(|b| b.id != self.batch.id);
        other.unwrap().id.clone()
    }
    fn retry(&self) -> Vec<(String, u8)> {
        let tried = self.x.s.heartbeat_returns_recover_unsent(100, self.x.e);
        tried
            .unwrap()
            .into_iter()
            .map(|t| (t.id, t.attempts))
            .collect()
    }
    fn due(&mut self) {
        self.x.edit(|p| {
            for r in &mut p.native_returns {
                r.retry_after = r.retry_after.map(|_| 0);
            }
        });
    }
    /// The batch that is being tried gets through.
    fn through(&mut self, id: &str) {
        self.x.edit(|p| {
            let r = p.native_returns.iter_mut().find(|r| r.id == id).unwrap();
            r.phase = "accepted_terminal_reviewed".into();
            r.reported_revision = r.envelope["revision"].as_str().map(str::to_owned);
            for offer in r.envelope["offers"].as_array().unwrap() {
                let of = |field: &str| offer[field].as_str().unwrap().to_owned();
                p.seen.insert(of("key"), of("revision"));
            }
        });
    }
    fn reason(&self, lane: &str) -> Value {
        let conn = self.x.s.conn.lock().unwrap();
        let session = {
            let (session, _) =
                super::super::super::presentation::entry_on(&conn, 100, self.x.e).unwrap();
            session
        };
        let p = load(&conn, 100, session).unwrap().unwrap();
        let control = control_on(&conn, 100, session).unwrap().unwrap();
        let now = self.x.start + self.x.minute * 60_000;
        lane_health_on(&conn, &p, &control, None, now).unwrap()[lane]["reason"].clone()
    }
    fn settle(&self) {
        self.x
            .s
            .general_delivery_settle(100, self.x.e, &self.delivery, "Seen ended in the console")
            .unwrap();
    }
    fn incidents(&self) -> Vec<Value> {
        let conn = self.x.s.conn.lock().unwrap();
        let mut q = conn
            .prepare("SELECT payload FROM goal_recovery_alert_outbox ORDER BY rowid")
            .unwrap();
        q.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|raw| serde_json::from_str(&raw.unwrap()).unwrap())
            .collect()
    }
    /// How many batches have carried each revision of each source, leaving out
    /// those that were retired unsent.
    fn assert_no_source_twice(&self) {
        let mut carried = BTreeMap::<(String, String), usize>::new();
        for r in self.x.parent().native_returns {
            if r.phase == "retired_unsent" {
                continue;
            }
            for offer in r.envelope["offers"].as_array().unwrap() {
                let of = |field: &str| offer[field].as_str().unwrap().to_owned();
                *carried.entry((of("key"), of("revision"))).or_default() += 1;
            }
        }
        assert!(carried.values().all(|n| *n == 1), "{carried:?}");
    }
    /// Both lanes offer what is new, and only that.
    fn assert_both_lanes_go_on(&mut self) {
        let before = self.x.batches.len();
        new_incident(&self.x, "i-2");
        self.x.run(6);
        let fresh = &self.x.batches[before..];
        let of = |what: &str| fresh.iter().filter(|b| b.output.contains(what)).count();
        assert_eq!(of(REPORT), 1, "{fresh:?}");
        assert!(of("matrix-inbox:") > 0, "{fresh:?}");
        for lane in ["messaging", "reports"] {
            assert_eq!(self.reason(lane), Value::Null, "{lane}");
        }
        self.assert_no_source_twice();
    }
}

#[test]
fn a_cut_batch_proven_unwritten_is_tried_again_once_and_its_lane_alone_waits() {
    for at in [CutAt::Queued, CutAt::Unwritten, CutAt::UnwrittenExecution] {
        let mut cut = Cut::new(at);
        let (id, waiting) = (cut.batch.id.clone(), cut.waiting());
        // The first check after the restart writes what the journal proves.
        cut.x.run(1);
        assert_eq!(cut.returned(&id).phase, "retained_unsent", "{at:?}");
        assert!(resume_reports(&cut.x)["unsettled_delivery"].is_null());
        cut.due();
        // One at a time, each once.
        let mut tried = vec![];
        for _ in 0..2 {
            let next = cut.retry();
            assert_eq!(next.len(), 1, "{at:?}");
            cut.through(&next[0].0);
            tried.extend(next);
        }
        tried.sort();
        let mut expected = vec![(id, 2), (waiting, 2)];
        expected.sort();
        assert_eq!(tried, expected, "{at:?}");
        assert!(cut.retry().is_empty());
        cut.assert_both_lanes_go_on();
        assert!(cut.incidents().is_empty(), "{at:?}");
    }
}

#[test]
fn a_cut_batch_that_fails_until_it_is_out_of_attempts_is_offered_again_once() {
    let mut cut = Cut::new(CutAt::Unwritten);
    let id = cut.batch.id.clone();
    cut.x.run(1);
    cut.x.edit(|p| {
        let r = p.native_returns.iter_mut().find(|r| r.id == id).unwrap();
        (r.attempts, r.retry_after) = (3, None);
    });
    cut.x.run(12);
    assert_eq!(cut.returned(&id).phase, "retired_unsent");
    let offered = |b: &&ReturnDispatch| b.output.contains(REPORT);
    assert_eq!(cut.x.batches.iter().filter(offered).count(), 2);
    cut.assert_no_source_twice();
}

#[test]
fn a_cut_batch_that_may_have_arrived_and_its_delivery_end_by_their_two_orders() {
    for settled_first in [false, true] {
        let mut cut = Cut::new(CutAt::Sending);
        let (id, waiting) = (cut.batch.id.clone(), cut.waiting());
        let offered = cut.x.batches.len();
        cut.x.run(20);
        assert_eq!(cut.returned(&id).phase, "uncertain");
        // The conversation takes nothing, and what waits loses no attempt.
        assert_eq!(cut.x.batches.len(), offered);
        assert!(cut.retry().is_empty());
        assert_eq!(cut.returned(&waiting).attempts, 1);
        // Before its bound no order ends it.
        assert_eq!(resume_reports(&cut.x)["ended"], json!([]));
        cut.x.run(20);
        let told = cut.incidents();
        let reports: Vec<_> = told
            .iter()
            .filter(|i| i["phase"] == "heartbeat_reports")
            .collect();
        assert_eq!(reports.len(), 1, "{told:?}");
        let settle = format!("general settle-uncertain {} EVIDENCE", cut.delivery);
        for incident in &told {
            let action = incident["action"].as_str().unwrap();
            assert!(action.len() <= 500, "{incident}");
            assert!(
                action.contains("heartbeat resume-lane reports"),
                "{incident}"
            );
            assert!(action.contains(&settle), "{incident}");
            assert!(incident["summary"].as_str().unwrap().len() <= 280);
        }

        if settled_first {
            cut.settle();
            assert!(cut.retry().is_empty(), "its execution is still unresolved");
        }
        let done = resume_reports(&cut.x);
        assert_eq!(done["ended"][0]["return_id"], id, "{done}");
        assert_eq!(done["ended"][0]["may_have_been_delivered"], true);
        assert_eq!(done["ended"][0]["sources_offered_again"], false);
        assert_eq!(done["still_held"], json!([]));
        if settled_first {
            assert!(done["unsettled_delivery"].is_null(), "{done}");
        } else {
            // The lane is free, the general is not, and the answer says so.
            assert_eq!(done["unsettled_delivery"]["delivery_id"], cut.delivery);
            cut.x.run(4);
            assert!(cut.retry().is_empty());
            assert_eq!(cut.returned(&waiting).attempts, 1);
            for lane in ["messaging", "reports"] {
                assert!(!cut.reason(lane).is_null(), "{lane} is not silent");
            }
            assert_eq!(cut.reason("reports"), "general_delivery_uncertain");
            cut.settle();
        }
        // The other lane's batch goes on where it was; the cut one never again.
        cut.due();
        assert_eq!(cut.retry(), [(waiting.clone(), 2)]);
        cut.through(&waiting);
        assert!(cut.retry().is_empty());
        cut.assert_both_lanes_go_on();
        assert_eq!(cut.returned(&id).phase, "accepted_terminal_unreviewed");
        let reports = cut.x.told("reports");
        assert_eq!(reports.last().unwrap().1, 2, "resolved: {reports:?}");
    }
}

#[test]
fn an_uncertain_delivery_of_other_work_is_told_with_the_order_that_ends_it() {
    let mut cut = Cut::new(CutAt::Sending);
    let (id, waiting) = (cut.batch.id.clone(), cut.waiting());
    // The delivery is of other work: no batch is without an outcome.
    let local = cut.returned(&id).local.unwrap();
    cut.x.run(1);
    cut.x.edit(|p| {
        p.native_returns.retain(|r| r.id != id);
        p.native_returns.retain(|r| r.id != waiting);
    });
    cut.x
        .s
        .conn
        .lock()
        .unwrap()
        .execute(
            "DELETE FROM bot_state WHERE key='heartbeat_execution:'||?1",
            [local],
        )
        .unwrap();
    cut.x.run(20);
    assert_eq!(cut.reason("reports"), Value::Null);
    cut.x.run(20);
    assert_eq!(cut.reason("reports"), "general_delivery_uncertain");
    let order = format!("general settle-uncertain {} EVIDENCE", cut.delivery);
    let told = cut.incidents();
    assert_eq!(cut.x.told("reports").len(), 1, "{told:?}");
    for incident in &told {
        let action = incident["action"].as_str().unwrap();
        assert!(action.contains(&order), "{incident}");
        assert!(action.len() <= 500, "{incident}");
    }
    cut.settle();
    cut.x.run(3);
    assert_eq!(cut.reason("reports"), Value::Null);
    assert_eq!(cut.x.told("reports").last().unwrap().1, 2, "resolved");
}

/// Known unsent by its label, but its turn named a native session and nothing
/// proves that it wrote nothing: it is never tried again, so its lane may not
/// wait for a retry that will not come.
#[test]
fn a_batch_called_unsent_without_proof_ends_by_the_order_of_its_lane() {
    let mut cut = Cut::new(CutAt::Unwritten);
    let id = cut.batch.id.clone();
    let waiting = cut.waiting();
    cut.x.run(1);
    cut.through(&waiting);
    cut.x
        .s
        .conn
        .lock()
        .unwrap()
        .execute(
            "DELETE FROM bot_state WHERE key LIKE 'claude_console_unreleased:%'",
            [],
        )
        .unwrap();
    cut.due();
    assert!(cut.retry().is_empty());
    let held = resume_reports(&cut.x)["still_held"][0].clone();
    assert!(
        held["why"]
            .as_str()
            .unwrap()
            .contains("may have been delivered")
    );
    let before = cut.x.batches.len();
    cut.x.run(40);
    assert!(cut.x.batches.len() > before, "the other lane goes on");
    assert_eq!(cut.reason("reports"), "batch_without_outcome");
    assert_eq!(cut.reason("messaging"), Value::Null);
    let done = resume_reports(&cut.x);
    assert_eq!(done["ended"][0]["return_id"], id, "{done}");
    assert_eq!(done["ended"][0]["may_have_been_delivered"], true);
    cut.assert_both_lanes_go_on();
    let status = cut.x.s.heartbeat_control(100, cut.x.e, H::Status).unwrap();
    assert_eq!(status["producer"]["pending"], false);
}
