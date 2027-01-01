use super::*;

const HOME: &str = "https://h.example";

/// What the Home of the tests says: all of it, or only some.
pub(crate) fn says(dir: &Path, gives: &[&str], let_in: bool) -> Permits {
    says_at(HOME, dir, gives, let_in)
}

pub(crate) fn says_at(home: &str, dir: &Path, gives: &[&str], let_in: bool) -> Permits {
    let all: String = gives.iter().flat_map(|g| [*g, " = true\n"]).collect();
    let text = format!("[other]\nkey = 1\n[shared_auth]\nhome_origin = \"{home}\"\n{all}");
    let (settings, people) = (dir.join("settings.toml"), dir.join("people.sqlite3"));
    std::fs::write(&settings, text).unwrap();
    let store = Connection::open(&people).unwrap();
    let table = "CREATE TABLE IF NOT EXISTS users(tg_user_id INTEGER PRIMARY KEY, allowed INTEGER)";
    store.execute_batch(table).unwrap();
    let row = "INSERT OR REPLACE INTO users VALUES(100, ?1)";
    store.execute(row, [let_in]).unwrap();
    Permits { settings, people }
}

pub(crate) const ALL: [&str; 4] = [
    "enabled",
    "artifact_access",
    "alerts_access",
    "workspace_access",
];

#[test]
fn an_app_may_what_its_person_may_now() {
    let dir = tempfile::tempdir().unwrap();
    let may = |gives: &[&str]| says(dir.path(), gives, true).of(HOME, 100);
    let (files, alerts, topics) = (true, true, true);
    let all = May {
        files,
        alerts,
        topics,
    };
    assert_eq!(may(&ALL), Ok(all));
    // one that is not said is not given
    assert_eq!(may(&["enabled"]), Ok(May::default()));
    let without = ["enabled", "artifact_access", "workspace_access"];
    let alerts = false;
    assert_eq!(may(&without), Ok(May { alerts, ..all }));
    assert_eq!(may(&ALL[1..]), Err(Unknown::Nobody));
    let permits = says(dir.path(), &ALL, true);
    assert_eq!(permits.of(HOME, 200), Err(Unknown::Nobody));
    assert_eq!(permits.of("https://other", 100), Err(Unknown::Nobody));
    let permits = says(dir.path(), &ALL, false);
    assert_eq!(permits.of(HOME, 100), Err(Unknown::Nobody));
    // what cannot be read is not known, and says nothing of what is there
    for text in ["secret = \"word", "[other]\n"] {
        std::fs::write(&permits.settings, text).unwrap();
        let no = permits.of(HOME, 100).unwrap_err();
        assert!(!format!("{no:?}").contains("word"), "{no:?}");
    }
    std::fs::remove_file(&permits.settings).unwrap();
    assert!(matches!(permits.of(HOME, 100), Err(Unknown::Now(_))));
}
