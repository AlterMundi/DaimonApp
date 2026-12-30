//! The command that gives a conversation to the new core refuses without its
//! acceptance report; going back and aborting never ask for one.

use std::path::Path;
use std::process::Command;

use daimon_engine_flag::acceptance::{self, Accepted, InClass, class};
use daimon_engine_flag::{ConversationKey, Engine, FlagError, FlagStore, WriterEvidence};
use serde_json::{Value, json};

const KEY: &str = "100:8";

fn now() -> u64 {
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    u64::try_from(at.unwrap().as_millis()).unwrap()
}

fn cli(args: &[&str]) -> (bool, Value) {
    let out = Command::new(env!("CARGO_BIN_EXE_daimon-engine-flag"))
        .args(args)
        .output()
        .unwrap();
    (
        out.status.success(),
        serde_json::from_slice(&out.stdout).unwrap(),
    )
}

/// A report that finds every use, of an entry with all the settings that the
/// rows ask or with none, and with a word for every row or none. Whether the
/// catalog still has rows not shown changes nothing here.
fn report(dir: &Path, set: bool, words: bool) -> String {
    let (_, wanted) = cli(&["acceptance"]);
    let (mut evidence, mut settings, mut said) = (json!({}), json!({}), json!({}));
    for (n, row) in wanted["rows"].as_array().unwrap().iter().enumerate() {
        for used in row["used"].as_array().unwrap() {
            for part in used.as_str().unwrap().split('+') {
                evidence[part] = json!(1);
            }
        }
        for (surface, _) in row["surfaces"].as_object().unwrap() {
            evidence[format!("surface:{surface}")] = json!(1);
        }
        for s in row["settings"].as_array().unwrap() {
            settings[s.as_str().unwrap()] = json!(set);
        }
        if words {
            said[row["id"].as_str().unwrap()] = json!(format!("telegram:{}", n + 1));
        }
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let made = json!({"schema": wanted["schema"], "conversation": KEY, "commit": wanted["commit"],
        "accepted_commit": wanted["commit"], "catalogue_sha256": wanted["catalogue_sha256"],
        "made_at": u64::try_from(now).unwrap(), "evidence": evidence, "settings": settings, "words": said});
    let path = dir.join(format!("report-{set}-{words}.json"));
    std::fs::write(&path, made.to_string()).unwrap();
    path.to_str().unwrap().to_string()
}

#[test]
fn nothing_goes_to_the_new_core_without_its_report() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("flag.sqlite");
    let store = store.to_str().unwrap();
    let bare = report(dir.path(), false, false);
    for args in [
        &["assign", KEY, "new"][..],
        &["begin", KEY, "new", "60000"],
        &["assign", KEY, "new", &bare],
        &["begin", KEY, "new", "60000", &bare],
        &["assign", KEY, "new", "/nowhere"],
        &["begin", KEY, "new", "60000", "--force"],
    ] {
        let (ok, said) = cli(&[&[store], args].concat());
        assert!(!ok, "{args:?}: {said}");
    }
    let (_, said) = cli(&[store, "begin", KEY, "new", "60000"]);
    assert!(
        said["error"].as_str().unwrap().contains("--session"),
        "{said}"
    );
    let (_, said) = cli(&[store, "begin", KEY, "new", "60000", &bare]);
    let said = said["error"].as_str().unwrap();
    assert!(said.contains("\n- ") && said.contains("--word"), "{said}");
    // Nothing was written: no owner, no handover.
    assert_eq!(cli(&[store, "owners"]).1, json!([]));
    assert_eq!(cli(&[store, "handover", KEY]).1, Value::Null);
    // Another conversation's report is not this one's.
    let given = report(dir.path(), false, true);
    assert!(!cli(&[store, "assign", "100:9", "new", &given]).0);
    assert!(cli(&[store, "assign", KEY, "new", &given]).0);
    let history = cli(&[store, "history", KEY]).1;
    assert!(
        !history[0]["acceptance"]["words"]
            .as_object()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn the_way_back_and_an_abort_need_no_report() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("flag.sqlite");
    let store = store.to_str().unwrap();
    let given = report(dir.path(), false, true);
    let (ok, h) = cli(&[store, "begin", KEY, "new", "60000", &given]);
    assert!(ok, "{h}");
    assert!(cli(&[store, "abort", h["id"].as_str().unwrap(), "no"]).0);
    assert!(cli(&[store, "assign", "100:9", "old"]).0);
    assert!(
        cli(&[store, "assign", "100:10", "new", &{
            let text = std::fs::read_to_string(&given)
                .unwrap()
                .replace(KEY, "100:10");
            let path = dir.path().join("other.json");
            std::fs::write(&path, text).unwrap();
            path.to_str().unwrap().to_string()
        }])
        .0
    );
    assert!(cli(&[store, "begin", "100:10", "old", "60000"]).0);
    assert!(cli(&[store, "recover"]).0);
    assert!(cli(&[store, "stop", KEY]).0);
}

#[test]
fn a_handover_begun_some_other_way_does_not_flip_and_can_be_aborted() {
    for other in [None, Some("another")] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let accepted = other.map(|commit| Accepted {
            commit: commit.into(),
            report_sha256: String::new(),
            words: std::collections::BTreeMap::new(),
            until: u64::MAX,
            class: None,
            topic_report_sha256: None,
        });
        let id = {
            let mut s = FlagStore::open(&path).unwrap();
            let key = ConversationKey::new(KEY);
            let far = u64::MAX / 4;
            let h = s
                .begin_with(&key, Engine::New, 1, far, accepted.as_ref())
                .unwrap();
            s.at_rest(&h.id, 2).unwrap();
            s.writer_yielded(&h.id, Some(WriterEvidence::NotDeclared), 3)
                .unwrap();
            s.exported(&h.id, "d", 4).unwrap();
            s.positioned(&h.id, 5).unwrap();
            s.imported(&h.id, 6).unwrap();
            s.verified(&h.id, true, 7).unwrap();
            h.id
        };
        let store = path.to_str().unwrap();
        let (ok, said) = cli(&[store, "flip", &id]);
        assert!(
            !ok && said["error"].as_str().unwrap().contains("does not flip"),
            "{said}"
        );
        assert!(cli(&[store, "abort", &id, "no"]).0);
        assert_eq!(cli(&[store, "owner", KEY]).1["engine"], "old");
    }
}

/// Judged when it begins and again when the owner changes; once it changed,
/// the end of the report holds nothing.
#[test]
fn a_report_that_ended_meanwhile_does_not_flip_and_never_holds_a_flipped_one() {
    let accepted = Accepted {
        commit: daimon_engine_flag::acceptance::commit().into(),
        report_sha256: String::new(),
        words: std::collections::BTreeMap::new(),
        until: 100,
        class: None,
        topic_report_sha256: None,
    };
    let dir = tempfile::tempdir().unwrap();
    let mut s = FlagStore::open(&dir.path().join("flag.sqlite")).unwrap();
    let far = u64::MAX / 4;
    let mut verified = |key: &ConversationKey| {
        let h = s
            .begin_with(key, Engine::New, 1, far, Some(&accepted))
            .unwrap();
        s.at_rest(&h.id, 2).unwrap();
        s.writer_yielded(&h.id, Some(WriterEvidence::NotDeclared), 3)
            .unwrap();
        s.exported(&h.id, "d", 4).unwrap();
        s.positioned(&h.id, 5).unwrap();
        s.imported(&h.id, 6).unwrap();
        s.verified(&h.id, true, 7).unwrap();
        h.id
    };
    let (late, good) = (ConversationKey::new("1:1"), ConversationKey::new("1:2"));
    let cut = ConversationKey::new("1:3");
    let (a, b, c) = (verified(&late), verified(&good), verified(&cut));
    assert!(s.unaccepted(&a, 100).unwrap().is_none());
    assert!(s.unaccepted(&a, 101).unwrap().unwrap().contains("24 hours"));
    assert!(matches!(s.flip(&a, || 101), Err(FlagError::Unaccepted(..))));
    assert_eq!(s.owner(&late).unwrap().engine, Some(Engine::Old));
    s.abort(&a, "over", 102).unwrap();

    s.flip(&b, || 100).unwrap();
    assert!(s.unaccepted(&b, far).unwrap().is_none());
    s.flip(&c, || 100).unwrap();
    s.release(&b, 501).unwrap();
    // A driver that starts again releases what flipped, so nothing is left
    // for a release of its own.
    let left: Vec<_> = s.recover(502).unwrap().into_iter().map(|h| h.id).collect();
    assert_eq!(left, std::slice::from_ref(&c));
    assert!(matches!(s.release(&c, 503), Err(FlagError::NoHandover(_))));
    for key in [&good, &cut] {
        assert_eq!(s.owner(key).unwrap().engine, Some(Engine::New));
        assert!(s.handover(key).unwrap().is_none());
    }
    // And the way back asks for none.
    let back = s.begin(&good, Engine::Old, 600, far).unwrap();
    assert!(s.unaccepted(&back.id, far).unwrap().is_none());
}

type Way<'a> = &'a mut dyn FnMut(&mut FlagStore) -> Result<daimon_engine_flag::Owner, FlagError>;

/// Two moves whose report ends while another writer holds the store: the time
/// is the one at which they get it.
#[test]
fn the_time_spent_waiting_for_the_store_counts() {
    use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
    let accepted = Accepted {
        commit: daimon_engine_flag::acceptance::commit().into(),
        report_sha256: String::new(),
        words: std::collections::BTreeMap::new(),
        until: 100,
        class: None,
        topic_report_sha256: None,
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let mut s = FlagStore::open(&path).unwrap();
    let (moved, created) = (ConversationKey::new("1:1"), ConversationKey::new("1:2"));
    let far = u64::MAX / 4;
    let h = s
        .begin_with(&moved, Engine::New, 1, far, Some(&accepted))
        .unwrap();
    s.at_rest(&h.id, 2).unwrap();
    s.writer_yielded(&h.id, Some(WriterEvidence::NotDeclared), 3)
        .unwrap();
    s.exported(&h.id, "d", 4).unwrap();
    s.positioned(&h.id, 5).unwrap();
    s.imported(&h.id, 6).unwrap();
    s.verified(&h.id, true, 7).unwrap();

    let time = AtomicU64::new(99);
    let mut flip = |s: &mut FlagStore| s.flip(&h.id, || time.load(SeqCst));
    let mut assign = |s: &mut FlagStore| {
        s.assign_with(&created, Engine::New, || time.load(SeqCst), Some(&accepted))
    };
    let ways: [Way<'_>; 2] = [&mut flip, &mut assign];
    for to_new in ways {
        time.store(99, SeqCst);
        let other = rusqlite::Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let time = &time;
        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(500));
                time.store(101, SeqCst);
                other.execute_batch("COMMIT").unwrap();
            });
            let got = to_new(&mut s);
            assert!(matches!(got, Err(FlagError::Unaccepted(..))), "{got:?}");
        });
    }
    for key in [&moved, &created] {
        assert_eq!(s.owner(key).unwrap().engine, Some(Engine::Old));
    }
    s.abort(&h.id, "over", 102).unwrap();
}

fn letting_go(words: &[(&str, &str)]) -> Accepted {
    Accepted {
        commit: daimon_engine_flag::acceptance::commit().into(),
        report_sha256: String::new(),
        words: (words.iter())
            .map(|(row, citation)| ((*row).into(), (*citation).into()))
            .collect(),
        until: u64::MAX,
        class: None,
        topic_report_sha256: None,
    }
}

/// A handover as far as its flip.
fn ready(s: &mut FlagStore, key: &str, to: Engine, accepted: Option<&Accepted>) -> String {
    let h = s
        .begin_with(&ConversationKey::new(key), to, 1, u64::MAX / 4, accepted)
        .unwrap();
    s.at_rest(&h.id, 2).unwrap();
    s.writer_yielded(&h.id, Some(WriterEvidence::NotDeclared), 3)
        .unwrap();
    s.exported(&h.id, "d", 4).unwrap();
    s.positioned(&h.id, 5).unwrap();
    s.imported(&h.id, 6).unwrap();
    s.verified(&h.id, true, 7).unwrap();
    h.id
}

fn used_up<T: std::fmt::Debug>(got: Result<T, FlagError>) {
    match got {
        Err(FlagError::Unaccepted(_, why)) => assert!(why.contains("already let go"), "{why}"),
        got => panic!("{got:?}"),
    }
}

/// A numbered answer is used up alone; the message as a whole goes with it.
#[test]
fn a_numbered_answer_lets_go_of_one_row_of_one_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = FlagStore::open(&dir.path().join("flag.sqlite")).unwrap();
    let mut go = |key: &str, word: &str| {
        let accepted = letting_go(&[("tg-poll-ingress", word)]);
        s.assign_with(
            &ConversationKey::new(key),
            Engine::New,
            || 8,
            Some(&accepted),
        )
    };
    go("100:8", "telegram:5/7#1").unwrap();
    used_up(go("100:9", "telegram:5/7#1"));
    used_up(go("100:9", "telegram:7"));
    go("100:9", "telegram:5/7#2").unwrap();
}

/// One message let a topic go without a row: no other topic and no other row
/// goes with it, whichever way either of them moves.
#[test]
fn a_word_lets_go_of_one_row_of_one_conversation() {
    let first = letting_go(&[("tg-poll-ingress", "telegram:1")]);
    let others = [
        (
            "100:9",
            letting_go(&[("tg-topic-conversation", "telegram:1")]),
        ),
        ("100:9", first.clone()),
    ];
    for flips in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut s = FlagStore::open(&dir.path().join("flag.sqlite")).unwrap();
        // Begun while the word was still free: it is the flip that uses it.
        let waiting: Vec<_> = (others.iter().zip(["100:10", "100:11"]))
            .map(|((_, a), key)| (key, ready(&mut s, key, Engine::New, Some(a))))
            .collect();
        if flips {
            let id = ready(&mut s, KEY, Engine::New, Some(&first));
            s.flip(&id, || 8).unwrap();
            s.release(&id, 9).unwrap();
        } else {
            s.assign_with(&ConversationKey::new(KEY), Engine::New, || 8, Some(&first))
                .unwrap();
        }
        for (key, id) in waiting {
            // What the entry that drives it asks, to end it instead of trying on.
            let why = s.unaccepted(&id, 10).unwrap().unwrap();
            assert!(why.contains("already let go"), "{why}");
            used_up(s.flip(&id, || 10));
            s.abort(&id, "no", 11).unwrap();
            assert_eq!(
                s.owner(&ConversationKey::new(key)).unwrap().engine,
                Some(Engine::Old)
            );
        }
        for (key, accepted) in &others {
            let key = ConversationKey::new(*key);
            used_up(s.assign_with(&key, Engine::New, || 12, Some(accepted)));
            used_up(s.begin_with(&key, Engine::New, 12, 9, Some(accepted)));
        }
        // The same number in another chat is another message.
        s.assign_with(
            &ConversationKey::new("200:9"),
            Engine::New,
            || 13,
            Some(&first),
        )
        .unwrap();
    }
}

/// What was aborted or refused used nothing, and a topic that went back moves
/// again with its own word, though not for another row.
#[test]
fn a_word_serves_the_same_move_again_and_no_attempt_uses_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = FlagStore::open(&dir.path().join("flag.sqlite")).unwrap();
    let word = letting_go(&[("tg-poll-ingress", "telegram:1")]);
    let id = ready(&mut s, "100:9", Engine::New, Some(&word));
    s.abort(&id, "no", 8).unwrap();
    let ended = Accepted {
        until: 5,
        class: None,
        topic_report_sha256: None,
        ..word.clone()
    };
    let other = ConversationKey::new("100:9");
    assert!(
        s.assign_with(&other, Engine::New, || 8, Some(&ended))
            .is_err()
    );
    for _ in 0..2 {
        for (to, accepted) in [(Engine::New, Some(&word)), (Engine::Old, None)] {
            let id = ready(&mut s, KEY, to, accepted);
            s.flip(&id, || 9).unwrap();
            s.release(&id, 10).unwrap();
        }
    }
    let second = letting_go(&[("tg-topic-conversation", "telegram:1")]);
    used_up(s.begin_with(
        &ConversationKey::new(KEY),
        Engine::New,
        11,
        9,
        Some(&second),
    ));
}

/// One word, two spellings of the topics it is given for: neither the flip of
/// a handover kept under another spelling, nor a topic whose neighbour used it
/// under one, uses it again.
#[test]
fn a_used_word_is_used_under_any_spelling() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let mut s = FlagStore::open(&path).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    let word = letting_go(&[("tg-poll-ingress", "telegram:1")]);
    // Begun while the word was free, and kept under another spelling.
    let id = ready(&mut s, "100:9", Engine::New, Some(&word));
    for table in ["handovers", "history"] {
        db.execute_batch(&format!("UPDATE {table} SET conversation = '+100:9'"))
            .unwrap();
    }
    s.assign_with(&ConversationKey::new(KEY), Engine::New, || 8, Some(&word))
        .unwrap();
    assert!(matches!(s.flip(&id, || 9), Err(FlagError::Unaccepted(..))));
    let owner = s.owner(&ConversationKey::new("+100:9")).unwrap();
    assert_eq!(owner.engine, Some(Engine::Old));
    s.abort(&id, "no", 9).unwrap();

    db.execute_batch("UPDATE history SET conversation = '+100:8' WHERE conversation = '100:8'")
        .unwrap();
    used_up(s.begin_with(
        &ConversationKey::new("100:9"),
        Engine::New,
        10,
        9,
        Some(&word),
    ));
    assert!(
        s.handover(&ConversationKey::new("100:9"))
            .unwrap()
            .is_none()
    );
}

/// Another spelling of a topic's key is no other topic: none of the three
/// commands moves one, with a word or without, and its way back stays open.
#[test]
fn a_topic_moves_under_one_spelling_of_its_key() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = FlagStore::open(&dir.path().join("flag.sqlite")).unwrap();
    let first = letting_go(&[("tg-poll-ingress", "telegram:1")]);
    let fresh = letting_go(&[("tg-poll-ingress", "telegram:2")]);
    // Kept by an older release, which let it begin: it does not flip.
    let old = ready(&mut s, "100:20", Engine::New, Some(&fresh));
    let db = rusqlite::Connection::open(dir.path().join("flag.sqlite")).unwrap();
    for table in ["handovers", "history"] {
        db.execute_batch(&format!("UPDATE {table} SET conversation = '+100:20'"))
            .unwrap();
    }
    assert!(s.unaccepted(&old, 8).unwrap().is_some());
    assert!(matches!(s.flip(&old, || 8), Err(FlagError::Unaccepted(..))));
    s.abort(&old, "no", 8).unwrap();

    s.assign_with(&ConversationKey::new(KEY), Engine::New, || 8, Some(&first))
        .unwrap();
    for key in [
        "+100:9", "0100:9", "100:09", "#100:9", " 100:9", "100 :9", "x:9", "100",
    ] {
        let key = ConversationKey::new(key);
        for accepted in [&first, &fresh] {
            assert!(
                matches!(
                    s.assign_with(&key, Engine::New, || 9, Some(accepted)),
                    Err(FlagError::Unaccepted(..))
                ),
                "{key}"
            );
            assert!(
                matches!(
                    s.begin_with(&key, Engine::New, 9, 9, Some(accepted)),
                    Err(FlagError::Unaccepted(..))
                ),
                "{key}"
            );
        }
    }
    // What a history under another spelling used is used.
    db.execute_batch("UPDATE history SET conversation = '+100:8' WHERE conversation = '100:8'")
        .unwrap();
    used_up(s.begin_with(
        &ConversationKey::new("100:9"),
        Engine::New,
        9,
        9,
        Some(&first),
    ));
    // A conversation that is no topic, created by the new core, and one that
    // goes back: neither is asked.
    for (key, to) in [("beta", Engine::New), ("+100:30", Engine::Old)] {
        s.assign(&ConversationKey::new(key), to, 9).unwrap();
    }
    // A supergroup's.
    s.assign_with(
        &ConversationKey::new("-1001:0"),
        Engine::New,
        || 9,
        Some(&fresh),
    )
    .unwrap();
}

/// The mark of a birth is not lent: only a conversation that is the new
/// core's since it was created, with nothing of it in the old engine, passes
/// with rows not shown. One that moved here, one that is the old engine's, and
/// one given to the new core by hand over its history are refused.
#[test]
fn only_a_birth_passes_with_rows_not_shown() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let store = path.to_str().unwrap();
    let bare = report(dir.path(), true, false);
    let of = |key: &str| {
        let mut r: Value = serde_json::from_str(&std::fs::read_to_string(&bare).unwrap()).unwrap();
        r["conversation"] = json!(key);
        let file = dir.path().join(format!("of-{}", key.replace(':', "-")));
        std::fs::write(&file, r.to_string()).unwrap();
        file.to_str().unwrap().to_string()
    };
    let refused = |key: &str| {
        let (ok, said) = cli(&[store, "birth", key, &of(key)]);
        assert!(!ok, "{key}: {said}");
        let said = said["error"].as_str().unwrap().to_string();
        assert!(said.contains("not born on the new core"), "{said}");
    };
    let mut flag = FlagStore::open(&path).unwrap();
    // The old engine's, with no record of it here.
    refused("100:20");
    // Born here: what is not shown, if anything still is, is said.
    flag.assign(&ConversationKey::new("100:21"), Engine::New, 1)
        .unwrap();
    // Until the old engine's own store can be read, nobody knows.
    let birth = || cli(&[store, "birth", "100:21", &of("100:21")]);
    assert!(
        birth().1["error"]
            .as_str()
            .unwrap()
            .contains("not named its store")
    );
    let old = dir.path().join("old.sqlite");
    flag.name_old_store(&old).unwrap();
    assert!(
        birth().1["error"]
            .as_str()
            .unwrap()
            .contains("cannot be read")
    );
    let old = rusqlite::Connection::open(&old).unwrap();
    old.execute_batch(
        "CREATE TABLE sessions(id INTEGER, chat_id INTEGER, thread_id INTEGER);
         CREATE TABLE turns(session_id INTEGER);
         CREATE TABLE incoming_updates(payload_json TEXT, status TEXT);
         INSERT INTO sessions VALUES(1, 100, 21), (2, 100, 20);
         INSERT INTO turns VALUES(2);",
    )
    .unwrap();
    let (ok, said) = birth();
    assert!(ok, "{said}");
    assert!(said["open_at_birth"].is_object());
    // The same record over a conversation that the old engine served.
    old.execute("INSERT INTO turns VALUES(1)", []).unwrap();
    refused("100:21");
    // One that moved: the new engine has it too.
    let key = ConversationKey::new("100:22");
    let h = flag.begin(&key, Engine::New, 1, 60_000).unwrap();
    flag.at_rest(&h.id, 2).unwrap();
    flag.writer_yielded(&h.id, Some(WriterEvidence::NotDeclared), 3)
        .unwrap();
    flag.exported(&h.id, "d", 4).unwrap();
    flag.positioned(&h.id, 5).unwrap();
    flag.imported(&h.id, 6).unwrap();
    flag.verified(&h.id, true, 7).unwrap();
    flag.flip(&h.id, || 8).unwrap();
    flag.release(&h.id, 9).unwrap();
    assert_eq!(flag.owner(&key).unwrap().engine, Some(Engine::New));
    refused("100:22");
}

/// One report speaks for the topics of one class in this release, and the
/// class is what a topic's own evidence says. A topic that uses something else,
/// or whose entry lacks something of its own, is outside it.
#[test]
fn a_class_is_what_its_topics_use() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let mut flag = FlagStore::open(&path).unwrap();
    let whole: Value =
        serde_json::from_str(&std::fs::read_to_string(report(dir.path(), true, false)).unwrap())
            .unwrap();
    let of = |key: &str, uses: &[&str], change: &dyn Fn(&mut Value)| {
        let mut r = whole.clone();
        r["conversation"] = json!(key);
        for (term, n) in r["evidence"].as_object_mut().unwrap() {
            *n = json!(3 * u64::from(uses.contains(&term.as_str())));
        }
        change(&mut r);
        class(key, &r.to_string(), now())
    };
    let one = of("100:30", &["goal", "kind:voice"], &|_| {}).unwrap();
    let more = of("100:31", &["kind:voice", "goal"], &|r| {
        r["evidence"]["goal"] = json!(9);
    })
    .unwrap();
    let other = of("100:32", &["goal"], &|_| {}).unwrap();
    assert_eq!(one.id, "class:goal,kind:voice");
    assert_eq!(one.id, more.id);
    assert_ne!(one.id, other.id);
    let outside = of("100:33", &["goal"], &|r| {
        for (_, set) in r["settings"].as_object_mut().unwrap() {
            *set = json!(false);
        }
        r["evidence"]["surface:web"] = json!(1);
    });
    assert!(outside.unwrap_err().contains("outside its class"));
    assert!(of("100:34", &["goal"], &|r| r["own"] = json!(true)).is_err());
    // A report that is refused for a row refuses its class as it does a move,
    // and nothing of it is kept.
    let lacking = |topic: InClass| InClass {
        judged: Err("it uses a row that nothing shows".into()),
        ..topic
    };
    assert!(flag.class_accepted(lacking(one), now()).is_err());
    assert_eq!(flag.classes().unwrap(), Vec::<Value>::new());

    // Once one topic of it was accepted, the others of the class are told by
    // that report; the ones of another class are not.
    let id = more.id.clone();
    let shown = |topic: InClass| InClass {
        judged: Ok(Accepted {
            commit: acceptance::commit().into(),
            report_sha256: "r1".into(),
            words: std::collections::BTreeMap::default(),
            until: now() + 60_000,
            class: Some(topic.id.clone()),
            topic_report_sha256: None,
        }),
        ..topic
    };
    let first = flag.class_accepted(shown(more.clone()), now()).unwrap();
    let second = flag.class_accepted(more.clone(), now()).unwrap();
    assert_eq!(
        (first.report_sha256.as_str(), second.report_sha256.as_str()),
        ("r1", "r1")
    );
    assert_eq!(second.class.as_deref(), Some(id.as_str()));
    // Each has its own report beside the class's.
    let own = [&first, &second].map(|a| a.topic_report_sha256.clone().unwrap());
    assert_eq!(
        own,
        [more.report_sha256.clone(), more.report_sha256.clone()]
    );
    assert_ne!(own[0], "r1");

    assert!(flag.class_accepted(lacking(other), now()).is_err());
    // It is the common topic's class: a person's topic may be born here while
    // it holds and nothing stops it.
    assert!(!flag.common_topic_accepted(now()).unwrap());
    flag.common_topic(first.class.as_deref()).unwrap();
    // Only for the release that the opener runs.
    assert!(!flag.common_topic_accepted(now()).unwrap());
    flag.opener_worked(now()).unwrap();
    assert!(flag.common_topic_accepted(now()).unwrap());
    assert!(!flag.common_topic_accepted(now() + 120_000).unwrap());
    // One accepted by its class before the class was stopped does not flip.
    let moving = flag
        .begin(&ConversationKey::new("100:35"), Engine::New, now(), 60_000)
        .unwrap();
    flag.accept(&moving.id, &second, now()).unwrap();
    assert_eq!(flag.unaccepted(&moving.id, now()).unwrap(), None);
    flag.class_stop(&id, Some("its scenario failed"), 5)
        .unwrap();
    let why = flag.unaccepted(&moving.id, now()).unwrap().unwrap();
    assert!(why.contains("its scenario failed"), "{why}");
    assert!(flag.accept(&moving.id, &second, now()).is_err());
    assert!(!flag.common_topic_accepted(now()).unwrap());
    let why = flag.class_accepted(shown(more.clone()), now()).unwrap_err();
    assert!(why.to_string().contains("its scenario failed"), "{why}");
    flag.class_stop(&id, None, 5).unwrap();
    assert!(flag.class_accepted(more, now()).is_ok());
    assert_eq!(flag.unaccepted(&moving.id, now()).unwrap(), None);
}

/// A handover that began without a report flips only once it was given one
/// that this release accepts.
#[test]
fn a_handover_is_given_its_acceptance_after_it_began() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let store = path.to_str().unwrap();
    let mut flag = FlagStore::open(&path).unwrap();
    let key = ConversationKey::new(KEY);
    let h = flag.begin(&key, Engine::New, now(), 60_000).unwrap();
    assert!(flag.unaccepted(&h.id, now()).unwrap().is_some());
    let (ok, said) = cli(&[store, "accepted", &h.id, &report(dir.path(), false, false)]);
    assert!(
        !ok && said["error"].as_str().unwrap().contains("\n- "),
        "{said}"
    );
    assert!(flag.unaccepted(&h.id, now()).unwrap().is_some());
    // The person's words make it the conversation's own.
    let own = report(dir.path(), false, true);
    let (ok, said) = cli(&[store, "accepted", &h.id, &own]);
    assert!(ok, "{said}");
    assert_eq!(flag.unaccepted(&h.id, now()).unwrap(), None);
    // Its words are used by this move alone, once it flips.
    flag.at_rest(&h.id, now()).unwrap();
    flag.writer_yielded(&h.id, Some(WriterEvidence::NotDeclared), now())
        .unwrap();
    flag.exported(&h.id, "d", now()).unwrap();
    flag.positioned(&h.id, now()).unwrap();
    flag.imported(&h.id, now()).unwrap();
    flag.verified(&h.id, true, now()).unwrap();
    flag.flip(&h.id, now).unwrap();
    let mut again: Value = serde_json::from_str(&std::fs::read_to_string(&own).unwrap()).unwrap();
    again["conversation"] = json!("100:9");
    std::fs::write(&own, again.to_string()).unwrap();
    let h = flag
        .begin(&ConversationKey::new("100:9"), Engine::New, now(), 60_000)
        .unwrap();
    assert!(!cli(&[store, "accepted", &h.id, &own]).0);
}
