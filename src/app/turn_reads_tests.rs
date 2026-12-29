//! A turn that reads its conversation waits for a blocking thread. Meanwhile it
//! can lose its place: the read is then nobody's, for every harness.
use super::tests::cold_interaction_config;
use super::*;
use serde_json::json;

const OTHERS: &str = "Only for the session that came after";

#[derive(Clone, Copy, Debug)]
enum Meanwhile {
    Nothing,
    /// Its call was closed; it still is the entry's running turn.
    Closed,
    /// It ended, with no other in its place.
    Ended,
    /// Closed, without its access, and another native session has the entry.
    Replaced,
}

fn turn(app: &App, entry: SessionKey, native: &str, text: &str) -> i64 {
    let store = &app.shared.store;
    store.set_session_codex_thread(entry, native).unwrap();
    let session = store.get_session(entry).unwrap().unwrap();
    let request = TurnRequest {
        session_key: entry,
        from_user_id: 100,
        prompt: "Work".into(),
        runtime_instructions: None,
        attachments: vec![],
        review_mode: None,
        override_search_mode: None,
    };
    let local = store.record_turn_started(session.id, &request).unwrap();
    store.record_turn_native_thread(local, native).unwrap();
    store
        .record_native_message(
            local,
            native,
            "physical",
            "item",
            Some("final_answer"),
            text,
        )
        .unwrap();
    local
}

/// What the call `operation` answers when `meanwhile` happens while its read
/// waits for the only blocking thread.
async fn read(operation: &str, meanwhile: Meanwhile) -> serde_json::Value {
    let root = tempfile::tempdir().unwrap();
    let config = cold_interaction_config(root.path().join("t.sqlite"), root.path().into(), 100);
    let entry = config.interaction.as_ref().unwrap().entry();
    let app = App::bootstrap(config).await.unwrap();
    app.ensure_session(entry, 100).unwrap();
    let store = &app.shared.store;
    let local = turn(&app, entry, "first", "Its own answer");
    let page = store
        .interaction_presentation_list(100, entry, 0, 0)
        .unwrap();
    let own = &page["items"][0];
    let arguments = match operation {
        "conversation" => json!({"before":false}),
        "conversation_part" => json!({"source":own["id"],"revision":own["revision"]}),
        _ => {
            let id = uuid::Uuid::now_v7().to_string();
            let playback = json!({"source":own["id"],"revision":own["revision"],"segment_offset":0,
                "position_millis":5,"duration_millis":null,"state":"paused"});
            let playback = serde_json::from_value(playback).unwrap();
            store
                .conversation_input_capture_visual(
                    100,
                    entry,
                    page["binding"].as_str().unwrap(),
                    &id,
                    "What was that?",
                    None,
                    None,
                    Some(playback),
                )
                .unwrap();
            json!({"input_ref":id})
        }
    };
    let closed = controller::test_turn_lease(&app.shared, "token", entry, 100, local, "physical");

    let (release, held) = std::sync::mpsc::channel::<()>();
    let blocker = tokio::task::spawn_blocking(move || held.recv());
    let call = json!({"token":"token","operation":operation,"arguments":arguments}).to_string();
    let asked = {
        let app = app.clone();
        tokio::spawn(async move { controller::command(&app, 100, &call).await })
    };
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    assert!(
        !asked.is_finished(),
        "{operation} did not wait for its read"
    );
    match meanwhile {
        Meanwhile::Nothing => {}
        Meanwhile::Closed => closed.cancel(),
        Meanwhile::Ended => store
            .record_turn_finished(local, "completed", None)
            .unwrap(),
        Meanwhile::Replaced => {
            closed.cancel();
            app.shared.controller_leases.lock().unwrap().clear();
            store
                .record_turn_finished(local, "interrupted", None)
                .unwrap();
            turn(&app, entry, "second", OTHERS);
        }
    }
    release.send(()).unwrap();
    blocker.await.unwrap().unwrap();
    asked.await.unwrap().unwrap()
}

fn each(operation: &str) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    let mut wrong = vec![];
    for meanwhile in [
        Meanwhile::Nothing,
        Meanwhile::Closed,
        Meanwhile::Ended,
        Meanwhile::Replaced,
    ] {
        let reply = runtime.block_on(read(operation, meanwhile));
        let text = reply.to_string();
        let served = matches!(meanwhile, Meanwhile::Nothing);
        if reply["success"] != served
            || text.contains("Its own answer") != served
            || text.contains(OTHERS)
        {
            wrong.push(format!("{meanwhile:?}: {text:.1500}"));
        }
    }
    assert!(wrong.is_empty(), "{operation}: {wrong:#?}");
}

#[test]
fn a_page_is_not_given_to_a_turn_that_lost_its_place_while_it_was_read() {
    each("conversation");
}

#[test]
fn a_part_is_not_given_to_a_turn_that_lost_its_place_while_it_was_read() {
    each("conversation_part");
}

#[test]
fn a_playback_text_is_not_given_to_a_turn_that_lost_its_place_while_it_was_read() {
    each("playback_context");
}
