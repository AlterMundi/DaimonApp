use super::*;
use std::sync::Mutex;

use daimon_core::Store;
use daimon_core::ids::{ConversationId, HumanId, OriginalId, RouteId};
use daimon_core::model::{ConsultationState, ReturnAddress};
use daimon_engine_flag::FlagStore;

const HOME: &str = "100:7";

fn route(id: &str, surface: Surface, to: &str, source: &str) -> Route {
    Route {
        id: RouteId::new(id),
        conversation: ConversationId::new(HOME),
        original: OriginalId::new("o3"),
        to: ConversationId::new(to),
        author: Author::Human {
            id: HumanId::new("100"),
        },
        surface,
        origin: ReturnAddress {
            surface,
            conversation: HOME.into(),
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
        source: Some(source.into()),
        note: None,
        call: format!("t1/{id}"),
        turn: None,
        state: RouteState::Requested,
        created_at: Timestamp(0),
        told: false,
        files: 0,
        withdrawn: false,
        pinned: None,
    }
}

#[test]
fn a_route_journals_the_humans_words_with_where_they_came_from() {
    let mut r = route("r9", Surface::Telegram, "Rewrite", "tg:12");
    r.files = 1;
    let k = key(HOME, &r, "100:8");
    assert_eq!(k, "instruction:route-100_7-o3-100_8");
    let p = payload(HOME, "Integradora", &r, "route-100_7-o3-100_8", &k);
    assert_eq!(p["text"], "abrí la sala");
    assert_eq!(p["author"], "100");
    assert_eq!(p["route"]["from"], HOME);
    assert_eq!(p["route"]["from_name"], "Integradora");
    assert_eq!(p["route"]["surface"], "telegram");
    assert_eq!(p["route"]["origin"]["surface"], "telegram");
    assert_eq!(p["route"]["origin"]["message"], "55");
    assert_eq!(p["route"]["source"], "tg:12");
    assert_eq!(p["route"]["files_omitted"], 1);
    assert!(p.get("return").is_none(), "{p}");
}

#[test]
fn a_route_of_an_app_message_is_answered_in_the_app() {
    let r = route("r9", Surface::Web, "Rewrite", "web:in-1");
    let p = payload(HOME, "Integradora", &r, "x", "instruction:x");
    assert_eq!(
        p["return"],
        json!({"surface": "web", "conversation": HOME, "message": "in-1"})
    );
}

#[test]
fn the_old_engine_is_asked_only_with_a_route_it_can_take() {
    let tg = |to: &str| route("r9", Surface::Telegram, to, "tg:12");
    assert!(refusal_outside(HOME, &tg("Rewrite")).is_none());
    assert!(refusal_outside(HOME, &tg("100:9")).is_none());
    assert!(refusal_outside(HOME, &tg("200:9")).is_some());
    // SabioAstra 2967: the old Gateway checks a routed request only against
    // a Telegram message; an app message is refused before it is asked.
    let web = route("r9", Surface::Web, "Viejo", "web:in-1");
    assert!(refusal_outside(HOME, &web).is_some_and(|w| w.contains("only from Telegram")));
    let q = question("Integradora", &tg("Rewrite"));
    assert!(
        q.starts_with("[Route from #Integradora: a message of the human 100"),
        "{q}"
    );
    assert!(q.ends_with("\n\nabrí la sala"), "{q}");
}

/// The general's core (a file store, so it can be reopened as after a
/// restart) and the shared flag store with the general and two topics of
/// the new engine.
struct Rig {
    dir: tempfile::TempDir,
    config: Config,
    flag: Flag,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let config: Config = serde_json::from_value(json!({
            "dir": dir.path(), "adapter": {"program": "a", "profile": "p"},
            "conversation": {"id": HOME, "name": "Integradora", "harness": "h"},
            "flag_store": dir.path().join("flag.sqlite"), "telegram": "http://127.0.0.1:1/bot",
            "status": "127.0.0.1:0", "ready_file": dir.path().join("ready"),
            "human": "100", "being": "b", "embodiment": "e", "ask_outside": true,
        }))
        .unwrap_or_else(|e| panic!("{e}"));
        // A file, so another connection can write between two of its reads.
        let mut flag =
            FlagStore::open(&dir.path().join("flag.sqlite")).unwrap_or_else(|e| panic!("{e}"));
        for (key, name) in [
            (HOME, "Integradora"),
            ("100:8", "Rewrite"),
            ("100:9", "Beta"),
        ] {
            let k = ConversationKey::new(key);
            flag.assign(&k, Engine::New, 1)
                .unwrap_or_else(|e| panic!("{e}"));
            flag.register_conversation(&k, name, 1)
                .unwrap_or_else(|e| panic!("{e}"));
        }
        let rig = Self {
            dir,
            config,
            flag: Flag(Mutex::new(flag)),
        };
        let mut core = rig.open();
        crate::prepare(&mut core, &rig.config, None).unwrap_or_else(|e| panic!("{e}"));
        rig
    }

    fn open(&self) -> Core {
        let store =
            Store::open(&self.dir.path().join("core.sqlite")).unwrap_or_else(|e| panic!("{e}"));
        Core::open(store, crate::core_config(&self.config), Timestamp::now())
            .unwrap_or_else(|e| panic!("{e}"))
    }

    /// Routes recorded by the core (written as the core writes them), then
    /// the core opened on them.
    fn with_routes(&self, routes: &[Route]) -> Core {
        let db = rusqlite::Connection::open(self.dir.path().join("core.sqlite"))
            .unwrap_or_else(|e| panic!("{e}"));
        for r in routes {
            db.execute(
                "INSERT INTO docs(kind, id, body) VALUES('route', ?1, ?2)",
                rusqlite::params![r.id.as_str(), serde_json::to_string(r).unwrap_or_default()],
            )
            .unwrap_or_else(|e| panic!("{e}"));
        }
        drop(db);
        self.open()
    }

    fn pass(&self, core: &mut Core) {
        let now = Timestamp::now();
        for r in core.pending_routes() {
            hand_on(core, now, &self.flag, HOME, "Integradora", &r);
        }
    }

    /// The route items each topic's journal holds.
    fn items(&self, key: &str) -> usize {
        self.flag
            .with(|s| s.journal(&ConversationKey::new(key)))
            .and_then(Result::ok)
            .unwrap_or_default()
            .iter()
            .filter(|e| e.dedup.starts_with("instruction:route-"))
            .count()
    }

    fn register(&self, key: &str, name: &str, engine: Engine) {
        let k = ConversationKey::new(key);
        let _ = self.flag.with(|s| {
            s.assign(&k, engine, 1)?;
            s.register_conversation(&k, name, 1)
        });
    }

    /// The new engine takes and applies every item waiting for it.
    fn apply_all(&self) {
        let _ = self
            .flag
            .with(|s| -> Result<(), daimon_engine_flag::FlagError> {
                for e in s.claim(Engine::New, 1, 100)? {
                    s.ack(Engine::New, e.seq)?;
                }
                Ok(())
            });
    }

    fn rename(&self, key: &str, name: &str) {
        let _ = self
            .flag
            .with(|s| s.register_conversation(&ConversationKey::new(key), name, 2));
    }
}

fn state(core: &Core, id: &str) -> RouteState {
    core.routes()
        .into_iter()
        .find(|r| r.id.as_str() == id)
        .map_or_else(|| panic!("no route {id}"), |r| r.state)
}

fn receipts(core: &Core) -> Vec<String> {
    core.observe()
        .originals
        .into_iter()
        .filter(|o| matches!(o.author, Author::Core) && o.text.contains("Route "))
        .map(|o| o.text)
        .collect()
}

/// `SabioAstra` 2967, first reproduction: the target's admission commits and
/// the core's next commit fails; then the human stops the general. Whatever
/// commit fails, the receipt never says "not handed on" while the target
/// holds the item, and the target holds at most one.
#[test]
fn a_failed_commit_then_a_stop_never_tells_a_false_withdrawal() {
    for failing in 0..4 {
        let rig = Rig::new();
        let mut core = rig.with_routes(&[route("rt-a", Surface::Telegram, "Rewrite", "tg:12")]);
        core.inject_commit_failures_after(failing, 1);
        rig.pass(&mut core);
        core.inject_commit_failures(0);
        let human = Author::Human {
            id: HumanId::new("100"),
        };
        core.stop(Timestamp::now(), &ConversationId::new(HOME), &human)
            .unwrap_or_else(|e| panic!("{e}"));
        rig.pass(&mut core);
        let items = rig.items("100:8");
        let s = state(&core, "rt-a");
        assert!(items <= 1, "commit {failing}: {items} items");
        match s {
            RouteState::Admitted { .. } => assert_eq!(items, 1, "commit {failing}"),
            RouteState::Refused { ref reason } => {
                assert_eq!(
                    items, 0,
                    "commit {failing}: refused ({reason}) with the item there"
                );
            }
            other => panic!("commit {failing}: still {other:?}"),
        }
        assert_eq!(
            receipts(&core).len(),
            1,
            "commit {failing}: {:?}",
            receipts(&core)
        );
    }
}

/// `SabioAstra` 2967, second reproduction: after the failed commit the
/// target is renamed and its former name given to another topic. The retry
/// keeps the destination it chose: one item, at the first target.
#[test]
fn a_retry_after_a_rename_never_writes_a_second_target() {
    for failing in 0..4 {
        let rig = Rig::new();
        let mut core = rig.with_routes(&[route("rt-a", Surface::Telegram, "Rewrite", "tg:12")]);
        core.inject_commit_failures_after(failing, 1);
        rig.pass(&mut core);
        core.inject_commit_failures(0);
        rig.rename("100:8", "Former");
        rig.rename("100:9", "Rewrite");
        rig.pass(&mut core);
        let (first, second) = (rig.items("100:8"), rig.items("100:9"));
        assert_eq!(first + second, 1, "commit {failing}: {first} + {second}");
        assert!(matches!(state(&core, "rt-a"), RouteState::Admitted { .. }));
        if first == 0 {
            // Nothing was chosen before the rename (the first commit failed):
            // the name is resolved then, once.
            assert_eq!(failing, 0);
        }
    }
}

/// A restart between the admission and its settlement: the reopened core
/// settles it by the item it finds, and writes no second one.
#[test]
fn a_restart_after_the_admission_finds_the_item() {
    let rig = Rig::new();
    let mut core = rig.with_routes(&[route("rt-a", Surface::Telegram, "Rewrite", "tg:12")]);
    core.inject_commit_failures_after(2, 1);
    rig.pass(&mut core);
    assert!(matches!(state(&core, "rt-a"), RouteState::Handing { .. }));
    assert_eq!(rig.items("100:8"), 1);
    drop(core);
    let mut core = rig.open();
    rig.pass(&mut core);
    assert!(matches!(state(&core, "rt-a"), RouteState::Admitted { .. }));
    assert_eq!(rig.items("100:8"), 1);
    assert_eq!(receipts(&core).len(), 1);
}

/// One original routed to the same topic under equivalent selectors: one
/// item; the second route says it is already routed.
#[test]
fn equivalent_selectors_of_one_original_make_one_item() {
    let rig = Rig::new();
    let mut core = rig.with_routes(&[
        route("rt-a", Surface::Telegram, "Rewrite", "tg:12"),
        route("rt-b", Surface::Telegram, "100:8", "tg:12"),
        route("rt-c", Surface::Telegram, "#rewrite", "tg:12"),
    ]);
    rig.pass(&mut core);
    assert_eq!(rig.items("100:8"), 1);
    assert!(matches!(state(&core, "rt-a"), RouteState::Admitted { .. }));
    for id in ["rt-b", "rt-c"] {
        assert!(
            matches!(state(&core, id), RouteState::Refused { ref reason } if reason.contains("already routed")),
            "{id}: {:?}",
            state(&core, id)
        );
    }
}

/// `SabioAstra` 2967: an app message routed to an old-engine topic is refused
/// before anything is asked (the old Gateway could not check its parent).
#[test]
fn an_app_message_is_not_asked_of_the_old_engine() {
    let rig = Rig::new();
    let mut core = rig.with_routes(&[route("rt-w", Surface::Web, "Viejo", "web:in-1")]);
    rig.pass(&mut core);
    assert!(
        matches!(state(&core, "rt-w"), RouteState::Refused { ref reason } if reason.contains("only from Telegram"))
    );
    assert!(core.observe().consultations.is_empty());
    // A Telegram one is asked, as a request not yet confirmed.
    let mut core = rig.with_routes(&[route("rt-t", Surface::Telegram, "Viejo", "tg:12")]);
    rig.pass(&mut core);
    assert!(matches!(
        state(&core, "rt-t"),
        RouteState::Consulting { .. }
    ));
    assert!(
        receipts(&core)
            .iter()
            .any(|t| t.contains("not yet confirmed delivered"))
    );
}

fn human() -> Author {
    Author::Human {
        id: HumanId::new("100"),
    }
}

fn handing(id: &str, target: &str) -> Route {
    let mut r = route(id, Surface::Telegram, target, "tg:12");
    r.state = RouteState::Handing {
        target: target.into(),
        key: key(HOME, &r, target),
    };
    r
}

/// `SabioAstra` r2 #1: a registered topic of another chat, named by its key
/// or by its title, is never a destination; nor is one recovered from a
/// handoff chosen before the rule.
#[test]
fn a_registered_topic_of_another_chat_is_refused_by_key_and_title() {
    let rig = Rig::new();
    rig.register("-5:3", "Elsewhere", Engine::New);
    let mut by_key = route("rt-k", Surface::Telegram, "-5:3", "tg:12");
    by_key.original = OriginalId::new("o4");
    let mut core = rig.with_routes(&[
        route("rt-t", Surface::Telegram, "Elsewhere", "tg:12"),
        by_key,
        handing("rt-h", "-5:3"),
    ]);
    rig.pass(&mut core);
    for id in ["rt-t", "rt-k", "rt-h"] {
        assert!(
            matches!(state(&core, id), RouteState::Refused { ref reason } if reason.contains("another chat")),
            "{id}: {:?}",
            state(&core, id)
        );
    }
    assert_eq!(rig.items("-5:3"), 0);
}

/// `SabioAstra` r2 #2: a Stop while a route is being handed on (its
/// destination's journal empty), then a Resume, each in its own reopening:
/// the route is withdrawn, never written.
#[test]
fn a_stop_then_resume_never_revives_a_route_being_handed_on() {
    let rig = Rig::new();
    let mut core = rig.with_routes(&[handing("rt-a", "100:8")]);
    core.stop(Timestamp::now(), &ConversationId::new(HOME), &human())
        .unwrap_or_else(|e| panic!("{e}"));
    drop(core);
    let mut core = rig.open();
    core.resume(Timestamp::now(), &ConversationId::new(HOME))
        .unwrap_or_else(|e| panic!("{e}"));
    drop(core);
    let mut core = rig.open();
    rig.pass(&mut core);
    assert!(
        matches!(state(&core, "rt-a"), RouteState::Refused { ref reason } if reason.contains("stopped")),
        "{:?}",
        state(&core, "rt-a")
    );
    assert_eq!(rig.items("100:8"), 0);
    assert_eq!(receipts(&core).len(), 1);
}

/// `SabioAstra` r2 #2, second limit: the item was admitted and applied, the
/// source's settlement failed, the journal was compacted, then a Stop. The
/// item's evidence is kept: the receipt never says it was not handed on.
#[test]
fn a_compacted_journal_keeps_the_evidence_of_a_route() {
    let rig = Rig::new();
    let mut core = rig.with_routes(&[route("rt-a", Surface::Telegram, "Rewrite", "tg:12")]);
    core.inject_commit_failures_after(2, 1);
    rig.pass(&mut core);
    core.inject_commit_failures(0);
    assert!(matches!(state(&core, "rt-a"), RouteState::Handing { .. }));
    rig.apply_all();
    let _ = rig.flag.with(|s| s.compact(u64::MAX / 2, 0));
    core.stop(Timestamp::now(), &ConversationId::new(HOME), &human())
        .unwrap_or_else(|e| panic!("{e}"));
    rig.pass(&mut core);
    assert!(
        matches!(state(&core, "rt-a"), RouteState::Admitted { .. }),
        "{:?}",
        state(&core, "rt-a")
    );
    assert_eq!(rig.items("100:8"), 1);
}

/// `SabioAstra` r2 #3: during a handover of the target nothing is written;
/// the route waits and is written once the handover ends.
#[test]
fn a_target_being_moved_takes_no_route_until_the_move_ends() {
    let rig = Rig::new();
    let k = ConversationKey::new("100:8");
    let id = rig
        .flag
        .with(|s| s.begin(&k, Engine::Old, 1, u64::MAX / 4))
        .and_then(Result::ok)
        .map_or_else(|| panic!("no handover"), |h| h.id);
    let mut core = rig.with_routes(&[handing("rt-a", "100:8")]);
    rig.pass(&mut core);
    assert!(matches!(state(&core, "rt-a"), RouteState::Handing { .. }));
    assert_eq!(rig.items("100:8"), 0);
    let _ = rig.flag.with(|s| s.abort(&id, "test", 2));
    rig.pass(&mut core);
    assert!(matches!(state(&core, "rt-a"), RouteState::Admitted { .. }));
    assert_eq!(rig.items("100:8"), 1);
}

/// `SabioAstra` r2 #3: a target the old engine owns now, with earlier work
/// waiting in its journal, takes no item it could not read: the route is
/// asked of the old engine instead.
#[test]
fn an_old_owner_with_a_backlog_takes_no_route_item() {
    let rig = Rig::new();
    rig.register("100:6", "Sixth", Engine::Old);
    let k = ConversationKey::new("100:6");
    let backlog = rig.flag.with(|s| {
        s.admit(
            &k,
            Engine::New,
            EntryPoint::Telegram,
            IngressKind::Human,
            "tg:1",
            &json!({}),
            2,
        )
    });
    assert!(
        matches!(
            backlog,
            Some(Ok(daimon_engine_flag::Admission::Journaled { .. }))
        ),
        "{backlog:?}"
    );
    let mut core = rig.with_routes(&[handing("rt-a", "100:6")]);
    rig.pass(&mut core);
    rig.pass(&mut core);
    assert_eq!(rig.items("100:6"), 0);
    assert!(
        matches!(state(&core, "rt-a"), RouteState::Consulting { .. }),
        "{:?}",
        state(&core, "rt-a")
    );
}

/// `SabioAstra` r2 #3: a topic does not move to the old engine while a
/// routed message waits in its journal, unclaimed or not applied.
#[test]
fn a_topic_moves_to_the_old_engine_only_after_its_routes_are_applied() {
    let rig = Rig::new();
    let mut core = rig.with_routes(&[route("rt-a", Surface::Telegram, "Rewrite", "tg:12")]);
    rig.pass(&mut core);
    assert_eq!(rig.items("100:8"), 1);
    let k = ConversationKey::new("100:8");
    let begun = rig.flag.with(|s| s.begin(&k, Engine::Old, 3, 1_000));
    assert!(
        matches!(
            begun,
            Some(Err(daimon_engine_flag::FlagError::RoutesPending(_, 1)))
        ),
        "{begun:?}"
    );
    rig.apply_all();
    let begun = rig.flag.with(|s| s.begin(&k, Engine::Old, 4, 1_000));
    assert!(matches!(begun, Some(Ok(_))), "{begun:?}");
}

/// `SabioAstra` r2 #4: one original routed to `100:80`, then to `100:8`:
/// each topic gets its item; the second is not taken for the first.
#[test]
fn a_key_that_begins_like_another_is_not_already_routed() {
    let rig = Rig::new();
    rig.register("100:80", "Eighty", Engine::New);
    let mut core = rig.with_routes(&[
        route("rt-a", Surface::Telegram, "100:80", "tg:12"),
        route("rt-b", Surface::Telegram, "100:8", "tg:12"),
    ]);
    rig.pass(&mut core);
    assert_eq!((rig.items("100:80"), rig.items("100:8")), (1, 1));
    for id in ["rt-a", "rt-b"] {
        assert!(
            matches!(state(&core, id), RouteState::Admitted { .. }),
            "{id}: {:?}",
            state(&core, id)
        );
    }
}

/// `SabioAstra` r2 #4: the old engine is told of the files a route does not
/// carry.
#[test]
fn the_old_engine_is_told_of_the_files_a_route_omits() {
    let mut r = route("rt-f", Surface::Telegram, "Viejo", "tg:12");
    assert!(!question("Integradora", &r).contains("file"));
    r.files = 3;
    assert!(
        question("Integradora", &r)
            .contains("[The message brought 3 files, which the route did not carry.]")
    );
}

impl Rig {
    /// Begins moving a conversation to the old engine; its handover id.
    fn begin_move(&self, key: &str) -> String {
        self.flag
            .with(|s| s.begin(&ConversationKey::new(key), Engine::Old, 1, u64::MAX / 4))
            .and_then(Result::ok)
            .map_or_else(|| panic!("no handover of {key}"), |h| h.id)
    }

    fn abort(&self, id: &str) {
        let _ = self.flag.with(|s| s.abort(id, "test", 2));
    }

    /// The ledger publisher's pass over this core's consultations.
    fn publish(&self, core: &mut Core) {
        let view = core.observe();
        let _ = crate::ledger::publish(core, Timestamp::now(), &view, HOME, &self.flag);
    }

    /// What the ledger holds: requests for the old engine and direct
    /// obligations of this engine.
    fn ledger(&self) -> (usize, usize) {
        self.flag
            .with(
                |s| -> Result<(usize, usize), daimon_engine_flag::FlagError> {
                    Ok((
                        s.requests(None, None)?.len(),
                        s.obligations_in("open")?.len(),
                    ))
                },
            )
            .and_then(Result::ok)
            .unwrap_or_default()
    }
}

fn pinned(core: &Core, id: &str) -> Option<String> {
    core.routes()
        .into_iter()
        .find(|r| r.id.as_str() == id)
        .and_then(|r| r.pinned)
}

/// `SabioAstra` r3 #1: a registered topic of another chat being moved,
/// named by its title, then the move aborted before the ledger's pass:
/// nothing is asked of it, by any path.
#[test]
fn a_topic_of_another_chat_being_moved_is_never_asked() {
    let rig = Rig::new();
    rig.register("-5:3", "Elsewhere", Engine::New);
    let id = rig.begin_move("-5:3");
    let mut core = rig.with_routes(&[route("rt-a", Surface::Telegram, "Elsewhere", "tg:12")]);
    rig.pass(&mut core);
    rig.abort(&id);
    rig.publish(&mut core);
    assert!(
        matches!(state(&core, "rt-a"), RouteState::Refused { ref reason } if reason.contains("another chat")),
        "{:?}",
        state(&core, "rt-a")
    );
    assert!(core.observe().consultations.is_empty());
    assert_eq!(rig.ledger(), (0, 0));
}

/// `SabioAstra` r3 #1: a title no conversation has is asked of the old
/// engine as it is; registered in another chat before the ledger publishes
/// it, it is not asked, and the general is told.
#[test]
fn a_title_registered_late_in_another_chat_is_not_published() {
    let rig = Rig::new();
    let mut core = rig.with_routes(&[route("rt-a", Surface::Telegram, "Faraway", "tg:12")]);
    rig.pass(&mut core);
    assert!(matches!(
        state(&core, "rt-a"),
        RouteState::Consulting { .. }
    ));
    rig.register("-5:4", "Faraway", Engine::New);
    rig.publish(&mut core);
    assert_eq!(rig.ledger(), (0, 0));
    let told: Vec<String> = core
        .observe()
        .originals
        .into_iter()
        .map(|o| o.text)
        .filter(|t| t.contains("another chat"))
        .collect();
    assert_eq!(told.len(), 1, "{told:?}");
}

/// `SabioAstra` r3 #2: a topic already moving when the route is first
/// resolved: the route is pinned to it and waits (a Telegram message is not
/// turned into a consultation, an app message is not refused as outside);
/// once the move ends it is handed on there.
#[test]
fn a_target_moving_before_its_first_resolution_waits_pinned() {
    let rig = Rig::new();
    let id = rig.begin_move("100:8");
    let mut web = route("rt-w", Surface::Web, "Rewrite", "web:in-1");
    web.original = OriginalId::new("o4");
    let mut core = rig.with_routes(&[route("rt-t", Surface::Telegram, "Rewrite", "tg:12"), web]);
    rig.pass(&mut core);
    for id in ["rt-t", "rt-w"] {
        assert_eq!(state(&core, id), RouteState::Requested, "{id}");
        assert_eq!(pinned(&core, id).as_deref(), Some("100:8"), "{id}");
    }
    assert!(core.observe().consultations.is_empty());
    rig.abort(&id);
    rig.pass(&mut core);
    for id in ["rt-t", "rt-w"] {
        assert!(
            matches!(state(&core, id), RouteState::Admitted { .. }),
            "{id}: {:?}",
            state(&core, id)
        );
    }
    assert_eq!(rig.items("100:8"), 2);
}

/// `SabioAstra` r3 #2: a route recovered while being handed on to a topic
/// whose owner became the old engine, and whose title was then given to
/// another topic of the new engine: it goes to the conversation it was
/// pinned to (asked of the old engine by its key), never to the new holder
/// of the name.
#[test]
fn a_recovered_route_keeps_its_conversation_through_an_owner_change_and_a_rename() {
    let rig = Rig::new();
    rig.register("100:6", "Former", Engine::Old);
    rig.rename("100:9", "Sixth");
    let mut r = handing("rt-a", "100:6");
    r.to = ConversationId::new("Sixth");
    let mut core = rig.with_routes(&[r]);
    rig.pass(&mut core);
    rig.pass(&mut core);
    assert_eq!(rig.items("100:9"), 0);
    assert_eq!(rig.items("100:6"), 0);
    assert!(
        matches!(state(&core, "rt-a"), RouteState::Consulting { .. }),
        "{:?}",
        state(&core, "rt-a")
    );
    let asked: Vec<String> = core
        .observe()
        .consultations
        .into_iter()
        .map(|c| c.to.0)
        .collect();
    assert_eq!(asked, vec!["100:6".to_string()]);
}

/// `SabioAstra` r3 #2: a title two conversations share names neither.
#[test]
fn a_title_two_topics_share_is_refused() {
    let rig = Rig::new();
    rig.register("100:11", "Rewrite", Engine::Old);
    let mut core = rig.with_routes(&[route("rt-a", Surface::Telegram, "Rewrite", "tg:12")]);
    rig.pass(&mut core);
    assert!(
        matches!(state(&core, "rt-a"), RouteState::Refused { ref reason } if reason.contains("names 2 conversations")),
        "{:?}",
        state(&core, "rt-a")
    );
    assert_eq!(rig.items("100:8"), 0);
}

// ---- Round 4 (`SabioAstra` r4 and our own adversarial pass) -------------
//
// Invariants: one chat, one pinned conversation, one request per original
// and conversation. Paths probed: first resolution in the entry (title,
// key, equivalent spellings), resolution late in the ledger (unknown
// title registered later, while moving, renamed after the pin), owner
// changes in both directions with an alias retry, a failed pin commit, and
// the request the old Gateway checks.

impl Rig {
    /// Moves a conversation to `to`, the whole handover.
    fn move_to(&self, key: &str, to: Engine) {
        let k = ConversationKey::new(key);
        let moved = self
            .flag
            .with(|s| -> Result<(), daimon_engine_flag::FlagError> {
                let h = s.begin(&k, to, 10, u64::MAX / 4)?;
                s.at_rest(&h.id, 10)?;
                s.writer_yielded(
                    &h.id,
                    Some(daimon_engine_flag::WriterEvidence::NotDeclared),
                    10,
                )?;
                s.exported(&h.id, "sha256:x", 10)?;
                s.positioned(&h.id, 10)?;
                s.imported(&h.id, 10)?;
                s.verified(&h.id, true, 10)?;
                s.flip(&h.id, 10)?;
                s.release(&h.id, 10)?;
                Ok(())
            });
        assert!(matches!(moved, Some(Ok(()))), "{moved:?}");
    }

    fn requests(&self) -> Vec<daimon_engine_flag::Request> {
        self.flag
            .with(|s| s.requests(None, None))
            .and_then(Result::ok)
            .unwrap_or_default()
    }

    fn executors(&self) -> Vec<String> {
        self.flag
            .with(|s| s.obligations_in("open"))
            .and_then(Result::ok)
            .unwrap_or_default()
            .into_iter()
            .map(|o| o.executor.as_str().to_string())
            .collect()
    }

    /// Ledger passes until nothing more is published.
    fn publish_all(&self, core: &mut Core) {
        for _ in 0..3 {
            self.publish(core);
        }
    }
}

fn of(id: &str, to: &str, original: &str) -> Route {
    let mut r = route(id, Surface::Telegram, to, "tg:12");
    r.original = OriginalId::new(original);
    r
}

/// r4 #3: one original routed to an old-engine topic by its title and by
/// equivalent spellings of its key: one consultation, one request.
#[test]
fn equivalent_selectors_of_an_old_topic_make_one_request() {
    let rig = Rig::new();
    rig.register("100:10", "Legacy", Engine::Old);
    let mut core = rig.with_routes(&[
        of("rt-a", "Legacy", "o3"),
        of("rt-b", "100:10", "o3"),
        of("rt-c", "#100:010", "o3"),
        of("rt-d", " legacy ", "o3"),
    ]);
    rig.pass(&mut core);
    rig.publish_all(&mut core);
    assert_eq!(core.observe().consultations.len(), 1);
    let requests = rig.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0].body["selector"], "t10");
    for id in ["rt-b", "rt-c", "rt-d"] {
        assert!(
            matches!(state(&core, id), RouteState::Refused { ref reason } if reason.contains("already routed")),
            "{id}: {:?}",
            state(&core, id)
        );
    }
}

/// Adversarial: asked of the old engine by its title, then the topic moves
/// to the new engine and the same original is routed again by its key: no
/// second delivery.
#[test]
fn an_alias_after_a_move_to_the_new_engine_is_already_routed() {
    let rig = Rig::new();
    rig.register("100:10", "Legacy", Engine::Old);
    let mut core = rig.with_routes(&[of("rt-a", "Legacy", "o3")]);
    rig.pass(&mut core);
    assert!(matches!(
        state(&core, "rt-a"),
        RouteState::Consulting { .. }
    ));
    rig.move_to("100:10", Engine::New);
    drop(core);
    let mut core = rig.with_routes(&[of("rt-b", "100:10", "o3")]);
    rig.pass(&mut core);
    assert!(
        matches!(state(&core, "rt-b"), RouteState::Refused { ref reason } if reason.contains("already routed")),
        "{:?}",
        state(&core, "rt-b")
    );
    assert_eq!(rig.items("100:10"), 0);
}

/// Adversarial: handed to a topic of the new engine, which then moves to
/// the old engine; the same original routed again by an alias is not asked
/// of the old engine.
#[test]
fn an_alias_after_a_move_to_the_old_engine_is_already_routed() {
    let rig = Rig::new();
    let mut core = rig.with_routes(&[of("rt-a", "Rewrite", "o3")]);
    rig.pass(&mut core);
    assert!(matches!(state(&core, "rt-a"), RouteState::Admitted { .. }));
    rig.apply_all();
    rig.move_to("100:8", Engine::Old);
    drop(core);
    let mut core = rig.with_routes(&[of("rt-b", "100:8", "o3")]);
    rig.pass(&mut core);
    assert!(
        matches!(state(&core, "rt-b"), RouteState::Refused { ref reason } if reason.contains("already routed")),
        "{:?}",
        state(&core, "rt-b")
    );
    assert!(core.observe().consultations.is_empty());
}

/// A genuine second destination of the same original is still routed.
#[test]
fn a_second_destination_of_one_original_is_routed() {
    let rig = Rig::new();
    rig.register("100:10", "Legacy", Engine::Old);
    let mut core = rig.with_routes(&[of("rt-a", "Rewrite", "o3"), of("rt-b", "Legacy", "o3")]);
    rig.pass(&mut core);
    rig.publish_all(&mut core);
    assert!(matches!(state(&core, "rt-a"), RouteState::Admitted { .. }));
    assert!(matches!(
        state(&core, "rt-b"),
        RouteState::Consulting { .. }
    ));
    assert_eq!(rig.items("100:8"), 1);
    assert_eq!(rig.requests().len(), 1);
}

/// r4 #1, third probe: a title unknown when chosen, registered later on an
/// old-engine topic: the ledger pins it and asks that topic by its thread.
#[test]
fn a_title_registered_late_on_an_old_topic_is_asked_by_its_thread() {
    let rig = Rig::new();
    let mut core = rig.with_routes(&[of("rt-a", "Faraway", "o3")]);
    rig.pass(&mut core);
    rig.register("100:10", "Faraway", Engine::Old);
    rig.publish_all(&mut core);
    assert_eq!(pinned(&core, "rt-a").as_deref(), Some("100:10"));
    let requests = rig.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0].body["selector"], "t10");
    assert_eq!(requests[0].body["route"]["chat"], 100);
    assert_eq!(requests[0].body["route"]["target"], "100:10");
}

/// r4 #1, second probe: a title unknown when chosen, registered on a topic
/// of the new engine that is moving: the ledger pins it and waits; the
/// topic is renamed, its move aborted, its old title given to another
/// topic: the request goes to the pinned topic.
#[test]
fn a_title_pinned_while_moving_keeps_its_topic_through_a_rename() {
    let rig = Rig::new();
    let mut core = rig.with_routes(&[of("rt-a", "Faraway", "o3")]);
    rig.pass(&mut core);
    rig.rename("100:8", "Faraway");
    let id = rig.begin_move("100:8");
    rig.publish_all(&mut core);
    assert_eq!(pinned(&core, "rt-a").as_deref(), Some("100:8"));
    assert_eq!(rig.ledger(), (0, 0));
    drop(core);
    let mut core = rig.open();
    rig.rename("100:8", "Elsewhere");
    rig.abort(&id);
    rig.rename("100:9", "Faraway");
    rig.publish_all(&mut core);
    assert_eq!(rig.executors(), vec!["100:8".to_string()]);
}

/// r4 #1, first probe (deterministic): once the ledger pinned the title's
/// topic, the title moving to another chat's topic changes nothing.
#[test]
fn a_title_pinned_by_the_ledger_is_never_looked_up_again() {
    let rig = Rig::new();
    let mut core = rig.with_routes(&[of("rt-a", "Faraway", "o3")]);
    rig.pass(&mut core);
    rig.rename("100:8", "Faraway");
    rig.publish(&mut core);
    assert_eq!(pinned(&core, "rt-a").as_deref(), Some("100:8"));
    rig.rename("100:8", "Other");
    rig.register("-5:3", "Faraway", Engine::New);
    rig.publish_all(&mut core);
    assert_eq!(rig.executors(), vec!["100:8".to_string()]);
}

/// Adversarial: the ledger's pin fails to commit: nothing is published;
/// the next pass pins and publishes once.
#[test]
fn a_failed_pin_publishes_nothing_until_it_commits() {
    let rig = Rig::new();
    let mut core = rig.with_routes(&[of("rt-a", "Faraway", "o3")]);
    rig.pass(&mut core);
    rig.register("100:10", "Faraway", Engine::Old);
    core.inject_commit_failures(1);
    rig.publish(&mut core);
    core.inject_commit_failures(0);
    assert_eq!(pinned(&core, "rt-a"), None);
    assert_eq!(rig.ledger(), (0, 0));
    rig.publish_all(&mut core);
    assert_eq!(rig.requests().len(), 1);
}

/// Adversarial: one original asked of an old topic by an unknown title and
/// by its key; the title is registered on that topic later: the ledger
/// does not publish the second.
#[test]
fn a_late_title_resolving_to_an_already_routed_topic_is_not_asked() {
    let rig = Rig::new();
    let mut core = rig.with_routes(&[of("rt-a", "Faraway", "o3"), of("rt-b", "100:10", "o3")]);
    rig.pass(&mut core);
    rig.register("100:10", "Faraway", Engine::Old);
    rig.publish_all(&mut core);
    let requests = rig.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0].body["route"]["target"], "100:10");
    let told: Vec<String> = core
        .observe()
        .originals
        .into_iter()
        .map(|o| o.text)
        .filter(|t| t.contains("already routed"))
        .collect();
    assert_eq!(told.len(), 1, "{told:?}");
}

/// An ordinary request (a title the catalog does not know) still carries
/// its chat, which the old Gateway checks; an ordinary consultation carries
/// no route.
#[test]
fn an_unknown_title_is_asked_held_to_this_chat() {
    let rig = Rig::new();
    let mut core = rig.with_routes(&[of("rt-a", "Nowhere", "o3")]);
    rig.pass(&mut core);
    rig.publish_all(&mut core);
    let requests = rig.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0].body["selector"], "Nowhere");
    assert_eq!(requests[0].body["route"]["chat"], 100);
    assert!(requests[0].body["route"]["target"].is_null());
}

// ---- Round 5 (`SabioAstra` r5 and our own adversarial pass) -------------
//
// Added classes: a write between two reads of the catalog (TOCTOU),
// selector spellings including chat-qualified keys and the Gateway's
// `tN`, a title only the old Gateway knows, and the routing conversation
// itself as the destination, late or after a restart.

impl Rig {
    /// Runs `write` on another connection of the flag store right after the
    /// ledger's next read of the catalog, before its next statement of any
    /// kind (an authorizer hook on the store's connection), once.
    fn after_next_catalog_read(&self, write: impl FnOnce(&mut FlagStore) + Send + 'static) {
        use rusqlite::hooks::{AuthAction, Authorization};
        let mut other =
            FlagStore::open(&self.dir.path().join("flag.sqlite")).unwrap_or_else(|e| panic!("{e}"));
        let mut write = Some(write);
        let mut seen = false;
        let hook = move |ctx: rusqlite::hooks::AuthContext<'_>| {
            match ctx.action {
                AuthAction::Read {
                    table_name: "conversations",
                    ..
                } => seen = true,
                AuthAction::Read { .. } => {}
                _ if seen => {
                    if let Some(w) = write.take() {
                        w(&mut other);
                    }
                }
                _ => {}
            }
            Authorization::Allow
        };
        let installed = self.flag.with(|s| {
            s.connection_for_tests()
                .authorizer(Some(hook))
                .map_err(daimon_engine_flag::FlagError::from)
        });
        assert!(matches!(installed, Some(Ok(()))), "{installed:?}");
    }
}

fn told(core: &Core, what: &str) -> usize {
    core.observe()
        .originals
        .into_iter()
        .filter(|o| o.text.contains(what))
        .count()
}

/// r5 #1, her schedule: an unknown title, and right after the ledger's
/// first read of the catalog another connection gives it to a topic of the
/// new engine: in another chat (her probe), in this chat, and in this chat
/// while it is moving. Never taken directly: the one request goes to the
/// old Gateway, held to this chat, with no pin.
#[test]
fn an_unknown_title_named_between_two_reads_is_never_taken_directly() {
    for (case, key, moving) in [
        ("another chat", "-5:3", false),
        ("this chat", "100:11", false),
        ("this chat, moving", "100:11", true),
    ] {
        let rig = Rig::new();
        let mut core = rig.with_routes(&[of("rt-a", "Faraway", "o3")]);
        rig.pass(&mut core);
        rig.after_next_catalog_read(move |s| {
            let k = ConversationKey::new(key);
            s.assign(&k, Engine::New, 1)
                .unwrap_or_else(|e| panic!("{e}"));
            s.register_conversation(&k, "Faraway", 1)
                .unwrap_or_else(|e| panic!("{e}"));
            if moving {
                s.begin(&k, Engine::Old, 1, u64::MAX / 4)
                    .unwrap_or_else(|e| panic!("{e}"));
            }
        });
        rig.publish_all(&mut core);
        assert!(rig.executors().is_empty(), "{case}: {:?}", rig.executors());
        let requests = rig.requests();
        assert_eq!(requests.len(), 1, "{case}: {requests:?}");
        assert_eq!(requests[0].body["selector"], "Faraway", "{case}");
        assert_eq!(requests[0].body["route"]["chat"], 100, "{case}");
        assert!(requests[0].body["route"]["target"].is_null(), "{case}");
        assert_eq!(pinned(&core, "rt-a"), None, "{case}");
    }
}

/// r5 #2, her rows: an old topic the catalog does not know, named by the
/// Gateway's `tN` and by its chat-qualified key, in any order and spelling:
/// one request, pinned, and the other route told it is already routed.
#[test]
fn selectors_that_meet_only_at_the_gateway_make_one_request() {
    for (a, b) in [
        ("t10", "100:10"),
        ("100:10", "t10"),
        ("#t10", "100:010"),
        ("t010", "#100:10"),
    ] {
        let rig = Rig::new();
        let mut core = rig.with_routes(&[of("rt-a", a, "o3"), of("rt-b", b, "o3")]);
        rig.pass(&mut core);
        rig.publish_all(&mut core);
        let requests = rig.requests();
        assert_eq!(requests.len(), 1, "{a} + {b}: {requests:?}");
        assert_eq!(requests[0].body["selector"], "t10", "{a} + {b}");
        assert_eq!(requests[0].body["route"]["target"], "100:10", "{a} + {b}");
        assert!(
            matches!(state(&core, "rt-b"), RouteState::Refused { ref reason } if reason.contains("already routed")),
            "{a} + {b}: {:?}",
            state(&core, "rt-b")
        );
    }
}

/// r5 #2, a title only the old Gateway knows: it selected 100:10 for one
/// route of the original (its claim). A second route of the same original
/// by the key is not asked, while the topic is the old engine's, and after
/// it moved to the new engine (taken directly, or journaled). A route of
/// another original, or to another topic, still goes.
#[test]
fn a_gateway_only_title_and_a_key_are_one_route_across_an_owner_change() {
    for (case, owner, by) in [
        ("old engine", Engine::Old, "100:10"),
        ("moved to the new engine, by key", Engine::New, "100:10"),
        ("moved to the new engine, by title", Engine::New, "Tenth"),
    ] {
        let rig = Rig::new();
        let mut core = rig.with_routes(&[of("rt-a", "Legacy", "o3")]);
        rig.pass(&mut core);
        rig.publish_all(&mut core);
        assert_eq!(rig.requests().len(), 1, "{case}");
        // The old Gateway selected 100:10 for it.
        let claim = rig
            .flag
            .with(|s| s.claim_route(HOME, "tg:12", "100:10", "rt-a", 5));
        assert!(matches!(claim, Some(Ok(None))), "{case}: {claim:?}");
        if owner == Engine::New {
            rig.register("100:10", "Tenth", Engine::New);
        }
        drop(core);
        let mut other = of("rt-c", "100:10", "o4");
        other.source = Some("tg:13".into());
        let mut core = rig.with_routes(&[of("rt-b", by, "o3"), other]);
        rig.pass(&mut core);
        rig.publish_all(&mut core);
        assert!(
            matches!(state(&core, "rt-b"), RouteState::Refused { ref reason } if reason.contains("already routed"))
                || told(&core, "already routed to 100:10 (route rt-a)") == 1,
            "{case}: {:?}",
            state(&core, "rt-b")
        );
        let to_tenth = rig.items("100:10") + rig.executors().len();
        let asked = rig.requests().len() - 1;
        // Only rt-c (another original) reaches 100:10.
        assert_eq!(to_tenth + asked, 1, "{case}: {to_tenth} + {asked}");
    }
}

/// r5 #3, her probe: an unknown title given to this conversation itself
/// before the ledger's first pass. The consultation is settled with the
/// reason, nothing is asked, and it stays so after a restart.
#[test]
fn a_late_resolution_to_this_conversation_is_refused() {
    let rig = Rig::new();
    let mut core = rig.with_routes(&[of("rt-a", "Selfie", "o3")]);
    rig.pass(&mut core);
    rig.rename(HOME, "Selfie");
    rig.publish_all(&mut core);
    let settled = |core: &Core| {
        core.observe()
            .consultations
            .iter()
            .all(|c| matches!(c.state, ConsultationState::Returned { .. }))
    };
    assert!(settled(&core), "{:?}", core.observe().consultations);
    assert_eq!(told(&core, "names this conversation itself"), 1);
    assert_eq!(rig.ledger(), (0, 0));
    drop(core);
    let mut core = rig.open();
    rig.publish_all(&mut core);
    assert!(settled(&core));
    assert_eq!(told(&core, "names this conversation itself"), 1);
    assert_eq!(rig.ledger(), (0, 0));
}

/// r5 #3, the state an earlier build left: a route consultation already
/// pinned to this conversation, found after a restart: settled with the
/// reason, nothing asked.
#[test]
fn a_route_pinned_to_this_conversation_is_settled_after_a_restart() {
    let rig = Rig::new();
    let mut core = rig.with_routes(&[of("rt-a", "Selfie", "o3")]);
    rig.pass(&mut core);
    core.route_pin_consulting(Timestamp::now(), &RouteId::new("rt-a"), HOME.into())
        .unwrap_or_else(|e| panic!("{e}"));
    drop(core);
    let mut core = rig.open();
    rig.publish_all(&mut core);
    assert!(
        core.observe()
            .consultations
            .iter()
            .all(|c| matches!(c.state, ConsultationState::Returned { .. })),
        "{:?}",
        core.observe().consultations
    );
    assert_eq!(told(&core, "names this conversation itself"), 1);
    assert_eq!(rig.ledger(), (0, 0));
}

/// Adversarial: this conversation named by the Gateway's `tN` or a
/// chat-qualified key in another spelling is refused when chosen; nothing
/// is asked of the old Gateway (which would select this topic).
#[test]
fn every_spelling_of_this_conversation_is_refused() {
    let rig = Rig::new();
    let mut core = rig.with_routes(&[
        of("rt-a", "t7", "o3"),
        of("rt-b", "#t7", "o4"),
        of("rt-c", "100:007", "o5"),
        of("rt-d", "integradora", "o6"),
    ]);
    rig.pass(&mut core);
    rig.publish_all(&mut core);
    for id in ["rt-a", "rt-b", "rt-c", "rt-d"] {
        assert!(
            matches!(state(&core, id), RouteState::Refused { ref reason } if reason.contains("itself")),
            "{id}: {:?}",
            state(&core, id)
        );
    }
    assert!(core.observe().consultations.is_empty());
    assert_eq!(rig.ledger(), (0, 0));
}

/// Adversarial, control: `tN` is only a topic id when it is ASCII digits; a
/// title that merely starts with `t` is a title.
#[test]
fn only_an_ascii_thread_id_is_read_as_a_key() {
    assert_eq!(canonical_selector(HOME, "t10"), "100:10");
    assert_eq!(canonical_selector(HOME, " #t010 "), "100:10");
    assert_eq!(canonical_selector(HOME, "+100:010"), "100:10");
    assert_eq!(canonical_selector(HOME, "tea"), "tea");
    assert_eq!(canonical_selector(HOME, "t"), "t");
    assert_eq!(canonical_selector(HOME, "t+10"), "t+10");
    assert_eq!(canonical_selector(HOME, "t١٠"), "t١٠");
    assert_eq!(canonical_selector("general", "t10"), "t10");
}

/// Adversarial: the old Gateway selected 100:10 for a title only it knows,
/// then refused the request (no session there). The claim goes with the
/// refusal: a later route of the same original by the key is asked, not
/// told it is already routed.
#[test]
fn a_request_the_gateway_refused_frees_its_topic() {
    let rig = Rig::new();
    let mut core = rig.with_routes(&[of("rt-a", "Legacy", "o3")]);
    rig.pass(&mut core);
    rig.publish_all(&mut core);
    let first = rig.requests();
    assert_eq!(first.len(), 1);
    let refused = rig.flag.with(|s| {
        s.claim_route(HOME, "tg:12", "100:10", "rt-a", 5)?;
        s.settle_request(&first[0], true, "No session in that topic.")
    });
    assert!(matches!(refused, Some(Ok(true))), "{refused:?}");
    drop(core);
    let mut core = rig.with_routes(&[of("rt-b", "100:10", "o3")]);
    rig.pass(&mut core);
    rig.publish_all(&mut core);
    assert_eq!(told(&core, "already routed"), 0);
    let asked: Vec<_> = rig
        .requests()
        .into_iter()
        .filter(|r| r.body["route"]["id"] == "rt-b")
        .collect();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].body["route"]["target"], "100:10");
}
