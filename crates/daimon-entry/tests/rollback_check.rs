//! `daimon-entry rollback-check` as a release runs it: from the `bin` of a
//! directory, which is what `{release}` names in the files of a conversation.
#![allow(clippy::unwrap_used, reason = "a test")]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, PoisonError};

use serde_json::{Value, json};

/// A process that starts while a program is copied has it open for writing for
/// an instant, and nobody can run it then: one at a time.
static PROGRAMS: Mutex<()> = Mutex::new(());

struct Topic {
    dir: tempfile::TempDir,
    program: PathBuf,
}

impl Topic {
    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn write(&self, name: &str, value: &Value) -> PathBuf {
        let path = self.at(name);
        std::fs::write(&path, value.to_string()).unwrap();
        path
    }

    /// A Topic whose list names its binding as `named`.
    fn new(named: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("release/bin")).unwrap();
        std::fs::create_dir_all(dir.path().join("entry/core")).unwrap();
        let program = dir.path().join("release/bin/daimon-entry");
        let one = PROGRAMS.lock().unwrap_or_else(PoisonError::into_inner);
        std::fs::copy(env!("CARGO_BIN_EXE_daimon-entry"), &program).unwrap();
        drop(one);
        let topic = Self { dir, program };
        let list = topic.write(
            "list.json",
            &json!({ "servers": [{ "name": "dmk", "command": "/bin/true", "custody": {
                "kind": "dmk_recall", "binding": named, "being_ref": "b", "body_ref": "x" } }] }),
        );
        topic.write(
            "entry.json",
            &json!({
                "dir": topic.at("entry"),
                "adapter": { "program": "a", "profile": "p", "mcp_servers": list },
                "conversation": { "id": "100:8", "name": "n", "harness": "h" },
                "flag_store": topic.at("flag"), "telegram": "http://127.0.0.1:1/bot",
                "status": "127.0.0.1:0", "ready_file": topic.at("ready"),
                "human": "100", "being": "b", "embodiment": "e"
            }),
        );
        topic
    }

    fn binds(&self, at: &str, schema: &str) {
        let pools = json!([{ "name": "main" }]);
        self.write(
            at,
            &json!({ "schema": schema, "being_ref": "b", "body_ref": "x", "pools": pools }),
        );
    }

    fn asked(&self, reads: &str) -> Value {
        let entry = self.at("entry.json");
        let one = PROGRAMS.lock().unwrap_or_else(PoisonError::into_inner);
        let said = Command::new(&self.program)
            .args([Path::new("rollback-check"), &entry])
            .args(["--for", reads, "--look"])
            .output()
            .unwrap();
        drop(one);
        let answer: Value = serde_json::from_slice(&said.stdout).unwrap();
        assert_eq!(said.status.success(), answer["ok"] == true, "{answer}");
        answer
    }
}

const V3: &str = "hmk.deep-recall.binding/v1";
const V4: &str = "dmk.deep-recall.binding/v1";

#[test]
fn a_binding_is_looked_for_where_the_release_would_serve_it() {
    let topic = Topic::new("{release}/binding.json");
    let binding = topic.at("release/binding.json");
    // Not there: it serves no release.
    assert_eq!(topic.asked("3"), json!({ "ok": true, "blockers": [] }));
    topic.binds("release/binding.json", V4);
    let said = topic.asked("3");
    let why = said["blockers"][0].as_str().unwrap();
    assert!(why.contains("step3 --back"), "{said}");
    assert!(why.contains(binding.to_str().unwrap()), "{said}");
    topic.binds("release/binding.json", V3);
    assert_eq!(topic.asked("3"), json!({ "ok": true, "blockers": [] }));
    topic.binds("release/binding.json", "before.deep-recall.binding/v1");
    let said = topic.asked("3");
    let why = said["error"].as_str().unwrap();
    assert!(why.starts_with(binding.to_str().unwrap()), "{said}");
}

#[test]
fn a_release_that_serves_projects_is_not_asked_of_the_alerts() {
    let binding = tempfile::NamedTempFile::new().unwrap();
    let topic = Topic::new(binding.path().to_str().unwrap());
    // What waits to be told is not read.
    std::fs::write(topic.at("entry/alerts-later.json"), "{").unwrap();
    let schema = |schema| topic.binds(binding.path().to_str().unwrap(), schema);
    schema(V3);
    assert_eq!(topic.asked("3"), json!({ "ok": true, "blockers": [] }));
    let unseen = topic.asked("2");
    assert!(unseen["error"].is_string(), "{unseen}");
    // Whether something heard waits is of every release that does not know it.
    let log = topic.at("entry/core.sqlite-wal");
    std::fs::write(&log, "x").unwrap();
    for (reads, known) in [("5", false), ("6", true)] {
        let said = topic.asked(reads);
        assert_eq!(said["error"].is_null(), known, "{reads}: {said}");
    }
    std::fs::remove_file(log).unwrap();
    schema(V4);
    let said = topic.asked("3");
    assert!(
        said["blockers"][0]
            .as_str()
            .unwrap()
            .contains("step3 --back")
    );
}
