use std::os::unix::fs::PermissionsExt as _;

use daimon_core::ids::Timestamp;

use super::*;

struct Topic(tempfile::TempDir);

impl Topic {
    fn new(seed: bool) -> Self {
        let topic = Self(tempfile::tempdir().unwrap());
        std::fs::create_dir(topic.at("entry")).unwrap();
        std::fs::write(topic.at("duties.md"), "Look after this.").unwrap();
        mode(&topic.at("duties.md"), 0o600);
        let mut config = json!({
            "dir": topic.at("entry"), "flag_store": topic.at("flag"), "telegram": "t",
            "status": "127.0.0.1:0", "ready_file": topic.at("ready"), "human": "1",
            "being": "b", "embodiment": "e",
            "adapter": { "program": "/bin/true", "profile": "p" },
            "conversation": { "id": "1:2", "name": "n", "harness": "h" },
        });
        if seed {
            config["conversation"]["seed_file"] = json!(topic.at("none"));
        }
        std::fs::write(topic.at("entry.json"), config.to_string()).unwrap();
        let mut flag = FlagStore::open(&topic.at("flag")).unwrap();
        let key = ConversationKey::new("1:2");
        flag.assign(&key, Engine::New, 1).unwrap();
        topic
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn check(&self) -> Vec<String> {
        check(&self.at("entry.json"), None)
    }
}

fn mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// The seed is needed only until the first session. What the check did to
/// find out is on copies.
#[test]
fn a_missing_seed_is_a_problem_only_before_the_first_session() {
    let topic = Topic::new(true);
    let problems = topic.check();
    assert!(
        problems.len() == 1 && problems[0].contains("seed"),
        "{problems:?}"
    );
    assert!(!topic.at("entry/core.sqlite").exists());
    let config = load(&topic.at("entry.json"), None).unwrap();
    let store = Store::open(&config.dir.join("core.sqlite")).unwrap();
    let core = crate::core_config(&config);
    let mut core = daimon_core::Core::open(store, core, Timestamp::now()).unwrap();
    crate::prepare(&mut core, &config, None).unwrap();
    drop(core);
    assert_eq!(topic.check(), Vec::<String>::new());
}

/// The start opens its stores through a link: so does the check.
#[test]
fn a_store_named_by_a_link_is_no_problem() {
    let topic = Topic::new(false);
    std::fs::rename(topic.at("flag"), topic.at("elsewhere")).unwrap();
    std::os::unix::fs::symlink(topic.at("elsewhere"), topic.at("flag")).unwrap();
    assert_eq!(topic.check(), Vec::<String>::new());
}

/// The files a start writes are looked at as it writes them.
#[test]
fn a_file_that_the_start_cannot_write_is_a_problem() {
    let topic = Topic::new(false);
    assert_eq!(topic.check(), Vec::<String>::new());
    assert!(!topic.at("ready").exists(), "nothing was written");
    std::fs::write(topic.at("ready"), "{}").unwrap();
    assert_eq!(topic.check(), Vec::<String>::new());
    assert_eq!(std::fs::read(topic.at("ready")).unwrap(), b"{}");
    mode(&topic.at("ready"), 0o400);
    let problems = topic.check();
    assert!(
        problems.len() == 1 && problems[0].contains("ready"),
        "{problems:?}"
    );
}
