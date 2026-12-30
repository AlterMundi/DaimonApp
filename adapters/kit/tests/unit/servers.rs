use std::os::unix::fs::OpenOptionsExt as _;
use std::os::unix::net::UnixListener;

use super::*;

fn parse(servers: &Value) -> Result<Servers, String> {
    Servers::parse(json!({ "servers": servers }).to_string().as_bytes())
}

fn refused(server: &Value) -> String {
    parse(&json!([server])).expect_err("the list must be refused")
}

fn private(dir: &Path, name: &str, content: &str) -> PathBuf {
    use std::io::Write as _;
    let path = dir.join(name);
    std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .and_then(|mut f| f.write_all(content.as_bytes()))
        .expect("fixture");
    path
}

fn ready(list: &Servers, conversation: &str) -> Result<Option<Server>, String> {
    list.list[0].ready("/helper", None, &ConversationId::new(conversation), None)
}

/// The command line of a server with this custody, after `--mcp-exec`.
fn custody(custody: &Value) -> Result<Vec<String>, String> {
    let mut server = json!({ "name": "s", "custody": custody });
    if custody["kind"] != "matrix_chat" {
        server["command"] = json!("/bin/sh");
        server["args"] = json!(["tool"]);
    }
    let list = parse(&json!([server])).expect("valid list");
    match ready(&list, "100:8")?.expect("selected").transport {
        Transport::Stdio { args, .. } => Ok(args[1..].to_vec()),
        Transport::Http { .. } => Err("not a program".into()),
    }
}

#[test]
fn a_malformed_list_is_refused_naming_the_server() {
    for (server, reason) in [
        (json!({ "name": "a" }), "either command or url"),
        (
            json!({ "name": "a", "command": "/x", "url": "https://h" }),
            "either command or url",
        ),
        (json!({ "name": "a", "command": "relative" }), "absolute"),
        (json!({ "name": "a b", "command": "/x" }), "invalid name"),
        (json!({ "name": "a__b", "command": "/x" }), "invalid name"),
        (
            json!({ "name": "a", "command": "/x", "typo": 1 }),
            "unknown field",
        ),
        (
            json!({ "name": "a", "command": "/x", "tools": [] }),
            "tools",
        ),
        (
            json!({ "name": "a", "command": "/x", "harnesses": ["cdoex"] }),
            "unknown harness (known: claude",
        ),
        (
            json!({ "name": "a", "command": "/x", "env": { "T": {} } }),
            "missing field `file`",
        ),
        (
            json!({ "name": "a", "command": "/x", "custody": { "kind": "other" } }),
            "unknown variant",
        ),
        (
            json!({ "name": "a", "command": "/x", "custody": { "kind": "private_file", "path": "key" } }),
            "must be absolute",
        ),
        (
            json!({ "name": "a", "command": "/x", "args": ["--bind", "/other"],
                    "custody": { "kind": "dmk_recall", "binding": "/b", "being_ref": "b", "body_ref": "c" } }),
            "custody sets",
        ),
        (
            json!({ "name": "a", "command": "/x",
                    "custody": { "kind": "matrix_chat", "connection": "/c", "observation": "/o", "being_ref": "b",
                                 "embodiment_id": "e", "incarnation_id": "i" } }),
            "is the command",
        ),
        (
            json!({ "name": "a", "url": "http://example.org/mcp" }),
            "https",
        ),
        (
            json!({ "name": "a", "url": "http://127.0.0.1.example.org/" }),
            "https",
        ),
        (
            json!({ "name": "a", "url": "https://h/mcp", "tools": ["t"] }),
            "need a command",
        ),
    ] {
        let error = refused(&server);
        assert!(error.contains(reason), "{server}: {error}");
    }
    let twice = json!([{ "name": "a", "command": "/x" }, { "name": "A", "command": "/y" }]);
    assert!(parse(&twice).unwrap_err().contains("used twice"));
}

#[test]
fn the_controllers_name_is_refused() {
    for name in ["daimon", "Daimon"] {
        let error = refused(&json!({ "name": name, "command": "/x" }));
        assert!(error.contains("belongs to the controller"), "{error}");
    }
}

#[test]
fn a_value_written_in_place_of_its_reference_is_not_repeated() {
    let value = "hunter2, expected";
    for server in [
        json!({ "name": "a", "command": "/x", "env": { "T": value } }),
        json!({ "name": "a", "command": "/x", "env": value }),
        json!({ "name": "a", "command": "/x", "env": { "T": { "value": value } } }),
        json!({ "name": "a", "command": "/x", "env": { "T": { "file": value } } }),
        json!({ "name": "a", "url": format!("https://u:{value}@h/") }),
        json!({ "name": "a", "url": format!("https://h/?t={value}") }),
        json!({ "name": "a", "command": "/x", value: 1 }),
        json!({ "name": value, "command": "/x" }),
        json!({ "name": "a", "command": "/x", "harnesses": [value] }),
        json!({ "name": "a", "command": "/x", "custody": { "kind": value } }),
    ] {
        let error = refused(&server);
        assert!(!error.contains("hunter2"), "{error}");
    }
}

#[test]
fn secrets_stay_references_and_a_missing_one_leaves_the_server_out() {
    let dir = tempfile::tempdir().expect("dir");
    let ready = |file: &Path| {
        let list = parse(&json!([{ "name": "s", "command": "/bin/sh", "args": ["-c"],
                                   "env": { "T": { "file": file } }, "tools": ["read"] }]));
        ready(&list.expect("valid list"), "c").map(|s| s.expect("selected"))
    };
    let token = private(dir.path(), "token", "hunter2\n");
    let variable = format!("T={}", token.display());
    let expected = Transport::Stdio {
        command: "/helper".into(),
        args: [
            "--env-file",
            &variable,
            "--tool",
            "read",
            "--mcp-exec",
            "/bin/sh",
            "-c",
        ]
        .map(String::from)
        .to_vec(),
    };
    assert_eq!(ready(&token).expect("ready").transport, expected);
    let gone = ready(&dir.path().join("gone")).unwrap_err();
    assert!(gone.contains("env") && !gone.contains("gone"), "{gone}");
    let empty = private(dir.path(), "empty", "\n");
    assert!(ready(&empty).unwrap_err().contains("holds no value"));
}

#[test]
fn file_custody_checks_owner_mode_and_links() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().expect("dir");
    let path = private(dir.path(), "binding", "x");
    let check = |p: &Path| custody(&json!({ "kind": "private_file", "path": p }));
    let given = check(&path).expect("private");
    assert_eq!(given, ["/bin/sh", "tool", &path.display().to_string()]);
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&path, &link).expect("link");
    assert!(check(&link).is_err());
    let second = dir.path().join("second");
    std::fs::hard_link(&path, &second).expect("hard link");
    assert!(check(&path).unwrap_err().contains("not a private file"));
    std::fs::remove_file(&second).expect("remove");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).expect("mode");
    assert!(check(&path).unwrap_err().contains("not a private file"));

    let skills = dir.path().join("skills");
    std::fs::create_dir(&skills).expect("dir");
    let check = |mode| {
        std::fs::set_permissions(&skills, std::fs::Permissions::from_mode(mode)).expect("mode");
        custody(&json!({ "kind": "shared_skills", "directory": skills }))
    };
    assert!(check(0o755).is_ok());
    assert!(
        check(0o775)
            .unwrap_err()
            .contains("only this user can write")
    );
}

#[test]
fn memory_and_home_custody_check_the_binding() {
    let dir = tempfile::tempdir().expect("dir");
    let binding = private(
        dir.path(),
        "dmk",
        &json!({ "schema": "hmk.deep-recall.binding/v1", "being_ref": "b", "body_ref": "body-1",
                 "pools": [{ "name": "shared" }] })
        .to_string(),
    );
    let check = |body: &str| {
        custody(
            &json!({ "kind": "dmk_recall", "binding": binding, "being_ref": "b", "body_ref": body }),
        )
    };
    assert_eq!(
        check("body-1").expect("this body")[2..],
        ["--binding", &binding.display().to_string()]
    );
    assert!(
        check("body-2")
            .unwrap_err()
            .contains("selected being and body")
    );

    // DMK v4's name for the same binding, and no other.
    for (schema, taken) in [
        ("dmk.deep-recall.binding/v1", true),
        ("dmk.deep-recall.binding/v2", false),
    ] {
        let binding = private(
            dir.path(),
            schema.rsplit('/').next().expect("version"),
            &json!({ "schema": schema, "being_ref": "b", "body_ref": "body-1", "pools": [{ "name": "shared" }] })
                .to_string(),
        );
        let checked = custody(
            &json!({ "kind": "dmk_recall", "binding": binding, "being_ref": "b", "body_ref": "body-1" }),
        );
        assert_eq!(checked.is_ok(), taken, "{schema}");
    }

    let grant = |topic: &str, expires: i64| {
        private(
            dir.path(),
            &format!("{topic}.json"),
            &json!({ "schema": "daimon.home-topic-publisher/v1", "topic": "0123456789abcdef01234567",
                     "authorization": "hunter2", "expires": expires })
            .to_string(),
        )
    };
    // One with no end stands until it is revoked.
    private(
        dir.path(),
        "6.json",
        &json!({ "schema": "daimon.home-topic-publisher/v1", "topic": "0123456789abcdef01234567",
                 "authorization": "hunter2" })
        .to_string(),
    );
    let live = grant("8", 4_000_000_000).display().to_string();
    grant("7", 1);
    let home = json!({ "kind": "home_publisher", "chat_id": 100, "base": "https://h", "grants": dir.path() });
    let list = parse(&json!([{ "name": "s", "command": "/bin/sh", "custody": home }]));
    let list = list.expect("valid list");
    let own = ready(&list, "100:8").expect("current").expect("selected");
    let Transport::Stdio { args, .. } = own.transport else {
        panic!("not a program")
    };
    assert_eq!(args[2..], ["--base", "https://h", "--credential", &live]);
    assert!(ready(&list, "100:7").unwrap_err().contains("expired"));
    assert!(ready(&list, "100:6").expect("no end").is_some());
    assert!(ready(&list, "100:9").is_err(), "a topic with no grant");
    for other in ["200:8", "100:0", "100", "100:8:1", ""] {
        assert_eq!(ready(&list, other), Ok(None), "{other}");
    }
}

/// #1785: the Gateway's controller is given to the conversation's own topic
/// in its chat, with that topic written in; a list cannot name another.
#[test]
fn gateway_controller_custody_writes_in_the_own_conversation() {
    let dir = tempfile::tempdir().expect("dir");
    let config = private(dir.path(), "gateway.toml", "x = 1");
    let custody = json!({ "kind": "gateway_controller", "config": config, "chat_id": 100 });
    let list = parse(&json!([{ "name": "gateway", "command": "/bin/sh", "custody": custody }]));
    let list = list.expect("valid list");
    let own = ready(&list, "100:8").expect("current").expect("selected");
    let Transport::Stdio { args, .. } = own.transport else {
        panic!("not a program")
    };
    let config = config.display().to_string();
    assert_eq!(args[2..], ["--new-core-mcp", config.as_str(), "100:8"]);
    for other in ["200:8", "100:0", "100", ""] {
        assert_eq!(ready(&list, other), Ok(None), "{other}");
    }
    let named = json!([{ "name": "gateway", "command": "/bin/sh", "args": ["--new-core-mcp", "x"],
                        "custody": custody }]);
    assert!(parse(&named).is_err(), "args select what custody sets");
    let relative =
        json!({ "kind": "gateway_controller", "config": "gateway.toml", "chat_id": 100 });
    assert!(
        refused(&json!({ "name": "gateway", "command": "/bin/sh", "custody": relative }))
            .contains("absolute")
    );
    let missing =
        json!({ "kind": "gateway_controller", "config": dir.path().join("none"), "chat_id": 100 });
    let list = parse(&json!([{ "name": "gateway", "command": "/bin/sh", "custody": missing }]))
        .expect("valid list");
    assert!(ready(&list, "100:8").is_err());
}

#[test]
fn a_memory_binding_of_a_harness_body_serves_that_harness_only() {
    let dmk = |body: &str| -> Custody {
        serde_json::from_value(
            json!({ "kind": "dmk_recall", "binding": "/b", "being_ref": "b",
                                       "body_ref": body }),
        )
        .expect("custody")
    };
    assert_eq!(dmk("codex:itaca:compaii").serves("codex"), Ok(()));
    let other = dmk("antigravity:itaca:compaii")
        .serves("codex")
        .unwrap_err();
    assert!(other.contains("another harness"), "{other}");
    assert!(
        !other.contains("antigravity"),
        "a reason never repeats a value: {other}"
    );
    // A body that names no harness is the owner's label: any harness.
    for body in ["fixture:body:code", "qwen:itaca:compaii", "body-1"] {
        assert_eq!(dmk(body).serves("claude"), Ok(()), "{body}");
    }
    let file: Custody =
        serde_json::from_value(json!({ "kind": "private_file", "path": "/p" })).expect("custody");
    assert_eq!(file.serves("codex"), Ok(()));
}

#[test]
fn matrix_custody_binds_the_grant_to_this_body() {
    let dir = tempfile::tempdir().expect("dir");
    let socket = dir.path().join("matrix.sock");
    let _listener = UnixListener::bind(&socket).expect("socket");
    let server = json!({ "body_ref": "r", "embodiment_id": "e", "incarnation_id": "i", "principal_id": "p" });
    let client = |name: &str, methods: &Value| {
        private(
            dir.path(),
            name,
            &json!({ "schema": "dm.local.client-config/v3", "runtime_id": "rt", "expected_server": server,
                     "capability": { "schema": "dm.local.capability/v2", "status": "active", "methods": methods,
                                     "validity": { "mode": "until-revoked", "not_before_ms": 1 } } })
            .to_string(),
        )
    };
    let methods = json!([
        "messaging.send",
        "messaging.inbox",
        "messaging.reply",
        "messaging.delivery"
    ]);
    let observed = client("observed", &json!([]));
    let observation = private(
        dir.path(),
        "observation",
        &json!({ "source": { "being_ref": "b", "embodiment_id": "e" },
                 "observation": { "client_config": observed, "socket": socket } })
        .to_string(),
    );
    let connect = |name: &str, methods: &Value| {
        let binding = private(
            dir.path(),
            &format!("{name}-binding"),
            &json!({ "schema": "dm.agent-chat.binding/v1", "socket": socket,
                     "client_config": client(&format!("{name}-client"), methods) })
            .to_string(),
        );
        let command = [
            "/usr/bin/python3",
            "-I",
            "-m",
            "daimon_matrix.agent_chat",
            "--binding",
            &binding.display().to_string(),
        ]
        .map(String::from);
        let file = private(dir.path(), name, &json!({ "command": command }).to_string());
        (file, command.to_vec())
    };
    let check = |connection: &Path, incarnation: &str| {
        custody(
            &json!({ "kind": "matrix_chat", "connection": connection, "observation": observation,
                     "being_ref": "b", "embodiment_id": "e", "incarnation_id": incarnation,
                     "object_tool_schemas": true }),
        )
    };
    let (own, mut command) = connect("own", &methods);
    command.extend(["mcp".into(), "--object-tool-schemas".into()]);
    assert_eq!(check(&own, "i").expect("this body's grant"), command);
    assert!(
        check(&own, "other")
            .unwrap_err()
            .contains("not of the selected body")
    );
    let (wide, _) = connect("wide", &json!(["messaging.send", "admin.all"]));
    assert!(
        check(&wide, "i")
            .unwrap_err()
            .contains("exactly the messaging methods")
    );

    // The body's tribe socket is another process's: only the one its owner names.
    let (tribe, other) = (dir.path().join("t.sock"), dir.path().join("o.sock"));
    let _listening = [&tribe, &other].map(std::os::unix::net::UnixListener::bind);
    let mut binding: Value =
        serde_json::from_slice(&std::fs::read(&command[5]).expect("binding")).expect("json");
    binding["socket"] = json!(tribe);
    std::fs::write(&command[5], binding.to_string()).expect("binding");
    let apart = |messaging: Option<&Path>| {
        custody(
            &json!({ "kind": "matrix_chat", "connection": own, "observation": observation,
                     "being_ref": "b", "embodiment_id": "e", "incarnation_id": "i",
                     "messaging_socket": messaging, "object_tool_schemas": true }),
        )
    };
    for refused in [None, Some(other.as_path())] {
        assert!(apart(refused).unwrap_err().contains("different runtimes"));
    }
    assert_eq!(apart(Some(&tribe)).expect("the one named"), command);
}

/// The label of a body is told only for the DMK binding the start accepted:
/// the offer names the being and body of each recall binding it took. A
/// declaration whose binding file is missing, or names another body, or of
/// another harness, gives none.
#[test]
fn the_offer_names_only_the_bodies_it_accepted() {
    let dir = tempfile::tempdir().expect("dir");
    let binding = private(
        dir.path(),
        "binding.json",
        &json!({ "schema": "hmk.deep-recall.binding/v1", "being_ref": "b", "body_ref": "codex:host:x",
                 "pools": [{ "name": "shared" }] })
        .to_string(),
    );
    let bodies = |binding: &Path, body: &str, harness: &str| {
        let list = json!({ "servers": [{ "name": "dmk", "command": "/bin/sh", "harnesses": [harness],
            "custody": { "kind": "dmk_recall", "binding": binding, "being_ref": "b", "body_ref": body } }] });
        let file = dir.path().join(format!("list-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let file = private(
            dir.path(),
            file.file_name().and_then(|n| n.to_str()).expect("name"),
            &list.to_string(),
        );
        let args = crate::Args {
            servers: Some(Servers::load(&file).expect("list")),
            ..crate::Args::default()
        };
        let offer = offer_for(
            &args,
            "codex",
            &["/helper".into()],
            &ConversationId::new("100:8"),
        );
        std::fs::remove_file(&file).expect("cleanup");
        offer.bodies()
    };
    assert_eq!(
        bodies(&binding, "codex:host:x", "codex"),
        [("b".to_string(), "codex:host:x".to_string())]
    );
    assert!(bodies(&dir.path().join("missing.json"), "codex:host:x", "codex").is_empty());
    assert!(
        bodies(&binding, "codex:host:y", "codex").is_empty(),
        "another body"
    );
    assert!(
        bodies(&binding, "codex:host:x", "claude").is_empty(),
        "another harness"
    );
}

/// What `--check-servers` prints is this same offer: a memory whose custody and
/// binding agree with each other, but are of another harness's body, is left out
/// with its reason, and one of this harness is not.
#[test]
fn what_becomes_of_a_memory_of_another_harness_is_said() {
    let dir = tempfile::tempdir().expect("dir");
    let said = |body: &str| {
        let binding = json!({ "schema": "hmk.deep-recall.binding/v1", "being_ref": "b", "body_ref": body,
                              "pools": [{ "name": "shared" }] });
        let binding = private(
            dir.path(),
            &format!("{}.json", body.replace(':', "-")),
            &binding.to_string(),
        );
        let list = json!({ "servers": [{ "name": "dmk_recall", "command": "/bin/sh",
            "custody": { "kind": "dmk_recall", "binding": binding, "being_ref": "b", "body_ref": body } }] });
        let list = private(
            dir.path(),
            &format!("list-{}.json", body.replace(':', "-")),
            &list.to_string(),
        );
        let command = ["--profile", "p", "--state-dir", "/s", "--mcp-servers"].map(String::from);
        let mut command = command.to_vec();
        command.extend([
            list.display().to_string(),
            "--check-servers".into(),
            "100:8".into(),
        ]);
        let Ok(crate::args::Mode::Adapter(asked)) = crate::args::parse(&command) else {
            panic!("it is the adapter's own command");
        };
        let conversation =
            ConversationId::new(asked.check_servers.as_deref().expect("its conversation"));
        offer_for(&asked, "codex", &["/helper".into()], &conversation)
            .said()
            .to_vec()
    };
    let own = said("codex:host:x");
    assert_eq!(own.len(), 1, "{own:?}");
    assert_eq!(own[0]["name"], "dmk_recall");
    assert_eq!(own[0]["state"], "configured", "{own:?}");
    let other = said("antigravity:host:x");
    assert_eq!(other[0]["state"], "left_out", "{other:?}");
    assert!(other[0]["reason"].is_string(), "{other:?}");
}

/// The standing text is composed from the offer the harness runs with, once
/// it took out what it cannot run (Codex leaves out a server its own
/// configuration also defines): the DMK recall server left out takes its
/// binding with it, so the label is no longer told; the curation server left
/// out takes the DMK write line. The same composer for a later start (a
/// revival, a restart) follows that start's offer.
#[test]
fn the_standing_text_follows_the_final_offer() {
    let dir = tempfile::tempdir().expect("dir");
    let binding = private(
        dir.path(),
        "binding.json",
        &json!({ "schema": "hmk.deep-recall.binding/v1", "being_ref": "b", "body_ref": "g2:host:x",
                 "pools": [{ "name": "shared" }] })
        .to_string(),
    );
    let list = json!({ "servers": [
        { "name": "dmk", "command": "/bin/sh",
          "custody": { "kind": "dmk_recall", "binding": binding, "being_ref": "b", "body_ref": "g2:host:x" } },
        { "name": "dmk_curate", "command": "/bin/sh", "tools": ["dmk_remember"] }] });
    let file = private(dir.path(), "list.json", &list.to_string());
    let args = crate::Args {
        servers: Some(Servers::load(&file).expect("list")),
        ..crate::Args::default()
    };
    let offer = || {
        offer_for(
            &args,
            "g2",
            &["/helper".into()],
            &ConversationId::new("100:8"),
        )
    };
    let mut base = daimon_core::contract::BaseContext {
        engine: "the new core".into(),
        dmk_writer: Some("/opt/dmk".into()),
        ..Default::default()
    };
    base.labels.insert(
        "g2".into(),
        daimon_core::contract::BodyLabel {
            label: "being.g2@host".into(),
            being_ref: "b".into(),
            body_ref: "g2:host:x".into(),
        },
    );
    let mut composer = crate::context::Composer {
        identity: "I am.".into(),
        base: Some(base),
        harness: "g2".into(),
        taken: true,
        ..crate::context::Composer::default()
    };
    let label = "embodiment label is being.g2@host";
    let full = offer();
    assert_eq!(full.bodies().len(), 1);
    assert!(full.curates());
    let text = composer.standing(&full);
    assert!(text.contains(label), "{text}");
    assert!(text.contains("dmk_remember"), "{text}");
    assert!(!text.contains("cannot write memory"), "{text}");
    let served = composer.served().expect("base");
    assert!(crate::context::situation(&served, "g2", "t", &[], None).contains("being.g2@host"));

    // Left to the harness, whose own definition is the very same, both still
    // are what the session has.
    let mut theirs = offer();
    theirs.leave_to_harness("dmk");
    theirs.leave_to_harness("dmk_curate");
    assert_eq!(theirs.selected(), []);
    assert_eq!(theirs.bodies(), full.bodies());
    assert!(theirs.curates());
    assert_eq!(composer.standing(&theirs), text);
    // The report says what the harness's own definition limits, and only there.
    let limit = serde_json::json!(["read"]);
    theirs.kept_with("dmk", "enabled_tools", &limit);
    theirs.kept_with("dmk", "disabled_tools", &serde_json::Value::Null);
    let said = |offer: &Offer| offer.report.iter().find(|e| e["name"] == "dmk").cloned();
    let entry = said(&theirs).unwrap();
    assert_eq!(entry["enabled_tools"], limit);
    assert!(entry.get("disabled_tools").is_none());
    let mut ours = offer();
    ours.kept_with("dmk", "enabled_tools", &limit);
    assert!(said(&ours).unwrap().get("enabled_tools").is_none());

    let mut recall_taken = offer();
    recall_taken.leave_out("dmk", "taken");
    assert!(
        recall_taken.bodies().is_empty(),
        "the binding goes with its server"
    );
    assert!(recall_taken.curates());
    let text = composer.standing(&recall_taken);
    assert!(!text.contains(label), "{text}");
    let served = composer.served().expect("base");
    assert!(!crate::context::situation(&served, "g2", "t", &[], None).contains("being.g2@host"));

    let mut curator_taken = offer();
    curator_taken.leave_out("dmk_curate", "taken");
    assert!(!curator_taken.curates());
    assert_eq!(curator_taken.bodies().len(), 1);
    let text = composer.standing(&curator_taken);
    assert!(text.contains(label), "{text}");
    assert!(!text.contains("dmk_remember"), "{text}");
    assert!(text.contains("cannot write memory"), "{text}");
}

/// One that signs stays given, whatever the harness defines: a definition of
/// its own has no check before each call.
#[test]
fn a_server_that_signs_is_never_left_to_the_harness() {
    let dir = tempfile::tempdir().expect("dir");
    let list = private(
        dir.path(),
        "list.json",
        &json!({ "servers": [{ "name": "matrix_foundation", "command": "/bin/sh" }] }).to_string(),
    );
    let list = Servers::load(&list).expect("list");
    let line = |signs_as: Option<&str>| {
        let here = ConversationId::new("100:8");
        list.list[0]
            .ready("/helper", None, &here, signs_as)
            .expect("ready")
            .expect("a server")
    };
    for (server, left) in [(line(None), true), (line(Some("codex=/list")), false)] {
        assert_eq!(server.signs(), !left);
        let mut offer = offer_for(
            &crate::Args::default(),
            "codex",
            &["/helper".into()],
            &ConversationId::new("100:8"),
        );
        offer.servers.push(server);
        offer.leave_to_harness("matrix_foundation");
        assert_eq!(offer.selected().is_empty(), left);
    }
}

/// What the session is told of its Home publisher is what this start gives:
/// one whose topic has no grant is left out, and the session is told so.
#[test]
fn a_topic_is_told_of_the_home_publisher_its_start_gives() {
    let dir = tempfile::tempdir().expect("dir");
    let grants = dir.path().join("grants");
    std::fs::create_dir(&grants).expect("grants");
    private(
        &grants,
        "8.json",
        &json!({ "schema": "daimon.home-topic-publisher/v1", "topic": "0".repeat(24),
                 "authorization": "k", "expires": 4_000_000_000_u64 })
        .to_string(),
    );
    let list = json!({ "servers": [{ "name": "home", "command": "/bin/sh", "custody": {
        "kind": "home_publisher", "chat_id": 100, "base": "https://home.example.org", "grants": grants } }] });
    let file = private(dir.path(), "list.json", &list.to_string());
    let args = crate::Args {
        servers: Some(Servers::load(&file).expect("list")),
        ..crate::Args::default()
    };
    let mut composer = crate::context::Composer {
        base: Some(daimon_core::contract::BaseContext::default()),
        taken: true,
        ..crate::context::Composer::default()
    };
    let none = crate::context::NO_HOME_PUBLISHER;
    for (key, has) in [("100:8", true), ("100:9", false), ("101:8", false)] {
        let offer = offer_for(&args, "g2", &["/helper".into()], &ConversationId::new(key));
        assert_eq!(offer.publishes_home(), has, "{key}");
        assert_eq!(!composer.standing(&offer).contains(none), has, "{key}");
    }
}

/// While the Matrix body is not verified nothing that signs as it is given,
/// memory writes included, and what only reads stays; the reason is reported.
/// With no body selected, nothing of this applies.
#[test]
fn what_signs_is_not_given_while_the_body_is_not_verified() {
    let dir = tempfile::tempdir().expect("dir");
    let matrix = json!({ "name": "matrix_chat", "harnesses": ["codex"], "custody": {
        "kind": "matrix_chat", "connection": dir.path().join("none"), "observation": "/o",
        "being_ref": "b", "embodiment_id": "e", "incarnation_id": "i" } });
    let plain = |name: &str| json!({ "name": name, "command": "/bin/sh" });
    let recall = private(
        dir.path(),
        "recall",
        &json!({ "schema": "hmk.deep-recall.binding/v1", "being_ref": "b", "body_ref": "x",
                 "pools": [{ "name": "shared" }] })
        .to_string(),
    );
    let other = private(
        dir.path(),
        "other",
        &json!({ "schema": "hmk.deep-recall.binding/v1", "being_ref": "b", "body_ref": "claude:x",
                 "pools": [{ "name": "shared" }] })
        .to_string(),
    );
    let curator = |name: &str, binding: &Path, body: &str| {
        json!({ "name": name, "command": "/bin/sh", "harnesses": ["codex"],
            "custody": { "kind": "dmk_recall", "binding": binding, "being_ref": "b", "body_ref": body } })
    };
    let mut memory = plain("dmk");
    memory["custody"] =
        json!({ "kind": "dmk_recall", "binding": recall, "being_ref": "b", "body_ref": "x" });
    let all = [
        matrix,
        plain("dmk_curate"),
        plain("matrix_foundation"),
        memory,
        // Of another harness's body, or with no binding: it lacks more than the Matrix body.
        curator("dmk_curate_other", &other, "claude:x"),
        curator("dmk_curate_unbound", &dir.path().join("none"), "x"),
    ];
    let given = |harness: &str| {
        let list = private(dir.path(), harness, &json!({ "servers": all }).to_string());
        let args = crate::Args {
            servers: Some(Servers::load(&list).expect("list")),
            ..crate::Args::default()
        };
        let here = ConversationId::new("100:8");
        let offer = offer_for(&args, harness, &["/helper".into()], &here);
        let names: Vec<String> = offer.selected().iter().map(|s| s.name.clone()).collect();
        let gated = offer.selected().iter().filter(|s| {
            matches!(&s.transport, Transport::Stdio { args, .. } if args.iter().any(|a| a == "--signs-as"))
        });
        let why = offer.unverified().map(str::to_string);
        (
            names,
            gated.count(),
            why,
            offer.bodies().len(),
            offer.waits().to_vec(),
            offer.report,
        )
    };
    let (names, _, why, bodies, waits, report) = given("codex");
    assert_eq!(waits, ["dmk_curate", "matrix_foundation"]);
    // Memory is still read, and its binding names this body to nobody.
    assert_eq!((names, bodies), (vec!["dmk".to_string()], 0));
    assert!(why.is_some_and(|w| w.contains("cannot be read")));
    let curate = report
        .iter()
        .find(|s| s["name"] == "dmk_curate")
        .expect("reported");
    assert!(
        curate["reason"]
            .as_str()
            .is_some_and(|r| r.contains("signs as is not verified"))
    );
    // Another harness, for which no body is selected.
    let (names, gated, why, bodies, waits, _) = given("claude");
    assert_eq!((names.len(), gated, why, bodies), (3, 0, None, 1));
    assert!(waits.is_empty());
}
