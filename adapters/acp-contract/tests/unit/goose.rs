use std::os::unix::fs::PermissionsExt as _;

use super::*;

const KEY: &str = "sk-fixture-0123456789";

fn key_file(dir: &Path, content: &str, mode: u32) -> String {
    let path = dir.join(format!("key-{mode:o}-{}", content.len()));
    std::fs::write(&path, content).expect("key");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("mode");
    path.display().to_string()
}

fn args(options: &[(&str, &str)]) -> Args {
    Args {
        options: options
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect(),
        ..Args::default()
    }
}

#[test]
fn goose_has_one_account_or_does_not_start() {
    let dir = tempfile::tempdir().expect("dir");
    let key = key_file(dir.path(), &format!("{KEY}\n"), 0o600);
    let paid = [
        ("provider", "deepseek"),
        ("host", DEEPSEEK),
        ("model", "deepseek-flash"),
        ("key-file", key.as_str()),
        ("pay-per-use", "allowed"),
    ];
    let with = |name: &str, value: &str| {
        let mut options = paid.to_vec();
        options.push((name, value));
        check(&args(&options))
    };
    assert_eq!(check(&args(&paid)), Ok(()));
    for missing in 0..paid.len() {
        let mut options = paid.to_vec();
        options.remove(missing);
        let refused = check(&args(&options)).expect_err(paid[missing].0);
        assert!(!refused.contains(KEY), "{refused}");
    }
    let open = key_file(dir.path(), KEY, 0o644);
    let empty = key_file(dir.path(), "\n", 0o600);
    let two = key_file(dir.path(), "one two", 0o600);
    for (name, value) in [
        ("provider", "openai"),
        ("provider", "local"),
        ("host", "https://api.deepseek.com/"),
        ("host", "https://api.deepseek.com.example.org"),
        ("host", "http://127.0.0.1:8080"),
        ("pay-per-use", "refused"),
        ("pay-per-use", "true"),
        ("key-file", "/nowhere/key"),
        ("key-file", open.as_str()),
        ("key-file", empty.as_str()),
        ("key-file", two.as_str()),
    ] {
        assert!(with(name, value).is_err(), "{name}={value}");
    }
    let local = |host: &str| {
        let options = [
            ("provider", "local"),
            ("host", host),
            ("model", "m"),
            ("key-file", key.as_str()),
        ];
        check(&args(&options)).is_ok()
    };
    assert!(local("http://127.0.0.1:8080"));
    for elsewhere in [
        "http://127.0.0.1",
        "http://127.0.0.1:0",
        "http://127.0.0.1:+80",
        "http://127.0.0.1:80@example.org",
        "http://127.0.0.1:80/v1",
        "http://localhost:80",
        "https://api.openai.com",
    ] {
        assert!(!local(elsewhere), "{elsewhere}");
    }
}

#[test]
fn the_environment_chooses_no_account() {
    let dir = tempfile::tempdir().expect("dir");
    let key = key_file(dir.path(), KEY, 0o600);
    let mut a = args(&[
        ("provider", "local"),
        ("host", "http://127.0.0.1:80"),
        ("model", "m"),
        ("key-file", key.as_str()),
    ]);
    a.env = vec![("HOME".into(), "/home/owner".into())];
    assert_eq!(check(&a), Ok(()));
    for name in ["OPENAI_API_KEY", "GOOSE_PROVIDER", "HTTPS_PROXY"] {
        let mut a = a.clone();
        a.env.push((name.into(), KEY.into()));
        let refused = check(&a).expect_err(name);
        assert!(
            refused.contains(name) && !refused.contains(KEY),
            "{refused}"
        );
    }
}

#[test]
fn goose_starts_only_where_it_obeys_nothing_else() {
    let dir = tempfile::tempdir().expect("dir");
    let (machine, workspace) = (dir.path().join("config.yaml"), dir.path().join("ws"));
    let plugins = workspace.join(".agents/plugins");
    std::fs::create_dir_all(&plugins).expect("plugins");
    assert_eq!(foreign(&machine, &workspace), None);
    std::fs::create_dir(plugins.join("hooks")).expect("plugin");
    assert_eq!(foreign(&machine, &workspace), Some(plugins));
    std::fs::write(&machine, "").expect("config");
    assert_eq!(foreign(&machine, &workspace), Some(machine));
}

#[test]
fn its_configuration_is_gone_at_each_start_and_its_sessions_are_not() {
    let dir = tempfile::tempdir().expect("dir");
    let root = home(dir.path()).expect("home");
    for path in ["config/config.yaml", ".agents/plugins/p", "data/sessions/s"] {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        std::fs::write(path, "x").expect("file");
    }
    home(dir.path()).expect("home again");
    assert!(!root.join("config").exists() && !root.join(".agents").exists());
    assert!(root.join("data/sessions/s").exists());
    let mode = std::fs::metadata(&root).expect("root").permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
}

#[test]
fn only_goose_itself_writes_a_fault() {
    let chunk = |meta: Value| {
        json!({ "sessionUpdate": "agent_message_chunk", "_meta": { "goose": meta },
                "content": { "type": "text", "text": format!("{FAULT}Server error: no") } })
    };
    assert_eq!(
        fault(&chunk(json!({}))).as_deref(),
        Some("Server error: no")
    );
    assert_eq!(fault(&chunk(json!({ "inference": {} }))), None);
}

#[test]
fn a_refusal_is_sent_again_only_where_nothing_was_done() {
    let by = Provider {
        host: String::new(),
        model: String::new(),
        key: KEY.into(),
    };
    let failed = json!({ "code": -32603, "message": "x", "data": { "reason": "turn_failed" } });
    let told = |text: &str, worked| refusal(&failed, Some(text), worked, &by);
    assert_eq!(told("Rate limit exceeded: slow down", false), End::Busy);
    assert_eq!(told("Server error: 503", false), End::Busy);
    assert_eq!(told("Authentication error: 401", false), End::Unavailable);
    assert_eq!(
        told(&format!("Server error: {KEY}"), true),
        End::Failed("session/prompt: Server error: [redacted]".into())
    );
    let credits = json!({ "message": "x", "data": { "reason": "credits_exhausted" } });
    for worked in [false, true] {
        let reset = None;
        assert_eq!(
            refusal(&credits, None, worked, &by),
            End::Quota { reset, worked }
        );
    }
    // Words about credits are not that refusal.
    assert_eq!(told("no credits, quota exceeded", false), End::Unavailable);
}

#[test]
fn a_steer_joined_only_when_the_run_took_it() {
    let mut steers = Steers::default();
    let mut out = Vec::new();
    let run = |id: Value| json!({ "sessionUpdate": "session_info_update", "_meta": { "goose": { "activeRunId": id } } });
    let taken = |id: &str| json!({ "sessionUpdate": "user_message_chunk", "messageId": id, "_meta": { "goose": { "steer": true } } });
    let queued = |id: &str, run: &str| json!({ "result": { "messageId": id, "runId": run } });
    let acks = |out: &mut Vec<Native>| -> Vec<(String, bool)> {
        out.drain(..)
            .map(|n| match n {
                Native::SteerAck { attempt, answer } => {
                    (attempt.0, matches!(answer, SteerAnswer::Joined))
                }
                other => panic!("{other:?}"),
            })
            .collect()
    };
    assert!(steers.update(&run(json!("r1")), &mut out));
    for name in ["a", "b", "c"] {
        if name == "b" {
            // Taken before the answer is here.
            assert!(steers.update(&taken("m-b"), &mut out));
        }
        steers.answered(
            AttemptId::new(name),
            &queued(&format!("m-{name}"), "r1"),
            &mut out,
        );
    }
    assert_eq!(acks(&mut out), [("b".to_string(), true)]);
    assert!(steers.update(&taken("m-a"), &mut out));
    steers.over(&mut out);
    assert_eq!(
        acks(&mut out),
        [("a".to_string(), true), ("c".to_string(), false)]
    );
    // An answer that comes after the end, and a refusal.
    steers.answered(AttemptId::new("d"), &queued("m-d", "r1"), &mut out);
    steers.answered(AttemptId::new("e"), &json!({ "error": {} }), &mut out);
    assert_eq!(
        acks(&mut out),
        [("d".to_string(), false), ("e".to_string(), false)]
    );
    assert!(!steers.update(&json!({ "sessionUpdate": "user_message_chunk" }), &mut out));
}
