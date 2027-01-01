use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

/// An entry that says one thing, as often as it is asked.
async fn entry(says: Value, asked: Arc<AtomicUsize>) -> String {
    let health = move || {
        asked.fetch_add(1, Ordering::SeqCst);
        let says = says.clone();
        async move { axum::Json(says) }
    };
    let app = axum::Router::new().route("/v1/health", axum::routing::get(health));
    let listen = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listen.local_addr().unwrap().to_string();
    tokio::spawn(async move { axum::serve(listen, app).await });
    at
}

fn known(id: &str, status: Option<String>) -> Conversation {
    Conversation {
        id: id.into(),
        topic: Some(format!("topic-{id}")),
        session: Some(1),
        store: "/none".into(),
        name: format!("The {id}"),
        status,
    }
}

fn health(id: &str) -> Value {
    json!({"ok": true, "topic": {"conversation": id, "harness": "claude", "model": "m",
        "execution": "working", "goal_state": "active", "goal_revision": 7, "queued": 2,
        "waiting_for_human": true, "stopped": false, "error": false,
        "last_conversation_at": 50_500, "usage": {"weekly_available_percent": 11.0}}})
}

#[tokio::test]
async fn each_one_is_as_its_entry_says_and_one_that_sleeps_is_not_known() {
    let asked = Arc::new(AtomicUsize::new(0));
    let awake = entry(health("a"), asked.clone()).await;
    // another conversation answers where it was
    let moved = entry(health("x"), asked.clone()).await;
    let unborn = Conversation {
        topic: None,
        ..known("e", None)
    };
    let rows = vec![
        (known("c", None), Some(10.0)),
        (known("b", Some(moved)), None),
        (known("a", Some(awake)), Some(20.0)),
        (unborn, None),
    ];
    let away = list(Some("a"), true, true, rows.clone()).await.sessions;
    assert!(away.iter().all(|c| c.destination.is_none()));
    let all = list(Some("a"), false, false, rows).await;
    let ids: Vec<_> = all.sessions.iter().map(|c| c.id.0.as_str()).collect();
    assert_eq!(ids, ["topic-a", "topic-c", "topic-b"]);
    let a = serde_json::to_value(&all.sessions[0]).unwrap();
    for (field, is) in [
        ("title", json!("The a")),
        ("last_activity_at", json!(50.5)),
        ("execution", json!("working")),
        ("human_action_pending", json!(true)),
        ("waiting_count", json!(2)),
        ("goal_state", json!("active")),
        ("is_entry", json!(true)),
        (
            "runtime",
            json!({"harness": "claude", "model": "m", "weekly_available_percent": 11.0}),
        ),
    ] {
        assert_eq!(a[field], is, "{field}");
    }
    for c in &all.sessions[1..] {
        assert_eq!(c.execution, "unknown");
        assert_eq!((c.human_action_pending, c.waiting_count), (None, None));
        assert!(!c.is_entry && c.runtime.is_none());
    }
    assert_eq!(all.sessions[1].last_activity_at, Some(10.0));
}

#[tokio::test]
async fn those_who_ask_at_once_are_given_the_same_list() {
    let asked = Arc::new(AtomicUsize::new(0));
    let at = entry(health("a"), asked.clone()).await;
    let topics = Topics::default();
    let rows = || async { Ok::<_, ()>(vec![(known("a", Some(at.clone())), None)]) };
    let (one, two) = tokio::join!(
        topics.list(None, false, rows()),
        topics.list(None, false, rows())
    );
    assert!(Arc::ptr_eq(&one.unwrap(), &two.unwrap()));
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    // what was not read is not kept, nor is another one given for it
    let other = Topics::default();
    let fails = other
        .list(None, false, async { Err::<Vec<Row>, _>("no") })
        .await;
    assert_eq!(fails.unwrap_err(), "no");
}
