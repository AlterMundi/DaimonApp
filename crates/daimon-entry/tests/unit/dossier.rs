use super::*;

struct Shared(PathBuf);

impl Shared {
    fn new(name: &str) -> Self {
        let base = std::env::temp_dir().join(format!("dossiers-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        made(&base).unwrap_or_else(|e| panic!("{e}"));
        let s = Self(base);
        s.list(&s.0.join("shared"));
        s
    }

    fn list(&self, dossier: &Path) {
        let of = |id: &str, dossier: Value| {
            json!({"id": id, "repository": "/r", "ref": "main",
                "source": self.0.join("source"), "dossier": dossier})
        };
        let all = json!({"schema": "daimon.projects/v1",
            "projects": [of("alpha", json!(dossier)), of("beta", Value::Null)]});
        let file = self.0.join("projects.json");
        std::fs::write(&file, all.to_string()).unwrap_or_else(|e| panic!("{e}"));
        let owned = std::os::unix::fs::PermissionsExt::from_mode(0o600);
        std::fs::set_permissions(file, owned).unwrap_or_else(|e| panic!("{e}"));
    }

    fn files(&self, conversation: &str, name: &str) -> Files {
        Files {
            projects: Source::new(&self.0.join("projects.json"), &self.0.join("git")),
            own: self.0.join(format!("own-{name}")),
            conversation: conversation.into(),
            name: name.into(),
        }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn due(project: &str, current: &str) -> DossierFiles {
    DossierFiles {
        id: ConversationId::new(format!("100:7#{project}")),
        project: project.into(),
        seq: 1,
        current: current.into(),
        months: BTreeMap::from([("2026-12".to_string(), format!("all of {current}"))]),
    }
}

#[test]
fn the_conversations_of_a_host_find_each_others_dossiers() {
    let s = Shared::new("others");
    let (one, two) = (s.files("100:7", "One"), s.files("100:8", "The Two"));
    assert_eq!(one.others("alpha"), Ok(vec![]));
    assert_eq!(one.write(&due("alpha", "one's")), Ok(()));
    assert_eq!(two.write(&due("alpha", "two's")), Ok(()));
    assert_eq!(two.write(&due("alpha", "two's again")), Ok(()));
    let named = |name: &str, text: &str| Ok(vec![(name.to_string(), text.to_string())]);
    assert_eq!(one.others("alpha"), named("The Two", "two's again"));
    assert_eq!(two.others("alpha"), named("One", "one's"));
    // One renamed is one, the last it wrote.
    let renamed = s.files("100:8", "Three");
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(renamed.write(&due("alpha", "three's")), Ok(()));
    assert_eq!(one.others("alpha"), named("Three", "three's"));
    let month = s.0.join("shared/The-Two.2026-12.md");
    let text = std::fs::read_to_string(&month).unwrap_or_default();
    assert!(text.ends_with("all of two's again"), "{text}");
    let mode = std::fs::metadata(&month).map(|m| m.mode() & 0o777);
    assert_eq!(mode.ok(), Some(0o600));
    // With no directory in the list each keeps its own.
    assert_eq!(one.write(&due("beta", "b")), Ok(()));
    assert!(s.0.join("own-One/beta/One.md").is_file());
    assert_eq!(two.others("beta"), Ok(vec![]));
}

#[test]
fn what_is_not_its_own_is_never_written_over() {
    let s = Shared::new("foreign");
    let one = s.files("100:7", "One");
    made(&s.0.join("shared")).unwrap_or_else(|e| panic!("{e}"));
    let at = s.0.join("shared/One.md");
    let elsewhere = s.0.join("elsewhere");
    let says = |text: &str| std::fs::write(&at, text).unwrap_or_else(|e| panic!("{e}"));
    says("a person's notes");
    let done = one.write(&due("alpha", "one's"));
    assert!(done.is_err_and(|e| e.contains("not this conversation's")));
    assert_eq!(
        std::fs::read_to_string(&at).ok().as_deref(),
        Some("a person's notes")
    );
    // Another conversation of the same title.
    assert!(std::fs::remove_file(&at).is_ok());
    assert_eq!(s.files("100:9", "One").put(&at, "nine's"), Ok(()));
    assert!(one.write(&due("alpha", "one's")).is_err());
    // A link is not followed.
    assert!(std::fs::remove_file(&at).is_ok());
    assert!(std::fs::write(&elsewhere, format!("{}\n", one.mark())).is_ok());
    assert!(std::os::unix::fs::symlink(&elsewhere, &at).is_ok());
    assert!(one.write(&due("alpha", "one's")).is_err());
    // Nor is the project's repository written through one.
    let inside = s.0.join("source/notes");
    assert!(std::fs::create_dir_all(&inside).is_ok());
    let link = s.0.join("link");
    assert!(std::os::unix::fs::symlink(&inside, &link).is_ok());
    s.list(&link);
    let done = one.write(&due("alpha", "one's"));
    assert!(done.is_err_and(|e| e.contains("inside the project's source")));
    s.list(&inside);
    let done = one.write(&due("alpha", "one's"));
    assert!(done.is_err_and(|e| e.contains("inside its source")));
}

#[test]
fn a_setting_that_cannot_work_refuses_the_start() {
    let config = |settings: Value| -> Result<(), String> {
        let mut all = json!({
            "dir": "/tmp/x", "adapter": {"program": "a", "profile": "p"},
            "conversation": {"id": "100:7", "name": "One", "harness": "h"},
            "flag_store": "/tmp/f", "telegram": "http://127.0.0.1:1/bot", "status": "127.0.0.1:0",
            "ready_file": "/tmp/r", "human": "100", "being": "b", "embodiment": "e"
        });
        if let (Some(all), Value::Object(more)) = (all.as_object_mut(), settings) {
            all.extend(more);
        }
        let config: Config = serde_json::from_value(all).map_err(|e| e.to_string())?;
        check(&config)?;
        assert!(
            crate::core_config(&config)
                .project_conversations
                .is_none_or(|n| n == 3)
        );
        Ok(())
    };
    assert_eq!(config(json!({})), Ok(()));
    let (on, list) = (json!({}), "/tmp/p");
    assert!(config(json!({"project_conversations": on})).is_err());
    let good = json!({"project_conversations": on, "projects_registry": list});
    assert_eq!(config(good), Ok(()));
    for bad in [
        json!({"parallel": 0}),
        json!({"parallel": 9}),
        json!({"other": 1}),
    ] {
        let both = json!({"project_conversations": bad, "projects_registry": list});
        assert!(config(both).is_err());
    }
}
