use std::os::unix::fs::PermissionsExt as _;

use super::*;

/// A release whose `work-scope` writes down what it was given.
fn release(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("commands-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let at = dir.join("scripts/topic");
    std::fs::create_dir_all(at.join("commands")).expect("its folders");
    for (file, text) in [
        ("commands/bash", "#!/bin/sh\n"),
        (
            "work-scope",
            "#!/bin/sh\necho \"$1 $WAY\" >\"${DAIMON_COMMANDS_REPORT#*=}\"\n",
        ),
    ] {
        let file = at.join(file);
        std::fs::write(&file, text).expect("its program");
        let run = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(&file, run).expect("it runs");
    }
    dir
}

type Way = fn(&WorkScope, &Args) -> Option<(String, String)>;
const WAY: Way = |scope, _| Some(("WAY".into(), scope.program.display().to_string()));

#[test]
fn a_harness_with_a_way_gets_it_and_a_group_is_tried() {
    let dir = release("way");
    let mut args = Args {
        harness: Some("claude".into()),
        state_dir: dir.clone(),
        env: vec![("WAY".into(), "another".into())],
        ..Args::default()
    };
    for _ in 0..2 {
        assert_eq!(
            apart(&mut args, WAY, Some(&dir)),
            None,
            "work-scope wrote it"
        );
    }
    let program = dir.join("scripts/topic/work-scope").display().to_string();
    let report = dir.join(REPORT);
    let given = [
        ("WAY".to_string(), program.clone()),
        (TOLD_IN.into(), format!("claude={}", report.display())),
    ];
    assert_eq!(args.env, given, "once, also when it opens again");
    let told = std::fs::read_to_string(report).expect("the report");
    assert_eq!(told, format!("--check {program}\n"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn what_cannot_be_is_said_and_changes_nothing() {
    let dir = release("none");
    let empty = dir.join("empty");
    let state = |way: Way, release| {
        let mut args = Args::default();
        let report = apart(&mut args, way, release).unwrap_or_default();
        assert!(args.env.is_empty());
        report["state"].as_str().unwrap_or_default().to_string()
    };
    assert_eq!(state(|_, _| None, Some(&dir)), "with_topic", "no way yet");
    assert_eq!(state(WAY, None), "with_topic", "not of a release");
    assert_eq!(state(WAY, Some(&empty)), "not_made", "a release without it");
    let _ = std::fs::remove_dir_all(dir);
}
