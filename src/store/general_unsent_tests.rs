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

    /// A message written in Telegram, with its running turn.
    fn human(&self) -> (ConversationInput, i64) {
        let input = self.queued(true);
        let local = self
            .store
            .begin_portable_turn(&input, &request(self.key, "Work"))
            .unwrap();
        (input, local)
    }

    /// A message in the queue whose turn has not begun.
    fn queued(&self, telegram: bool) -> ConversationInput {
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
        if telegram {
            self.store.general_telegram_origin(&id, 700).unwrap();
        }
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
                None,
            )
            .unwrap();
        assert!(self.store.queue_portable_turn(&input).unwrap());
        assert!(
            self.store
                .conversation_input_claim_queue_start(100, &id)
                .unwrap()
        );
        input
    }

    fn human_completes(&self) {
        let (input, local) = self.human();
        assert!(
            self.store
                .expose_portable_turn(&input, local, &self.body, &prepared(&self.native), None)
                .unwrap()
        );
        self.store
            .finish_portable_turn(
                &input,
                local,
                &json!({"phase":"completed","text":"Done"}),
                true,
            )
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
            .finish_portable_turn(&input, local, &refused, true)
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
            .finish_portable_turn(&input, local, &outcome, true)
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

/// Only what the worker proved at the end of the turn says that nothing was
/// written. The recorded reason alone does not: the same one stays from an
/// outcome that named another session or was uncertain. However often the store
/// opens, such a notice keeps its fence until its owner settles it.
#[test]
fn opening_the_store_never_settles_an_uncertain_notice() {
    let other = Uuid::new_v4().to_string();
    for outcome in [
        json!({"phase":"uncertain","reason":DRAFT}),
        json!({"phase":"not_submitted","reason":DRAFT,"sessionId":other}),
        json!({"phase":"uncertain","reason":NOT_RECORDED}),
        json!({"phase":"not_submitted","reason":NOT_RECORDED,"sessionId":other}),
    ] {
        let general = General::new();
        general.human_completes();
        let id = general.capture("open");
        let local = general.sending(&id, &general.native);
        assert_eq!(
            general
                .store
                .general_delivery_finish(&id, local, &outcome)
                .unwrap(),
            "uncertain",
            "{outcome}"
        );
        let general = general.restarted().restarted();
        assert_eq!(general.phase(&id), "uncertain", "{outcome}");
        assert_eq!(general.next(), [None, None, None], "{outcome}");
        assert!(!general.store.general_delivery_queue(&id).unwrap());

        general
            .store
            .general_delivery_settle(100, general.key, &id, "Seen by the owner")
            .unwrap();
        let general = general.restarted();
        assert_eq!(general.phase(&id), "settled", "{outcome}");
        let (input, local) = general.human();
        let next = general
            .store
            .prior_portable_session(&input, local, &general.body)
            .unwrap()
            .map(|c| c.session_id);
        assert_eq!(next.as_ref(), Some(&general.native), "{outcome}");
        assert_eq!(
            general.store.topic_native_predecessor(local).unwrap(),
            next,
            "{outcome}"
        );
    }
}

/// What the worker did prove is kept over the same two openings.
#[test]
fn a_proven_unsent_notice_stays_so_when_the_store_opens() {
    let general = General::new();
    general.human_completes();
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
    let general = general.restarted().restarted();
    assert_eq!(general.phase(&id), "retained_unsent");
    assert_eq!(general.next(), general.resumed());
}

fn guard(general: &General) -> usize {
    guard_shown(general, false)
}

fn guard_shown(general: &General, projected: bool) -> usize {
    general
        .store
        .turn_failure_guard_prepare(
            100,
            None,
            Utc::now().timestamp(),
            &crate::store::NoticeVoice {
                spanish: true,
                general: Some(general.key),
                general_projected: projected,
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
        assert!(
            ["turn_failure_notice", "uncertain_original_notice"].contains(&claimed.kind.as_str())
        );
        assert!(claimed.direct);
        let parts = general
            .store
            .topic_publication_parts(claimed.id, std::slice::from_ref(&claimed.body))
            .unwrap();
        // What goes out is the prepared part, not the body it was made from.
        assert_eq!(parts.len(), 1);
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
        Some(parts[0].1.clone())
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
            true,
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
    assert_eq!(guard(&general), 1);
    let episode = publish(&general);
    assert_eq!(episode.len(), 1, "{episode:?}");

    for _ in 0..2 {
        refuse_human(&general);
        assert_eq!(guard(&general), 1);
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
    assert_eq!(guard(&general), 0);
    general = general.restarted();
    assert_eq!(guard(&general), 0);
    refuse_automatic(&general, "four");
    assert_eq!(guard(&general), 0);
    assert_eq!(publish(&general), Vec::<String>::new());
}

/// The first message of a general, still in the queue when the Gateway stopped:
/// it has no turn, and there is no other one either.
#[test]
fn a_first_message_that_a_restart_dropped_is_told_once() {
    let general = General::new();
    let input = general.queued(true);
    let general = general.restarted();
    assert_eq!(guard(&general), 1);
    let told = publish(&general);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("Hace falta que lo mandes de nuevo"));
    let general = general.restarted();
    assert_eq!(guard(&general), 0);
    assert_eq!(publish(&general), Vec::<String>::new());
    // Its record is its own: ended, with no native session, and no failure.
    let conn = general.store.conn.lock().unwrap();
    let (prompt, status, native): (String, String, Option<String>) = conn
        .query_row(
            "SELECT t.prompt,t.status,t.native_thread_id FROM topic_publications p
             JOIN turns t ON t.id=p.local_turn WHERE p.source='original:'||?1",
            [&input.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!((prompt.as_str(), status.as_str()), ("Work", "cancelled"));
    assert_eq!(native, None);
    let turns: i64 = conn
        .query_row("SELECT count(*) FROM turns", [], |r| r.get(0))
        .unwrap();
    assert_eq!(turns, 1);
}

/// What the person wrote in the app is not copied to Telegram unless the
/// general is shown there, neither when the notice is written nor when it would
/// be sent. The same refusal of a Telegram message is told there.
#[test]
fn a_message_of_the_app_is_not_quoted_in_telegram_without_its_projection() {
    let refused = json!({"phase":"not_submitted","reason":"topic_native_session_unavailable"});
    for (telegram, projected) in [(false, false), (false, true), (true, false)] {
        let case = format!("{telegram} {projected}");
        let general = General::new();
        let input = general.queued(telegram);
        let local = general
            .store
            .begin_portable_turn(&input, &request(general.key, "Work"))
            .unwrap();
        general
            .store
            .finish_portable_turn(&input, local, &refused, true)
            .unwrap();
        let sends = telegram || projected;
        assert_eq!(
            guard_shown(&general, projected),
            usize::from(sends),
            "{case}"
        );
        // Turned on later, the projection sends nothing of before.
        assert_eq!(guard_shown(&general, true), 0, "{case}");
        let claimed = general
            .store
            .topic_publication_claim(general.key, 100)
            .unwrap();
        assert_eq!(claimed.is_some(), sends, "{case}");
        if let Some(claimed) = claimed {
            // A notice that is not direct is sent only while the projection
            // is still selected.
            assert_eq!(claimed.direct, telegram, "{case}");
        }
        let kept: i64 = general
            .store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM topic_publications WHERE source='original:'||?1",
                [&input.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(kept, 1, "{case}");
    }
}

#[test]
fn a_message_the_person_stopped_or_that_may_have_arrived_is_not_called_refused() {
    let general = General::new();
    let (input, local) = general.human();
    general.store.mark_person_stopped(local).unwrap();
    general
        .store
        .finish_portable_turn(&input, local, &Value::Null, true)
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
        .finish_portable_turn(&input, local, &Value::Null, true)
        .unwrap();
    assert_eq!(guard(&general), 0);
}

fn refuse_for_quota(general: &General) -> ConversationInput {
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
            true,
        )
        .unwrap();
    input
}

const AGAIN: &str = "Hace falta que lo mandes de nuevo";

/// Refused for the usage limit, a message may go on by itself or not, and that
/// can change while its notice waits to be sent. The notice says one thing that
/// holds in both, so a part prepared before a restart needs no correction,
/// whether the transport or the guard comes first after it.
#[test]
fn a_quota_notice_says_the_same_in_every_order() {
    let due = |general: &General| {
        general
            .store
            .due_general_claude_quota_failover(general.key, 100, Utc::now().timestamp())
            .unwrap()
            .is_some()
    };
    let mut told = Vec::new();
    for prepared in [false, true] {
        for guard_first in [false, true] {
            let mut general = General::new();
            refuse_for_quota(&general);
            assert!(due(&general));
            assert_eq!(guard(&general), 1);
            if prepared {
                let claimed = general
                    .store
                    .topic_publication_claim(general.key, 100)
                    .unwrap()
                    .unwrap();
                general
                    .store
                    .topic_publication_parts(claimed.id, &[claimed.body])
                    .unwrap();
            }
            general = general.restarted();
            // Another writer never takes it up again.
            assert!(!due(&general));
            if guard_first {
                guard(&general);
            }
            told.extend(publish(&general));
        }
    }
    // Written where it could go on, and where it could not.
    let general = General::new();
    refuse_for_quota(&general);
    assert_eq!(guard(&general), 1);
    told.extend(publish(&general));
    let mut general = General::new();
    refuse_for_quota(&general);
    general = general.restarted();
    assert_eq!(guard(&general), 1);
    told.extend(publish(&general));

    assert_eq!(told.len(), 6, "{told:?}");
    assert!(told.iter().all(|text| *text == told[0]), "{told:#?}");
    for text in &told {
        assert!(text.contains("Puede que no se entregue solo"), "{text}");
        assert!(text.contains("Antes de mandarlo de nuevo"), "{text}");
        assert!(!text.contains(AGAIN), "{text}");
        assert!(text.ends_with("«Work»"), "{text}");
    }
}

/// Taken up again before its notice was sent, a message needs none.
#[test]
fn a_quota_notice_is_not_sent_once_the_message_goes_on() {
    let general = General::new();
    let input = refuse_for_quota(&general);
    assert_eq!(guard(&general), 1);
    let resets: i64 = general
        .store
        .conversation_input_read(100, general.key, &input.id)
        .unwrap()
        .subscription_limit
        .unwrap()
        .resets_at
        .unwrap();
    assert!(
        general
            .store
            .requeue_general_claude_quota(&input.id, 100, resets, resets)
            .unwrap()
            .is_some()
    );
    assert_eq!(publish(&general), Vec::<String>::new());
}

/// Three days pass and the reactions are cleaned up.
fn reactions_expire(general: &General) -> i64 {
    general
        .store
        .conn
        .lock()
        .unwrap()
        .execute(
            "UPDATE general_telegram_originals SET created_at='2020-01-01T00:00:00.000Z'",
            [],
        )
        .unwrap();
    general.store.claim_reaction_lifecycle().unwrap();
    general
        .store
        .conn
        .lock()
        .unwrap()
        .query_row("SELECT count(*) FROM general_telegram_originals", [], |r| {
            r.get(0)
        })
        .unwrap()
}

/// That a message came from Telegram is known for as long as its notice is
/// owed, not only while its reactions are fresh, so with the projection off it
/// is still told there. After that it is cleaned up.
#[test]
fn the_telegram_origin_lasts_while_a_notice_is_owed() {
    for case in ["queued", "refused", "written", "prepared"] {
        let mut general = General::new();
        if case == "queued" {
            general.queued(true);
            assert_eq!(reactions_expire(&general), 1, "{case}");
            general = general.restarted();
        } else {
            refuse_human(&general);
        }
        if case == "refused" {
            assert_eq!(reactions_expire(&general), 1, "{case}");
        }
        assert_eq!(guard(&general), 1, "{case}");
        if case == "prepared" {
            let claimed = general
                .store
                .topic_publication_claim(general.key, 100)
                .unwrap()
                .unwrap();
            general
                .store
                .topic_publication_parts(claimed.id, &[claimed.body])
                .unwrap();
            assert_eq!(reactions_expire(&general), 1, "{case}");
            general = general.restarted();
        }
        assert_eq!(reactions_expire(&general), 1, "{case}");
        // `publish` asks that the claim is direct: not of the projection.
        assert_eq!(publish(&general).len(), 1, "{case}");
        assert_eq!(reactions_expire(&general), 0, "{case}");
    }
    // One that was answered owes nothing.
    let general = General::new();
    general.human_completes();
    assert_eq!(reactions_expire(&general), 0);
}

/// With Telegram out of it, the app reads what its own message's card needs to
/// say what to do: the fields of `tests/conversation_ui.js`.
#[test]
fn the_app_reads_what_became_of_its_own_message() {
    let read = |general: &General, id: &str| {
        let page = general
            .store
            .conversation_input_page(100, general.key, 0, true)
            .unwrap();
        let items = page["items"].as_array().unwrap();
        let item = items.iter().find(|item| item["id"] == id).unwrap();
        assert_eq!(item["target"], "claude");
        assert_eq!(item["retired"], false);
        assert_eq!(item["preview"], "Work");
        assert_eq!(item["routing"], Value::Null);
        (
            item["phase"].as_str().unwrap().to_owned(),
            item["subscription_limit"].is_object(),
        )
    };
    // The first message, cut before its turn.
    let general = General::new();
    let first = general.queued(false);
    let general = general.restarted();
    assert_eq!(guard(&general), 0);
    assert_eq!(read(&general, &first.id), ("retained_unsent".into(), false));
    let general = General::new();
    let limited = refuse_for_quota(&general);
    assert_eq!(
        read(&general, &limited.id),
        ("claude_rejected".into(), true)
    );
}

/// What can happen to a message that was refused and to its notice.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    /// Gateway takes the refused message up again: it is queued.
    Again,
    /// Its worker could not be reached, so no turn began.
    NotScheduled,
    /// Its turn began and wrote nothing.
    Refused,
    /// A turn took it and answered.
    Taken,
    /// Its turn took it and ended with an API error: it is not sent again.
    Unconfirmed,
    /// The owner proves that the session never received it.
    Proven,
    /// A wake of the transport takes the notice, if there is one to send. The
    /// one before may still hold what it took.
    Claim,
    /// The oldest of them sends what it took.
    Send,
    /// It is cut with the send on the way.
    Cut,
    Restart,
    Prune,
}

/// Where the message is; with it goes how many wakes hold a notice.
#[derive(Clone, Copy, PartialEq)]
enum At {
    Refused { again: bool },
    Waiting,
    Unconfirmed,
    Taken,
}

fn after(at: At, held: usize, step: Step) -> Option<(At, usize)> {
    let dropped = |at| match at {
        At::Taken | At::Unconfirmed => at,
        _ => At::Refused { again: false },
    };
    Some(match (step, at) {
        (Step::Again, At::Refused { again: true }) => (At::Waiting, held),
        (Step::NotScheduled | Step::Refused, At::Waiting) => (At::Refused { again: false }, held),
        (Step::Taken, At::Waiting) => (At::Taken, held),
        (Step::Unconfirmed, At::Waiting) => (At::Unconfirmed, held),
        (Step::Proven, At::Unconfirmed) => (At::Refused { again: false }, held),
        (Step::Claim, _) if held < 2 => (at, held + 1),
        (Step::Send, _) if held > 0 => (at, held - 1),
        (Step::Cut, _) if held > 0 => (dropped(at), 0),
        (Step::Restart, _) => (dropped(at), 0),
        (Step::Prune, _) => (at, held),
        _ => return None,
    })
}

fn sequences(length: usize) -> Vec<Vec<Step>> {
    let mut open = vec![(Vec::new(), At::Refused { again: true }, 0)];
    for _ in 0..length {
        open = open
            .into_iter()
            .flat_map(|(steps, at, held): (Vec<Step>, At, usize)| {
                [
                    Step::Again,
                    Step::NotScheduled,
                    Step::Refused,
                    Step::Taken,
                    Step::Unconfirmed,
                    Step::Proven,
                    Step::Claim,
                    Step::Send,
                    Step::Cut,
                    Step::Restart,
                    Step::Prune,
                ]
                .into_iter()
                .filter(|step| steps.last() != Some(step))
                .filter_map(|step| {
                    let (at, held) = after(at, held, step)?;
                    Some(([steps.as_slice(), &[step]].concat(), at, held))
                })
                .collect::<Vec<_>>()
            })
            .collect();
    }
    open.into_iter().map(|(steps, ..)| steps).collect()
}

/// One message of the person, and the notices of it that went out.
struct Told {
    general: General,
    id: String,
    projected: bool,
    held: std::collections::VecDeque<(i64, String)>,
    sent: usize,
}

impl Told {
    /// Refused for its quota, and its notice written.
    fn new(telegram: bool, projected: bool) -> Self {
        let general = General::new();
        let input = general.queued(telegram);
        let id = input.id.clone();
        let told = Self {
            general,
            id,
            projected,
            held: Default::default(),
            sent: 0,
        };
        told.turn(
            &json!({"phase":"subscription_limited","sessionId":told.general.native,
            "workObserved":false,"terminalObserved":true,"limit":{"window":"five_hour",
                "resets_at":4_000_000_000_i64}}),
        );
        guard_shown(&told.general, projected);
        told
    }

    fn input(&self) -> ConversationInput {
        self.general
            .store
            .conversation_input_read(100, self.general.key, &self.id)
            .unwrap()
    }

    fn turn(&self, outcome: &Value) {
        let General {
            store,
            key,
            body,
            native,
            ..
        } = &self.general;
        store
            .conversation_input_claim_queue_start(100, &self.id)
            .unwrap();
        let input = self.input();
        let local = store
            .begin_portable_turn(&input, &request(*key, "Work"))
            .unwrap();
        if outcome["phase"] != "not_submitted" {
            assert!(
                store
                    .expose_portable_turn(&input, local, body, &prepared(native), None)
                    .unwrap()
            );
        }
        store
            .finish_portable_turn(&input, local, outcome, true)
            .unwrap();
    }

    /// As `drain` does with what it claims.
    fn claim(&mut self) {
        let store = &self.general.store;
        while let Some(claimed) = store
            .topic_publication_claim(self.general.key, 100)
            .unwrap()
        {
            if !claimed.direct && !self.projected {
                store.topic_publication_not_selected(claimed.id).unwrap();
                continue;
            }
            store
                .topic_publication_parts(claimed.id, std::slice::from_ref(&claimed.body))
                .unwrap();
            self.held.push_back((claimed.id, claimed.body));
            return;
        }
    }

    fn send(&mut self) {
        let Some((id, text)) = self.held.pop_front() else {
            return;
        };
        let store = &self.general.store;
        if store.topic_publication_reserve(id, 0).unwrap() {
            // What is recorded as delivered is what went out.
            assert_eq!(self.recorded(id), text);
            assert_ne!(self.input().phase, "claude_replied");
            store
                .topic_publication_receipt(id, 0, Some(id), false)
                .unwrap();
            self.sent += 1;
        }
        store.topic_publication_finish(id).unwrap();
    }

    fn recorded(&self, id: i64) -> String {
        let conn = self.general.store.conn.lock().unwrap();
        conn.query_row(
            "SELECT p.body FROM topic_publications p JOIN topic_publication_parts x
               ON x.publication=p.id AND x.body=p.body WHERE p.id=?1",
            [id],
            |r| r.get(0),
        )
        .unwrap()
    }

    /// The notices of the message that can still go out.
    fn active(&self) -> i64 {
        let conn = self.general.store.conn.lock().unwrap();
        conn.query_row(
            "SELECT count(*) FROM topic_publications
             WHERE source IN (?1,'original:'||?1) AND phase IN ('ready','publishing')",
            [&self.id],
            |r| r.get(0),
        )
        .unwrap()
    }

    fn step(mut self, step: Step) -> Self {
        let store = &self.general.store;
        match step {
            Step::Again => {
                let limit = self.input().subscription_limit.unwrap();
                let resets = limit.resets_at.unwrap();
                let input = store
                    .requeue_general_claude_quota(&self.id, 100, resets, resets)
                    .unwrap()
                    .unwrap();
                assert!(store.queue_portable_turn(&input).unwrap());
            }
            Step::NotScheduled => store.conversation_input_finish(100, &self.id).unwrap(),
            Step::Refused => self.turn(
                &json!({"phase":"not_submitted","reason":"topic_native_session_unavailable"}),
            ),
            Step::Taken => self.turn(&json!({"phase":"completed","text":"Done"})),
            Step::Unconfirmed => {
                self.turn(&json!({"phase":"uncertain","sessionId":self.general.native,
                    "reason":"console_api_error","apiError":"overloaded"}));
                assert_eq!(self.input().phase, "claude_unconfirmed");
            }
            Step::Proven => {
                // As `reconcile_general_original_unsent` writes it.
                let conn = store.conn.lock().unwrap();
                conn.execute(
                    "UPDATE conversation_inputs SET phase='claude_rejected',
                       doc=json_set(doc,'$.native_submission_proven_unsent',json('true'))
                     WHERE id=?1 AND phase='claude_unconfirmed'",
                    [&self.id],
                )
                .unwrap();
            }
            Step::Claim => self.claim(),
            Step::Send => self.send(),
            Step::Prune => {
                reactions_expire(&self.general);
            }
            Step::Cut | Step::Restart => {
                if step == Step::Cut
                    && let Some((id, _)) = self.held.front()
                    && store.topic_publication_reserve(*id, 0).unwrap()
                {
                    // It may have arrived: it counts as told.
                    self.sent += 1;
                }
                self.held.clear();
                self.general = self.general.restarted();
            }
        }
        guard_shown(&self.general, self.projected);
        assert!(self.active() <= 1, "{step:?}");
        self
    }

    /// Whatever is left to happen: the notices of a message that nobody took
    /// go out, and nothing holds the lane.
    fn settle(mut self, case: &str) {
        while !self.held.is_empty() {
            self.send();
        }
        for _ in 0..2 {
            guard_shown(&self.general, self.projected);
            self.claim();
            self.send();
        }
        let phase = self.input().phase;
        match phase.as_str() {
            // Told while it was refused, a turn may still have taken it later.
            "claude_replied" => assert!(self.sent <= 1, "{case}: {}", self.sent),
            "queued" => {
                assert!(self.sent <= 1, "{case}: {}", self.sent);
                return self.step(Step::NotScheduled).settle(case);
            }
            _ => assert_eq!(self.sent, 1, "{case}: {phase}"),
        }
        let left: i64 = self
            .general
            .store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM topic_publications WHERE phase IN ('ready','publishing')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0, "{case}");
    }
}

/// A message that no turn took is told exactly once, whatever happens between
/// its refusal and the send, and one that a turn took is never told after that.
#[test]
fn every_order_ends_with_one_notice_or_a_turn_that_took_it() {
    for (telegram, projected, length) in [(true, false, 4), (false, true, 3), (true, true, 3)] {
        let all = sequences(length);
        let at = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    while let Some(steps) =
                        all.get(at.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                    {
                        let case = format!("telegram {telegram} projected {projected} {steps:?}");
                        steps
                            .iter()
                            .fold(Told::new(telegram, projected), |told, step| {
                                told.step(*step)
                            })
                            .settle(&case);
                    }
                });
            }
        });
    }
}

/// While a message is on its way again its notice is passed over, not retired:
/// the ones behind it go out, and it goes out if the message is dropped again.
#[test]
fn a_notice_waits_without_holding_the_ones_behind_it() {
    let told = Told::new(true, false);
    refuse_human(&told.general);
    assert_eq!(guard(&told.general), 1);
    let mut told = told.step(Step::Again);
    assert_eq!(publish(&told.general).len(), 1);
    told = told.step(Step::NotScheduled).step(Step::Prune);
    assert_eq!(publish(&told.general).len(), 1);
    assert_eq!(publish(&told.general), Vec::<String>::new());
}

/// One message has one notice, whichever of the two comes first: that no turn
/// took it, or that its turn ended without an answer and it is not sent again.
/// A notice never changes what it says: another one takes its place.
#[test]
fn a_message_refused_and_then_cut_has_one_notice() {
    // What the app shows of them: a refusal is a status, on the message's card,
    // and the other one a reply (`tests/session_workspace_stream_ui.js`).
    let shown = |told: &Told| -> Vec<(String, String)> {
        let conn = told.general.store.conn.lock().unwrap();
        let mut query = conn
            .prepare(
                "SELECT kind,text FROM integrator_stream WHERE source='topic_publications'
                   AND json_extract(doc,'$.source') IN (?1,'original:'||?1) ORDER BY seq",
            )
            .unwrap();
        query
            .query_map([&told.id], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Order {
        /// Nobody held the refusal.
        Unclaimed,
        /// The wake that held it goes on before the next one claims.
        OldFirst,
        /// The next one has claimed and prepared when the old one goes on.
        Both,
        /// It is done, and only then the old one goes on.
        NewFirst,
    }
    for order in [
        Order::Unclaimed,
        Order::OldFirst,
        Order::Both,
        Order::NewFirst,
    ] {
        let mut told = Told::new(true, false);
        if order != Order::Unclaimed {
            told = told.step(Step::Claim);
        }
        told = told.step(Step::Again).step(Step::Unconfirmed);
        assert_eq!(told.active(), 1, "{order:?}");
        let store = &told.general.store;
        // The wake that held the refusal can do nothing more with it, nor with
        // what took its place.
        let old = told.held.front().map(|(id, _)| *id);
        let goes_on = || {
            let old = old.unwrap();
            assert!(
                !store.topic_publication_reserve(old, 0).unwrap(),
                "{order:?}"
            );
            assert!(store.topic_publication_retry(old, 0).is_err(), "{order:?}");
            assert!(
                store
                    .topic_publication_receipt(old, 0, Some(1), false)
                    .is_err(),
                "{order:?}"
            );
            store.topic_publication_finish(old).unwrap();
            store.topic_publication_release(old).unwrap();
        };
        if order == Order::OldFirst {
            goes_on();
        }
        let new = store
            .topic_publication_claim(told.general.key, 100)
            .unwrap()
            .unwrap();
        assert_eq!(new.kind, "uncertain_original_notice", "{order:?}");
        assert!(new.body.contains("error de API"), "{order:?}");
        store
            .topic_publication_parts(new.id, std::slice::from_ref(&new.body))
            .unwrap();
        if order == Order::Both {
            goes_on();
            // Nor does it give back what the new one holds.
            assert!(
                store
                    .topic_publication_claim(told.general.key, 100)
                    .unwrap()
                    .is_none()
            );
        }
        assert!(
            store.topic_publication_reserve(new.id, 0).unwrap(),
            "{order:?}"
        );
        assert_eq!(told.recorded(new.id), new.body, "{order:?}");
        store
            .topic_publication_receipt(new.id, 0, Some(2), false)
            .unwrap();
        store.topic_publication_finish(new.id).unwrap();
        if order == Order::NewFirst {
            goes_on();
        }
        let shows = shown(&told);
        assert_eq!(shows.len(), 2, "{order:?} {shows:?}");
        assert_eq!(shows[0].0, "status", "{order:?}");
        assert_eq!(shows[1], ("reply".into(), new.body.clone()), "{order:?}");

        // Proven unsent later, it was already told to send it again.
        told.held.clear();
        told = told.step(Step::Proven).step(Step::Restart);
        assert_eq!(guard(&told.general), 0);
        assert_eq!(publish(&told.general), Vec::<String>::new());
        assert_eq!(shown(&told), shows, "{order:?}");
    }
    // The refusal was sent, or may have been: the cut adds nothing.
    for certain in [true, false] {
        let mut told = Told::new(true, false).step(Step::Claim);
        if certain {
            told = told.step(Step::Send);
        } else {
            let (id, _) = told.held.pop_front().unwrap();
            assert!(told.general.store.topic_publication_reserve(id, 0).unwrap());
        }
        told = told.step(Step::Again).step(Step::Unconfirmed);
        assert_eq!(publish(&told.general), Vec::<String>::new());
        let shows = shown(&told);
        assert_eq!(shows.len(), 1, "{shows:?}");
        assert_eq!(shows[0].0, "status");
    }
}
