use super::*;
use std::os::unix::fs::PermissionsExt as _;

fn ok<T, E: std::fmt::Debug>(r: Result<T, E>) -> T {
    r.unwrap_or_else(|e| panic!("{e:?}"))
}

fn publisher(dir: &Path) -> Publisher {
    let key = dir.join("publication.key");
    ok(std::fs::write(&key, [b'p'; 32]));
    ok(std::fs::set_permissions(
        &key,
        std::fs::Permissions::from_mode(0o600),
    ));
    let cfg = PublicationConfig {
        surface_ref: "fixture:general-conversation".into(),
        audience: vec!["human:local:00000000-0000-4000-8000-000000000100".into()],
        signing_key_file: key,
    };
    ok(Publisher::open(cfg, dir, "100", "-1001:8"))
}

fn request(index: u32, text: &str) -> String {
    // One native obligation per text: each is a part 0 of 1 of its own.
    let binding = format!("{:0>64}", format!("{:x}", text.len() * 16 + index as usize));
    let id = uuid_v5(&format!("dm:visibility:{binding}:4102444800000:{index}"));
    json!({"schema": "dm.visibility.publication/v1", "publication_id": id,
        "binding_sha256": binding, "not_after_ms": 4_102_444_800_000_i64,
        "surface_ref": "fixture:general-conversation",
        "audience": ["human:local:00000000-0000-4000-8000-000000000100"],
        "part_index": index, "part_count": 1, "text": text})
    .to_string()
}

/// The publication id the Matrix body derives (`UUIDv5` in the URL namespace).
fn uuid_v5(name: &str) -> String {
    uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_URL, name.as_bytes()).to_string()
}

const RUNNING: State = (None, None);

#[test]
fn a_part_is_committed_signed_repeated_confirmed_and_listed() {
    let dir = ok(tempfile::tempdir());
    let p = publisher(dir.path());
    let state = (Some("s-e0000000001".to_string()), None);
    assert_eq!(
        ok(p.answer("status", &state))["kind"],
        "conversation-journal/v1"
    );
    let raw = request(0, "An exchange, attributed");
    let receipt = ok(p.answer(&format!("commit {raw}"), &state));
    assert_eq!(
        (receipt["durable"].as_bool(), receipt["sequence"].as_i64()),
        (Some(true), Some(1))
    );
    assert!(receipt["signature"].is_string());
    assert_eq!(ok(p.answer(&format!("commit {raw}"), &state)), receipt);
    let id = receipt["publication_id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert_eq!(ok(p.answer(&format!("inspect {id}"), &state)), receipt);
    let sha = receipt["request_sha256"].as_str().unwrap_or_default();
    let acked = ok(p.answer(&format!("confirm {id} {sha}"), &state));
    assert_eq!(acked["publication_acknowledged"], true);
    let page = ok(p.answer("list 0", &state));
    assert_eq!(page["items"][0]["preview"], "An exchange, attributed");
    assert_eq!(page["items"][0]["current"], true);
    // Another core session: the record is no longer current, and a repeat
    // of the same request is refused (it belongs to the earlier binding).
    let renewed = (Some("s-e0000000009".to_string()), None);
    assert_eq!(
        ok(p.answer("list 0", &renewed))["items"][0]["current"],
        false
    );
    assert!(p.answer(&format!("commit {raw}"), &renewed).is_err());
    assert_eq!(ok(p.answer("retire", &state))["pending"], "preserved");
}

#[test]
fn a_stop_or_a_handover_pauses_new_publications_not_repeats() {
    let dir = ok(tempfile::tempdir());
    let p = publisher(dir.path());
    let raw = request(0, "Before the Stop");
    let receipt = ok(p.answer(&format!("commit {raw}"), &RUNNING));
    let stopped = (None, Some("the human stopped it".to_string()));
    assert_eq!(ok(p.answer(&format!("commit {raw}"), &stopped)), receipt);
    let fresh = request(0, "After the Stop, a new one");
    let refused = p.answer(&format!("commit {fresh}"), &stopped);
    assert!(refused.is_err_and(|e| e.to_string().contains("paused")));
    assert!(p.answer("publish everything", &RUNNING).is_err());
}

#[test]
fn the_journal_survives_a_restart_and_both_settings_go_together() {
    let dir = ok(tempfile::tempdir());
    let raw = request(0, "Kept across a restart");
    let receipt = ok(publisher(dir.path()).answer(&format!("commit {raw}"), &RUNNING));
    let again = publisher(dir.path());
    let id = receipt["publication_id"].as_str().unwrap_or_default();
    assert_eq!(
        ok(again.answer(&format!("inspect {id}"), &RUNNING)),
        receipt
    );
    let cfg = again.cfg.clone();
    assert!(configured(Some(&cfg), None).is_err());
    assert!(configured(None, Some(&PathBuf::from("/tmp/x.sock"))).is_err());
    assert!(ok(configured(None, None)).is_none());
}

/// Part `index` of `count` of what `obligation` echoes.
fn part(obligation: char, index: u32, count: u32, text: &str) -> String {
    let binding = obligation.to_string().repeat(64);
    let id = uuid_v5(&format!("dm:visibility:{binding}:4102444800000:{index}"));
    let mut raw: Value = ok(serde_json::from_str(&request(index, text)));
    (raw["binding_sha256"], raw["publication_id"]) = (binding.into(), id.into());
    raw["part_count"] = count.into();
    raw.to_string()
}

/// The app gets each publication once it is whole, once, and none of before it
/// was told of them; one that was not written is given again.
#[test]
fn the_app_is_told_of_each_echo_once_it_is_whole() {
    let dir = ok(tempfile::tempdir());
    let commit = |p: &Publisher, raw: &str| ok(p.answer(&format!("commit {raw}"), &RUNNING));
    let texts =
        |all: &[Echo]| -> Vec<String> { all.iter().map(|echo| echo.text.clone()).collect() };
    let p = Arc::new(publisher(dir.path()));
    commit(&p, &part('a', 0, 1, "Before the app"));
    commit(&p, &part('b', 0, 2, "To the tribe, "));
    let mut echoes = ok(Echoes::of(&p));
    assert!(ok(echoes.news()).is_empty());
    // Its first part is of before, and it is whole now. The parts come in any order.
    commit(&p, &part('c', 1, 2, "Noodles"));
    commit(&p, &part('b', 1, 2, "in two parts"));
    assert_eq!(texts(&ok(echoes.news())), ["To the tribe, in two parts"]);
    // The app's store was away: the same again, with what came since.
    commit(&p, &part('c', 0, 2, "To "));
    let all = ["To the tribe, in two parts", "To Noodles"];
    assert_eq!(texts(&ok(echoes.news())), all);
    // A restart before it is noted gives them again: the rows are replays.
    drop((echoes, p));
    let p = Arc::new(publisher(dir.path()));
    let mut echoes = ok(Echoes::of(&p));
    let given = ok(echoes.news());
    assert_eq!(texts(&given), all);
    // Only one of them is there: the other is owed still, and after a restart too.
    ok(echoes.written(&[&given[0]]));
    assert_eq!(texts(&ok(echoes.news())), ["To Noodles"]);
    drop((echoes, p));
    let p = Arc::new(publisher(dir.path()));
    let mut echoes = ok(Echoes::of(&p));
    let given = ok(echoes.news());
    assert_eq!(texts(&given), ["To Noodles"]);
    ok(echoes.written(&[&given[0]]));
    commit(&p, &part('c', 0, 2, "To "));
    assert!(ok(echoes.news()).is_empty(), "a repeat is nothing new");
    // Parts that disagree on how many they are make nothing, in any order.
    commit(&p, &part('d', 2, 3, "three"));
    commit(&p, &part('d', 0, 2, "one "));
    commit(&p, &part('d', 1, 3, "two "));
    assert!(ok(echoes.news()).is_empty());
}

/// A read that failed says nothing of what the app has: a write of other rows
/// does not take the echo as written.
#[test]
fn an_echo_that_was_not_read_is_given_later() {
    let dir = ok(tempfile::tempdir());
    let p = Arc::new(publisher(dir.path()));
    let mut echoes = ok(Echoes::of(&p));
    ok(p.answer(&format!("commit {}", part('a', 0, 1, "Hello")), &RUNNING));
    // Given, and the app's store refuses it.
    assert_eq!(ok(echoes.news()).len(), 1);
    let sql = |sql: &str| {
        let conn = ok(Connection::open(dir.path().join("publications.sqlite")));
        ok(conn.execute(sql, []));
    };
    let turned = "UPDATE conversation_matrix_publications SET request=";
    sql(&format!("{turned}json_set(request,'$.part_count','one')"));
    assert!(echoes.news().is_err());
    ok(echoes.written(&[]));
    sql(&format!("{turned}json_set(request,'$.part_count',1)"));
    assert_eq!(ok(echoes.news()).len(), 1);
}

// ---- review of #1853: admission decided with the commit -----------------

use daimon_core::Store;
use daimon_core::host::{Host, Launcher};
use daimon_core::ids::{HarnessName, SessionId, SystemClock, Timestamp};
use daimon_core::model::{Author, Handoff};
use daimon_engine_flag::{ConversationKey, Engine, EntryPoint, FlagStore, IngressKind};
use std::cell::RefCell;

thread_local! {
    /// What happens between the socket's admission and its commit.
    static BETWEEN: RefCell<Option<Box<dyn Fn()>>> = RefCell::new(None);
}

/// The point between the socket's admission and its commit (`Socket::run`).
pub(super) fn between() {
    BETWEEN.with(|b| {
        if let Some(f) = b.borrow_mut().take() {
            f();
        }
    });
}

fn meanwhile(f: impl Fn() + 'static) {
    BETWEEN.with(|b| *b.borrow_mut() = Some(Box::new(f)));
}

struct NoHarness;
impl Launcher for NoHarness {
    fn command(&self, _: &SessionId, _: &HarnessName) -> Option<std::process::Command> {
        None
    }
}

const KEY: &str = "-1001:8";

fn entry_config(dir: &Path) -> Value {
    json!({
        "dir": dir, "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": KEY, "name": "Integradora", "harness": "h"},
        "flag_store": dir.join("flag.sqlite"), "telegram": "http://127.0.0.1:1/bot",
        "status": "127.0.0.1:0", "ready_file": dir.join("ready"),
        "human": "100", "being": "b", "embodiment": "e"
    })
}

/// The production socket over a real core host and flag store, the start
/// gate open as after start.
fn socket(dir: &Path) -> Socket {
    let config: Config = ok(serde_json::from_value(entry_config(dir)));
    let mut store = ok(FlagStore::open(&config.flag_store));
    ok(store.assign(&ConversationKey::new(KEY), Engine::New, 1));
    let (tx, rx) = std::sync::mpsc::channel();
    let host_config = config.clone();
    std::thread::spawn(move || {
        let mut core = ok(daimon_core::Core::open(
            ok(Store::memory()),
            crate::core_config(&host_config),
            Timestamp::now(),
        ));
        ok(crate::prepare(&mut core, &host_config, None));
        let mut host = Host::new(core, Box::new(NoHarness), Box::new(SystemClock));
        let _ = tx.send(host.handle());
        let _ = host.run(|| false);
    });
    let gate = Arc::new(StartGate::default());
    gate.open();
    Socket {
        handle: ok(rx.recv()),
        config: Arc::new(config),
        flag: Arc::new(crate::Flag(Mutex::new(store))),
        gate,
        unverified: Box::new(|| None),
        publisher: Arc::new(publisher(dir)),
    }
}

fn paused(r: Result<Value, String>) -> String {
    match r {
        Ok(v) => panic!("committed: {v}"),
        Err(e) => e,
    }
}

fn listed(s: &Socket) -> usize {
    ok(s.run("list 0"))["items"].as_array().map_or(0, Vec::len)
}

/// `SabioAstra`'s reproduction: the running state is read, the human's Stop
/// is applied through the core host, then the fresh request is answered.
/// It is refused, and nothing durable is left; a repeat and a receipt
/// read are still served.
#[test]
fn a_stop_between_the_read_and_the_write_is_never_passed() {
    let dir = ok(tempfile::tempdir());
    let s = socket(dir.path());
    let before = ok(s.run(&format!("commit {}", request(0, "Before the Stop"))));
    let handle = s.handle.clone();
    meanwhile(move || {
        let id = daimon_core::ids::ConversationId::new(KEY);
        let by = Author::Human {
            id: daimon_core::ids::HumanId::new("100"),
        };
        ok(ok(
            call(&handle, move |core, now| core.stop(now, &id, &by)).ok_or("host")
        ));
    });
    let e = paused(s.run(&format!("commit {}", request(0, "After the Stop"))));
    assert!(e.contains("stopped"), "{e}");
    assert_eq!(listed(&s), 1, "nothing durable after the Stop");
    let raw = request(0, "Before the Stop");
    assert_eq!(ok(s.run(&format!("commit {raw}"))), before);
    let id = before["publication_id"].as_str().unwrap_or_default();
    assert_eq!(ok(s.run(&format!("inspect {id}"))), before);
}

/// A Stop admitted while the entry was down waits in the journal: before
/// the start gate opens, and while it is not applied, nothing new commits.
#[test]
fn a_stop_pending_at_start_comes_first() {
    let dir = ok(tempfile::tempdir());
    let mut s = socket(dir.path());
    let before = ok(s.run(&format!("commit {}", request(0, "Before the restart"))));
    let stop = json!({"update_id": 9, "x_control": {"command": "/stop", "args": ""}});
    let admitted = s.flag.with(|f| {
        f.admit(
            &ConversationKey::new(KEY),
            Engine::Old,
            EntryPoint::Telegram,
            IngressKind::Control,
            "tg:9",
            &stop,
            crate::now(),
        )
    });
    assert!(matches!(admitted, Some(Ok(_))), "{admitted:?}");
    s.gate = Arc::new(StartGate::default());
    let e = paused(s.run(&format!("commit {}", request(0, "Ahead of the Stop"))));
    assert!(e.contains("Stop"), "{e}");
    s.gate.open();
    let e = paused(s.run(&format!("commit {}", request(0, "Still ahead of it"))));
    assert!(e.contains("earlier items"), "{e}");
    assert_eq!(listed(&s), 1);
    let raw = request(0, "Before the restart");
    assert_eq!(
        ok(s.run(&format!("commit {raw}"))),
        before,
        "a repeat is served"
    );
}

/// A handover begun in the flag store before the core holds the
/// conversation, and the core's handover hold placed between the read and
/// the write: neither lets a fresh publication through.
#[test]
fn a_handover_between_the_read_and_the_write_is_never_passed() {
    let dir = ok(tempfile::tempdir());
    let s = socket(dir.path());
    let handle = s.handle.clone();
    meanwhile(move || {
        let id = daimon_core::ids::ConversationId::new(KEY);
        ok(ok(call(&handle, move |core, now| {
            core.hold_for_handover(now, &id, "moving")
        })
        .ok_or("host")));
    });
    let e = paused(s.run(&format!("commit {}", request(0, "During the hold"))));
    assert!(e.contains("handover"), "{e}");
    let other = ok(tempfile::tempdir());
    let s = socket(other.path());
    let begun = s.flag.with(|f| {
        f.begin(
            &ConversationKey::new(KEY),
            Engine::Old,
            crate::now(),
            60_000,
        )
    });
    assert!(matches!(begun, Some(Ok(_))), "{begun:?}");
    let e = paused(s.run(&format!("commit {}", request(0, "While it is begun"))));
    assert!(e.contains("earlier items"), "{e}");
    assert_eq!(listed(&s), 0);
}

/// A session renewal between the read and the write: the commit is bound
/// to the session current when it commits, never the one read before.
#[test]
fn a_renewal_between_the_read_and_the_write_binds_the_new_session() {
    let dir = ok(tempfile::tempdir());
    let s = socket(dir.path());
    let id = daimon_core::ids::ConversationId::new(KEY);
    let session = |s: &Socket| {
        let id = id.clone();
        ok(call(&s.handle, move |core, _| state_of(core, &id).0).ok_or("host"))
    };
    let first = session(&s);
    assert!(first.is_some(), "the conversation has a session");
    let handle = s.handle.clone();
    let renewing = id.clone();
    meanwhile(move || {
        let id = renewing.clone();
        let by = Author::Human {
            id: daimon_core::ids::HumanId::new("100"),
        };
        ok(ok(handle
            .call(move |host: &mut daimon_core::host::Host| {
                host.renew_session(&id, by, "between".into(), Handoff::default())
            })
            .ok_or("host")));
    });
    let raw = request(0, "Bound to the renewed session");
    let receipt = ok(s.run(&format!("commit {raw}")));
    let renewed = session(&s);
    assert_ne!(renewed, first);
    let page = ok(s.run("list 0"));
    assert_eq!(page["items"][0]["current"], true, "{page}");
    assert_eq!(ok(s.run(&format!("commit {raw}"))), receipt);
    let conn = ok(Connection::open(dir.path().join("publications.sqlite")));
    let binding: String = ok(conn.query_row(
        "SELECT binding FROM conversation_matrix_publications",
        [],
        |r| r.get(0),
    ));
    assert_eq!(binding, s.publisher.binding(renewed.as_deref()));
}

// ---- review of plan r3 (#1829 rollback): a durable publication hold -----

/// `SabioAstra`'s reproduction, then the fix: a handover lease toward the
/// old engine expires while the conversation stays on the new one, and the
/// flag admission reopens by itself. With the durable publication hold in
/// place, fresh admission stays closed through that expiry and a restart of
/// the journal, while a repeat and a receipt are served; only the hold's own
/// cutover id lifts it.
#[test]
fn a_publication_hold_keeps_admission_closed_after_the_lease_expires() {
    let dir = ok(tempfile::tempdir());
    let mut s = socket(dir.path());
    let key = ConversationKey::new(KEY);
    let expired_handover = |s: &Socket| {
        let begun = s
            .flag
            .with(|f| f.begin(&key, Engine::Old, crate::now() - 1_000, 100));
        assert!(matches!(begun, Some(Ok(_))), "{begun:?}");
    };
    let before = ok(s.run(&format!("commit {}", request(0, "Before the rollback"))));
    // Without a hold: the lease lapses and a fresh part commits.
    expired_handover(&s);
    ok(s.run(&format!("commit {}", request(0, "After the lease lapsed"))));
    assert_eq!(listed(&s), 2);
    // The operator's command, as the CLI runs it, on the entry's journal.
    let mut config = entry_config(dir.path());
    config["matrix_publication"] = json!({
        "surface_ref": s.publisher.cfg.surface_ref,
        "audience": s.publisher.cfg.audience,
        "signing_key_file": s.publisher.cfg.signing_key_file,
    });
    let path = dir.path().join("entry.json");
    ok(std::fs::write(&path, config.to_string()));
    let cli = |verb: &str, id: &str| {
        let args: Vec<String> = [path.to_string_lossy().as_ref(), verb, id]
            .iter()
            .filter(|a| !a.is_empty())
            .map(|a| (*a).to_owned())
            .collect();
        hold_cli_inner(&args)
    };
    let placed = ok(cli("acquire", "cutover-1829:rb"));
    assert_eq!(placed["hold"]["mode"], "closed");
    assert!(
        placed["hold"]["actor"]
            .as_str()
            .is_some_and(|a| a.starts_with("operator:uid:"))
    );
    expired_handover(&s);
    let e = paused(s.run(&format!("commit {}", request(0, "Once it lapsed again"))));
    assert!(e.contains("publication hold cutover-1829:rb"), "{e}");
    // A restart: the journal is reopened; the hold is still there.
    s.publisher = Arc::new(publisher(dir.path()));
    let e = paused(s.run(&format!("commit {}", request(0, "After the restart"))));
    assert!(e.contains("publication hold"), "{e}");
    assert_eq!(listed(&s), 2, "nothing new while held");
    let raw = request(0, "Before the rollback");
    assert_eq!(
        ok(s.run(&format!("commit {raw}"))),
        before,
        "a repeat is served"
    );
    let id = before["publication_id"].as_str().unwrap_or_default();
    assert_eq!(
        ok(s.run(&format!("inspect {id}"))),
        before,
        "a receipt is served"
    );
    assert!(cli("release", "cutover-1829:other").is_err());
    assert_eq!(
        ok(cli("status", ""))["hold"]["cutover_id"],
        "cutover-1829:rb"
    );
    let lifted = ok(cli("release", "cutover-1829:rb"));
    assert!(lifted["hold"].is_null());
    ok(s.run(&format!("commit {}", request(0, "After the release"))));
    assert_eq!(listed(&s), 3);
}
