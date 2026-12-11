//! The translation both ways on a small M1 bundle: what the human sent comes
//! back with its text and outcome; the new core imports and verifies the
//! result; the bundle for the old engine carries the new engine's answer.

use daimon_continuity_bridge::{Target, core_to_old, old_to_core, stamp};
use daimon_core::engine::NewConversation;
use daimon_core::ids::{ConversationId, Timestamp};
use daimon_core::model::Embodiment;
use daimon_core::{Core, CoreConfig, Store};
use serde_json::{Value, json};

fn update(id: i64, text: &str) -> String {
    json!({"update_id": id, "message": {"message_id": id, "message_thread_id": 7, "from": {"id": 100, "is_bot": false},
        "chat": {"id": 100, "type": "private"}, "text": text}, "callback_query": null}).to_string()
}

fn m1() -> Value {
    let mut b = json!({
        "format": "daimon-continuity/1",
        "conversation": {"session": 1, "chat": 100, "thread": 7, "human": 100},
        "tables": {
            "sessions": {"columns": ["id", "codex_thread_id", "cwd", "topic_folder", "selection_harness"], "rows": [[1, "native-7", "/w", null, null]]},
            "incoming_updates": {"columns": ["update_id", "payload_json", "status", "instance_id", "updated_at", "turn_id"], "rows": [
                [1, update(1, "answered before"), "settled", "i", "t", 1],
                [2, update(2, "waiting"), "received", "i", "t", null],
                [3, update(3, "journaled for the owner"), "journaled", "i", "t", null]]},
            "turns": {"columns": ["id", "session_id", "prompt", "assistant_text", "status", "execution_harness"], "rows": [[1, 1, "answered before", "ok", "completed", "previous"]]},
            "gateway_goals": {"columns": ["chat_id", "thread_id", "human_id", "id", "objective", "status", "parent_instruction", "rounds", "updated_at"],
                "rows": [[100, 7, 100, "g", "Keep the report current", "active", "", 0, "t"]]}
        },
        "files": {}
    });
    stamp(&mut b);
    b
}

fn target() -> Target {
    Target {
        conversation: "100:7".into(),
        harness: "reference".into(),
        embodiment: Embodiment {
            being: "b".into(),
            embodiment: "e".into(),
        },
    }
}

#[test]
fn old_to_core_keeps_each_original_once_with_its_outcome_and_the_core_verifies_it() {
    let core_bundle = old_to_core(&m1(), &target()).unwrap();
    let originals = &core_bundle.docs["original"];
    assert_eq!(
        originals.len(),
        2,
        "the journaled update stays the journal's"
    );
    assert_eq!(originals["o-tg1"]["phase"]["phase"], "answered");
    assert_eq!(originals["o-tg2"]["phase"]["phase"], "queued");
    assert_eq!(originals["o-tg2"]["text"], "waiting");
    assert_eq!(
        core_bundle.docs["goal"]["100:7"]["objective"],
        "Keep the report current"
    );
    let sessions = &core_bundle.docs["session"];
    assert!(
        sessions
            .values()
            .any(|s| s["state"]["state"] == "archived" && s["native_session"] == "native-7")
    );
    assert!(sessions.values().any(|s| {
        s["seed"]
            .as_str()
            .is_some_and(|x| x.contains("answered before"))
    }));
    let mut core = Core::open(
        Store::memory().unwrap(),
        CoreConfig::default(),
        Timestamp(1),
    )
    .unwrap();
    core.create_conversation(
        Timestamp(2),
        NewConversation {
            id: ConversationId::new("100:7"),
            owner: "x".into(),
            participants: Vec::new(),
            workspace: "/w".into(),
            embodiment: target().embodiment,
            arbiter: false,
        },
    )
    .unwrap();
    core.import_conversation(Timestamp(3), &core_bundle)
        .unwrap();
    assert!(core.verify_conversation(&core_bundle).unwrap().is_empty());
}

#[test]
fn core_to_old_carries_the_new_engines_answers_and_queued_originals() {
    let base = m1();
    let mut core_bundle = old_to_core(&base, &target()).unwrap();
    // The new engine answered "waiting" and accepted a new message it has
    // not run yet.
    let docs = &mut core_bundle.docs;
    docs.get_mut("original").unwrap().get_mut("o-tg2").unwrap()["phase"] =
        json!({"phase": "answered"});
    let mut later = docs["original"]["o-tg2"].clone();
    later["id"] = json!("o-n9");
    later["dedup"] = json!("tg:9");
    later["text"] = json!("sent after the move");
    later["phase"] = json!({"phase": "queued"});
    docs.get_mut("original")
        .unwrap()
        .insert("o-n9".into(), later);
    docs.entry("delivery".into()).or_default().insert(
        "d-n1".into(),
        json!({"kind": "answer", "covers": ["o-tg2"], "text": "done"}),
    );
    let core_bundle = daimon_core::engine::ConversationBundle::new(
        core_bundle.conversation.clone(),
        core_bundle.docs.clone(),
    );
    let back = core_to_old(&core_bundle, &base, "now").unwrap();
    let rows = back.bundle["tables"]["incoming_updates"]["rows"]
        .as_array()
        .unwrap()
        .clone();
    let status = |id: i64| {
        rows.iter()
            .find(|r| r[0] == json!(id))
            .map(|r| r[2].clone())
    };
    assert_eq!(status(2), Some(json!("settled")));
    assert_eq!(status(9), Some(json!("received")));
    assert_eq!(back.carry.len(), 1);
    assert_eq!(back.carry[0]["update_id"], 9);
    let turns = back.bundle["tables"]["turns"]["rows"].as_array().unwrap();
    assert!(
        turns
            .iter()
            .any(|t| t[2] == json!("waiting") && t[3] == json!("done"))
    );
    // Stamped: the digest is that of the content.
    let mut again = back.bundle.clone();
    stamp(&mut again);
    assert_eq!(again["sha256"], back.bundle["sha256"]);
}
