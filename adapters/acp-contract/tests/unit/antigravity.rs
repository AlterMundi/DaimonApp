use daimon_adapter_kit::Transport;
use daimon_core::ids::{AttemptId, OriginalId};
use daimon_core::model::InputKind;

use super::*;

const SOON: &str = "2999-01-02T03:04:05Z";
const LATER: &str = "2999-02-02T03:04:05Z";
const PAST: &str = "2020-01-02T03:04:05Z";

fn args(options: &[(&str, &Path)], env: &[(&str, &Path)], native: &[&str]) -> Args {
    let pairs = |of: &[(&str, &Path)]| {
        of.iter()
            .map(|(k, v)| ((*k).to_string(), v.display().to_string()))
            .collect()
    };
    Args {
        options: pairs(options),
        env: pairs(env),
        native_args: native.iter().map(|a| (*a).to_string()).collect(),
        ..Args::default()
    }
}

#[test]
fn only_the_exact_refusal_is_a_quota_and_only_an_idle_agent_a_proven_one() {
    let a = Args::default();
    let error = |m: &str| json!({ "code": -32000, "message": m });
    let refused = format!("{QUOTA_REFUSAL} It resets at {SOON}.");
    assert_eq!(
        refusal(&error(&refused), false, &a, "", false),
        End::Quota {
            reset: future(SOON),
            worked: false
        }
    );
    assert_eq!(
        refusal(&error(QUOTA_REFUSAL), true, &a, "", false),
        End::Quota {
            reset: None,
            worked: true
        }
    );
    let quoted = format!("The log says: {QUOTA_REFUSAL}");
    let followed = format!("{QUOTA_REFUSAL} was the answer of the tool");
    let more = format!("{QUOTA_REFUSAL} Quota resets at {SOON}. Error reading the result.");
    let after = format!("{QUOTA_REFUSAL} It resets at {SOON}. Error reading the result.");
    let vague = format!("{QUOTA_REFUSAL} It resets at an unknown time. Last tool completed.");
    for unproven in [
        quoted.as_str(),
        followed.as_str(),
        more.as_str(),
        after.as_str(),
        vague.as_str(),
        "Rate limit reached (429)",
        "quota exceeded",
        "Internal error",
    ] {
        assert!(
            matches!(
                refusal(&error(unproven), false, &a, "", false),
                End::Failed(_)
            ),
            "{unproven}"
        );
    }
    let long = format!("{QUOTA_REFUSAL}{}", "x".repeat(MAX_QUOTA_MESSAGE));
    assert!(matches!(
        refusal(&error(&long), false, &a, "", false),
        End::Failed(_)
    ));
    let busy = json!({ "code": 529, "message": "Server overloaded" });
    assert_eq!(refusal(&busy, false, &a, "", false), End::Busy);
    for (error, worked) in [(busy, true), (error("Server overloaded (529)"), false)] {
        assert!(matches!(
            refusal(&error, worked, &a, "", false),
            End::Failed(_)
        ));
    }
}

#[test]
fn an_asker_is_one_author_in_one_place() {
    let of = |inputs: &[(&str, Option<&str>)]| {
        let inputs = inputs.iter().map(|(author, place)| TurnInput {
            original: OriginalId::new("o"),
            attempt: AttemptId::new("a"),
            author: (*author).into(),
            place: place.map(Into::into),
            surface: None,
            client: None,
            speaker: None,
            forwarded: None,
            quoted: None,
            kind: InputKind::Text,
            text: String::new(),
            attachments: Vec::new(),
        });
        Asker::of(&inputs.collect::<Vec<_>>())
    };
    let by = |author: &str| {
        Some(Asker {
            author: author.into(),
            place: "room".into(),
        })
    };
    let (room, private) = (Some("room"), Some("private"));
    let ana = by("human:1");
    assert_eq!(of(&[("human:1", room)]), ana);
    assert_eq!(of(&[("human:1", room), ("human:1", room)]), ana);
    assert_eq!(of(&[("module:alert", room), ("human:1", room)]), None);
    assert_ne!(of(&[("human:1", private)]), ana);
    for other in [
        "core",
        "module:alert",
        "module:session_request o-1 from Other",
    ] {
        assert_eq!(of(&[(other, room)]), by(other));
    }
    assert_eq!(of(&[("human:1", room), ("human:2", room)]), None);
    assert_eq!(of(&[("human:1", room), ("human:1", private)]), None);
    assert_eq!(of(&[("human:1", None)]), None);
    assert_eq!(of(&[]), None);
}

#[test]
fn only_a_daemon_outlives_its_prompt() {
    let call = |name: &str, raw: Value| is_daemon(&json!({ "name": name, "rawInput": raw }));
    for name in ["run_command", "schedule"] {
        assert_eq!(call(name, json!({ "IsDaemon": true })), Some(true));
        assert_eq!(call(name, json!({ "IsDaemon": false })), Some(false));
        assert_eq!(call(name, json!({ "CommandLine": "make" })), Some(false));
        for untold in [Value::Null, json!({})] {
            assert_eq!(call(name, untold), Some(true), "{name}");
        }
        let update = json!({ "sessionUpdate": "tool_call_update", "name": name });
        assert_eq!(is_daemon(&update), None, "{name}");
    }
    assert_eq!(call("invoke_subagent", Value::Null), Some(false));
    assert_eq!(is_daemon(&json!({})), Some(true));
}

#[test]
fn an_agent_that_does_not_wait_for_its_work_is_not_used() {
    for (version, taken) in [
        ("1.5.15", true),
        ("1.5.32", true),
        ("1.10.0", true),
        ("2.0.0", true),
        ("1.5.14", false),
        ("1.4.99", false),
        ("", false),
        ("new", false),
    ] {
        let init = json!({ "agentInfo": { "version": version } });
        assert_eq!(supported(&init).is_ok(), taken, "{version}");
    }
}

#[test]
fn a_utc_time_is_read_exactly_or_not_at_all() {
    for (time, at) in [
        ("1970-01-01T00:00:00Z", Some(0)),
        ("2024-02-29T23:59:59Z", Some(1_709_251_199_000)),
        ("2027-01-08T16:52:59Z", Some(1_799_427_179_000)),
        ("2000-03-01T00:00:00Z", Some(951_868_800_000)),
        ("2100-12-31T12:00:00Z", Some(4_133_937_600_000)),
        ("2027-01-08T16:52:59.123456Z", Some(1_799_427_179_000)),
        ("2023-02-29T00:00:00Z", None),
        ("2100-02-29T00:00:00Z", None),
        ("2027-13-01T00:00:00Z", None),
        ("2027-01-01T24:00:00Z", None),
        ("2027-1-01T00:00:00Z", None),
        ("2027-01-01T00:00:00.Z", None),
        ("2027-01-01T00:00:00+00:00", None),
        ("2027-01-01", None),
    ] {
        assert_eq!(utc(time), at, "{time}");
    }
}

#[test]
fn a_refusal_gives_its_reset_only_when_it_names_one_time_to_come() {
    assert_eq!(instant(&format!("back at {SOON}.")), future(SOON));
    assert!(future(SOON).is_some());
    for unclear in [
        format!("{SOON} or {LATER}"),
        format!("since {PAST}"),
        "back at 2999-13-02T03:04:05Z".to_string(),
        "back at 2999-01-02T03:04:05+02:00".to_string(),
        "soon".to_string(),
    ] {
        assert_eq!(instant(&unclear), None, "{unclear}");
    }
}

#[test]
fn the_reset_is_the_latest_of_the_empty_buckets_of_the_models_group() {
    let bucket = |left: f64, at: &str| json!({ "remaining_fraction": left, "reset_time": at });
    let usage = |groups: Value| json!({ "status": "SUCCESS", "command": { "name": "usage", "data": { "groups": groups } } });
    let gemini = |buckets: Value| json!({ "description": "Models within this group: Gemini 4 Neon, Gemini 4 Carbon", "buckets": buckets });
    let other = json!({ "description": "Models within this group: Other 1", "buckets": [bucket(0.0, LATER)] });
    let of = |groups: Value| reset_of(&usage(groups), "gemini-4-neon");

    let both = gemini(json!([
        bucket(0.0, SOON),
        bucket(0.0, LATER),
        bucket(0.5, PAST)
    ]));
    assert_eq!(of(json!([both, other])), future(LATER));
    assert_eq!(
        of(json!([gemini(json!([
            bucket(0.0, SOON),
            bucket(0.5, LATER)
        ]))])),
        future(SOON)
    );
    for unclear in [
        json!([gemini(json!([bucket(0.5, SOON)]))]),
        json!([gemini(json!([bucket(0.0, SOON), bucket(0.0, PAST)]))]),
        json!([gemini(
            json!([bucket(0.0, SOON), { "remaining_fraction": 0 }])
        )]),
        json!([
            gemini(json!([bucket(0.0, SOON)])),
            gemini(json!([bucket(0.0, SOON)]))
        ]),
        json!([other]),
    ] {
        assert_eq!(of(unclear.clone()), None, "{unclear}");
    }
    let mut failed = usage(json!([both]));
    failed["status"] = json!("ERROR");
    assert_eq!(reset_of(&failed, "gemini-4-neon"), None);
}

#[test]
fn an_account_with_an_empty_or_disabled_bucket_has_no_quota() {
    let of = |buckets: Value| {
        let group = json!({ "description": "Models: Gemini 4 Neon", "buckets": buckets });
        let usage = json!({ "status": "SUCCESS", "command": { "name": "usage", "data": { "groups": [group] } } });
        quota_of(&usage, "gemini-4-neon")
    };
    let some = json!({ "remaining_fraction": 0.5, "reset_time": SOON });
    let none = json!({ "remaining_fraction": 0, "reset_time": LATER });
    let off = json!({ "disabled": true, "remaining_fraction": 0.7 });
    let quota = |left, reset| Some(Quota { left, reset });
    assert_eq!(of(json!([some])), quota(true, None));
    assert_eq!(of(json!([some, none, off])), quota(false, future(LATER)));
    assert_eq!(of(json!([some, off])), quota(false, None));
    assert_eq!(of(json!([])), None);
    assert_eq!(of(json!([{ "reset_time": SOON }])), None);
}

#[test]
fn only_with_accounts_a_429_is_a_refusal() {
    let a = Args::default();
    for error in [
        json!({ "code": 429, "message": "Too many requests" }),
        json!({ "message": "x", "data": { "status": 429 } }),
    ] {
        assert!(matches!(
            refusal(&error, false, &a, "", true),
            End::Quota { worked: false, .. }
        ));
        assert!(matches!(
            refusal(&error, true, &a, "", true),
            End::Quota { worked: true, .. }
        ));
        assert!(matches!(
            refusal(&error, false, &a, "", false),
            End::Failed(_)
        ));
    }
}

#[test]
fn a_tool_of_a_server_outside_the_list_is_not_allowed_in_any_shape() {
    let server = |name: &str, tools: &[&str]| Server {
        name: name.into(),
        transport: Transport::Http { url: String::new() },
        tools: tools.iter().map(|t| (*t).to_string()).collect(),
    };
    let list = [server("daimon", &[]), server("good", &["digest"])];
    let lazy = |server: &str, tool: &str| json!({ "name": "call_mcp_tool", "rawInput": { "ServerName": server, "ToolName": tool, "Arguments": {} } });
    for yes in [
        lazy("daimon", "goal_set"),
        lazy("good", "digest"),
        json!({ "name": "call_mcp_tool", "rawInput": { "ServerName": "daimon", "ToolName": "goal_get" } }),
        json!({ "name": "mcp_daimon_goal_set" }),
        json!({ "name": "mcp_good_digest" }),
        json!({ "name": "run_command" }),
    ] {
        assert!(allowed(&yes, &list), "{yes}");
    }
    for no in [
        lazy("other", "digest"),
        lazy("good", "other"),
        json!({ "name": "mcp_other_digest" }),
        json!({ "name": "mcp_good_other" }),
        json!({ "name": "mcp_gooddigest" }),
        json!({ "name": "call_mcp_tool" }),
        json!({ "name": "call_mcp_tool", "rawInput": { "ServerName": "good" } }),
        json!({ "name": "call_mcp_tool", "rawInput": { "ServerName": "good", "ToolName": "digest", "Arguments": [] } }),
        json!({}),
    ] {
        assert!(!allowed(&no, &list), "{no}");
    }
    // One name, two readings: `team` with `b_other`, or `team_b` with `other`.
    for list in [
        [server("team", &[]), server("team_b", &["digest"])],
        [server("team_b", &["digest"]), server("team", &[])],
    ] {
        assert!(!allowed(&json!({ "name": "mcp_team_b_other" }), &list));
        assert!(allowed(&json!({ "name": "mcp_team_b_digest" }), &list));
        assert!(allowed(&json!({ "name": "mcp_team_x" }), &list));
    }
}

#[test]
fn servers_of_the_agents_own_are_found_where_it_looks_for_them() {
    let dir = tempfile::tempdir().expect("dir");
    let home = dir.path().join("home");
    let workspace = dir.path().join("repo/sub");
    let plain = args(&[], &[("HOME", &home)], &["acp"]);
    let none = |_: &str| false;
    let put = |path: &str, text: &str| {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        std::fs::write(&path, text).expect("file");
        path
    };
    std::fs::create_dir_all(&workspace).expect("dir");
    std::fs::create_dir_all(home.join(".gemini/config/plugins")).expect("dir");
    put(
        "home/.gemini/config/mcp_config.json",
        r#"{"mcpServers":{"off":{"disabled":true}}}"#,
    );
    assert_eq!(
        own_servers(&plain, &workspace, &none),
        Ok(Vec::new()),
        "empty places start nothing"
    );
    // As agy writes it with no servers: empty, or only blank.
    for blank in ["", "\n  \n"] {
        put("home/.gemini/config/mcp_config.json", blank);
        assert_eq!(
            own_servers(&plain, &workspace, &none),
            Ok(Vec::new()),
            "an empty mcp_config.json starts nothing: {blank:?}"
        );
    }
    put(
        "home/.gemini/config/mcp_config.json",
        r#"{"mcpServers":{"off":{"disabled":true}}}"#,
    );

    for (path, text) in [
        (
            "home/.gemini/config/mcp_config.json",
            r#"{"mcpServers":{"a":{}}}"#,
        ),
        (
            "home/.gemini/config/mcp_config.json",
            r#"{"other":{"a":{}}}"#,
        ),
        ("home/.gemini/config/plugins/p/plugin.json", "{}"),
        ("repo/.agents/mcp_config.json", "// not plain JSON"),
        ("repo/sub/_agents/plugins/p/plugin.json", "{}"),
    ] {
        let made = put(path, text);
        let found = own_servers(&plain, &workspace, &none).expect_err(path);
        assert!(made.starts_with(&found), "{path}: {}", found.display());
        std::fs::remove_file(&made).expect("file");
        if path.ends_with("plugin.json") {
            std::fs::remove_dir(made.parent().expect("parent")).expect("dir");
        }
    }

    // Servers the owner selected for it may be its own (#1753: daimon_drive in HOME).
    put(
        "home/.gemini/config/mcp_config.json",
        r#"{"mcpServers":{"daimon_drive":{"command":"python3"},"off":{"disabled":true}}}"#,
    );
    put(
        "repo/.agents/mcp_config.json",
        r#"{"mcpServers":{"daimon_drive":{}}}"#,
    );
    let drive = |name: &str| name == "daimon_drive";
    assert_eq!(
        own_servers(&plain, &workspace, &drive),
        Ok(vec!["daimon_drive".to_string()])
    );
    let made = put(
        "repo/.agents/mcp_config.json",
        r#"{"mcpServers":{"daimon_drive":{},"mine":{}}}"#,
    );
    assert_eq!(own_servers(&plain, &workspace, &drive), Err(made.clone()));
    std::fs::remove_file(&made).expect("file");

    let empty = dir.path().join("empty");
    let isolated = ["acp", "--gemini-dir", &empty.display().to_string()].map(str::to_string);
    let isolated = args(
        &[],
        &[("HOME", &home)],
        &isolated.each_ref().map(String::as_str),
    );
    assert_eq!(own_servers(&isolated, &workspace, &none), Ok(Vec::new()));
}

#[test]
fn an_image_is_read_by_its_digest_and_checked() {
    let dir = tempfile::tempdir().expect("dir");
    let a = args(&[("attachments", dir.path())], &[], &[]);
    let put = |bytes: &[u8]| {
        let hex = format!("{:x}", Sha256::digest(bytes));
        std::fs::write(dir.path().join(&hex), bytes).expect("file");
        hex
    };
    let attachment = |media_type: &str, hex: &str| Attachment {
        name: "p".into(),
        media_type: media_type.into(),
        bytes: 1,
        digest: format!("sha256:{hex}"),
        kept_at: None,
    };
    let picture = attachment("image/png", &put(b"pixels"));
    let voice = attachment("audio/ogg", "0");
    assert_eq!(
        images(&a, [&picture, &voice].into_iter()),
        Ok(vec![
            json!({ "type": "image", "mimeType": "image/png", "data": "cGl4ZWxz" })
        ])
    );
    assert_eq!(
        images(&Args::default(), [&voice].into_iter()),
        Ok(Vec::new())
    );

    let refused = |of: &[&Attachment], why: &str| {
        let e = images(&a, of.iter().copied()).expect_err(why);
        assert!(e.contains(why), "{e}");
    };
    refused(
        &[&attachment("image/png", &"0".repeat(64))],
        "not in the directory",
    );
    refused(&[&attachment("image/png", "../secret")], "not a SHA-256");
    refused(&[&picture; MAX_IMAGES + 1], "over 8 images");
    let half = vec![0; 3 * 1024 * 1024];
    let big = attachment("image/jpeg", &put(&half));
    refused(&[&big, &big], "4 MiB");
    std::fs::write(dir.path().join(&picture.digest[7..]), b"changed").expect("file");
    refused(&[&picture], "does not have this digest");
    assert!(images(&Args::default(), [&picture].into_iter()).is_err());
}

#[test]
fn agy_keeps_its_default_customizations_unless_told_none() {
    let with = |value: &str| Args {
        options: vec![("customizations".into(), value.into())],
        ..Args::default()
    };
    assert_eq!(customizations(&Args::default()), Ok(Vec::new()));
    assert_eq!(customizations(&with("default")), Ok(Vec::new()));
    assert_eq!(
        customizations(&with("none")),
        Ok(vec!["--include-default-customizations=false".to_string()])
    );
    assert!(customizations(&with("off")).is_err());
}
