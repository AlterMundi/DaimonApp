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

fn rich() -> Value {
    let mut b = m1();
    let t = &mut b["tables"];
    t["conversation_inputs"] = json!({"columns": ["id", "human_id", "session_id", "native_thread", "phase", "local_turn", "retired", "doc", "instance_id", "created_at"], "rows": [
        ["w1", 100, 1, "native-7", "settled", 1, 0, json!({"binding": "b", "id": "w1", "text": "typed on the web", "files": [{"sha256": "aa"}]}).to_string(), "i", "t"],
        ["w2", 100, 1, "native-7", "queued", null, 0, json!({"binding": "b", "id": "w2", "text": "the transcript", "voice": {"audio_sha256": "bb", "transcription": {"capture_id": "c"}}}).to_string(), "i", "t"]]});
    t["interaction_voice_inputs"] = json!({"columns": ["update_id", "human_id", "session_id", "native", "phase", "text", "source", "instance_id"], "rows": [[2, 100, 1, "native-7", "committed", "spoken words", "asr", "i"]]});
    t["interaction_instructions"] = json!({"columns": ["id", "input_id", "session_id", "sequence", "phase", "doc", "instance_id"], "rows": [["in1", "s1", 1, 1, "queued", json!({"text": "please check the result"}).to_string(), "i"]]});
    t["arbiter_consultations"] = json!({"columns": ["request_id", "human_id", "arbiter_chat", "arbiter_topic", "caller_chat", "caller_topic", "parent_instruction", "reason", "evidence", "request_tokens", "requested_at", "charged_at", "answered_at"], "rows": [["r1", 100, 100, 9, 100, 7, "in1", "is it fair?", "", 1, 10, 10, null]]});
    t["topic_publications"] = json!({"columns": ["id", "local_turn", "session_id", "human_id", "kind", "source", "body", "phase", "instance_id", "created_at"], "rows": [[5, 1, 1, 100, "native", "s", "answer", "sending", "i", "t"]]});
    t["topic_publication_parts"] = json!({"columns": ["publication", "part", "body", "phase", "message_id"], "rows": [[5, 0, "first part", "sent", 900], [5, 1, "second part", "unconfirmed", null], [5, 2, "third part", "pending", null]]});
    t["engine_flag_returns"] = json!({"columns": ["dedup", "chat_id", "thread_id", "human_id", "text", "phase", "updated_at"], "rows": [["ret:9", 100, 7, 100, "a retained return", "retained", "t"]]});
    b["files"] = json!({"files/aa": {"sha256": "aa", "bytes": 3, "data": "YWJj"}, "voice/w2": {"sha256": "bb", "bytes": 1, "data": "eA=="}});
    stamp(&mut b);
    b
}

#[test]
fn everything_the_contract_names_is_carried_both_ways() {
    let base = rich();
    let core_bundle = old_to_core(&base, &target()).unwrap();
    let o = &core_bundle.docs["original"];
    assert_eq!(o["o-web-w1"]["surface"], "web");
    assert_eq!(o["o-web-w1"]["attachments"][0]["digest"], "sha256:aa");
    assert_eq!(o["o-web-w2"]["kind"]["kind"], "voice_transcript");
    assert_eq!(o["o-web-w2"]["text"], "the transcript");
    assert_eq!(
        o["o-tg2"]["text"], "spoken words",
        "a voice clip's attributed transcript"
    );
    assert_eq!(o["o-instr-in1"]["dedup"], "instruction:in1");
    assert_eq!(o["o-ret-ret-9"]["phase"]["phase"], "queued");
    let c = &core_bundle.docs["consultation"]["c-r1"];
    assert_eq!(c["from"], "100:7");
    assert_eq!(c["to"], "100:9");
    assert_eq!(c["state"]["state"], "open");
    let d = &core_bundle.docs["delivery"];
    assert_eq!(d["d-pub5-0"]["state"]["state"], "published");
    assert_eq!(
        d["d-pub5-1"]["state"]["state"], "uncertain",
        "possibly sent stays uncertain"
    );
    assert_eq!(d["d-pub5-2"]["state"]["state"], "pending", "proven unsent");
    assert_eq!(d["d-pub5-1"]["parts"], 3);
    assert_eq!(daimon_continuity_bridge::carried_files(&base).len(), 2);
    // The new core imports and verifies all of it.
    let mut core = Core::open(
        Store::memory().unwrap(),
        CoreConfig::default(),
        Timestamp(1),
    )
    .unwrap();
    core.import_conversation(Timestamp(3), &core_bundle)
        .unwrap();
    assert!(core.verify_conversation(&core_bundle).unwrap().is_empty());

    // Back: the new engine answered the web voice original, published the
    // proven-unsent part, and the retained return was served.
    let mut docs = core_bundle.docs.clone();
    docs.get_mut("original")
        .unwrap()
        .get_mut("o-web-w2")
        .unwrap()["phase"] = json!({"phase": "answered"});
    docs.get_mut("original")
        .unwrap()
        .get_mut("o-ret-ret-9")
        .unwrap()["phase"] = json!({"phase": "answered"});
    // M5: the instruction carried in the bundle was answered on the new core.
    docs.get_mut("original")
        .unwrap()
        .get_mut("o-instr-in1")
        .unwrap()["phase"] = json!({"phase": "answered"});
    let mut answer = docs["delivery"]["d-pub5-2"].clone();
    answer["id"] = json!("d-answer-in1");
    answer["kind"] = json!("answer");
    answer["covers"] = json!(["o-instr-in1"]);
    answer["text"] = json!("checked: the result holds");
    docs.get_mut("delivery")
        .unwrap()
        .insert("d-answer-in1".into(), answer);
    docs.get_mut("delivery")
        .unwrap()
        .get_mut("d-pub5-2")
        .unwrap()["state"] = json!({"state": "published", "message": "901", "at": 5});
    docs.get_mut("consultation")
        .unwrap()
        .get_mut("c-r1")
        .unwrap()["state"] = json!({"state": "returned", "original": "o-x"});
    let mut web_new = docs["original"]["o-web-w1"].clone();
    web_new["id"] = json!("o-web-w3");
    web_new["dedup"] = json!("web:w3");
    web_new["phase"] = json!({"phase": "queued"});
    docs.get_mut("original")
        .unwrap()
        .insert("o-web-w3".into(), web_new);
    let changed =
        daimon_core::engine::ConversationBundle::new(core_bundle.conversation.clone(), docs);
    let back = core_to_old(&changed, &base, "@20").unwrap();
    let rows = |t: &str| -> Vec<Value> {
        back.bundle["tables"][t]["rows"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    };
    assert!(
        rows("conversation_inputs")
            .iter()
            .any(|r| r[0] == "w2" && r[4] == "settled")
    );
    assert!(
        rows("conversation_inputs")
            .iter()
            .any(|r| r[0] == "w3" && r[4] == "retained")
    );
    assert_eq!(back.carry_web.len(), 1);
    assert!(
        rows("engine_flag_returns")
            .iter()
            .any(|r| r[0] == "ret:9" && r[5] == "submitted")
    );
    assert!(
        rows("topic_publication_parts")
            .iter()
            .any(|r| r[1] == 2 && r[3] == "sent" && r[4] == 901)
    );
    assert!(
        rows("topic_publication_parts")
            .iter()
            .any(|r| r[1] == 1 && r[3] == "unconfirmed"),
        "uncertain stays uncertain"
    );
    assert!(
        rows("arbiter_consultations")
            .iter()
            .any(|r| r[0] == "r1" && r[12] == 20)
    );
    // An instruction the new engine answered is settled in the old store, so
    // the old engine never runs it a second time.
    // Each original the new engine answered is a turn of the history (C2):
    // the web voice original and the instruction, as a Telegram one is.
    let turns = rows("turns");
    for (id, prompt) in [
        ("core:o-web-w2", "the transcript"),
        ("core:o-instr-in1", "please check the result"),
    ] {
        assert!(
            turns.iter().any(|t| t[0] == id
                && t[2].as_str().is_some_and(|p| p.ends_with(prompt))
                && t[4] == "completed"),
            "{id} missing from {turns:?}"
        );
    }
    // The words as written; the outcome names the history turn the import
    // binds the instruction to, and its answer returns to the requester.
    assert!(
        turns.iter().any(|t| t[0] == "core:o-instr-in1"
            && t[2] == "please check the result"
            && t[3] == "checked: the result holds"),
        "{turns:?}"
    );
    // An answer without a declaration is an unconfirmed final under the
    // native receiver's rule (M5 review r1): the instruction stays open, its
    // answer kept as evidence in history.
    assert_eq!(
        back.bundle["instruction_outcomes"],
        json!([{"id": "in1", "phase": "uncertain", "turn": "core:o-instr-in1"}])
    );
    // The row is carried as the base had it; its outcome (above) is what the
    // import applies to the live row, whenever that row was created.
    let instr = rows("interaction_instructions");
    assert!(
        instr.iter().any(|r| r[0] == "in1" && r[4] == "queued"),
        "{instr:?}"
    );
}

#[test]
fn a_held_original_a_goal_with_spend_and_a_partial_delivery_survive_both_ways_and_unknown_states_stop()
 {
    let mut base = rich();
    {
        let t = &mut base["tables"];
        t["incoming_updates"]["rows"]
            .as_array_mut()
            .unwrap()
            .push(json!([
                4,
                update(4, "held by the stop"),
                "stop_held",
                "i",
                "2026-12-11T12:00:00.250Z",
                null
            ]));
        t["gateway_goals"]["columns"] = json!([
            "chat_id",
            "thread_id",
            "human_id",
            "id",
            "objective",
            "status",
            "parent_instruction",
            "rounds",
            "detail",
            "updated_at"
        ]);
        t["gateway_goals"]["rows"] = json!([[
            100,
            7,
            100,
            "g",
            "Keep the report current",
            "paused",
            "",
            4,
            json!({"tokensUsed": 900, "timeUsedSeconds": 12, "tokenBudget": 5000}).to_string(),
            "2026-12-11T12:00:00Z"
        ]]);
    }
    stamp(&mut base);
    let core_bundle = old_to_core(&base, &target()).unwrap();
    let o = &core_bundle.docs["original"]["o-tg4"];
    assert_eq!(o["phase"]["phase"], "queued");
    assert_eq!(o["receipts"]["reception"], 1_796_990_400_250u64);
    assert!(
        !core_bundle.docs["conversation"]["100:7"]["stop"].is_null(),
        "a held original keeps the conversation stopped"
    );
    let g = &core_bundle.docs["goal"]["100:7"];
    assert_eq!(g["status"], "paused");
    assert_eq!(g["revision"], 5);
    assert_eq!(g["accounting"]["tokens"], 900);
    assert_eq!(g["accounting"]["seconds"], 12);
    assert_eq!(g["budget"]["tokens"], 5000);
    // Back: spend and pause kept, the partial delivery as it was.
    let back = core_to_old(&core_bundle, &base, "@1").unwrap();
    let goals = back.bundle["tables"]["gateway_goals"].clone();
    let cols: Vec<String> = serde_json::from_value(goals["columns"].clone()).unwrap();
    let row: serde_json::Map<String, Value> = cols
        .iter()
        .cloned()
        .zip(goals["rows"][0].as_array().unwrap().iter().cloned())
        .collect();
    assert_eq!(row["status"], "paused");
    assert_eq!(row["rounds"], 4);
    let detail: Value = serde_json::from_str(row["detail"].as_str().unwrap()).unwrap();
    assert_eq!(detail["tokensUsed"], 900);
    let parts = back.bundle["tables"]["topic_publication_parts"]["rows"]
        .as_array()
        .unwrap()
        .clone();
    assert!(parts.iter().any(|r| r[1] == 0 && r[3] == "sent"));
    assert!(parts.iter().any(|r| r[1] == 1 && r[3] == "unconfirmed"));
    // A state the translation does not know stops it.
    let mut odd = base.clone();
    odd["tables"]["incoming_updates"]["rows"]
        .as_array_mut()
        .unwrap()
        .push(json!([5, update(5, "?"), "some_new_state", "i", "t", null]));
    stamp(&mut odd);
    assert!(matches!(
        old_to_core(&odd, &target()),
        Err(daimon_continuity_bridge::BridgeError::Unrepresented(_))
    ));
}

/// Review r2 point 4 (R2): a native goal M1 observed (paused) is reconciled
/// with the Gateway's row, or the translation stops before the owner changes.
#[test]
fn an_observed_native_goal_is_reconciled_or_stops_the_translation() {
    let native = |status: &str, objective: &str| {
        use sha2::Digest;
        json!({"kind": "native", "harness": "codex", "native_session": "native-7", "state": "observed",
            "status": status, "paused": status == "paused",
            "objective_sha256": format!("{:x}", sha2::Sha256::digest(objective.as_bytes())),
            "token_budget": 900, "tokens_used": 120, "time_used_seconds": 30})
    };
    // With the Gateway's row: the native status and spend win.
    let mut b = m1();
    b["contract"] = json!({"goals": [native("paused", "Keep the report current")]});
    stamp(&mut b);
    let core = old_to_core(&b, &target()).unwrap();
    let goal = &core.docs["goal"]["100:7"];
    assert_eq!(goal["status"], "paused");
    assert_eq!(goal["accounting"]["tokens"], 120);
    assert_eq!(goal["budget"]["tokens"], 900);
    // An explicit "no limit" in the native read removes the row's old limit
    // (in both spellings); a read that does not carry the field keeps it.
    let mut b = m1();
    let goals = b["tables"]["gateway_goals"].clone();
    let mut cols = goals["columns"].clone();
    cols.as_array_mut().unwrap().push(json!("detail"));
    let mut row = goals["rows"][0].clone();
    row.as_array_mut().unwrap().push(json!(
        json!({"tokenBudget": 900, "token_budget": 900}).to_string()
    ));
    b["tables"]["gateway_goals"] = json!({"columns": cols, "rows": [row]});
    let mut unlimited = native("paused", "Keep the report current");
    unlimited["token_budget"] = Value::Null;
    b["contract"] = json!({"goals": [unlimited.clone()]});
    stamp(&mut b);
    let core = old_to_core(&b, &target()).unwrap();
    assert!(
        core.docs["goal"]["100:7"]["budget"].is_null(),
        "{}",
        core.docs["goal"]["100:7"]
    );
    unlimited.as_object_mut().unwrap().remove("token_budget");
    b["contract"] = json!({"goals": [unlimited]});
    stamp(&mut b);
    let core = old_to_core(&b, &target()).unwrap();
    assert_eq!(core.docs["goal"]["100:7"]["budget"]["tokens"], 900);
    // Without a row: only the objective's digest; stops.
    let mut b = m1();
    b["tables"].as_object_mut().unwrap().remove("gateway_goals");
    b["contract"] = json!({"goals": [native("paused", "Keep the report current")]});
    stamp(&mut b);
    assert!(
        old_to_core(&b, &target()).is_err(),
        "zero goals would be a loss"
    );
    // Another objective, or a goal nobody read: stops.
    let mut b = m1();
    b["contract"] = json!({"goals": [native("active", "Something else")]});
    stamp(&mut b);
    assert!(old_to_core(&b, &target()).is_err());
    let mut b = m1();
    b["contract"] = json!({"goals": [{"kind": "native", "harness": "codex", "native_session": "native-7", "state": "unknown"}]});
    stamp(&mut b);
    assert!(old_to_core(&b, &target()).is_err());
}

/// Review r2 point 4 (R3): an original whose result had nothing for its
/// audience keeps its open obligation on the old engine and is never carried
/// to run again; nor is one already exposed to the harness.
#[test]
fn an_unanswered_or_exposed_original_is_never_carried_to_run_again() {
    let mut core_bundle = old_to_core(&m1(), &target()).unwrap();
    let originals = core_bundle.docs.get_mut("original").unwrap();
    originals.get_mut("o-tg2").unwrap()["phase"] = json!({"phase": "unanswered", "turn": "t-1"});
    let mut exposed = originals["o-tg2"].clone();
    exposed["id"] = json!("o-tg9");
    exposed["dedup"] = json!("tg:9");
    exposed["phase"] = json!({"phase": "accepted"});
    originals.insert("o-tg9".into(), exposed);
    core_bundle = daimon_core::engine::ConversationBundle::new(
        core_bundle.conversation.clone(),
        core_bundle.docs.clone(),
    );
    let back = core_to_old(&core_bundle, &m1(), "2026-12-11T00:00:00Z").unwrap();
    assert!(back.carry.is_empty(), "{:?}", back.carry);
    let rows = &back.bundle["tables"]["incoming_updates"];
    let cols: Vec<&str> = rows["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    let status = |id: i64| {
        rows["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r[0] == id)
            .map(|r| r[cols.iter().position(|c| *c == "status").unwrap()].clone())
    };
    assert_eq!(status(2), Some(json!("undetermined")));
    assert_eq!(status(9), Some(json!("undetermined")));
    // A phase this translation does not know stops it.
    let originals = core_bundle.docs.get_mut("original").unwrap();
    originals.get_mut("o-tg2").unwrap()["phase"] = json!({"phase": "invented"});
    core_bundle = daimon_core::engine::ConversationBundle::new(
        core_bundle.conversation.clone(),
        core_bundle.docs.clone(),
    );
    assert!(core_to_old(&core_bundle, &m1(), "2026-12-11T00:00:00Z").is_err());
}

/// Review r3 point 1: web originals follow the same classification as
/// Telegram ones: exposed ones stay open and are never resubmitted, a stop
/// holds a queued one, an unknown phase stops the translation.
#[test]
fn web_originals_follow_the_same_classification_on_the_way_back() {
    let mut core_bundle = old_to_core(&m1(), &target()).unwrap();
    let template = core_bundle.docs["original"]["o-tg2"].clone();
    let originals = core_bundle.docs.get_mut("original").unwrap();
    for (n, phase) in [
        ("1", json!({"phase": "unanswered", "turn": "t-1"})),
        ("2", json!({"phase": "accepted"})),
        ("3", json!({"phase": "submitting"})),
        ("4", json!({"phase": "queued"})),
    ] {
        let mut o = template.clone();
        o["id"] = json!(format!("o-web{n}"));
        o["dedup"] = json!(format!("web:w{n}"));
        o["phase"] = phase;
        originals.insert(format!("o-web{n}"), o);
    }
    let rehash = |b: &mut daimon_core::engine::ConversationBundle| {
        *b = daimon_core::engine::ConversationBundle::new(b.conversation.clone(), b.docs.clone());
    };
    rehash(&mut core_bundle);
    let back = core_to_old(&core_bundle, &m1(), "2026-12-11T00:00:00Z").unwrap();
    let phases =
        |back: &daimon_continuity_bridge::Rollback| -> std::collections::BTreeMap<String, Value> {
            let t = &back.bundle["tables"]["conversation_inputs"];
            let cols: Vec<&str> = t["columns"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c.as_str().unwrap())
                .collect();
            let (id, phase) = (
                cols.iter().position(|c| *c == "id").unwrap(),
                cols.iter().position(|c| *c == "phase").unwrap(),
            );
            t["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| (r[id].as_str().unwrap().to_string(), r[phase].clone()))
                .collect()
        };
    let p = phases(&back);
    for w in ["w1", "w2", "w3"] {
        assert_eq!(p[w], json!("uncertain"), "{w}");
    }
    assert_eq!(p["w4"], json!("retained"));
    let ids: Vec<&str> = back
        .carry_web
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec!["w4"],
        "only the original proven never sent is resubmitted"
    );
    // Stopped on the new engine: the queued web original is held, not sent.
    core_bundle
        .docs
        .get_mut("conversation")
        .unwrap()
        .get_mut("100:7")
        .unwrap()["stop"] =
        json!({"by": {"kind": "human", "id": "100"}, "at": 1, "confirmed_at": 1});
    rehash(&mut core_bundle);
    let back = core_to_old(&core_bundle, &m1(), "2026-12-11T00:00:00Z").unwrap();
    assert!(back.carry_web.is_empty() && back.carry.is_empty());
    assert_eq!(phases(&back)["w4"], json!("stop_held"));
    // An unknown phase stops before anything is importable.
    core_bundle
        .docs
        .get_mut("original")
        .unwrap()
        .get_mut("o-web4")
        .unwrap()["phase"] = json!({"phase": "invented"});
    rehash(&mut core_bundle);
    assert!(core_to_old(&core_bundle, &m1(), "2026-12-11T00:00:00Z").is_err());
}

/// Review r3 point 5: R3 refuses a core bundle of another conversation, or
/// one whose digest does not match.
#[test]
fn r3_refuses_another_conversations_bundle_and_a_wrong_digest() {
    let core_bundle = old_to_core(&m1(), &target()).unwrap();
    assert!(core_to_old(&core_bundle, &m1(), "t").is_ok());
    let mut other = target();
    other.conversation = "100:8".into();
    let elsewhere = old_to_core(&m1(), &other).unwrap();
    assert!(core_to_old(&elsewhere, &m1(), "t").is_err());
    let mut tampered = core_bundle.clone();
    tampered.digest = "sha256:0".into();
    assert!(core_to_old(&tampered, &m1(), "t").is_err());
}

/// Review r4 point 1: a web original admitted without a client id (no
/// "web:" key) is translated by its surface and its own id: found answered
/// on the old engine, never resubmitted.
#[test]
fn a_web_original_without_a_client_id_comes_back_by_its_own_id() {
    let mut core_bundle = old_to_core(&m1(), &target()).unwrap();
    let mut o = core_bundle.docs["original"]["o-tg2"].clone();
    o["id"] = json!("o-n0000000014");
    o["dedup"] = Value::Null;
    o["return_address"] = json!({"surface": "web", "conversation": "100:7", "message": null});
    o["phase"] = json!({"phase": "resolved", "action": "settled"});
    o["text"] = json!("answered without a client id");
    core_bundle
        .docs
        .get_mut("original")
        .unwrap()
        .insert("o-n0000000014".into(), o);
    let core_bundle = daimon_core::engine::ConversationBundle::new(
        core_bundle.conversation.clone(),
        core_bundle.docs.clone(),
    );
    let back = core_to_old(&core_bundle, &m1(), "2026-12-12T00:00:00Z").unwrap();
    let t = &back.bundle["tables"]["conversation_inputs"];
    let cols: Vec<&str> = t["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    let row = t["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r[cols.iter().position(|c| *c == "id").unwrap()] == json!("o-n0000000014"))
        .expect("the web original is in conversation_inputs");
    assert_eq!(
        row[cols.iter().position(|c| *c == "phase").unwrap()],
        json!("settled")
    );
    assert!(
        row[cols.iter().position(|c| *c == "doc").unwrap()]
            .as_str()
            .unwrap()
            .contains("answered without a client id")
    );
    assert!(back.carry_web.is_empty());
}

/// Review r6 point 2: an instruction the new core exposed, left unanswered,
/// interrupted or a human dismissed comes back in a phase the old engine's
/// recovery never retries, with no history; still-queued ones stay queued.
#[test]
fn instructions_follow_the_same_classification_on_the_way_back() {
    let core_bundle = old_to_core(&rich(), &target()).unwrap();
    let base = rich();
    for (phase, expected) in [
        (json!({"phase": "uncertain", "since": 1}), Some("uncertain")),
        (
            json!({"phase": "unanswered", "turn": "t-1"}),
            Some("uncertain"),
        ),
        (json!({"phase": "submitting"}), Some("uncertain")),
        (json!({"phase": "interrupted"}), Some("cancelled")),
        (
            json!({"phase": "resolved", "action": "dismissed"}),
            Some("cancelled"),
        ),
        (
            json!({"phase": "resolved", "action": "settled"}),
            Some("accepted"),
        ),
        (json!({"phase": "queued"}), None),
    ] {
        let mut docs = core_bundle.docs.clone();
        docs.get_mut("original")
            .unwrap()
            .get_mut("o-instr-in1")
            .unwrap()["phase"] = phase.clone();
        let changed =
            daimon_core::engine::ConversationBundle::new(core_bundle.conversation.clone(), docs);
        let back = core_to_old(&changed, &base, "@20").unwrap();
        let outcomes = back.bundle["instruction_outcomes"].clone();
        match expected {
            Some(p) => assert_eq!(
                outcomes,
                json!([{"id": "in1", "phase": p, "turn": null}]),
                "{phase}"
            ),
            None => assert!(outcomes.is_null(), "{phase}: {outcomes}"),
        }
        // No answer was given: no history turn for it.
        let turns = back.bundle["tables"]["turns"]["rows"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(
            !turns.iter().any(|t| t[0] == "core:o-instr-in1"),
            "{phase}: {turns:?}"
        );
    }
    let mut docs = core_bundle.docs.clone();
    docs.get_mut("original")
        .unwrap()
        .get_mut("o-instr-in1")
        .unwrap()["phase"] = json!({"phase": "invented"});
    let changed =
        daimon_core::engine::ConversationBundle::new(core_bundle.conversation.clone(), docs);
    assert!(core_to_old(&changed, &base, "@20").is_err());
}

/// Review r7 point 3: authorship comes from the old store's own records,
/// whenever the request was made: an instruction whose input the store
/// attributes to a requesting session becomes an original of that session's
/// author (R2), and a turn bound to such an instruction is that author's in
/// the continuity seed; a human's words stay the human's, literally, even
/// when they start like an attribution.
#[test]
fn authorship_comes_from_the_store_and_a_human_quote_stays_literal() {
    let mut b = rich();
    let t = &mut b["tables"];
    t["interaction_session_authors"] = json!({"columns": ["input_id", "doc"], "rows": [
        ["s1", json!({"kind": "session_request", "session": {"chat_id": 100, "thread_id": 7}}).to_string()]]});
    t["interaction_instructions"]["rows"][0][5] =
        json!(json!({"text": "please check the result", "local_turn": 2}).to_string());
    t["turns"]["rows"].as_array_mut().unwrap().push(json!([
        2,
        1,
        "please check the result",
        "the dependency answer",
        "completed",
        "previous"
    ]));
    t["turns"]["rows"].as_array_mut().unwrap().push(json!([
        3,
        1,
        "[from meeting notes] pending",
        "noted",
        "completed",
        "previous"
    ]));
    stamp(&mut b);
    let core = old_to_core(&b, &target()).unwrap();
    assert_eq!(
        core.docs["original"]["o-instr-in1"]["author"],
        json!({"kind": "module", "name": "session_request from 100:7"})
    );
    let seed = core.docs["session"]
        .values()
        .find_map(|s| s["seed"].as_str().map(str::to_owned))
        .expect("a continuity seed");
    assert!(
        seed.contains("- session_request from 100:7: please check the result"),
        "{seed}"
    );
    assert!(
        seed.contains("- human: [from meeting notes] pending"),
        "{seed}"
    );
    assert!(!seed.contains("- human: please check the result"), "{seed}");
}

/// Review r7 point 2: an instruction still queued in the new core (never
/// sent to its harness) is handed back to the old engine to run, unless the
/// human's stop holds it.
#[test]
fn a_queued_instruction_is_handed_back_to_run_unless_stopped() {
    let core_bundle = old_to_core(&rich(), &target()).unwrap();
    let back = core_to_old(&core_bundle, &rich(), "@20").unwrap();
    assert_eq!(back.carry_instructions, vec![json!("in1")]);
    let mut docs = core_bundle.docs.clone();
    docs.get_mut("conversation")
        .unwrap()
        .get_mut("100:7")
        .unwrap()["stop"] =
        json!({"by": {"kind": "human", "id": "100"}, "at": 1, "confirmed_at": 1});
    let stopped =
        daimon_core::engine::ConversationBundle::new(core_bundle.conversation.clone(), docs);
    assert!(
        core_to_old(&stopped, &rich(), "@20")
            .unwrap()
            .carry_instructions
            .is_empty()
    );
}

/// Review r9 point 2, with the real new-core store: a return the old engine
/// applied for a cross-session event (its input names the event) is carried
/// by R2 under the event's key, so the core's retry of the same event finds
/// it (the receipt) instead of adding a second return; R3 hands it back by the
/// same event id with its execution phase, to be applied by the old engine's
/// own receiver, and a return the harness never read is carried to run there.
#[test]
fn a_cross_session_return_keeps_its_event_id_both_ways() {
    let event = "req-1:completed:res-1";
    let mut base = rich();
    let t = &mut base["tables"];
    t["interaction_instructions"]["rows"]
        .as_array_mut()
        .unwrap()
        .push(json!([
            "x1",
            "sx1",
            1,
            2,
            "accepted",
            json!({"text": "Beta's result"}).to_string(),
            "i"
        ]));
    t["interaction_session_authors"] = json!({"columns": ["input_id", "doc"], "rows": [["sx1", json!({
        "kind": "session_result", "session": {"chat_id": 100, "thread_id": 8},
        "local_request": "req-1", "cross_engine_event": event}).to_string()]]});
    stamp(&mut base);
    let core_bundle = old_to_core(&base, &target()).unwrap();
    let carried = &core_bundle.docs["original"]["o-instr-x1"];
    assert_eq!(carried["dedup"], format!("event:{event}"));
    assert_eq!(carried["author"]["name"], "session_result from 100:8");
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
    // The new core's receiver retries the event: the same original.
    let retry = daimon_core::engine::Incoming {
        conversation: ConversationId::new("100:7"),
        author: daimon_core::model::Author::Module {
            name: "session_result from 100:8".into(),
        },
        surface: daimon_core::model::Surface::Internal,
        kind: daimon_core::model::InputKind::Text,
        text: "Worker-declared completion.\n\nBeta's result".into(),
        attachments: Vec::new(),
        return_address: daimon_core::model::ReturnAddress {
            surface: daimon_core::model::Surface::Internal,
            conversation: "100:7".into(),
            message: None,
        },
        audience: daimon_core::model::Audience::Everyone,
        dedup: Some(format!("event:{event}")),
    };
    let received = core.receive(Timestamp(4), retry).unwrap();
    assert_eq!(received.original.0, "o-instr-x1");
    // R3 hands it back by the event id, with its phase there.
    for (phase, back, carried) in [
        (json!({"phase": "queued"}), "retained_unsent", true),
        (
            json!({"phase": "uncertain", "since": 1}),
            "uncertain",
            false,
        ),
    ] {
        let mut docs = core_bundle.docs.clone();
        docs.get_mut("original")
            .unwrap()
            .get_mut("o-instr-x1")
            .unwrap()["phase"] = phase;
        let changed =
            daimon_core::engine::ConversationBundle::new(core_bundle.conversation.clone(), docs);
        let r = core_to_old(&changed, &base, "@20").unwrap();
        let cross = &r.bundle["cross_returns"][0];
        assert_eq!(cross["event"], event);
        assert_eq!(cross["request"], "req-1");
        assert_eq!(cross["completed"], true);
        assert_eq!(cross["phase"], back);
        assert_eq!(cross["executor"], "session_result from 100:8");
        assert_eq!(
            r.carry_instructions
                .contains(&json!(format!("cross:{event}"))),
            carried
        );
        assert!(
            r.bundle["instruction_outcomes"]
                .as_array()
                .is_none_or(|o| o.iter().all(|o| o["id"] != "x1"))
        );
    }
}

/// M5 findings 3 and 4: an instruction the new core answered with a
/// declaration that defers it stays open in the old engine (`uncertain`,
/// never run again), one whose declaration completes it is `accepted`; its
/// history turn carries the answer without the declaration; every time
/// written back is in the old engine's own format.
#[test]
fn a_deferred_answer_leaves_the_instruction_open_and_rows_get_old_engine_times() {
    let core_bundle = old_to_core(&rich(), &target()).unwrap();
    // A turns table with the old engine's time columns, as a live store has.
    let mut base = rich();
    {
        let t = &mut base["tables"]["turns"];
        t["columns"]
            .as_array_mut()
            .unwrap()
            .extend([json!("started_at"), json!("completed_at")]);
        for r in t["rows"].as_array_mut().unwrap() {
            r.as_array_mut().unwrap().extend([json!(null), json!(null)]);
        }
        // The instruction's retained request id, as the old store keeps it.
        let i = &mut base["tables"]["interaction_instructions"]["rows"][0];
        i[5] = json!(json!({"text": "please check the result", "requests": ["s1"]}).to_string());
    }
    stamp(&mut base);
    let template = core_bundle.docs["delivery"]
        .values()
        .next()
        .cloned()
        .expect("a delivery doc to copy");
    for (claim, expected) in [
        (
            r#"{"requests":["s1"],"covered":["in1"],"completed":[],"deferred":["in1"]}"#,
            "uncertain",
        ),
        (
            r#"{"requests":["s1"],"covered":["in1"],"completed":["s1"],"deferred":[]}"#,
            "accepted",
        ),
        // M5 review r1 (2): its request completed, but the declaration
        // covers another instruction: open, never run again.
        (
            r#"{"requests":["s1"],"covered":["in2"],"completed":["s1"],"deferred":[]}"#,
            "uncertain",
        ),
    ] {
        let mut docs = core_bundle.docs.clone();
        docs.get_mut("original")
            .unwrap()
            .get_mut("o-instr-in1")
            .unwrap()["phase"] = json!({"phase": "answered"});
        let mut d = template.clone();
        d["id"] = json!("d-n-answer");
        d["kind"] = json!("answer");
        d["covers"] = json!(["o-instr-in1"]);
        d["text"] = json!(format!(
            "Not finished yet.\n\n<daimon-result>{claim}</daimon-result>"
        ));
        docs.get_mut("delivery")
            .unwrap()
            .insert("d-n-answer".into(), d);
        let changed =
            daimon_core::engine::ConversationBundle::new(core_bundle.conversation.clone(), docs);
        let back = core_to_old(&changed, &base, "@1797085806").unwrap();
        assert!(back.carry_instructions.is_empty(), "never run again");
        assert_eq!(
            back.bundle["instruction_outcomes"],
            json!([{"id": "in1", "phase": expected, "turn": "core:o-instr-in1"}]),
            "{claim}"
        );
        let t = &back.bundle["tables"]["turns"];
        let cols: Vec<&str> = t["columns"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c.as_str().unwrap())
            .collect();
        let row = t["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r[0] == "core:o-instr-in1")
            .expect("its history turn");
        let field = |name: &str| &row[cols.iter().position(|c| *c == name).unwrap()];
        assert_eq!(field("assistant_text"), "Not finished yet.");
        assert_eq!(field("started_at"), "2026-12-12T14:30:06.000000000+00:00");
        assert_eq!(field("completed_at"), "2026-12-12T14:30:06.000000000+00:00");
    }
    assert_eq!(
        daimon_continuity_bridge::old_time("@0"),
        "1970-01-01T00:00:00.000000000+00:00"
    );
    assert_eq!(daimon_continuity_bridge::old_time("x"), "x");
}
