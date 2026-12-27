//! A Stop is confirmed only once everything the worker started is seen to have
//! ended. The limit on open files is the process's own, so this is one test
//! in a file of its own.

use std::fs::{File, Permissions};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use daimon_conformance::{AdapterSpec, Ctx, HUMAN, descriptor, sibling_executable};
use daimon_core::ids::{ConversationId, HarnessName, HumanId, Timestamp};
use daimon_core::model::Author;

/// A worker that has a tree below it once it gets a turn to hold: DEEP levels,
/// each with WIDE processes that only sleep and one that holds the next.
const WORKER: &str = r#"#!/bin/sh
dir=$(dirname "$0")
if [ "$1" = level ]; then
  for i in $(seq "$2"); do sh "$dir/sleeper" & done
  [ "$3" -gt 1 ] && "$0" level "$2" $(($3 - 1)) &
  exec sh "$dir/sleeper"
fi
while IFS= read -r line; do
  case $line in *fixture:hold*) "$0" level WIDE DEEP </dev/null >/dev/null 2>&1 & esac
  printf '%s\n' "$line"
done | ADAPTER "$@"
"#;

/// How many of them run.
fn sleepers(dir: &Path) -> usize {
    let name = format!("sh\0{}\0", dir.join("sleeper").display());
    let processes = std::fs::read_dir("/proc").expect("proc").flatten();
    processes
        .filter_map(|p| std::fs::read_to_string(p.path().join("cmdline")).ok())
        .filter(|line| *line == name)
        .count()
}

fn limit(files: &str) {
    let me = std::process::id().to_string();
    let set = Command::new("prlimit")
        .args(["--pid", &me, &format!("--nofile={files}:")])
        .status();
    assert!(set.is_ok_and(|s| s.success()));
}

/// Leaves this process no more than `free` files it may open.
fn pressed(free: usize) -> Vec<File> {
    let mut held = Vec::new();
    while let Ok(file) = File::open("/dev/null") {
        held.push(file);
    }
    held.truncate(held.len() - free);
    held
}

fn human() -> Author {
    Author::Human {
        id: HumanId::new(HUMAN),
    }
}

#[test]
fn a_tree_is_stopped_only_when_all_of_it_ended() {
    let adapter = sibling_executable("daimon-reference-adapter")
        .expect("build daimon-adapter-reference before this test");
    // Wide and deep, with room for two open files more and with none.
    for (wide, deep, free) in [(18, 1, 2), (1, 12, 2), (18, 1, 0), (1, 12, 0)] {
        let case = format!("{wide} wide, {deep} deep, {free} free");
        let dir = tempfile::tempdir().expect("dir");
        let program = dir.path().join("worker");
        let text = WORKER
            .replace("ADAPTER", &adapter.display().to_string())
            .replace("WIDE", &wide.to_string())
            .replace("DEEP", &deep.to_string());
        std::fs::write(&program, text).expect("script");
        std::fs::set_permissions(&program, Permissions::from_mode(0o755)).expect("mode");
        // A shell that waits is one process everywhere; `sleep` may not run by
        // another name (where one program is all the tools).
        let never = dir.path().join("never");
        let made = Command::new("mkfifo").arg(&never).status();
        assert!(made.is_ok_and(|s| s.success()));
        let sleeper = format!("read never < {}\n", never.display());
        std::fs::write(dir.path().join("sleeper"), sleeper).expect("sleeper");
        let spec = AdapterSpec {
            program,
            args: Vec::new(),
        };
        // No native interrupt: the core asks the host to end the worker.
        let caps = descriptor(&spec, "end-worker")
            .expect("descriptor")
            .capabilities;
        let mut x = Ctx::new(&spec, "end-worker", caps, |_| {}).expect("context");
        x.say("c1", "Long work [fixture:hold]").expect("say");
        x.wait("running", Duration::from_secs(10), |o| {
            o.turns.iter().any(|t| t.state == "running")
        })
        .expect("running");
        let all = (wide + 1) * deep;
        let began = Instant::now();
        loop {
            let there = sleepers(dir.path());
            if there >= all {
                break;
            }
            assert!(
                began.elapsed() < Duration::from_secs(60),
                "{case}: only {there} of the tree started"
            );
            x.idle(20).expect("idle");
        }
        let told = |x: &mut Ctx, what: &str| {
            let told = x.obs().deliveries;
            told.iter().filter(|d| d.text.starts_with(what)).count()
        };
        let starts = |x: &mut Ctx| x.host().starts.values().sum::<u32>();
        let began = starts(&mut x);
        limit("64");
        let mut held = pressed(free);
        let c1 = ConversationId::new("c1");
        x.core()
            .stop(Timestamp::now(), &c1, &human())
            .expect("stop");
        x.apply();
        let fresh = x.say("c1", "And this").expect("say");
        if free == 0 {
            x.idle(1_000).expect("idle");
            assert_eq!(told(&mut x, "Stopped"), 0, "{case}: not seen to have ended");
            assert_eq!(starts(&mut x), began, "{case}: replaced meanwhile");
            // Nothing is resumed meanwhile, and the human can see why.
            let refused = x.core().resume(Timestamp::now(), &c1);
            let why = refused.expect_err("resumed too early").to_string();
            assert!(why.contains("worker process "), "{case}: {why}");
            let other = HarnessName::new("another");
            let moved = x
                .core()
                .select_harness(Timestamp::now(), &c1, other, Some(human()), None);
            let why = moved.expect_err("moved too early").to_string();
            assert!(why.contains("worker process "), "{case}: {why}");
            let entry = x
                .core()
                .resume_or_tell(Timestamp::now(), &c1, human(), Timestamp::now());
            entry.expect("told");
            x.apply();
            x.wait("told", Duration::from_secs(10), |o| {
                let mut told = o.deliveries.iter();
                told.any(|d| d.text.starts_with("Not stopped yet"))
            })
            .expect("told");
            x.idle(500).expect("idle");
            for what in [
                "Not resumed: worker process ",
                "Not stopped yet: worker process ",
            ] {
                assert_eq!(told(&mut x, what), 1, "{case}: {what}");
            }
            let all_of_them = x.obs().conversations;
            let state = all_of_them.iter().find(|c| c.id == c1);
            let state = state.and_then(|c| c.stop_state.clone());
            assert_eq!(state.as_deref(), Some("stopping"), "{case}");
            assert_eq!(x.exposures(&fresh), 0, "{case}: served beside it");
        }
        if free == 0 {
            held.truncate(held.len() - 2);
            assert_eq!(sleepers(dir.path()), all, "{case}: a partial end");
        }
        for _ in 0..500 {
            if told(&mut x, "Stopped") > 0 {
                break;
            }
            x.idle(20).expect("idle");
        }
        let left = sleepers(dir.path());
        held.clear();
        limit("1024");
        assert_eq!((told(&mut x, "Stopped"), left), (1, 0), "{case}");
        assert_eq!(x.exposures(&fresh), 0, "{case}");
        x.core().resume(Timestamp::now(), &c1).expect("resume");
        x.apply();
        x.wait_outcome(&fresh, "settled").expect("served");
        assert_eq!(x.exposures(&fresh), 1, "{case}");
        assert_eq!(told(&mut x, "Stopped"), 1, "{case}");
    }
}
