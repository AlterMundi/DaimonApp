//! What a person types in an app goes where it says, and as what it is, by this
//! Gateway as by the door of a being for its apps: both run the same table.
use super::*;

#[path = "../../crates/daimon-engine-flag/tests/releases/mod.rs"]
mod there;

/// What one conversation has of it: an order as it is, or `words`.
fn has(driver: &FlagStore, of: SessionKey) -> Vec<(String, String)> {
    let (journal, commands) = (
        driver.journal(&key(of)).unwrap(),
        driver.commands(&key(of)).unwrap(),
    );
    let all = journal.into_iter().chain(commands);
    all.map(|e| {
        let text = |name: &str| e.payload[name].as_str().unwrap_or_default().to_owned();
        let its = match text("op").as_str() {
            "command" => format!("{} {}", text("command"), text("args"))
                .trim()
                .to_owned(),
            "" => {
                // What one chooses for another conversation is handed there by the
                // general one, with the person as who wrote it.
                assert!(
                    e.kind == IngressKind::Human || e.payload["author"] == 100,
                    "{:?}",
                    e.payload
                );
                "words".to_owned()
            }
            op => op.to_owned(),
        };
        (its, text("text"))
    })
    .collect()
}

#[tokio::test]
async fn what_a_person_types_in_an_app_goes_where_it_says() {
    let table: Value = serde_json::from_str(include_str!(
        "../../crates/daimon-engine-flag/tests/what-a-person-types.json"
    ))
    .unwrap();
    let all: Vec<_> = (table["conversations"].as_object().unwrap().iter())
        .map(|(id, name)| (id.parse::<i64>().unwrap(), name.as_str().unwrap()))
        .collect();
    let mut wrong = Vec::new();
    for row in table["rows"].as_array().unwrap() {
        // The Gateway gives no destination for the general one: nobody chooses it there.
        if row["chosen"] == table["general"] {
            continue;
        }
        let (app, _db, dir, mut driver) = with_conversations(&all);
        for (id, name) in &all {
            let of = SessionKey::new(100, Some(*id));
            driver.register_entry(&key(of), name, now()).unwrap();
        }
        let of = |id: &str| SessionKey::new(100, Some(id.parse().unwrap()));
        let general = of(table["general"].as_str().unwrap());
        let mut request = json!({"binding": page_binding(&app), "text": row["text"],
            "id": uuid::Uuid::now_v7().to_string(), "given_ago_ms": row["ago"].as_u64().unwrap_or(5)});
        match row["chosen"].as_str() {
            None => {}
            Some("gone") => {
                request["reply"] = json!({"source": format!("session:{}", "a".repeat(32)),
                    "revision": "b".repeat(64)});
            }
            Some(id) => {
                let store = &app.shared.store;
                let there = store.conversation_workspace_destinations(100, general);
                let there = there.unwrap();
                let its = there["items"].as_array().unwrap().iter();
                let mut its = its.filter(|v| v["audio_key"] == format!("100:{id}"));
                request["reply"] =
                    its.next().unwrap_or_else(|| panic!("{there}"))["destination"].clone();
            }
        }
        if row["file"] == true {
            let path = dir.path().join("a.txt");
            std::fs::write(&path, "abc").unwrap();
            let file = crate::models::LocalAttachment {
                path,
                file_name: "a.txt".into(),
                mime_type: Some("text/plain".into()),
                kind: crate::models::AttachmentKind::Document,
                transcript: None,
            };
            let kept = crate::files::retain_downloads(&app.shared.config.db_path, &[file]);
            request["files"] = json!([kept.unwrap().remove(0)]);
        }
        let said =
            conversation_inputs::command_input(&app, 100, &format!("submit {request}")).await;
        let to = row["to"].as_str();
        if said.is_ok() != to.is_some() {
            wrong.push(format!("{row}: {said:?}"));
            continue;
        }
        // what one chooses is sent on there, and not before this is answered
        let sent = to.map(of).filter(|_| row["as"] == "words");
        for _ in 0..100 {
            if sent.is_none_or(|to| !has(&driver, to).is_empty()) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        for (id, _) in &all {
            let (it, here) = (SessionKey::new(100, Some(*id)), to.map(of));
            let has = has(&driver, it);
            let want: Vec<_> = (here == Some(it))
                .then(|| row["as"].as_str().unwrap())
                .into_iter()
                .collect();
            let its: Vec<_> = has.iter().map(|(what, _)| what.as_str()).collect();
            if its != want {
                wrong.push(format!("{row} in {id}: {has:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What a door for the apps gave under an id is not of this Gateway: one with a file
/// that comes here under the same id is taken with its file (SabioAstra on #2197).
#[tokio::test]
async fn what_a_door_has_under_the_same_id_is_not_taken_for_this_one() {
    let (app, _db, dir, mut driver) = with_conversations(&[(A.thread_id, "Home")]);
    let id = uuid::Uuid::now_v7().to_string();
    let (to, item) = (
        key(A),
        json!({"text": "hola", "author": 100, "client_id": id}),
    );
    let gave = daimon_engine_flag::Giving {
        dedup: &daimon_engine_flag::identity(&id),
        gave: daimon_engine_flag::Gave {
            person: "100",
            to: to.as_str(),
            chosen: None,
            text: "hola",
            typed: None,
            recording: None,
            files: &[],
        },
        way: daimon_engine_flag::Way::Words,
        item: &item,
        refused: None,
    };
    let releases = there::installed(dir.path(), &[("core-now", true)]);
    driver.give(gave, &releases, now()).unwrap();
    let path = dir.path().join("different.txt");
    std::fs::write(&path, "different").unwrap();
    let file = crate::models::LocalAttachment {
        path,
        file_name: "different.txt".into(),
        mime_type: Some("text/plain".into()),
        kind: crate::models::AttachmentKind::Document,
        transcript: None,
    };
    let kept = crate::files::retain_downloads(&app.shared.config.db_path, &[file]).unwrap();
    let request =
        json!({"binding": page_binding(&app), "text": "hola", "id": id, "files": [kept[0]]});
    let said = conversation_inputs::command_input(&app, 100, &format!("submit {request}")).await;
    said.unwrap();
    let all = driver.journal(&to).unwrap();
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(all[0].payload["files"].is_null());
    assert_eq!(all[1].payload["files"][0]["name"], "different.txt");
}
