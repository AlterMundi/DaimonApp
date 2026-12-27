//! #2054: a reply sent through the group mailbox is reported by the mailbox's
//! own delivery report (`MailboxChannel.inspect`), which the host adapter
//! hands over inside `daimon.matrix-response-outcome/v1`. Included from
//! `src/store/matrix/response.rs`.
use super::tests::{call, reply, setup};
use super::*;

/// The operator's outcome around one mailbox report, in the exact shape the
/// mailbox returns: `{send_id, state, recipients, echo}`, no schema.
fn mailbox_outcome(send: &str, parent: &str, legs: Value) -> Value {
    let states = legs
        .as_array()
        .unwrap()
        .iter()
        .filter(|leg| leg.get("retrying").is_some())
        .map(|leg| leg["state"].as_str().unwrap().to_owned())
        .collect::<std::collections::BTreeSet<_>>();
    let state = match states.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["entregado"] => "entregado",
        ["fallo"] => "fallo",
        _ => "enviado",
    };
    json!({"schema":"daimon.matrix-response-outcome/v1","send_id":send,"parent_message_id":parent,
        "delivery":{"send_id":send,"state":state,"recipients":legs,"echo":null},
        "meaning":"Native authored/receipt evidence, not model incorporation, task completion or human hearing"})
}

fn leg(recipient: &str, state: &str, retrying: bool, error: Option<&str>) -> Value {
    json!({"recipient":recipient,"state":state,"retrying":retrying,"last_error":error})
}

#[test]
fn delivered_mailbox_reply_ends_recipient_copy_proved() {
    let (_f, s, e, owner, id, revision) = setup();
    let prepared = call(&s, e, &owner, reply(&id, &revision)).unwrap();
    let send = prepared["intent"]["send_id"].as_str().unwrap();
    let delivered = mailbox_outcome(
        send,
        &id,
        json!([leg("peer@medusa", "entregado", false, None)]),
    );
    let status = s
        .matrix_response_outcome(100, e, &id, send, Some(delivered))
        .unwrap();
    assert_eq!(status["handling"]["phase"], "recipient_copy_proved");
    assert_eq!(status["handling"]["outcome"]["mailbox_state"], "entregado");
    assert_eq!(
        status["handling"]["outcome"]["recipients"][0]["recipient"],
        "peer@medusa"
    );
    assert!(status.get("next").is_none());
    // A proved original leaves the pending view.
    assert!(
        call(&s, e, &owner, Command::Pending { after: None }).unwrap()["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn accepted_and_retrying_mailbox_reply_is_submitted_then_proved() {
    let (_f, s, e, owner, id, revision) = setup();
    let prepared = call(&s, e, &owner, reply(&id, &revision)).unwrap();
    let send = prepared["intent"]["send_id"].as_str().unwrap();
    let retrying = mailbox_outcome(
        send,
        &id,
        json!([
            leg("peer@medusa", "enviado", true, Some("no_route")),
            leg("other@host", "entregado", false, None)
        ]),
    );
    let status = s
        .matrix_response_outcome(100, e, &id, send, Some(retrying.clone()))
        .unwrap();
    assert_eq!(status["handling"]["phase"], "submitted");
    assert_eq!(
        status["handling"]["outcome"]["recipients"][0]["last_error"],
        "no_route"
    );
    // A peer still on the replaced channel is submitted, not proved.
    let legacy = mailbox_outcome(
        send,
        &id,
        json!([
            leg("other@host", "entregado", false, None),
            {"recipient":format!("dm:being:v1:{}","C".repeat(43)),"state":"legacy_submitted"}
        ]),
    );
    assert_eq!(
        s.matrix_response_outcome(100, e, &id, send, Some(legacy))
            .unwrap()["handling"]["phase"],
        "submitted"
    );
    let delivered = mailbox_outcome(
        send,
        &id,
        json!([
            leg("peer@medusa", "entregado", false, None),
            leg("other@host", "entregado", false, None)
        ]),
    );
    assert_eq!(
        s.matrix_response_outcome(100, e, &id, send, Some(delivered))
            .unwrap()["handling"]["phase"],
        "recipient_copy_proved"
    );
    // Neither an older report nor a missing one takes the proof back.
    for later in [Some(retrying), None] {
        assert_eq!(
            s.matrix_response_outcome(100, e, &id, send, later).unwrap()["handling"]["phase"],
            "recipient_copy_proved"
        );
    }
}

#[test]
fn uncertain_mailbox_reply_settles_from_the_read_only_receipt_check() {
    use super::super::inbox::claim_response_receipt_on;

    let (_f, s, e, owner, id, revision) = setup();
    let prepared = call(&s, e, &owner, reply(&id, &revision)).unwrap();
    let intent = &prepared["intent"];
    let send = intent["send_id"].as_str().unwrap();
    let uncertain = s.matrix_response_outcome(100, e, &id, send, None).unwrap();
    assert_eq!(uncertain["handling"]["phase"], "uncertain");
    let next = uncertain["next"].as_str().unwrap();
    assert!(next.contains("action inspect"), "{next}");
    assert!(next.contains("do not ask the peer"), "{next}");
    // The heartbeat's receipt check claims the old uncertain reply; it carries
    // the retained intent to `--response-status`, a delivery read.
    let selection = s
        .matrix_inbox_selection(100, e, owner.source.clone(), &owner.channel_id)
        .unwrap();
    let deadline = intent["effect_not_after_ms"].as_i64().unwrap();
    assert_eq!(
        claim_response_receipt_on(&s.conn.lock().unwrap(), &selection, deadline).unwrap(),
        Some((id.clone(), intent.clone()))
    );
    // Reports of another send, or that do not keep the mailbox's own shape,
    // are refused and leave the uncertainty as it was.
    let delivered = mailbox_outcome(
        send,
        &id,
        json!([leg("peer@medusa", "entregado", false, None)]),
    );
    let mut foreign = delivered.clone();
    foreign["delivery"]["send_id"] = json!(Uuid::now_v7().to_string());
    let mut empty = delivered.clone();
    empty["delivery"]["recipients"] = json!([]);
    let mut widened = delivered.clone();
    widened["delivery"]["author"] = json!(owner.source);
    let mut unknown = delivered.clone();
    unknown["delivery"]["recipients"][0]["state"] = json!("leido");
    for refused in [foreign, empty, widened, unknown] {
        assert!(
            s.matrix_response_outcome(100, e, &id, send, Some(refused))
                .is_err()
        );
    }
    let status = call(
        &s,
        e,
        &owner,
        Command::Status {
            message_id: id.clone(),
        },
    )
    .unwrap();
    assert_eq!(status["handling"]["phase"], "uncertain");
    assert_eq!(
        s.matrix_response_outcome(100, e, &id, send, Some(delivered))
            .unwrap()["handling"]["phase"],
        "recipient_copy_proved"
    );
    assert_eq!(
        call(&s, e, &owner, reply(&id, &revision)).unwrap()["submit"],
        false
    );
}
