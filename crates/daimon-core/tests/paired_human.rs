//! The paired human is one person, whom each client of the gateway knows by
//! an identifier of its own. Where the owner described them, the core
//! resolves each person's original by its client and identifier and tells
//! the harness who wrote it; an identifier that is not theirs is said, never
//! guessed, and a routed original keeps its attribution.

mod common;

use common::{Sim, caps, config, human};
use daimon_core::Store;
use daimon_core::contract::{BaseContext, ClientIdentifier, PairedHuman, Speaker, TurnInput};
use daimon_core::ids::{HumanId, SessionId};
use daimon_core::model::{Audience, Author, InputKind, Surface};

fn described() -> Sim {
    let mut c = config();
    c.adapter.base_context = Some(BaseContext {
        human: Some(Box::new(PairedHuman {
            name: Some("Ana".into()),
            identifiers: vec![
                ClientIdentifier {
                    client: "telegram".into(),
                    id: "100".into(),
                },
                ClientIdentifier {
                    client: "web".into(),
                    id: "ana-web".into(),
                },
            ],
        })),
        ..BaseContext::default()
    });
    Sim::with(c, Store::memory().unwrap(), caps())
}

/// One original said and answered; how the harness was handed it.
fn handed(s: &mut Sim, sid: &SessionId, surface: Surface, author: Author) -> TurnInput {
    s.say_as(
        "c1",
        "hola",
        surface,
        InputKind::Text,
        author,
        Audience::Everyone,
    );
    let (turn, mut inputs) = s.start(sid);
    s.complete(sid, &turn, "ok");
    assert_eq!(inputs.len(), 1);
    inputs.remove(0)
}

fn speaker(client: &str, identifier: &str, name: Option<&str>) -> Speaker {
    Speaker {
        client: client.into(),
        identifier: identifier.into(),
        paired: name.is_some(),
        name: name.map(Into::into),
    }
}

#[test]
fn the_paired_human_is_known_through_each_of_their_clients() {
    let mut s = described();
    let sid = s.conversation("c1", "h");
    let telegram = handed(&mut s, &sid, Surface::Telegram, human());
    assert_eq!(
        telegram.speaker.as_deref(),
        Some(&speaker("telegram", "100", Some("Ana")))
    );
    let web = Author::Human {
        id: HumanId::new("ana-web"),
    };
    let web = handed(&mut s, &sid, Surface::Web, web);
    assert_eq!(
        web.speaker.as_deref(),
        Some(&speaker("web", "ana-web", Some("Ana")))
    );
}

#[test]
fn an_identifier_that_is_not_theirs_is_not_named() {
    let mut s = described();
    let sid = s.conversation("c1", "h");
    // Telegram's identifier of Ana, but through another client.
    let other = handed(&mut s, &sid, Surface::Web, human());
    assert_eq!(other.speaker.as_deref(), Some(&speaker("web", "100", None)));
}

/// Without a name from the owner, the paired human is still told apart.
#[test]
fn an_unnamed_paired_human_is_still_told_apart() {
    let mut c = config();
    c.adapter.base_context = Some(BaseContext {
        human: Some(Box::new(PairedHuman {
            name: None,
            identifiers: vec![ClientIdentifier {
                client: "telegram".into(),
                id: "100".into(),
            }],
        })),
        ..BaseContext::default()
    });
    let mut s = Sim::with(c, Store::memory().unwrap(), caps());
    let sid = s.conversation("c1", "h");
    let paired = handed(&mut s, &sid, Surface::Telegram, human());
    let speaker = paired.speaker.unwrap();
    assert!(speaker.paired);
    assert_eq!(speaker.name, None);
    assert_eq!(
        paired.place.as_deref(),
        Some("telegram conversation c1@Telegram, read by everyone there")
    );
}

#[test]
fn a_routed_original_keeps_its_attribution() {
    let mut s = described();
    let sid = s.conversation("c1", "h");
    let author = Author::Session {
        id: "100:7".into(),
        name: None,
        request: "r1".into(),
        parent: None,
        depth: 0,
        arbiter: false,
    };
    s.request_from("c1", "and you?", author);
    let (_, inputs) = s.start(&sid);
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0].speaker, None);
    assert!(
        inputs[0]
            .author
            .starts_with("session_request r1 from 100:7")
    );
}

#[test]
fn without_the_owners_description_no_one_is_named() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "h");
    let plain = handed(&mut s, &sid, Surface::Telegram, human());
    assert_eq!(plain.speaker, None);
    assert_eq!(plain.author, "human:100");
}
