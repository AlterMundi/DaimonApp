use super::*;
use daimon_core::ids::{ConversationId, HumanId, OriginalId, RouteId};
use daimon_core::model::{ReturnAddress, RouteState};

fn route(surface: Surface, to: &str) -> Route {
    Route {
        id: RouteId::new("r9"),
        conversation: ConversationId::new("100:7"),
        original: OriginalId::new("o3"),
        to: ConversationId::new(to),
        author: Author::Human {
            id: HumanId::new("100"),
        },
        surface,
        origin: ReturnAddress {
            surface,
            conversation: "100:7".into(),
            message: Some(
                if surface == Surface::Web {
                    "in-1"
                } else {
                    "55"
                }
                .into(),
            ),
        },
        text: "abrí la sala".into(),
        source: Some("tg:12".into()),
        note: None,
        call: "t1/c1".into(),
        turn: None,
        state: RouteState::Requested,
        created_at: Timestamp(0),
        told: false,
    }
}

#[test]
fn a_route_journals_the_humans_words_with_where_they_came_from() {
    let r = route(Surface::Telegram, "Rewrite");
    let id = instruction("100:7", &r);
    assert_eq!(id, "route-100_7-r9");
    let p = payload(
        "100:7",
        "Integradora",
        &r,
        &id,
        "instruction:route-100_7-r9",
    );
    assert_eq!(p["text"], "abrí la sala");
    assert_eq!(p["author"], "100");
    assert_eq!(p["route"]["from"], "100:7");
    assert_eq!(p["route"]["from_name"], "Integradora");
    assert_eq!(p["route"]["surface"], "telegram");
    assert_eq!(p["route"]["origin"]["message"], "55");
    assert_eq!(p["route"]["source"], "tg:12");
    assert!(p.get("return").is_none(), "{p}");
}

#[test]
fn a_route_of_an_app_message_is_answered_in_the_app() {
    let r = route(Surface::Web, "Rewrite");
    let p = payload("100:7", "Integradora", &r, "x", "instruction:x");
    assert_eq!(
        p["return"],
        json!({"surface": "web", "conversation": "100:7", "message": "in-1"})
    );
}

#[test]
fn the_old_engine_is_asked_only_with_a_target_it_can_resolve() {
    assert!(unresolvable("100:7", &route(Surface::Telegram, "Rewrite")).is_none());
    assert!(unresolvable("100:7", &route(Surface::Telegram, "100:9")).is_none());
    assert!(unresolvable("100:7", &route(Surface::Telegram, "200:9")).is_some());
    let q = question("Integradora", &route(Surface::Telegram, "Rewrite"));
    assert!(
        q.starts_with("[Route from #Integradora: a message of the human 100"),
        "{q}"
    );
    assert!(q.ends_with("\n\nabrí la sala"), "{q}");
}
