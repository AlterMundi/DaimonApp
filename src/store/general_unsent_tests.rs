//! A general delivery whose worker proved that it wrote nothing: the session
//! of the turn before it stays usable on every path, and anything that may
//! have reached the session still fences it.
use super::tests::{prepared, request, setup};
use super::*;
use crate::store::ConversationInput;
use serde_json::json;

const DRAFT: &str = "console_draft_not_submitted";
const NOT_RECORDED: &str = "gateway_submission_not_recorded";

struct General {
    file: tempfile::NamedTempFile,
    store: Store,
    key: SessionKey,
    body: Value,
    native: String,
}

impl General {
    fn new() -> Self {
        let (file, store, key) = setup();
        Self {
            file,
            store,
            key,
            body: json!({"beingRef":"fixture","embodimentId":"claude","incarnationId":"one"}),
            native: Uuid::new_v4().to_string(),
        }
    }

    /// The Gateway stops and another one opens the same store.
    fn restarted(self) -> Self {
        self.store.release_instance_lock().unwrap();
        let Self {
            file,
            store,
            key,
            body,
            native,
        } = self;
        drop(store);
        let store = Store::open(file.path(), &[100], &crate::store::tests::defaults()).unwrap();
        Self {
            file,
            store,
            key,
            body,
            native,
        }
    }

    fn human(&self) -> (ConversationInput, i64) {
        let binding = self
            .store
            .execution_binding(self.key, 100)
            .unwrap()
            .unwrap();
        let destination = crate::interaction::MatrixDestination::Body {
            being_ref: format!("dm:being:v1:{}", "A".repeat(43)),
            embodiment_id: "embodiment:fixture".into(),
        };
        let id = Uuid::new_v4().to_string();
        let (input, _) = self
            .store
            .capture_portable_turn(
                100,
                self.key,
                &binding.revision,
                &id,
                "Work",
                &destination,
                None,
                Vec::new(),
                None,
            )
            .unwrap();
        assert!(self.store.queue_portable_turn(&input).unwrap());
        assert!(
            self.store
                .conversation_input_claim_queue_start(100, &id)
                .unwrap()
        );
        let local = self
            .store
            .begin_portable_turn(&input, &request(self.key, "Work"))
            .unwrap();
        (input, local)
    }

    fn human_completes(&self) {
        let (input, local) = self.human();
        assert!(
            self.store
                .expose_portable_turn(&input, local, &self.body, &prepared(&self.native), None)
                .unwrap()
        );
        self.store
            .finish_portable_turn(&input, local, &json!({"phase":"completed","text":"Done"}))
            .unwrap();
    }

    fn capture(&self, source: &str) -> String {
        self.store
            .general_delivery_capture(
                100,
                self.key,
                "topic_failure_alert",
                source,
                1,
                Harness::Claude,
                "Notice",
            )
            .unwrap()
            .0
            .id
    }

    /// A notice that Gateway committed to `native`, with its running turn.
    fn sending(&self, id: &str, native: &str) -> i64 {
        assert!(self.store.general_delivery_queue(id).unwrap());
        let local = self
            .store
            .general_delivery_begin(id, &request(self.key, "Notice"))
            .unwrap();
        assert!(
            self.store
                .general_delivery_expose(id, local, &self.body, &prepared(native))
                .unwrap()
        );
        local
    }

    fn phase(&self, id: &str) -> String {
        self.store.general_delivery(id).unwrap().unwrap().phase
    }

    /// The session the next human turn, the next delivery and the next routed
    /// turn resume, when it is also the one the topic's fence asks for.
    fn next(&self) -> [Option<String>; 3] {
        let (input, local) = self.human();
        let fence = self.store.topic_native_predecessor(local).unwrap();
        let held = |session: Option<String>| session.filter(|s| Some(s) == fence.as_ref());
        let human = held(
            self.store
                .prior_portable_session(&input, local, &self.body)
                .unwrap()
                .map(|c| c.session_id),
        );
        let routed = held(
            self.store
                .routed_claude_continuations(local, &self.body, false)
                .unwrap()
                .first()
                .map(|c| c.session_id.clone()),
        );
        let refused = json!({"phase":"not_submitted","reason":"topic_native_session_unavailable"});
        self.store
            .finish_portable_turn(&input, local, &refused)
            .unwrap();
        let id = self.capture(&format!("next:{local}"));
        assert!(self.store.general_delivery_queue(&id).unwrap());
        let local = self
            .store
            .general_delivery_begin(&id, &request(self.key, "Notice"))
            .unwrap();
        let delivery = held(
            self.store
                .general_delivery_resume(&id, local, &self.body)
                .unwrap()
                .map(|c| c.session_id),
        );
        self.store
            .general_delivery_finish(&id, local, &refused)
            .unwrap();
        [human, delivery, routed]
    }

    fn resumed(&self) -> [Option<String>; 3] {
        [(); 3].map(|()| Some(self.native.clone()))
    }
}

/// 2026-12-24: a completed turn, an automatic notice with no execution root
/// whose draft was never submitted, and a person's message, which was refused
/// because no turn could name the session any more.
#[test]
fn a_notice_never_written_leaves_the_session_of_the_turn_before_it() {
    for reason in [DRAFT, NOT_RECORDED] {
        let general = General::new();
        general.human_completes();
        let id = general.capture("open");
        let local = general.sending(&id, &general.native);
        let mut outcome = json!({"phase":"not_submitted","reason":reason});
        if reason == DRAFT {
            outcome["sessionId"] = json!(general.native);
        }
        let phase = general
            .store
            .general_delivery_finish(&id, local, &outcome)
            .unwrap();
        assert_eq!(phase, "retained_unsent", "{reason}");
        assert_eq!(general.next(), general.resumed(), "{reason}");

        // Known unsent: it is delivered later, once, in the same session.
        let again = general.sending(&id, &general.native);
        assert!(again > local);
        assert_eq!(
            general
                .store
                .general_delivery_finish(&id, again, &json!({"phase":"completed","text":"Seen."}))
                .unwrap(),
            "delivered"
        );
        assert!(!general.store.general_delivery_queue(&id).unwrap());
        assert_eq!(general.next(), general.resumed(), "{reason}");
    }
}

/// A message of the person that its worker never wrote is the same case.
#[test]
fn a_human_message_never_written_leaves_the_session_too() {
    for reason in [DRAFT, NOT_RECORDED] {
        let general = General::new();
        general.human_completes();
        let (input, local) = general.human();
        assert!(
            general
                .store
                .expose_portable_turn(
                    &input,
                    local,
                    &general.body,
                    &prepared(&general.native),
                    None
                )
                .unwrap()
        );
        let mut outcome = json!({"phase":"not_submitted","reason":reason});
        if reason == DRAFT {
            outcome["sessionId"] = json!(general.native);
        }
        general
            .store
            .finish_portable_turn(&input, local, &outcome)
            .unwrap();
        assert_eq!(general.next(), general.resumed(), "{reason}");
    }
}

/// The first turn of a session wrote nothing: there is no session to keep, so
/// the next turn starts one instead of waiting for it.
#[test]
fn a_first_notice_never_written_fences_nothing() {
    let general = General::new();
    let id = general.capture("open");
    let local = general.sending(&id, &general.native);
    general
        .store
        .general_delivery_finish(
            &id,
            local,
            &json!({"phase":"not_submitted","reason":DRAFT,"sessionId":general.native}),
        )
        .unwrap();
    let (_, next) = general.human();
    assert_eq!(general.store.topic_native_predecessor(next).unwrap(), None);
}

#[test]
fn a_notice_that_may_have_been_written_still_fences_the_session() {
    let other = Uuid::new_v4().to_string();
    for (case, steered) in [
        (json!({"phase":"uncertain","reason":DRAFT}), false),
        (
            json!({"phase":"uncertain","reason":"console_original_write_unconfirmed"}),
            false,
        ),
        (
            json!({"phase":"not_submitted","reason":"claude_session_changed"}),
            false,
        ),
        (
            json!({"phase":"not_submitted","reason":DRAFT,"sessionId":other}),
            false,
        ),
        // Another input entered the same turn.
        (json!({"phase":"not_submitted","reason":DRAFT}), true),
    ] {
        let general = General::new();
        general.human_completes();
        let id = general.capture("open");
        let local = general.sending(&id, &general.native);
        if steered {
            let steer = general.capture("steer");
            assert!(
                general
                    .store
                    .general_delivery_steer_begin(&steer, local)
                    .unwrap()
            );
        }
        let mut outcome = case.clone();
        if outcome.get("sessionId").is_none() {
            outcome["sessionId"] = json!(general.native);
        }
        assert_eq!(
            general
                .store
                .general_delivery_finish(&id, local, &outcome)
                .unwrap(),
            "uncertain",
            "{case} {steered}"
        );
        assert!(!general.store.general_delivery_queue(&id).unwrap());
        assert_eq!(general.next(), [None, None, None], "{case} {steered}");
    }
}

/// What an earlier release left: the notice `uncertain`, with the reason of
/// its worker. Opening the store settles it, never sends it again, and leaves
/// any other uncertain notice as it was. One that its owner settled by hand
/// keeps the evidence they gave.
#[test]
fn a_recorded_unsent_notice_is_settled_when_the_store_opens() {
    for (reason, by_owner, freed) in [
        (Some(DRAFT), false, true),
        (Some(NOT_RECORDED), false, true),
        (Some(DRAFT), true, true),
        (Some("native_failure_receipt_missing"), false, false),
        (None, false, false),
    ] {
        let general = General::new();
        general.human_completes();
        let id = general.capture("open");
        let local = general.sending(&id, &general.native);
        {
            let conn = general.store.conn.lock().unwrap();
            conn.execute(
                "UPDATE turns SET status='failed',completed_at=?2 WHERE id=?1",
                params![local, now_string()],
            )
            .unwrap();
            conn.execute(
                "UPDATE general_deliveries SET phase='uncertain' WHERE id=?1",
                [&id],
            )
            .unwrap();
            conn.execute("UPDATE sessions SET busy=0", []).unwrap();
            if let Some(reason) = reason {
                conn.execute(
                    "INSERT INTO turn_failure_reasons(turn_id,reason) VALUES(?1,?2)",
                    params![local, reason],
                )
                .unwrap();
            }
        }
        if by_owner {
            general
                .store
                .general_delivery_settle(100, general.key, &id, "Seen by the owner")
                .unwrap();
        }
        let general = general.restarted().restarted();
        let case = format!("{reason:?} {by_owner}");
        if freed {
            assert_eq!(general.phase(&id), "settled", "{case}");
            assert_eq!(general.next(), general.resumed(), "{case}");
            let listed = general
                .store
                .general_deliveries(100, general.key, 64)
                .unwrap();
            let row = listed.iter().find(|row| row["id"] == id).unwrap();
            assert_eq!(row["settlement"]["replayed"], false, "{case}");
            assert_eq!(
                row["settlement"]["evidence"],
                if by_owner {
                    "Seen by the owner".to_owned()
                } else {
                    format!("worker outcome {}", reason.unwrap())
                },
                "{case}"
            );
        } else {
            assert_eq!(general.phase(&id), "uncertain", "{case}");
            assert_eq!(general.next(), [None, None, None], "{case}");
        }
        assert!(!general.store.general_delivery_queue(&id).unwrap());
    }
}

fn guard(general: &General, resumes: bool) -> usize {
    general
        .store
        .turn_failure_guard_prepare(
            100,
            None,
            Utc::now().timestamp(),
            &crate::store::NoticeVoice {
                spanish: true,
                general: Some(general.key),
                general_quota_resumes: resumes,
            },
        )
        .unwrap()
        .len()
}

/// Every notice still to send, sent and finished as the journal does.
fn publish(general: &General) -> Vec<String> {
    std::iter::from_fn(|| {
        let claimed = general
            .store
            .topic_publication_claim(general.key, 100)
            .unwrap()?;
        assert_eq!(claimed.kind, "turn_failure_notice");
        assert!(claimed.direct);
        general
            .store
            .topic_publication_parts(claimed.id, std::slice::from_ref(&claimed.body))
            .unwrap();
        assert!(
            general
                .store
                .topic_publication_reserve(claimed.id, 0)
                .unwrap()
        );
        general
            .store
            .topic_publication_receipt(claimed.id, 0, Some(claimed.id), false)
            .unwrap();
        general.store.topic_publication_finish(claimed.id).unwrap();
        Some(claimed.body)
    })
    .collect()
}

fn refuse_human(general: &General) {
    let (input, local) = general.human();
    general
        .store
        .finish_portable_turn(
            &input,
            local,
            &json!({"phase":"not_submitted","reason":"topic_native_session_unavailable"}),
        )
        .unwrap();
}

fn refuse_automatic(general: &General, source: &str) {
    let id = general.capture(source);
    assert!(general.store.general_delivery_queue(&id).unwrap());
    let local = general
        .store
        .general_delivery_begin(&id, &request(general.key, "Notice"))
        .unwrap();
    general
        .store
        .general_delivery_finish(
            &id,
            local,
            &json!({"phase":"not_submitted","reason":"topic_native_session_unavailable"}),
        )
        .unwrap();
}

/// 2026-12-24: the episode was told, and the message that the person wrote
/// after that was refused without a word.
#[test]
fn each_message_refused_in_an_episode_is_told_once() {
    let mut general = General::new();
    for source in ["one", "two", "three"] {
        refuse_automatic(&general, source);
    }
    assert_eq!(guard(&general, false), 1);
    let episode = publish(&general);
    assert_eq!(episode.len(), 1, "{episode:?}");

    for _ in 0..2 {
        refuse_human(&general);
        assert_eq!(guard(&general, false), 1);
        let told = publish(&general);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("no tomó este mensaje"), "{told:?}");
        assert!(
            told[0].contains("la sesión no estaba disponible"),
            "{told:?}"
        );
        assert!(told[0].contains("Hace falta que lo mandes de nuevo"));
        assert!(told[0].ends_with("«Work»"), "{told:?}");
    }

    // Another round, a restart and another automatic input tell nothing more.
    assert_eq!(guard(&general, false), 0);
    general = general.restarted();
    assert_eq!(guard(&general, false), 0);
    refuse_automatic(&general, "four");
    assert_eq!(guard(&general, false), 0);
    assert_eq!(publish(&general), Vec::<String>::new());
}

/// A message still queued when the Gateway stopped never got its turn.
#[test]
fn a_message_that_a_restart_dropped_is_told_once() {
    let general = General::new();
    general.human_completes();
    general.human();
    let general = general.restarted();
    assert_eq!(guard(&general, false), 1);
    assert_eq!(publish(&general).len(), 1);
    let general = general.restarted();
    assert_eq!(guard(&general, false), 0);
}

#[test]
fn a_message_the_person_stopped_or_that_may_have_arrived_is_not_called_refused() {
    let general = General::new();
    let (input, local) = general.human();
    general.store.mark_person_stopped(local).unwrap();
    general
        .store
        .finish_portable_turn(&input, local, &Value::Null)
        .unwrap();
    let (input, local) = general.human();
    assert!(
        general
            .store
            .expose_portable_turn(
                &input,
                local,
                &general.body,
                &prepared(&general.native),
                None
            )
            .unwrap()
    );
    general
        .store
        .finish_portable_turn(&input, local, &Value::Null)
        .unwrap();
    assert_eq!(guard(&general, false), 0);
}

/// Refused for the usage limit: it waits only where something takes it up
/// again; elsewhere the person has to send it again.
#[test]
fn a_message_that_waits_for_quota_says_so() {
    for (resumes, says) in [
        (true, "se retoma solo cuando haya cupo"),
        (false, "Hace falta que lo mandes de nuevo"),
    ] {
        let general = General::new();
        let (input, local) = general.human();
        assert!(
            general
                .store
                .expose_portable_turn(
                    &input,
                    local,
                    &general.body,
                    &prepared(&general.native),
                    None
                )
                .unwrap()
        );
        general
            .store
            .finish_portable_turn(
                &input,
                local,
                &json!({"phase":"subscription_limited","sessionId":general.native,
                    "workObserved":false,"terminalObserved":true,"limit":{"window":"five_hour",
                        "resets_at":Utc::now().timestamp()+3600}}),
            )
            .unwrap();
        assert_eq!(guard(&general, resumes), 1);
        let told = publish(&general);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains(says), "{told:?}");
    }
}
