use super::*;

fn setup<'a>(servers: &'a [Server], skills: &'a [PathBuf]) -> Setup<'a> {
    with(servers, skills, Some(DEFAULT_IMAGE_MODEL), &[])
}

fn with_subagents(specialists: &[Specialist]) -> Setup<'_> {
    Setup {
        subagents: true,
        ..with(&[], &[], Some(DEFAULT_IMAGE_MODEL), specialists)
    }
}

fn with<'a>(
    servers: &'a [Server],
    skills: &'a [PathBuf],
    image_model: Option<&'a str>,
    specialists: &'a [Specialist],
) -> Setup<'a> {
    Setup {
        cascade: "c1",
        continuation: Continuation::Resume,
        identity: "I am Ratios.",
        model: "gemini-3-flash",
        effort: Some("high"),
        bridge: "http://127.0.0.1:9",
        workspace: "/w",
        app_data: "/a",
        servers,
        skills,
        image_model,
        specialists,
        subagents: false,
    }
}

#[test]
fn the_identity_is_at_system_rank_and_the_model_goes_to_the_bridge() {
    let v = initialize(&setup(&[], &[]));
    let c = &v["config"];
    assert_eq!(c["sessionContinuationMode"], "RESUME");
    assert_eq!(
        c["systemInstructions"]["appended"]["customIdentity"],
        "I am Ratios."
    );
    let rule = &c["systemInstructions"]["appended"]["appendedSections"][0]["content"];
    assert_eq!(rule, WORDS_FIRST_ES);
    let m = &c["models"][0];
    assert_eq!(m["geminiApiEndpoint"]["baseUrl"], "http://127.0.0.1:9");
    assert_eq!(m["geminiApiEndpoint"]["apiKey"], "dummy");
    assert_eq!(m["geminiApiEndpoint"]["options"]["thinkingLevel"], "high");
    assert!(c.get("skillsPaths").is_none());
    assert!(c.get("customSubagents").is_none());
}

#[test]
fn every_native_tool_is_on_but_questions_schedules_and_unasked_subagents() {
    let v = initialize(&setup(&[], &[]));
    let t = v["config"]["harnessSideTools"].as_object().unwrap();
    for (name, cfg) in t {
        let on = cfg["enabled"] == true;
        let off = ["userQuestions", "schedule", "subagents"].contains(&name.as_str());
        assert_eq!(on, !off, "{name}");
    }
    for name in [
        "find",
        "runCommand",
        "fileEdit",
        "viewFile",
        "writeToFile",
        "grepSearch",
        "listDir",
        "searchWeb",
        "readUrlContent",
        "manageTask",
        "subagents",
        "runWorkflow",
        "schedule",
        "generateImage",
        "userQuestions",
    ] {
        assert!(t.contains_key(name), "{name}");
    }
    // Asked for, subagents are on; schedules never.
    let v = initialize(&with_subagents(&[]));
    let t = &v["config"]["harnessSideTools"];
    assert_eq!(t["subagents"]["enabled"], true);
    assert_eq!(t["schedule"]["enabled"], false);
    // Images through the bridge, with the dummy key: no paid route.
    let models = v["config"]["models"].as_array().unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[1]["name"], DEFAULT_IMAGE_MODEL);
    assert_eq!(models[1]["types"][0], "MODEL_TYPE_IMAGE");
    assert_eq!(
        models[1]["geminiApiEndpoint"]["baseUrl"],
        "http://127.0.0.1:9"
    );
    assert_eq!(models[1]["geminiApiEndpoint"]["apiKey"], "dummy");
    let text = v.to_string();
    for paid in [
        "vertexEndpoint",
        "enabledCreditTypes",
        "useG1Credits",
        "authProviderType",
    ] {
        assert!(!text.contains(paid), "{paid}");
    }
    // No model of images, no image tool.
    let v = initialize(&with(&[], &[], None, &[]));
    assert_eq!(
        v["config"]["harnessSideTools"]["generateImage"]["enabled"],
        false
    );
    assert_eq!(v["config"]["models"].as_array().unwrap().len(), 1);
}

#[test]
fn specialists_have_full_tools_the_identity_and_the_skills() {
    let sp = [
        Specialist::parse("opus:claude-opus-5-5-high:Hard reviews").unwrap(),
        Specialist::parse("helium:gemini-helium-high").unwrap(),
    ];
    // Not asked for: no subagents, the specialists configured or not.
    let off = initialize(&with(&[], &[], Some(DEFAULT_IMAGE_MODEL), &sp));
    assert!(off["config"].get("customSubagents").is_none());
    assert_eq!(
        off["config"]["harnessSideTools"]["subagents"]["enabled"],
        false
    );
    let v = initialize(&with_subagents(&sp));
    let c = &v["config"]["customSubagents"];
    assert_eq!(c.as_array().unwrap().len(), 2);
    assert_eq!(c[0]["name"], "opus");
    assert_eq!(c[0]["description"], "Hard reviews");
    assert_eq!(c[0]["model"]["name"], "claude-opus-5-5-high");
    // Its model by name only: it runs on the main agent's endpoint.
    assert!(c[0]["model"].get("geminiApiEndpoint").is_none());
    assert!(
        c[1]["description"]
            .as_str()
            .unwrap()
            .contains("gemini-helium-high")
    );
    let tools = c[0]["harnessSideTools"].as_object().unwrap();
    for name in [
        "viewFile",
        "fileEdit",
        "writeToFile",
        "runCommand",
        "find",
        "grepSearch",
        "listDir",
        "searchWeb",
        "readUrlContent",
        "manageTask",
        "generateImage",
    ] {
        assert_eq!(tools[name]["enabled"], true, "{name}");
    }
    for name in ["userQuestions", "subagents", "runWorkflow", "schedule"] {
        assert_eq!(tools[name]["enabled"], false, "{name}");
    }
    assert_eq!(c[0]["skillsConfig"], json!({ "inheritConfig": {} }));
    let si = &c[0]["systemInstructions"]["appended"];
    assert_eq!(si["customIdentity"], "I am Ratios.");
    assert_eq!(si["appendedSections"][0]["content"], SPECIALIST_ES);
}

#[test]
fn specialists_come_from_options_and_a_file() {
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("subagents.json");
    std::fs::write(
        &file,
        r#"[{"name":"neon","model":"gemini-4-neon-xhigh","description":"Deep reasoning"},
            {"name":"opus","model":"claude-opus-5-5-high"},
            {"name":"","model":"x"}]"#,
    )
    .unwrap();
    let o = |k: &str, v: &str| (k.to_string(), v.to_string());
    let options = [
        o("model", "gemini-4-carbon-high"),
        o("subagent", "opus:claude-opus-5-5-high:Reviews: hard ones"),
        o("subagent", "self:gemini-3-flash"),
        o("subagent", "bad name:gemini-3-flash"),
        o("subagent", "nomodel"),
        o("subagents-file", &file.display().to_string()),
        o("subagents-file", "/nonexistent/subagents.json"),
    ];
    let (sp, errors) = specialists(&options);
    let names: Vec<_> = sp.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["opus", "neon"]);
    // A description may hold colons.
    assert_eq!(sp[0].description, "Reviews: hard ones");
    assert_eq!(errors.len(), 6, "{errors:?}");
    assert!(errors.iter().any(|e| e.contains("given twice")));
    assert!(errors.iter().any(|e| e.contains("\"self\"")));
    assert!(specialists(&[]).0.is_empty());
}

#[test]
fn subagents_are_off_unless_asked_and_schedules_are_never_followed() {
    let o = |k: &str, v: &str| (k.to_string(), v.to_string());
    assert!(!subagents_on(&[]));
    assert!(!subagents_on(&[o("subagent", "opus:claude-opus-5-5-high")]));
    assert!(!subagents_on(&[o("subagents", "off")]));
    assert!(subagents_on(&[o("subagents", "on")]));
    assert!(!subagents_on(&[
        o("subagents", "on"),
        o("subagents", "off")
    ]));
    assert_eq!(schedule_refused(&[]), None);
    assert_eq!(schedule_refused(&[o("schedule", "off")]), None);
    let why = schedule_refused(&[o("schedule", "on")]).unwrap();
    assert!(why.contains("not followed"), "{why}");
}

#[test]
fn servers_never_take_google_credentials_and_keep_their_allowlist() {
    let servers = [
        Server {
            name: "daimon".into(),
            transport: Transport::Stdio {
                command: "/a".into(),
                args: vec!["--mcp".into()],
            },
            tools: vec![],
        },
        Server {
            name: "drive".into(),
            transport: Transport::Http {
                url: "http://x".into(),
            },
            tools: vec!["drive_search".into()],
        },
    ];
    let skills = [PathBuf::from("/s")];
    let v = initialize(&setup(&servers, &skills));
    let text = v.to_string();
    assert!(!text.contains("GOOGLE_CREDENTIALS") && !text.contains("authProviderType"));
    let s = &v["config"]["mcpServers"];
    assert_eq!(s[0]["stdio"]["command"], "/a");
    assert!(s[0].get("enabledTools").is_none());
    assert_eq!(s[1]["enabledTools"][0], "drive_search");
    assert_eq!(v["config"]["skillsPaths"][0], "/s");
}

#[test]
fn only_the_given_builtin_skills_are_linked() {
    let d = tempfile::tempdir().unwrap();
    let builtin = d.path().join("builtin");
    for n in ["memory", "document_deliverables", "theme"] {
        std::fs::create_dir_all(builtin.join(n)).unwrap();
        std::fs::write(builtin.join(n).join("SKILL.md"), "x").unwrap();
    }
    let at = d.path().join("given");
    assert_eq!(link_builtin(&builtin, &at).unwrap(), Some(at.clone()));
    let mut names: Vec<_> = std::fs::read_dir(&at)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["document_deliverables"]);
    let on: Vec<_> = builtin_on().collect();
    assert!(on.contains(&"run-workflow") && on.contains(&"native_swarm"));
    for off in [
        "memory",
        "conversations",
        "automation",
        "migrate-agent-settings",
    ] {
        assert!(!on.contains(&off), "{off}");
    }
    assert!(
        BUILTIN_SKILLS
            .iter()
            .all(|(n, s, _)| *n != "memory" || *s == Skill::Off)
    );
}
