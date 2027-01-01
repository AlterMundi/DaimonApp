use daimon_core::engine::{Blocked, Ended, Incoming, Settled};
use daimon_core::ids::{ConsultationId, ConversationId, HumanId, Timestamp};
use daimon_core::model::{Audience, InputKind, ReturnAddress, Surface, WakeClass};
use serde_json::json;

use super::{
    Ask, CARRIED, LINES, PAGE, View, answer, ask, asked_for, buttons, card, count, here, history,
    listed, numbered, reply, text, told, view,
};
use crate::Config;
use crate::settings::Chosen;

fn address(surface: Surface, conversation: &str) -> ReturnAddress {
    ReturnAddress {
        surface,
        conversation: conversation.into(),
        message: None,
    }
}

fn opened() -> (tempfile::TempDir, Config, daimon_core::Core) {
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
    (root, c, core)
}

/// Nothing waits, then a Stop that only the person lifts; and the list always
/// says what this engine keeps no record of.
#[test]
fn a_stop_waits_for_the_person_and_the_list_says_what_it_leaves_out() {
    let (_root, c, mut core) = opened();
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
        for_person: true,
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

#[test]
fn what_is_typed_and_what_a_button_carries_ask_the_same() {
    let one = || "7".to_string();
    for (args, asked) in [
        ("", Ask::List(1)),
        ("page 2", Ask::List(2)),
        ("History", Ask::History(1)),
        ("history 3", Ask::History(3)),
        ("7", Ask::Show(one())),
        ("#7", Ask::Show(one())),
        ("c-e0000000042", Ask::Show("c-e0000000042".into())),
        ("done #7", Ask::Done(one())),
        ("cancel 7", Ask::Cancel(one())),
        ("answer 7", Ask::Write(one())),
        (
            "Answer  #7  sí,\n  mañana ñ",
            Ask::Answer(one(), "sí,\n  mañana ñ".into()),
        ),
    ] {
        assert_eq!(ask(args), Ok(asked), "{args}");
    }
    for args in [
        "done",
        "cancel",
        "answer",
        "all",
        "page",
        "page 0",
        "history x",
        "7 8",
        "answer all yes",
    ] {
        let told = ask(args).unwrap_err();
        assert!(told.starts_with("Nothing was changed. "), "{args}: {told}");
    }
}

fn button_rows(core: &daimon_core::Core, text: &str) -> Vec<Vec<String>> {
    let conv = ConversationId::new("100:1");
    let markup = buttons(core, &conv, &view(text).unwrap()).unwrap();
    let rows = markup["inline_keyboard"].as_array().unwrap().iter();
    rows.map(|r| {
        let row = r.as_array().unwrap().iter();
        row.map(|b| b["callback_data"].as_str().unwrap().to_string())
            .collect()
    })
    .collect()
}

/// Every message says in its first line which it is, and has its buttons; an
/// ordinary text has none.
#[test]
fn each_message_is_known_by_its_first_line() {
    let (_root, c, mut core) = opened();
    let chosen = Chosen::default();
    let to = address(Surface::Telegram, "100:1");
    let mut says = |what: Ask| told(&mut core, Timestamp(1), &c, &chosen, &what, &to).unwrap();
    let list = says(Ask::List(1));
    assert_eq!(view(&list), Some(View::List(1)));
    assert_eq!(view(&says(Ask::List(2))), Some(View::List(2)));
    let past = says(Ask::History(1));
    assert_eq!(view(&past), Some(View::History(1)));
    for gone in [
        Ask::Done("7".into()),
        Ask::Cancel("7".into()),
        Ask::Show("7".into()),
        Ask::Write("7".into()),
    ] {
        let told = says(gone);
        assert!(
            told.starts_with("Nothing was changed: no 7 waits for you here."),
            "{told}"
        );
        assert_eq!(view(&told), None);
    }
    assert_eq!(button_rows(&core, &list), [["/pending history @1"]]);
    assert_eq!(button_rows(&core, &past), [["/pending @1"]]);

    let b = Blocked {
        id: ConsultationId::new("c-e0000000042"),
        number: "42".into(),
        what: "Pay. Then, publish".into(),
        why: "x".repeat(9_000),
        for_person: true,
    };
    for surface in [Surface::Telegram, Surface::Web] {
        let shown = card(&b, surface);
        assert_eq!(view(&shown), Some(View::One("42".into())));
        assert!(shown.encode_utf16().count() < 3_500, "it fits a message");
        assert_eq!(
            shown.contains("/pending cancel 42"),
            surface == Surface::Web
        );
    }
    let ours = Blocked {
        for_person: false,
        ..b.clone()
    };
    let shown = card(&ours, Surface::Telegram);
    assert!(shown.starts_with("Entre nosotros · Between us: 42. Pay"));
    assert_eq!(view(&shown), Some(View::One("42".into())));
    assert_eq!(
        view("Blocked: commission c-e0000000042, «Pay»: x"),
        Some(View::One("c-e0000000042".into()))
    );
    assert_eq!(view("Pay the domain"), None);
    let status = "Status of Topic (new engine)\n\nState: at rest";
    assert_eq!(view(status), None);
    let counts = status.replace("State", "Te esperan · Waiting for you: 2 (/pending)\nState");
    assert_eq!(view(&counts), Some(View::Status));
    let conv = ConversationId::new("100:1");
    assert_eq!(count(&core, &conv), None, "nothing waits: nothing is said");
    assert_eq!(buttons(&core, &conv, &View::Status), None);
    // One that does not wait has no buttons but the list's.
    assert_eq!(
        button_rows(&core, &card(&b, Surface::Telegram)),
        [["/pending @1"]]
    );
    let longest = format!("/pending answer c-{}", uuid::Uuid::nil());
    assert!(longest.len() <= CARRIED);
}

/// The history is told by pages, each with how it ended.
#[test]
fn the_history_is_told_by_pages() {
    let ended = |n: usize| Settled {
        id: ConsultationId::new(format!("c-e{n:010}")),
        what: format!("task {n}"),
        why: None,
        how: Ended::Cancelled,
        word: None,
        at: Timestamp(0),
    };
    let all: Vec<Settled> = (1..=PAGE + 1).map(ended).collect();
    let first = history(&all, 1);
    assert!(
        first.contains(". task 1: lo cancelaste · you cancelled it"),
        "{first}"
    );
    assert!(
        first.contains("/pending history 2") && !first.contains(&format!("task {}:", PAGE + 1))
    );
    let last = history(&all, 2);
    assert_eq!(view(&last), Some(View::History(2)));
    assert!(
        last.contains(&format!("task {}:", PAGE + 1)) && !last.contains("task 1:"),
        "{last}"
    );
    assert!(history(&[], 1).contains("Nothing was settled yet."));
}

/// Nothing is asked for until its button is pressed; an answer to one that
/// does not wait gives nothing, and a reply to it is a message as any other.
#[test]
fn a_text_answers_only_what_waits() {
    let (_root, c, mut core) = opened();
    let conv = ConversationId::new("100:1");
    let person = crate::human(&c);
    let words = |key: &str| Incoming {
        conversation: conv.clone(),
        author: person.clone(),
        surface: Surface::Telegram,
        kind: InputKind::Text,
        text: "yes".into(),
        attachments: Vec::new(),
        return_address: address(Surface::Telegram, "100:1"),
        audience: Audience::Everyone,
        dedup: Some(key.into()),
        envelope: None,
        wake: WakeClass::Evidence,
    };
    let asked = asked_for(&core, Timestamp(5_000), &conv, &words("z")).unwrap();
    assert_eq!(asked, None);
    let given = answer(&mut core, Timestamp(5_000), &conv, "7", words("a")).unwrap();
    assert_eq!((given, core.observe().originals.len()), (None, 0));
    reply(&mut core, Timestamp(5_000), &conv, "7", words("b")).unwrap();
    assert_eq!(core.observe().originals.len(), 1);
}

/// A list whose send was cut is not in the next one as something that may not
/// have arrived, in none of its parts; what the daimon did is.
#[test]
fn a_list_that_was_cut_is_not_in_the_next_one() {
    let (_root, c, mut core) = opened();
    let (chosen, to) = (Chosen::default(), address(Surface::Telegram, "100:1"));
    let list = text(&core, &c, &chosen, &to);
    let long = format!("{list}\n{}", "- one more line\n".repeat(600));
    let took = "Taken off your list: 7. Pay. The daimon learns it with its next turn.";
    for (n, notice) in [list, long, took.to_string()].into_iter().enumerate() {
        let at = Timestamp(2_000 + n as u64);
        core.notify(at, to.clone(), notice).unwrap();
    }
    let sent = core.pending_deliveries(Surface::Telegram);
    assert!(sent.iter().any(|d| d.part > 0), "one has more parts");
    for d in &sent {
        core.delivery_sending(Timestamp(3_000), &d.id).unwrap();
        core.delivery_unacknowledged(Timestamp(3_000), &d.id)
            .unwrap();
    }
    let conv = ConversationId::new("100:1");
    assert_eq!(core.uncertain_deliveries(&conv).len(), sent.len());
    let next = text(&core, &c, &chosen, &to);
    assert!(
        next.contains("Not confirmed: 1\n- A notice «Taken off"),
        "{next}"
    );
}
