use daimon_core::engine::Blocked;
use daimon_core::ids::{ConsultationId, ConversationId, HumanId, Timestamp};
use daimon_core::model::{Audience, ReturnAddress, Surface};
use serde_json::json;

use super::{LINES, here, listed, numbered, text};
use crate::Config;
use crate::settings::Chosen;

fn address(surface: Surface, conversation: &str) -> ReturnAddress {
    ReturnAddress {
        surface,
        conversation: conversation.into(),
        message: None,
    }
}

/// Nothing waits, then a Stop that only the person lifts; and the list always
/// says what this engine keeps no record of.
#[test]
fn a_stop_waits_for_the_person_and_the_list_says_what_it_leaves_out() {
    let root = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let c: Config = serde_json::from_value(json!({
        "dir": root.path(), "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": "100:1", "name": "Topic", "harness": "h"},
        "flag_store": "/f", "telegram": "http://127.0.0.1:1/bot", "status": "127.0.0.1:0",
        "ready_file": "/r", "human": "100", "being": "b", "embodiment": "e"
    }))
    .unwrap_or_else(|e| panic!("{e}"));
    let store = daimon_core::store::Store::memory().unwrap_or_else(|e| panic!("{e}"));
    let mut core = daimon_core::Core::open(store, crate::core_config(&c), Timestamp(1_000))
        .unwrap_or_else(|e| panic!("{e}"));
    crate::prepare(&mut core, &c, None).unwrap_or_else(|e| panic!("{e}"));
    let (chosen, reply) = (Chosen::default(), address(Surface::Telegram, "100:1"));
    let told = text(&core, &c, &chosen, &reply);
    assert!(
        told.starts_with("Waiting for you in Topic: 0\n\nNot confirmed: 0\n\nWhat the daimon only"),
        "{told}"
    );
    let conv = ConversationId::new("100:1");
    core.stop(Timestamp(2_000), &conv, &crate::human(&c))
        .unwrap_or_else(|e| panic!("{e}"));
    let told = text(&core, &c, &chosen, &reply);
    assert!(
        told.starts_with("Waiting for you in Topic: 1\n- The conversation is stopped: /resume"),
        "{told}"
    );
}

#[test]
fn a_text_is_repeated_only_where_everyone_saw_it() {
    let topic = address(Surface::Telegram, "100:1");
    let one = Audience::Human {
        id: HumanId::new("100"),
    };
    assert!(here(&topic, &Audience::Everyone, &topic));
    assert!(!here(&topic, &one, &topic));
    let app = address(Surface::Web, "100:1");
    assert!(!here(&app, &Audience::Everyone, &topic));
    let other = address(Surface::Telegram, "100:2");
    assert!(!here(&other, &Audience::Everyone, &topic));
}

/// However many wait, each one shows the number that takes it off.
#[test]
fn every_one_that_waits_shows_its_number() {
    let item = |n: usize| Blocked {
        id: ConsultationId::new(format!("c-{n}")),
        number: n.to_string(),
        what: format!("task {n}\n{}", "x".repeat(200)),
        why: "because".into(),
    };
    let items: Vec<Blocked> = (1..=LINES + 3).map(item).collect();
    let out = numbered(&items);
    assert_eq!(out.len(), LINES + 3);
    for (line, n) in out.iter().zip((1..=LINES + 3).rev()) {
        assert!(line.starts_with(&format!("- {n}. task {n} x")), "{line}");
        assert_eq!(line.ends_with(": because"), n > 3, "{line}");
    }
}

#[test]
fn the_newest_are_listed_and_the_older_counted() {
    let out = listed((0..LINES + 2).map(|n| n.to_string()).collect());
    assert_eq!(out.first().map(String::as_str), Some("- 2"));
    assert_eq!(out.last().map(String::as_str), Some("- and 2 older"));
    assert!(listed(Vec::new()).is_empty());
}
