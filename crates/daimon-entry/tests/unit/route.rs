use super::*;
use std::sync::Mutex;

use daimon_core::Store;
use daimon_core::ids::{ConversationId, HumanId, OriginalId, RouteId};
use daimon_core::model::ReturnAddress;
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
        let mut flag = FlagStore::memory().unwrap_or_else(|e| panic!("{e}"));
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
    for failing in 0..3 {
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
    for failing in 0..3 {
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
    core.inject_commit_failures_after(1, 1);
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
