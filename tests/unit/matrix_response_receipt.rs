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
    let delivered = mailbox_outcome(
        send,
        &id,
        json!([
            leg("peer@medusa", "entregado", false, None),
            leg("other@host", "entregado", false, None)
        ]),
    );
    assert_eq!(
        s.matrix_response_inspection(100, e, &id, send, Some(delivered))
            .unwrap()["handling"]["phase"],
        "recipient_copy_proved"
    );
    // Neither an older report nor a missing one takes the proof back.
    for later in [Some(retrying), None] {
        assert_eq!(
            s.matrix_response_inspection(100, e, &id, send, later)
                .unwrap()["handling"]["phase"],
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
    let settled = s
        .matrix_response_inspection(100, e, &id, send, Some(delivered))
        .unwrap();
    // Without the initial send answer, a group reply stays submitted (never proved).
    assert_eq!(settled["handling"]["phase"], "submitted");
    assert_eq!(settled["handling"]["receipt_terminal"], true);
    assert_eq!(settled["handling"]["outcome"]["audience_complete"], false);
    assert_eq!(
        call(&s, e, &owner, reply(&id, &revision)).unwrap()["submit"],
        false
    );
}

#[test]
fn inspect_while_submitting_never_proves_group_reply() {
    let (_f, s, e, owner, id, revision) = setup();
    let prepared = call(&s, e, &owner, reply(&id, &revision)).unwrap();
    let send = prepared["intent"]["send_id"].as_str().unwrap();
    let delivered = mailbox_outcome(
        send,
        &id,
        json!([leg("peer@medusa", "entregado", false, None)]),
    );
    let status = s
        .matrix_response_inspection(100, e, &id, send, Some(delivered))
        .unwrap();
    assert_eq!(status["handling"]["phase"], "submitted");
    assert_eq!(status["handling"]["outcome"]["audience_complete"], false);
    assert_eq!(status["handling"]["receipt_terminal"], true);
}

fn retain_direct(
    s: &Store,
    e: SessionKey,
    owner: &crate::store::HeartbeatInboxSource,
    seq: u64,
) -> (String, String) {
    let selection = s
        .matrix_inbox_selection(100, e, owner.source.clone(), "tribe")
        .unwrap();
    let id = Uuid::now_v7().to_string();
    let page = serde_json::from_value(json!({
        "schema": "daimon.matrix-inbox-page/v1",
        "source": owner.source,
        "channel_id": "tribe",
        "after": selection.after,
        "next_cursor": seq,
        "page_full": false,
        "meaning": "Signed direct fixture original, not human authority",
        "items": [{
            "inbox_sequence": seq,
            "message_id": id,
            "message_hash": "b".repeat(64),
            "thread_id": Uuid::now_v7().to_string(),
            "author": {
                "being_ref": format!("dm:being:v1:{}", "B".repeat(43)),
                "embodiment_id": "embodiment:peer"
            },
            "destination": {
                "kind": "being",
                "being_ref": owner.source.being_ref
            },
            "response_context": null,
            "coordination": null,
            "text": "A direct peer question.",
            "state": "available"
        }]
    }))
    .unwrap();
    let retained = s.matrix_inbox_retain(&selection, page).unwrap();
    let revision = retained["items"][0]["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    (id, revision)
}

#[test]
fn legacy_failed_preserved_when_later_inspect_omits_it() {
    use super::super::inbox::claim_response_receipt_on;

    let (_f, s, e, owner, id, revision) = setup();
    let prepared = call(&s, e, &owner, reply(&id, &revision)).unwrap();
    let intent = &prepared["intent"];
    let send = intent["send_id"].as_str().unwrap();
    let legacy_peer = format!("dm:being:v1:{}", "C".repeat(43));
    let initial = mailbox_outcome(
        send,
        &id,
        json!([
            leg("peer@medusa", "entregado", false, None),
            {"recipient": legacy_peer, "state": "legacy_failed"}
        ]),
    );
    let first = s
        .matrix_response_outcome(100, e, &id, send, Some(initial))
        .unwrap();
    assert_eq!(first["handling"]["phase"], "submitted");
    assert_eq!(first["handling"]["receipt_terminal"], true);
    assert_eq!(first["handling"]["outcome"]["audience_complete"], true);
    assert_eq!(first["handling"]["outcome"]["failed_count"], 1);
    // Later inspect only reconstructs committed mailbox rows and omits legacy_*.
    let inspect_only = mailbox_outcome(
        send,
        &id,
        json!([leg("peer@medusa", "entregado", false, None)]),
    );
    let second = s
        .matrix_response_outcome(100, e, &id, send, Some(inspect_only))
        .unwrap();
    assert_eq!(second["handling"]["phase"], "submitted");
    assert_eq!(second["handling"]["receipt_terminal"], true);
    assert_eq!(second["handling"]["outcome"]["audience_complete"], true);
    assert_eq!(second["handling"]["outcome"]["failed_count"], 1);
    assert_eq!(
        second["handling"]["outcome"]["recipients"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        second["handling"]["outcome"]["recipients"][1]["state"],
        "legacy_failed"
    );
    let selection = s
        .matrix_inbox_selection(100, e, owner.source.clone(), &owner.channel_id)
        .unwrap();
    let deadline = intent["effect_not_after_ms"].as_i64().unwrap();
    assert_eq!(
        claim_response_receipt_on(&s.conn.lock().unwrap(), &selection, deadline).unwrap(),
        None
    );
}

#[test]
fn partial_commit_without_initial_send_answer_is_never_proved() {
    use super::super::inbox::claim_response_receipt_on;

    let (_f, s, e, owner, id, revision) = setup();
    let prepared = call(&s, e, &owner, reply(&id, &revision)).unwrap();
    let intent = &prepared["intent"];
    let send = intent["send_id"].as_str().unwrap();
    // Send failed mid-way (e.g. outbox_full after committing leg 1): no first answer.
    let uncertain = s.matrix_response_outcome(100, e, &id, send, None).unwrap();
    assert_eq!(uncertain["handling"]["phase"], "uncertain");
    let one_committed = mailbox_outcome(
        send,
        &id,
        json!([leg("first@medusa", "entregado", false, None)]),
    );
    let status = s
        .matrix_response_outcome(100, e, &id, send, Some(one_committed))
        .unwrap();
    assert_eq!(status["handling"]["phase"], "submitted");
    assert_eq!(status["handling"]["receipt_terminal"], true);
    assert_eq!(status["handling"]["outcome"]["audience_complete"], false);
    assert!(
        status["handling"]["outcome"]["observation"]
            .as_str()
            .unwrap()
            .contains("may not name every recipient")
    );
    let selection = s
        .matrix_inbox_selection(100, e, owner.source.clone(), &owner.channel_id)
        .unwrap();
    let deadline = intent["effect_not_after_ms"].as_i64().unwrap();
    assert_eq!(
        claim_response_receipt_on(&s.conn.lock().unwrap(), &selection, deadline).unwrap(),
        None
    );
}

#[test]
fn substituted_recipient_is_refused() {
    let (_f, s, e, owner, id, revision) = setup();
    let prepared = call(&s, e, &owner, reply(&id, &revision)).unwrap();
    let send = prepared["intent"]["send_id"].as_str().unwrap();
    let initial = mailbox_outcome(
        send,
        &id,
        json!([
            leg("peer@medusa", "enviado", true, Some("no_route")),
            leg("other@host", "entregado", false, None)
        ]),
    );
    assert_eq!(
        s.matrix_response_outcome(100, e, &id, send, Some(initial))
            .unwrap()["handling"]["phase"],
        "submitted"
    );
    let substituted = mailbox_outcome(
        send,
        &id,
        json!([
            leg("intruder@host", "entregado", false, None),
            leg("other@host", "entregado", false, None)
        ]),
    );
    assert!(
        s.matrix_response_outcome(100, e, &id, send, Some(substituted))
            .is_err()
    );
    let status = call(&s, e, &owner, Command::Status { message_id: id }).unwrap();
    assert_eq!(status["handling"]["phase"], "submitted");
    assert_eq!(
        status["handling"]["outcome"]["recipients"][0]["recipient"],
        "peer@medusa"
    );
}

#[test]
fn missing_initial_audience_stays_submitted_and_warns_incomplete() {
    use super::super::inbox::claim_response_receipt_on;

    let (_f, s, e, owner, id, revision) = setup();
    let prepared = call(&s, e, &owner, reply(&id, &revision)).unwrap();
    let intent = &prepared["intent"];
    let send = intent["send_id"].as_str().unwrap();
    s.matrix_response_outcome(100, e, &id, send, None).unwrap();
    let retrying = mailbox_outcome(
        send,
        &id,
        json!([leg("peer@medusa", "enviado", true, Some("no_route"))]),
    );
    let mid = s
        .matrix_response_outcome(100, e, &id, send, Some(retrying))
        .unwrap();
    assert_eq!(mid["handling"]["phase"], "submitted");
    assert_eq!(mid["handling"]["outcome"]["audience_complete"], false);
    assert_ne!(mid["handling"]["receipt_terminal"], true);
    let selection = s
        .matrix_inbox_selection(100, e, owner.source.clone(), &owner.channel_id)
        .unwrap();
    let deadline = intent["effect_not_after_ms"].as_i64().unwrap();
    assert!(
        claim_response_receipt_on(&s.conn.lock().unwrap(), &selection, deadline)
            .unwrap()
            .is_some()
    );
    let delivered = mailbox_outcome(
        send,
        &id,
        json!([leg("peer@medusa", "entregado", false, None)]),
    );
    let settled = s
        .matrix_response_outcome(100, e, &id, send, Some(delivered))
        .unwrap();
    assert_eq!(settled["handling"]["phase"], "submitted");
    assert_eq!(settled["handling"]["outcome"]["audience_complete"], false);
    assert_eq!(settled["handling"]["receipt_terminal"], true);
    assert!(
        settled["handling"]["outcome"]["observation"]
            .as_str()
            .unwrap()
            .contains("may not name every recipient")
    );
    assert_eq!(
        claim_response_receipt_on(&s.conn.lock().unwrap(), &selection, deadline + 90_000_000)
            .unwrap(),
        None
    );
}

#[test]
fn single_recipient_direct_reply_proves_and_refuses_extra_or_substituted() {
    let (_f, s, e, owner, _group_id, _group_rev) = setup();
    let (id, revision) = retain_direct(&s, e, &owner, 2);
    let prepared = call(&s, e, &owner, reply(&id, &revision)).unwrap();
    let send = prepared["intent"]["send_id"].as_str().unwrap();
    s.matrix_response_outcome(100, e, &id, send, None).unwrap();
    let two_legs = mailbox_outcome(
        send,
        &id,
        json!([
            leg("peer@medusa", "entregado", false, None),
            leg("extra@host", "entregado", false, None)
        ]),
    );
    assert!(
        s.matrix_response_outcome(100, e, &id, send, Some(two_legs))
            .is_err()
    );
    let retrying = mailbox_outcome(
        send,
        &id,
        json!([leg("peer@medusa", "enviado", true, Some("no_route"))]),
    );
    let first = s
        .matrix_response_outcome(100, e, &id, send, Some(retrying))
        .unwrap();
    assert_eq!(first["handling"]["phase"], "submitted");
    assert_eq!(first["handling"]["outcome"]["audience_complete"], true);
    let substituted = mailbox_outcome(
        send,
        &id,
        json!([leg("other@host", "entregado", false, None)]),
    );
    assert!(
        s.matrix_response_outcome(100, e, &id, send, Some(substituted))
            .is_err()
    );
    let delivered = mailbox_outcome(
        send,
        &id,
        json!([leg("peer@medusa", "entregado", false, None)]),
    );
    let proved = s
        .matrix_response_outcome(100, e, &id, send, Some(delivered))
        .unwrap();
    assert_eq!(proved["handling"]["phase"], "recipient_copy_proved");
    assert_eq!(proved["handling"]["outcome"]["audience_complete"], true);
}

#[test]
fn contradictory_overall_mailbox_state_is_refused_at_store_boundary() {
    let (_f, s, e, owner, id, revision) = setup();
    let prepared = call(&s, e, &owner, reply(&id, &revision)).unwrap();
    let send = prepared["intent"]["send_id"].as_str().unwrap();
    let base_delivered = mailbox_outcome(
        send,
        &id,
        json!([leg("peer@medusa", "entregado", false, None)]),
    );
    let mut delivered_as_fallo = base_delivered.clone();
    delivered_as_fallo["delivery"]["state"] = json!("fallo");
    let mut delivered_as_enviado = base_delivered.clone();
    delivered_as_enviado["delivery"]["state"] = json!("enviado");
    let mut mixed_as_entregado = mailbox_outcome(
        send,
        &id,
        json!([
            leg("peer@medusa", "entregado", false, None),
            leg("other@host", "fallo", false, Some("recipient_unknown"))
        ]),
    );
    mixed_as_entregado["delivery"]["state"] = json!("entregado");
    let mut all_fallo_as_enviado = mailbox_outcome(
        send,
        &id,
        json!([leg(
            "peer@medusa",
            "fallo",
            false,
            Some("recipient_unknown")
        )]),
    );
    all_fallo_as_enviado["delivery"]["state"] = json!("enviado");
    let retrying_delivered = mailbox_outcome(
        send,
        &id,
        json!([leg("peer@medusa", "entregado", true, None)]),
    );
    let duplicate_recipient = mailbox_outcome(
        send,
        &id,
        json!([
            leg("peer@medusa", "entregado", false, None),
            leg("peer@medusa", "entregado", false, None)
        ]),
    );
    for bad in [
        delivered_as_fallo,
        delivered_as_enviado,
        mixed_as_entregado,
        all_fallo_as_enviado,
        retrying_delivered,
        duplicate_recipient,
    ] {
        assert!(
            s.matrix_response_outcome(100, e, &id, send, Some(bad))
                .is_err()
        );
    }
}

#[test]
fn failure_beyond_eighth_leg_is_counted_stops_refresh_and_frees_capacity() {
    use super::super::inbox::claim_response_receipt_on;

    let (_f, s, e, owner, id, revision) = setup();
    let prepared = call(&s, e, &owner, reply(&id, &revision)).unwrap();
    let intent = &prepared["intent"];
    let send = intent["send_id"].as_str().unwrap();
    let mut legs = (1..=8)
        .map(|i| leg(&format!("peer{i}@medusa"), "entregado", false, None))
        .collect::<Vec<_>>();
    legs.push(leg(
        "peer9@medusa",
        "fallo",
        false,
        Some("recipient_unknown"),
    ));
    legs.push(leg("peer10@medusa", "entregado", false, None));
    let report = mailbox_outcome(send, &id, Value::Array(legs));
    assert_eq!(report["delivery"]["state"], "enviado");
    let status = s
        .matrix_response_outcome(100, e, &id, send, Some(report))
        .unwrap();
    assert_eq!(status["handling"]["phase"], "submitted");
    assert_eq!(status["handling"]["receipt_terminal"], true);
    let outcome = &status["handling"]["outcome"];
    assert_eq!(outcome["recipients"].as_array().unwrap().len(), 8);
    assert_eq!(outcome["more_recipients"], true);
    assert_eq!(outcome["recipient_count"], 10);
    assert_eq!(outcome["delivered_count"], 9);
    assert_eq!(outcome["failed_count"], 1);
    assert_eq!(outcome["pending_count"], 0);
    let selection = s
        .matrix_inbox_selection(100, e, owner.source.clone(), &owner.channel_id)
        .unwrap();
    let deadline = intent["effect_not_after_ms"].as_i64().unwrap();
    assert_eq!(
        claim_response_receipt_on(&s.conn.lock().unwrap(), &selection, deadline).unwrap(),
        None
    );
    // Refusal remains inspectable and immutable, and does not consume the 32-intent cap.
    assert_eq!(
        call(&s, e, &owner, reply(&id, &revision)).unwrap()["submit"],
        false
    );
    assert!(
        call(
            &s,
            e,
            &owner,
            Command::Reply {
                message_id: id.clone(),
                revision: revision.clone(),
                text: "Do not rewrite a failed intent.".into(),
            }
        )
        .is_err()
    );
    let raw: String = s
        .conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT doc FROM interaction_matrix_inbox WHERE message_id=?1",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    for index in 2..=33 {
        let selected = s
            .matrix_inbox_selection(100, e, owner.source.clone(), "tribe")
            .unwrap();
        let mut original: Value = serde_json::from_str(&raw).unwrap();
        let next_id = Uuid::now_v7().to_string();
        original["message_id"] = json!(next_id);
        original["inbox_sequence"] = json!(index);
        let page = serde_json::from_value(json!({
            "schema": "daimon.matrix-inbox-page/v1",
            "source": owner.source,
            "channel_id": "tribe",
            "after": selected.after,
            "next_cursor": index,
            "page_full": false,
            "meaning": "A distinct native original",
            "items": [original]
        }))
        .unwrap();
        let retained = s.matrix_inbox_retain(&selected, page).unwrap();
        let next_rev = retained["items"][0]["revision"]
            .as_str()
            .unwrap()
            .to_owned();
        let next_prep = call(&s, e, &owner, reply(&next_id, &next_rev)).unwrap();
        let next_send = next_prep["intent"]["send_id"].as_str().unwrap();
        let failed = mailbox_outcome(
            next_send,
            &next_id,
            json!([leg(
                "peer@medusa",
                "fallo",
                false,
                Some("recipient_unknown")
            )]),
        );
        s.matrix_response_outcome(100, e, &next_id, next_send, Some(failed))
            .unwrap();
    }
    // The first refusal is still inspectable after 32 more replies.
    let inspected = call(&s, e, &owner, Command::Inspect { message_id: id }).unwrap();
    assert_eq!(
        inspected["status"]["handling"]["outcome"]["failed_count"],
        1
    );
}
