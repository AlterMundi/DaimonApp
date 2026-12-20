//! What localharness is told when a session opens (`HarnessConfig`, as
//! protobuf JSON): who it is, its models behind the bridge, its
//! workspace, tools, specialists, hooks, MCP servers and skills.

use std::path::{Path, PathBuf};

use daimon_adapter_kit::{Server, Transport};
use serde_json::{Value, json};

/// Asked of the model before a long process or tool (#1789), beside the kit's
/// rule of the first words, which the `PRE_TOOL` hook enforces.
pub const WORDS_FIRST_ES: &str = "Antes de lanzar un proceso o herramienta largos, escribí primero un mensaje corto que la persona pueda leer mientras trabajás: qué entendiste y qué vas a hacer.";

/// The default model: agy's own name for it, which Code Assist takes.
pub const DEFAULT_MODEL: &str = "gemini-3-flash";

/// The default model of `generate_image`: one Code Assist lists among the
/// account's `imageGenerationModelIds`, served on the subscription like the
/// text models (no credits, no key).
pub const DEFAULT_IMAGE_MODEL: &str = "gemini-3.1-flash-image";

/// Said to every specialist (a custom subagent): whom it works for and
/// where its words go.
pub const SPECIALIST_ES: &str = "Sos un especialista que el agente principal convocó para una tarea. Trabajás para él, no para la persona: tu respuesta final vuelve al agente principal, que decide qué le dice a la persona. Hacé la tarea completa con tus herramientas y terminá con un informe claro de lo que hiciste y encontraste.";

/// A specialist the main agent may call (`customSubagents`): its name, the
/// model it runs on and when to call it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Specialist {
    /// The name `invoke_subagent` takes.
    pub name: String,
    /// The model, as Code Assist names it (`claude-opus-5-5-high`).
    pub model: String,
    /// When to call it, for the main agent.
    pub description: String,
}

fn plain_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
}

impl Specialist {
    /// `NAME:MODEL[:DESCRIPTION]` (`--option subagent=...`).
    pub fn parse(spec: &str) -> Result<Self, String> {
        let mut parts = spec.splitn(3, ':');
        let name = parts.next().unwrap_or_default().trim();
        let model = parts.next().unwrap_or_default().trim();
        let description = parts.next().unwrap_or_default().trim();
        Self::new(name, model, description)
    }

    /// A specialist, checked: names of letters, digits, `-`, `.` and `_`;
    /// `self` is localharness's own clone of the main agent.
    pub fn new(name: &str, model: &str, description: &str) -> Result<Self, String> {
        if !plain_name(name) || name == "self" {
            return Err(format!(
                "subagent name {name:?}: letters, digits, '-', '.', '_', not \"self\""
            ));
        }
        if !plain_name(model) {
            return Err(format!(
                "subagent {name}: model {model:?} is not a model name"
            ));
        }
        let description = if description.is_empty() {
            format!("A specialist on {model}, with every tool. Give it a self-contained task.")
        } else {
            description.to_string()
        };
        Ok(Self {
            name: name.into(),
            model: model.into(),
            description,
        })
    }
}

/// The specialists of the options: each `subagent=NAME:MODEL[:DESCRIPTION]`,
/// then each of the JSON file `subagents-file=PATH`
/// (`[{"name", "model", "description"}]`). A name given twice keeps its
/// first. What cannot be read is told, not fatal.
pub fn specialists(options: &[(String, String)]) -> (Vec<Specialist>, Vec<String>) {
    let (mut out, mut errors) = (Vec::<Specialist>::new(), Vec::new());
    let mut add = |r: Result<Specialist, String>, errors: &mut Vec<String>| match r {
        Ok(s) if out.iter().any(|o| o.name == s.name) => {
            errors.push(format!(
                "subagent {} given twice: the first is kept",
                s.name
            ));
        }
        Ok(s) => out.push(s),
        Err(e) => errors.push(e),
    };
    for (k, v) in options {
        if k == "subagent" && !v.trim().is_empty() {
            add(Specialist::parse(v), &mut errors);
        }
    }
    for (k, v) in options {
        if k != "subagents-file" || v.trim().is_empty() {
            continue;
        }
        let read = std::fs::read(v)
            .map_err(|e| format!("{v}: {e}"))
            .and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| format!("{v}: {e}")));
        match read {
            Ok(Value::Array(list)) => {
                for s in list {
                    let f = |k: &str| s[k].as_str().unwrap_or_default().trim().to_string();
                    add(
                        Specialist::new(&f("name"), &f("model"), &f("description")),
                        &mut errors,
                    );
                }
            }
            Ok(_) => errors.push(format!("{v}: not a list of subagents")),
            Err(e) => errors.push(e),
        }
    }
    (out, errors)
}

/// agy's built-in skills (agy 1.6.1, `builtin/skills` of its HOME) and what
/// this adapter does with each. Every one is given unless it fights with
/// something of ours (DMK is the memory; the core owns conversations, turns,
/// goals and delivery; the identity is the owner's) or it needs a part of
/// agy that localharness has not (its app, UI or language server). See the
/// README.
pub const BUILTIN_SKILLS: [(&str, Skill, &str); 22] = [
    (
        "antigravity_guide",
        Skill::On,
        "docs of Antigravity itself; competes with nothing",
    ),
    (
        "document_deliverables",
        Skill::On,
        "xlsx, docx, pptx and pdf work; competes with nothing",
    ),
    (
        "permissioned-github",
        Skill::On,
        "how to use GitHub under restrictions; competes with nothing",
    ),
    (
        "agy-customizations",
        Skill::On,
        "reference of agy's customization system; competes with nothing",
    ),
    (
        "mcp-app-development",
        Skill::On,
        "building MCP apps; competes with nothing",
    ),
    (
        "run-workflow",
        Skill::On,
        "how to write run_workflow scripts; the tool is on",
    ),
    (
        "native_swarm",
        Skill::On,
        "swarms of agents (slash-command only); competes with nothing of ours",
    ),
    (
        "native_swarm_sizing",
        Skill::On,
        "a swarm guide; competes with nothing of ours",
    ),
    (
        "native_swarm_coordination",
        Skill::On,
        "a swarm guide; competes with nothing of ours",
    ),
    (
        "swarm_monitor",
        Skill::On,
        "a swarm role; competes with nothing of ours",
    ),
    (
        "swarm_narrator",
        Skill::On,
        "a swarm role; competes with nothing of ours",
    ),
    (
        "swarm_pane",
        Skill::On,
        "a swarm role; competes with nothing of ours",
    ),
    (
        "memory",
        Skill::Off,
        "conflict: agy's own memory competes with DMK, the daimon's memory",
    ),
    (
        "conversations",
        Skill::Off,
        "conflict: creates and deletes agy conversations, which the core and DaimonGateway own",
    ),
    (
        "automation",
        Skill::Off,
        "conflict: cron automations start agy conversations outside the core (and need agy's language server); in-turn timers use the schedule tool, which is on",
    ),
    (
        "generative_ui",
        Skill::Off,
        "conflict: inline HTML widgets would reach the person's surfaces (Telegram) as raw markup",
    ),
    (
        "migrate-agent-settings",
        Skill::Off,
        "conflict: writes an agy plugin into ~/.gemini/config of the commands' HOME, over the owner's selection of skills and servers",
    ),
    (
        "migrate-workflows",
        Skill::Off,
        "conflict: rewrites workflows into skills in ~/.gemini/config of the commands' HOME, over the owner's selection",
    ),
    (
        "plugin",
        Skill::Absent,
        "manages agy plugins through agy's language server, which localharness has not; localharness loads no plugins",
    ),
    (
        "ui-plugin-navigation",
        Skill::Absent,
        "opens panels of agy's UI, which localharness has not",
    ),
    (
        "theme",
        Skill::Absent,
        "themes of agy's UI, which localharness has not",
    ),
    (
        "swarm (plugin)",
        Skill::Absent,
        "an agy plugin; localharness loads no plugins (the swarm skills above are on)",
    ),
];

/// What becomes of a built-in skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skill {
    /// Given.
    On,
    /// Left out: it fights with something of ours.
    Off,
    /// Left out: it needs a part of agy that localharness has not.
    Absent,
}

/// The built-in skills given, by their directory name.
pub fn builtin_on() -> impl Iterator<Item = &'static str> {
    BUILTIN_SKILLS
        .iter()
        .filter(|(_, s, _)| *s == Skill::On)
        .map(|(n, _, _)| *n)
}

/// Makes `at` a directory of links to the built-in skills given that exist in
/// `builtin`; returns `at` when it holds any.
pub fn link_builtin(builtin: &Path, at: &Path) -> std::io::Result<Option<PathBuf>> {
    if at.exists() {
        std::fs::remove_dir_all(at)?;
    }
    std::fs::create_dir_all(at)?;
    let mut any = false;
    for name in builtin_on() {
        let skill = builtin.join(name);
        if skill.join("SKILL.md").is_file() {
            std::os::unix::fs::symlink(&skill, at.join(name))?;
            any = true;
        }
    }
    Ok(any.then(|| at.to_path_buf()))
}

/// How a session opens: created with the id chosen here, created or
/// resumed, or resumed (its history must exist).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Continuation {
    /// `CREATE_ONLY`.
    Create,
    /// `CREATE_OR_RESUME`.
    CreateOrResume,
    /// `RESUME`.
    Resume,
}

/// Everything a session's configuration is made of.
pub struct Setup<'a> {
    /// The native session (cascade) id.
    pub cascade: &'a str,
    /// How it opens.
    pub continuation: Continuation,
    /// The standing identity the kit gives (the owner's words and the file rule).
    pub identity: &'a str,
    /// The model and, if given, its thinking level.
    pub model: &'a str,
    /// `low`, `medium`, `high`...
    pub effort: Option<&'a str>,
    /// The bridge's base URL.
    pub bridge: &'a str,
    /// The workspace.
    pub workspace: &'a str,
    /// Where localharness keeps its app data.
    pub app_data: &'a str,
    /// The MCP servers: the controller first, then the owner's.
    pub servers: &'a [Server],
    /// Directories of skills.
    pub skills: &'a [PathBuf],
    /// The model of `generate_image`, if images are made.
    pub image_model: Option<&'a str>,
    /// The specialists the main agent may call, besides `self`.
    pub specialists: &'a [Specialist],
}

fn mcp(s: &Server) -> Value {
    // Never an auth provider: `AUTH_PROVIDER_TYPE_GOOGLE_CREDENTIALS` would
    // send Application Default Credentials.
    let mut v = match &s.transport {
        Transport::Stdio { command, args } => {
            json!({ "name": s.name, "stdio": { "command": command, "args": args } })
        }
        Transport::Http { url } => json!({ "name": s.name, "http": { "url": url } }),
    };
    if !s.tools.is_empty() {
        v["enabledTools"] = json!(s.tools);
    }
    v
}

/// The tools a specialist works with: all a task needs (files, commands,
/// search, the web, tasks, images), not localharness's read-only default.
/// No questions (nobody answers them), no subagents, workflows or schedules
/// of its own: the main agent orchestrates.
fn specialist_tools(images: bool) -> Value {
    let on = json!({ "enabled": true });
    json!({
        "find": on, "runCommand": { "enabled": true, "enableDaemonCommands": true },
        "fileEdit": on, "viewFile": on, "writeToFile": on, "grepSearch": on,
        "listDir": on, "searchWeb": on, "readUrlContent": on, "manageTask": on,
        "generateImage": { "enabled": images },
        "subagents": { "enabled": false }, "runWorkflow": { "enabled": false },
        "schedule": { "enabled": false }, "userQuestions": { "enabled": false },
    })
}

/// The main agent's tools: a specialist's, plus subagents, workflows and
/// schedules.
fn main_tools(images: bool) -> Value {
    let mut t = specialist_tools(images);
    t["subagents"] = json!({ "enabled": true });
    t["runWorkflow"] = json!({ "enabled": true });
    t["schedule"] = json!({ "enabled": true });
    t
}

/// One `CustomAgent`: the owner's identity (the same as the main agent's)
/// with what a specialist is, its model by name (localharness runs it on the
/// main agent's endpoint, the bridge), full tools and the main agent's
/// skills.
fn specialist(s: &Setup, sp: &Specialist) -> Value {
    json!({
        "name": sp.name,
        "description": sp.description,
        "systemInstructions": { "appended": {
            "customIdentity": s.identity,
            "appendedSections": [{ "title": "Especialista", "content": SPECIALIST_ES }],
        } },
        "harnessSideTools": specialist_tools(s.image_model.is_some()),
        "skillsConfig": { "inheritConfig": {} },
        "agentBehavior": "AGENT_BEHAVIOR_AUTONOMOUS",
        "model": { "name": sp.model },
    })
}

/// The `InitializeConversationEvent`.
pub fn initialize(s: &Setup) -> Value {
    let mut endpoint = json!({ "baseUrl": s.bridge, "apiKey": "dummy" });
    if let Some(e) = s.effort {
        endpoint["options"] = json!({ "thinkingLevel": e });
    }
    let mut models = vec![json!({
        "name": s.model,
        "types": ["MODEL_TYPE_TEXT"],
        "geminiApiEndpoint": endpoint,
    })];
    if let Some(image) = s.image_model {
        // `generate_image` calls it through the same bridge, on the
        // subscription.
        models.push(json!({
            "name": image,
            "types": ["MODEL_TYPE_IMAGE"],
            "geminiApiEndpoint": { "baseUrl": s.bridge, "apiKey": "dummy" },
        }));
    }
    let mut config = json!({
        "cascadeId": s.cascade,
        "sessionContinuationMode": match s.continuation {
            Continuation::Create => "CREATE_ONLY",
            Continuation::CreateOrResume => "CREATE_OR_RESUME",
            Continuation::Resume => "RESUME",
        },
        // At the rank of the system prompt: the identity replaces the
        // template's own ("You are Antigravity..."), the rule is appended.
        "systemInstructions": { "appended": {
            "customIdentity": s.identity,
            "appendedSections": [{ "title": "Primero unas palabras", "content": WORDS_FIRST_ES }],
        } },
        "models": models,
        "workspaces": [{ "filesystemWorkspace": { "directory": s.workspace } }],
        // Every native tool of localharness, but one: questions to a person
        // (`ask_question`) wait for an answer nobody relays, the surfaces
        // being headless (Telegram). Subagents (`invoke_subagent`, its
        // `self` clone that inherits the MCP servers, and those defined at
        // run time), workflows, schedules (their wake-ups reach the core as
        // work outside a turn) and images (when a model of images is
        // configured) are on. Hooks gate every tool of every trajectory.
        "harnessSideTools": main_tools(s.image_model.is_some()),
        "appDataDir": s.app_data,
        "mcpServers": s.servers.iter().map(mcp).collect::<Vec<_>>(),
        "enabledHooks": ["LIFECYCLE_HOOK_PRE_TOOL", "LIFECYCLE_HOOK_STOP"],
        // A refusal for quota surfaces at once instead of after minutes of
        // retries; the core decides what follows.
        "retryConfig": { "apiRetry": { "maxRetries": 2, "initialSleepDurationMs": 1000 } },
        "agentBehavior": "AGENT_BEHAVIOR_AUTONOMOUS",
    });
    if !s.specialists.is_empty() {
        config["customSubagents"] = json!(
            s.specialists
                .iter()
                .map(|sp| specialist(s, sp))
                .collect::<Vec<_>>()
        );
    }
    if !s.skills.is_empty() {
        config["skillsPaths"] = json!(
            s.skills
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
        );
    }
    json!({ "config": config })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup<'a>(servers: &'a [Server], skills: &'a [PathBuf]) -> Setup<'a> {
        with(servers, skills, Some(DEFAULT_IMAGE_MODEL), &[])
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
        assert_eq!(c["harnessSideTools"]["subagents"]["enabled"], true);
        assert!(c.get("customSubagents").is_none());
    }

    #[test]
    fn every_native_tool_is_on_but_questions_to_nobody() {
        let v = initialize(&setup(&[], &[]));
        let t = v["config"]["harnessSideTools"].as_object().unwrap();
        for (name, cfg) in t {
            let on = cfg["enabled"] == true;
            assert_eq!(on, name != "userQuestions", "{name}");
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
        let v = initialize(&with(&[], &[], Some(DEFAULT_IMAGE_MODEL), &sp));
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
}
