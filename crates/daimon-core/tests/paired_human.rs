//! The paired human is one person, whom each client of the gateway knows by
//! an identifier of its own. Where the owner described them, the core
//! resolves each person's original by its client and identifier and tells
//! the harness who wrote it, with what the door said of the author: carried
//! (authenticated), presumed (written by default), a member of the tribe
//! (who is not recorded, never presumed to be the paired human), or not
//! recorded (an original kept before the door said). Authentication is never inferred
//! from the absence of a word, and a routed original keeps its attribution.

mod common;

use std::path::Path;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    BaseContext, ClientIdentifier, PairedHuman, Request, Speaker, TurnInput,
};
use daimon_core::engine::Incoming;
use daimon_core::ids::{HumanId, SessionId};
use daimon_core::model::TRIBE_MEMBER;
use daimon_core::model::{
    Audience, Author, AuthorEvidence, InputKind, ReturnAddress, Surface, SurfaceEnvelope, WakeClass,
};
use daimon_core::{CoreConfig, Store};

fn described_config() -> CoreConfig {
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
    c
}

fn described() -> Sim {
    Sim::with(described_config(), Store::memory().unwrap(), caps())
}

/// One original received as an entry gives it, with its envelope.
fn receive(s: &mut Sim, surface: Surface, author: Author, envelope: Option<SurfaceEnvelope>) {
    receive_to(s, surface, author, envelope, &format!("c1@{surface:?}"));
}

/// As [`receive`], answered in the conversation `to` of its client.
fn receive_to(
    s: &mut Sim,
    surface: Surface,
    author: Author,
    envelope: Option<SurfaceEnvelope>,
    to: &str,
) {
    s.seq += 1;
    let t = s.t();
    s.core
        .receive(
            t,
            Incoming {
                conversation: c("c1"),
                author,
                surface,
                kind: InputKind::Text,
                text: "hola".into(),
                attachments: Vec::new(),
                return_address: ReturnAddress {
                    surface,
                    conversation: to.into(),
                    message: Some(format!("m{}", s.seq)),
                },
                audience: Audience::Everyone,
                dedup: Some(format!("u{}", s.seq)),
                envelope,
                wake: WakeClass::Evidence,
            },
        )
        .unwrap();
    s.drain();
}

fn carried() -> SurfaceEnvelope {
    SurfaceEnvelope::author(AuthorEvidence::Carried)
}

/// One original said and answered; how the harness was handed it.
fn handed(
    s: &mut Sim,
    sid: &SessionId,
    surface: Surface,
    author: Author,
    envelope: Option<SurfaceEnvelope>,
) -> TurnInput {
    receive(s, surface, author, envelope);
    let (turn, mut inputs) = s.start(sid);
    s.complete(sid, &turn, "ok");
    assert_eq!(inputs.len(), 1);
    inputs.remove(0)
}

fn speaker(
    client: &str,
    identifier: &str,
    name: Option<&str>,
    evidence: Option<AuthorEvidence>,
) -> Speaker {
    Speaker {
        client: client.into(),
        identifier: identifier.into(),
        paired: name.is_some(),
        member: false,
        evidence,
        name: name.map(Into::into),
    }
}

#[test]
fn the_paired_human_is_known_through_each_of_their_clients() {
    let mut s = described();
    let sid = s.conversation("c1", "h");
    let telegram = handed(&mut s, &sid, Surface::Telegram, human(), Some(carried()));
    let carried_ev = Some(AuthorEvidence::Carried);
    assert_eq!(
        telegram.speaker.as_deref(),
        Some(&speaker("telegram", "100", Some("Ana"), carried_ev))
    );
    let web = Author::Human {
        id: HumanId::new("ana-web"),
    };
    let web = handed(&mut s, &sid, Surface::Web, web, Some(carried()));
    assert_eq!(
        web.speaker.as_deref(),
        Some(&speaker("web", "ana-web", Some("Ana"), carried_ev))
    );
}

#[test]
fn an_identifier_that_is_not_theirs_is_not_named() {
    let mut s = described();
    let sid = s.conversation("c1", "h");
    // Telegram's identifier of Ana, but through another client.
    let other = handed(&mut s, &sid, Surface::Web, human(), Some(carried()));
    let expected = speaker("web", "100", None, Some(AuthorEvidence::Carried));
    assert_eq!(other.speaker.as_deref(), Some(&expected));
    // A stranger the door carried.
    let stranger = Author::Human {
        id: HumanId::new("999"),
    };
    let stranger = handed(&mut s, &sid, Surface::Telegram, stranger, Some(carried()));
    let expected = speaker("telegram", "999", None, Some(AuthorEvidence::Carried));
    assert_eq!(stranger.speaker.as_deref(), Some(&expected));
}

/// A door that carried no author (a Tribu mention, a web submission
/// without one, a Telegram update without `from`): presumed, never
/// authenticated.
#[test]
fn an_author_the_door_did_not_carry_is_presumed() {
    let mut s = described();
    let sid = s.conversation("c1", "h");
    let presumed = Some(SurfaceEnvelope::author(AuthorEvidence::Presumed));
    let matrix = handed(&mut s, &sid, Surface::Matrix, human(), presumed.clone());
    let expected = speaker("matrix", "100", None, Some(AuthorEvidence::Presumed));
    assert_eq!(matrix.speaker.as_deref(), Some(&expected));
    let telegram = handed(&mut s, &sid, Surface::Telegram, human(), presumed);
    let speaker = telegram.speaker.unwrap();
    assert_eq!(speaker.evidence, Some(AuthorEvidence::Presumed));
    assert!(speaker.paired);
}

/// An original kept before the door said anything of its author (no
/// envelope, or an envelope of before the field) is not recorded, never
/// carried: also across a restart.
#[test]
fn an_original_kept_before_the_evidence_is_not_said_to_be_authenticated() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(described_config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "h");
    // As an earlier entry kept them: a web original without an envelope, a
    // Telegram one with its update and nothing of the author.
    receive(&mut s, Surface::Web, human(), None);
    let old = serde_json::json!({"update_id": 7, "message": {"message_id": 1,
        "chat": {"id": 100, "type": "supergroup"}, "text": "hola"}});
    let legacy: SurfaceEnvelope =
        serde_json::from_value(serde_json::to_value(SurfaceEnvelope::telegram(&old)).unwrap())
            .unwrap();
    assert_eq!(legacy.author, None);
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(&path, described_config(), caps(), now);
    s.boot(&sid);
    let (turn, inputs) = s.start(&sid);
    s.complete(&sid, &turn, "ok");
    let web = inputs[0].speaker.as_deref().unwrap();
    assert_eq!(web.evidence, None);
    let telegram = handed(&mut s, &sid, Surface::Telegram, human(), Some(legacy));
    assert_eq!(telegram.speaker.unwrap().evidence, None);
    restarted_presumed(&path, &sid, now + 10);
}

/// What the door said survives a restart.
fn restarted_presumed(path: &Path, sid: &SessionId, now: u64) {
    let mut s = Sim::reopen(path, described_config(), caps(), now);
    s.boot(sid);
    let presumed = Some(SurfaceEnvelope::author(AuthorEvidence::Presumed));
    receive(&mut s, Surface::Matrix, human(), presumed);
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(path, described_config(), caps(), now);
    s.boot(sid);
    let (_, inputs) = s.start(sid);
    let speaker = inputs[0].speaker.as_deref().unwrap();
    assert_eq!(speaker.evidence, Some(AuthorEvidence::Presumed));
}

/// A steer carries who wrote it, with what its door said, as a submitted
/// turn does.
#[test]
fn a_steer_carries_its_speaker() {
    let mut s = described();
    let sid = s.conversation("c1", "h");
    receive(&mut s, Surface::Telegram, human(), Some(carried()));
    let (turn, _) = s.start(&sid);
    let presumed = Some(SurfaceEnvelope::author(AuthorEvidence::Presumed));
    receive(&mut s, Surface::Telegram, human(), presumed);
    let Some(Request::Steer { input, .. }) =
        s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
    else {
        panic!("no steer")
    };
    let expected = speaker(
        "telegram",
        "100",
        Some("Ana"),
        Some(AuthorEvidence::Presumed),
    );
    assert_eq!(input.speaker.as_deref(), Some(&expected));
    s.complete(&sid, &turn, "ok");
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
        words: None,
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
    let paired = handed(&mut s, &sid, Surface::Telegram, human(), Some(carried()));
    let speaker = paired.speaker.unwrap();
    assert!(speaker.paired);
    assert_eq!(speaker.name, None);
    assert_eq!(
        paired.place.as_deref(),
        Some("telegram conversation c1@Telegram, read by everyone there")
    );
}

/// The app shows the answers of every conversation in one, and that one is in
/// the return address. The daimon is told where the person wrote first, and
/// where the answer is seen where that is another: equal names, equal readers.
#[test]
fn what_the_app_brings_names_where_it_was_written_and_where_it_is_answered() {
    let mut s = described();
    let sid = s.conversation("c1", "h");
    let mut place = |surface, to: &str| {
        receive_to(&mut s, surface, human(), Some(carried()), to);
        let (turn, inputs) = s.start(&sid);
        s.complete(&sid, &turn, "ok");
        inputs[0].place.clone().unwrap()
    };
    assert_eq!(
        place(Surface::Web, "general"),
        "web conversation c1; its answer is shown in web conversation general, read by everyone there"
    );
    assert_ne!(place(Surface::Web, "general"), place(Surface::Web, "other"));
    // Written in the conversation that shows it, and a client with a place for each.
    assert_eq!(
        place(Surface::Web, "c1"),
        "web conversation c1, read by everyone there"
    );
    assert_eq!(
        place(Surface::Telegram, "c1"),
        "telegram conversation c1, read by everyone there"
    );
}

#[test]
fn without_the_owners_description_no_one_is_named() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "h");
    let plain = handed(&mut s, &sid, Surface::Telegram, human(), Some(carried()));
    assert_eq!(plain.speaker, None);
    assert_eq!(plain.author, "human:100");
}

/// A Tribu mention as an entry keeps it: under the tribe member's own
/// identifier, or (an earlier entry) under the paired human's, presumed, on
/// Matrix under a `tribu:` key.
fn mention(s: &mut Sim, legacy: bool) {
    s.seq += 1;
    let t = s.t();
    let (author, envelope) = if legacy {
        (
            human(),
            Some(SurfaceEnvelope::author(AuthorEvidence::Presumed)),
        )
    } else {
        (
            Author::Human {
                id: HumanId::new(TRIBE_MEMBER),
            },
            None,
        )
    };
    s.core
        .receive(
            t,
            Incoming {
                conversation: c("c1"),
                author,
                surface: Surface::Matrix,
                kind: InputKind::Text,
                text: "@daimon hola".into(),
                attachments: Vec::new(),
                return_address: ReturnAddress {
                    surface: Surface::Telegram,
                    conversation: "c1@Telegram".into(),
                    message: None,
                },
                audience: Audience::Everyone,
                dedup: Some(format!("tribu:{}", s.seq)),
                envelope,
                wake: WakeClass::Evidence,
            },
        )
        .unwrap();
    s.drain();
}

fn member() -> Speaker {
    Speaker {
        client: "matrix".into(),
        identifier: String::new(),
        paired: false,
        member: true,
        evidence: None,
        name: None,
    }
}

/// The owner's description with the paired human's Matrix identifier too.
fn with_matrix() -> CoreConfig {
    let mut c = described_config();
    if let Some(human) = c
        .adapter
        .base_context
        .as_mut()
        .and_then(|b| b.human.as_mut())
    {
        human.identifiers.push(ClientIdentifier {
            client: "matrix".into(),
            id: "100".into(),
        });
    }
    c
}

/// A Tribu mention names no author: a member of the tribe wrote it. Even
/// where the paired human's Matrix identifier is described, and for a
/// mention an earlier entry kept under that identifier, it is never resolved
/// to them, nor named: in the prompt, in a steer and after a restart, and
/// without the owner's description too.
#[test]
fn a_tribe_member_is_never_presumed_to_be_the_paired_human() {
    for legacy in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.sqlite");
        let mut s = Sim::with(with_matrix(), Store::open(&path).unwrap(), caps());
        let sid = s.conversation("c1", "h");
        mention(&mut s, legacy);
        let (turn, inputs) = s.start(&sid);
        assert_eq!(inputs[0].speaker.as_deref(), Some(&member()), "{legacy}");
        assert_eq!(inputs[0].author, "human:tribe-member", "{legacy}");
        // A steer re-renders it the same.
        mention(&mut s, legacy);
        let Some(Request::Steer { input, .. }) =
            s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
        else {
            panic!("no steer")
        };
        assert_eq!(input.speaker.as_deref(), Some(&member()), "{legacy}");
        s.complete(&sid, &turn, "ok");
        // Kept, and read back after a restart (resume).
        mention(&mut s, legacy);
        let now = s.now + 10;
        drop(s);
        let mut s = Sim::reopen(&path, with_matrix(), caps(), now);
        s.boot(&sid);
        let (_, inputs) = s.start(&sid);
        assert_eq!(inputs[0].speaker.as_deref(), Some(&member()), "{legacy}");
    }
    let mut s = Sim::new();
    let sid = s.conversation("c1", "h");
    mention(&mut s, false);
    let (_, inputs) = s.start(&sid);
    assert_eq!(inputs[0].speaker.as_deref(), Some(&member()));
}

/// What the record keeps of a door's word stays what earlier releases read
/// (#1879 review: one of them refused a value it did not know, so a
/// downgrade could not open the store): only `carried` and `presumed`. A
/// Tribu mention is told apart by its author, a plain human identifier.
#[test]
fn the_author_evidence_stays_what_earlier_releases_read() {
    for known in ["carried", "presumed"] {
        assert!(serde_json::from_str::<AuthorEvidence>(&format!("\"{known}\"")).is_ok());
    }
    assert!(serde_json::from_str::<AuthorEvidence>("\"tribe_member\"").is_err());
    let author = serde_json::to_value(Author::Human {
        id: HumanId::new(TRIBE_MEMBER),
    })
    .unwrap();
    assert_eq!(
        author,
        serde_json::json!({"kind": "human", "id": "tribe-member"})
    );
}

/// What the paired human forwards reaches the harness with who wrote it, and
/// a message kept before that was recorded is read as before.
#[test]
fn a_forward_reaches_the_harness_with_who_wrote_it() {
    let mut s = described();
    let sid = s.conversation("c1", "h");
    let author = || Author::Human {
        id: HumanId::new("100"),
    };
    let forwarded = SurfaceEnvelope {
        forwarded: Some("Ana, 2026-12-23 04:26 UTC".into()),
        ..carried()
    };
    let input = handed(&mut s, &sid, Surface::Telegram, author(), Some(forwarded));
    assert_eq!(
        input.forwarded.as_deref(),
        Some("Ana, 2026-12-23 04:26 UTC")
    );
    let own = handed(&mut s, &sid, Surface::Telegram, author(), Some(carried()));
    assert_eq!(own.forwarded, None);
    let old: SurfaceEnvelope =
        serde_json::from_value(serde_json::json!({"chat_type": null, "raw": null})).unwrap();
    assert_eq!(old.forwarded, None);
}
