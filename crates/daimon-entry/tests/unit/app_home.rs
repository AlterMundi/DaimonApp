use daimon_core::contract::{ControllerOp, ControllerReply};
use daimon_core::ids::{ConversationId, Timestamp};
use daimon_core::model::{ReturnAddress, TopicCreationState};
use daimon_engine_flag::{ConversationKey, FlagStore};
use serde_json::json;

use super::*;
use crate::settings::Rename;
use crate::telegram::writer_tests::Writer;

const HOME: &str = "100:8";

fn asks_for_a_topic(core: &mut daimon_core::Core) {
    let token = core.controller_token(&ConversationId::new(HOME)).unwrap();
    let op = ControllerOp::CreateTopic {
        name: "Garden".into(),
    };
    let reply = core.controller(Timestamp::now(), &token, op).unwrap();
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
}

/// A Topic that the conversation asks for has a number of this host, once the
/// Gateway said which are taken, and its owner is the new core. Telegram is
/// asked nothing.
#[test]
fn a_topic_is_made_with_no_telegram() {
    let w = Writer::in_app("app-topic", asks_for_a_topic);
    let store = w.dir.join("flag.sqlite");
    std::thread::sleep(Duration::from_millis(1500));
    // Nobody knows yet which number is free: it waits, and is not lost.
    let states = |core: &daimon_core::Core| core.topic_creations();
    let waiting = w.handle.call(move |h| states(&h.core)).unwrap();
    assert!(
        waiting
            .iter()
            .all(|t| t.state == TopicCreationState::Requested)
            && waiting.len() == 1,
        "{waiting:?}"
    );
    let mut flag = FlagStore::open(&store).unwrap();
    flag.local_topics_until(100, 41).unwrap();
    let made = w.until(Duration::from_secs(10), |core| {
        core.topic_creations().iter().all(
            |t| matches!(&t.state, TopicCreationState::Created { thread, .. } if thread == "42"),
        )
    });
    assert!(made, "{:?}", w.handle.call(|h| h.core.topic_creations()));
    let owner = flag.owner(&ConversationKey::topic(100, 42)).unwrap();
    assert_eq!(json!(owner)["engine"], "new");
    // Nobody opened entries yet: it is written down for whoever does, before
    // it is told as made, and it is found by its name.
    let born = vec![(ConversationKey::topic(100, 42), "Garden".to_string())];
    assert_eq!(flag.owned_here().unwrap(), born);
    flag.opener_worked(1).unwrap();
    assert_eq!(flag.owned_here().unwrap(), born);
    let named = flag.conversation_named("#garden").unwrap();
    assert_eq!(named, Some(born[0].clone()));
    assert!(w.posts.lock().unwrap().is_empty());
}

/// A rename is the Topic's name at once, and an icon is refused: the person is
/// told both in the app.
#[test]
fn a_rename_is_said_in_the_app() {
    let w = Writer::in_app("app-rename", |_| {});
    // The loop reads what is chosen from its own copy: ask through one that the
    // loop shares, by the same calls.
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings::open(dir.path()).unwrap();
    let flag = Flag(std::sync::Mutex::new(
        FlagStore::open(&w.dir.join("flag.sqlite")).unwrap(),
    ));
    let config: Config = serde_json::from_value(json!({
        "dir": dir.path(), "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": HOME, "name": "Rewrite", "harness": "h"},
        "flag_store": w.dir.join("flag.sqlite"), "app_home": "100:1",
        "app_stream": {"store": "/none"}, "status": "127.0.0.1:0", "ready_file": "/r",
        "human": "100", "being": "b", "embodiment": "e",
    }))
    .unwrap();
    let ask = |key: &str, name: &str, icon: Option<&str>| {
        settings
            .update(|c| {
                c.rename = Some(Rename {
                    key: key.into(),
                    name: name.into(),
                    icon: icon.map(str::to_owned),
                    reply: ReturnAddress {
                        surface: Surface::Web,
                        conversation: "100:1".into(),
                        message: Some("in-1".into()),
                    },
                    posting: false,
                    outcome: None,
                    told: false,
                    registered: false,
                });
            })
            .unwrap();
        rename(&w.handle, &config, &flag, &settings);
    };
    ask("r1", "Orchard", None);
    assert_eq!(settings.get().name.as_deref(), Some("Orchard"));
    ask("r2", "", Some("default"));
    assert!(settings.get().icon.is_none() && settings.get().rename.is_none());
    let told: Vec<(Surface, String)> = w
        .handle
        .call(|h| h.core.observe().deliveries)
        .unwrap()
        .into_iter()
        .map(|d| (d.destination.surface, d.text))
        .collect();
    assert_eq!(told.len(), 2, "{told:?}");
    assert_eq!(
        told[0],
        (Surface::Web, "Topic renamed to \"Orchard\".".into())
    );
    assert!(told[1].0 == Surface::Web && told[1].1.contains("in the app a Topic has no icon"));
    assert!(w.posts.lock().unwrap().is_empty());
}
