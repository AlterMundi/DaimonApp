use super::*;

const HOME: &str = "https://h.example";

/// What the Home of the tests says: all of it, or only some.
pub(crate) fn says(dir: &Path, gives: &[&str], let_in: bool) -> Permits {
    says_at(HOME, dir, gives, let_in)
}

pub(crate) fn says_at(home: &str, dir: &Path, gives: &[&str], let_in: bool) -> Permits {
    let all: String = gives.iter().flat_map(|g| [*g, " = true\n"]).collect();
    let receiver = dir.join("gateway.toml");
    let text = format!(
        "origin = \"{HOME}\"\nprefix = \"/x\"\napplication_id = \"app\"\nreceiver_config = {receiver:?}\n\
         [other]\nkey = 1\n[shared_auth]\nhome_origin = \"{home}\"\nhuman_ref = \"human:1\"\n{all}"
    );
    let who = if let_in { "100, 7" } else { "7" };
    let who = format!("startup_admin_ids = [{who}]\n[session_control]\nhuman_id = 100\n");
    std::fs::write(receiver, who).unwrap();
    let settings = dir.join("settings.toml");
    std::fs::write(&settings, text).unwrap();
    Permits(settings)
}

/// What a device of the person was accepted for, where that is said.
pub(crate) fn authority(of: &Permits) -> String {
    of.now(100).unwrap().digest()
}

pub(crate) const ALL: [&str; 4] = [
    "enabled",
    "artifact_access",
    "alerts_access",
    "workspace_access",
];

/// Each thing that may be asked, and the permission that it takes beside that of
/// coming in. One that is added is added here, or this does not compile.
pub(crate) fn takes(what: Act) -> Option<&'static str> {
    match what {
        Act::See | Act::Write | Act::Attach => None,
        Act::OpenFile => Some("artifact_access"),
        Act::SeeAlerts => Some("alerts_access"),
        Act::SeeTopics | Act::Archive | Act::WriteTo | Act::Listen => Some("workspace_access"),
    }
}

pub(crate) const ACTS: [Act; 9] = [
    Act::See,
    Act::OpenFile,
    Act::SeeAlerts,
    Act::SeeTopics,
    Act::Archive,
    Act::Write,
    Act::WriteTo,
    Act::Attach,
    Act::Listen,
];

#[test]
fn an_app_may_what_its_person_may_now() {
    let dir = tempfile::tempdir().unwrap();
    let now = |gives: &[&str]| says(dir.path(), gives, true).now(100);
    for lost in [None, Some(ALL[1]), Some(ALL[2]), Some(ALL[3])] {
        let gives: Vec<_> = ALL.into_iter().filter(|g| Some(*g) != lost).collect();
        let of = now(&gives).unwrap();
        for what in ACTS {
            let may = takes(what).is_none_or(|needs| Some(needs) != lost);
            assert_eq!(of.may(what), may, "{what:?} without {lost:?}");
        }
    }
    // one that is not said is not given
    assert_eq!(now(&["enabled"]).unwrap().gives, Gives::default());
    assert_eq!(now(&ALL[1..]), Err(Unknown::Nobody));
    let permits = says(dir.path(), &ALL, true);
    assert_eq!(permits.now(200), Err(Unknown::Nobody));
    // let in, and not the paired person
    assert_eq!(permits.now(7), Err(Unknown::Nobody));
    let permits = says(dir.path(), &ALL, false);
    assert_eq!(permits.now(100), Err(Unknown::Nobody));
}

/// A device is accepted for one person, in one application of one Home.
#[test]
fn what_a_device_was_accepted_for_changes_with_any_part_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let permits = says(dir.path(), &ALL, true);
    let was = authority(&permits);
    let text = std::fs::read_to_string(&permits.0).unwrap();
    for (from, to) in [
        ("home_origin = \"https://h", "home_origin = \"https://other"),
        (
            "origin = \"https://h.example\"\nprefix",
            "origin = \"https://o\"\nprefix",
        ),
        ("\"/x\"", "\"/y\""),
        ("\"app\"", "\"other\""),
        ("human:1", "human:2"),
    ] {
        assert!(text.contains(from), "{from}");
        std::fs::write(&permits.0, text.replace(from, to)).unwrap();
        assert_ne!(authority(&permits), was, "{from}");
    }
    // one with an identity of its own says who its person is
    std::fs::write(&permits.0, text.replace("human_ref", "other")).unwrap();
    assert_eq!(permits.now(100), Err(Unknown::Nobody));
    // and one with none has the name that the dashboard works out
    let plain = text
        .replace("application_id", "x1")
        .replace("human_ref", "x2");
    std::fs::write(&permits.0, plain).unwrap();
    let of = permits.now(100).unwrap();
    assert_eq!(
        (of.binding.as_str(), of.human_ref.as_str()),
        ("https://h.example/x", "human:telegram:100")
    );
}

/// What cannot be read is not known, and says nothing of what is there.
#[test]
fn what_is_allowed_and_cannot_be_read_gives_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let permits = says(dir.path(), &ALL, true);
    let receiver = dir.path().join("gateway.toml");
    for path in [&permits.0, &receiver] {
        let was = std::fs::read_to_string(path).unwrap();
        for text in ["secret = \"word", "[other]\n"] {
            std::fs::write(path, text).unwrap();
            let Err(Unknown::Now(no)) = permits.now(100) else {
                panic!("{path:?} {text}")
            };
            assert!(!no.contains("word"), "{no}");
        }
        std::fs::remove_file(path).unwrap();
        assert!(matches!(permits.now(100), Err(Unknown::Now(_))));
        std::fs::write(path, was).unwrap();
        assert!(permits.now(100).is_ok());
    }
}
