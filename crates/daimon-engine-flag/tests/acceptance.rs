//! The commands that judge a topic of the new core refuse without its acceptance
//! report.

use std::path::Path;
use std::process::Command;

use daimon_engine_flag::acceptance::{self, Accepted, InClass, class};
use daimon_engine_flag::{ConversationKey, Engine, FlagStore};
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
/// rows ask or with none.
fn report(dir: &Path, set: bool) -> String {
    let (_, wanted) = cli(&["acceptance"]);
    let (mut evidence, mut settings) = (json!({}), json!({}));
    for row in wanted["rows"].as_array().unwrap() {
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
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let made = json!({"schema": wanted["schema"], "conversation": KEY, "commit": wanted["commit"],
        "accepted_commit": wanted["commit"], "catalogue_sha256": wanted["catalogue_sha256"],
        "made_at": u64::try_from(now).unwrap(), "evidence": evidence, "settings": settings});
    let path = dir.join(format!("report-{set}.json"));
    std::fs::write(&path, made.to_string()).unwrap();
    path.to_str().unwrap().to_string()
}

#[test]
fn nothing_is_given_to_the_new_core_without_its_report() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let store = path.to_str().unwrap();
    let (bare, whole) = (report(dir.path(), false), report(dir.path(), true));
    for args in [
        &["assign", KEY, "new"][..],
        &["assign", KEY, "new", &bare],
        &["assign", KEY, "new", "/nowhere"],
        // Another conversation's report is not this one's.
        &["assign", "100:9", "new", &whole],
    ] {
        let (ok, said) = cli(&[&[store], args].concat());
        assert!(!ok, "{args:?}: {said}");
    }
    assert_eq!(cli(&[store, "owners"]).1, json!([]));
    let (ok, said) = cli(&[store, "assign", KEY, "new", &whole]);
    assert!(ok, "{said}");
    let history = cli(&[store, "history", KEY]).1;
    assert!(history[0]["acceptance"]["open_at_birth"].is_object());
}

/// The mark of a birth is not lent: only a conversation that is the new
/// core's since it was created, that the Gateway never served, passes with rows
/// not shown.
#[test]
fn only_a_birth_passes_with_rows_not_shown() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let store = path.to_str().unwrap();
    let bare = report(dir.path(), true);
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
    // The Gateway's, with no record of it here.
    refused("100:20");
    // Born here: what is not shown, if anything still is, is said.
    flag.assign(&ConversationKey::new("100:21"), Engine::New, 1)
        .unwrap();
    // Until the Gateway's own store can be read, nobody knows.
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
    // The same record over a conversation that the Gateway served.
    old.execute("INSERT INTO turns VALUES(1)", []).unwrap();
    refused("100:21");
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
        serde_json::from_str(&std::fs::read_to_string(report(dir.path(), true)).unwrap()).unwrap();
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
    // A report that is refused for a row refuses its class, and nothing of it
    // is kept.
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
    flag.class_stop(&id, Some("its scenario failed"), 5)
        .unwrap();
    assert!(!flag.common_topic_accepted(now()).unwrap());
    let why = flag.class_accepted(shown(more.clone()), now()).unwrap_err();
    assert!(why.to_string().contains("its scenario failed"), "{why}");
    flag.class_stop(&id, None, 5).unwrap();
    assert!(flag.class_accepted(more, now()).is_ok());
}
