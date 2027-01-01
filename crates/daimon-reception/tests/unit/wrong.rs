use super::*;
use serde_json::json;

fn one(title: &str) -> serde_json::Value {
    json!({"id": "0".repeat(32), "since": 5, "needs_you": true, "title": title, "meaning": "m", "next": "n"})
}

fn written() -> serde_json::Value {
    json!({"receiving": "a1", "observed_at": 100.0, "valid_until": 130.0, "language": "en",
        "alerts": {"es": [one("Anda mal")], "en": [one("It is wrong")]}})
}

fn says(written: &serde_json::Value, language: Option<&str>, now: f64) -> Alerts {
    let written = serde_json::from_value(written.clone()).unwrap();
    told(Some(written), language, now)
}

#[test]
fn it_is_told_in_the_language_of_who_asks_while_it_holds() {
    for (asked, title) in [
        (Some("es-AR"), "Anda mal"),
        (Some("ES_ar"), "Anda mal"),
        (Some("fr"), "It is wrong"),
        (None, "It is wrong"),
    ] {
        let said = says(&written(), asked, 110.0);
        assert_eq!((said.state.as_str(), said.valid_for), ("known", Some(20.0)));
        assert_eq!(said.alerts[0].title, title);
    }
    // the same with none: it was looked at, and nothing is wrong
    let mut well = written();
    well["alerts"] = json!({"en": []});
    let said = says(&well, None, 110.0);
    assert_eq!((said.state.as_str(), said.alerts.len()), ("known", 0));
}

#[test]
fn what_is_old_or_not_there_is_not_known() {
    let mut no_look = written();
    no_look["valid_until"] = json!(null);
    for (it, now) in [(written(), 130.0), (written(), 9e9), (no_look, 110.0)] {
        let said = says(&it, Some("es"), now);
        assert_eq!((said.state.as_str(), said.valid_for), ("unknown", None));
        assert_eq!((said.observed_at, said.alerts.len()), (Some(100.0), 0));
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("person-a1.json");
    assert_eq!(wrong(&path, None).state, "unknown");
    std::fs::write(&path, "{").unwrap();
    assert_eq!(wrong(&path, None).state, "unknown");
}

#[test]
fn what_another_receiver_wrote_is_not_known() {
    let dir = tempfile::tempdir().unwrap();
    let mut now = written();
    now["valid_until"] = json!(9e12);
    let at = |name: &str, of: serde_json::Value| {
        let (path, mut it) = (dir.path().join(name), now.clone());
        it["receiving"] = of;
        std::fs::write(&path, it.to_string()).unwrap();
        wrong(&path, None).state
    };
    assert_eq!(at("person-a1.json", json!("a1")), "known");
    for (name, of) in [
        ("person-a1.json", json!("b2")),
        ("person-a1.json", json!(null)),
        ("person.json", json!("a1")),
    ] {
        assert_eq!(at(name, of), "unknown");
    }
}
