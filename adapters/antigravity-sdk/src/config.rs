//! What localharness is told when a session opens (`HarnessConfig`, as
//! protobuf JSON): who it is, its one model behind the bridge, its
//! workspace, tools, hooks, MCP servers and skills.

use std::path::{Path, PathBuf};

use daimon_adapter_kit::{Server, Transport};
use serde_json::{Value, json};

/// Asked of the model before a long process or tool (#1789), beside the kit's
/// rule of the first words, which the `PRE_TOOL` hook enforces.
pub const WORDS_FIRST_ES: &str = "Antes de lanzar un proceso o herramienta largos, escribí primero un mensaje corto que la persona pueda leer mientras trabajás: qué entendiste y qué vas a hacer.";

/// The default model: agy's own name for it, which Code Assist takes.
pub const DEFAULT_MODEL: &str = "gemini-3-flash";

/// agy's built-in skills (agy 1.6.1, `builtin/skills` of its HOME) and what
/// this adapter does with each: those that compete with the daimon's own
/// memory, shared skills or orchestration stay off, the doubtful ones too
/// until the owner decides, and every other one is given. See the README.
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
        "memory",
        Skill::Off,
        "agy's own memory competes with DMK and the shared memory",
    ),
    (
        "conversations",
        Skill::Off,
        "managing agy conversations competes with the core and DaimonGateway",
    ),
    (
        "run-workflow",
        Skill::Off,
        "multi-agent workflows compete with our orchestration (its tool is off too)",
    ),
    (
        "automation",
        Skill::Off,
        "scheduled background automations compete with the core's own scheduling",
    ),
    (
        "native_swarm",
        Skill::Off,
        "swarms compete with our orchestration",
    ),
    (
        "native_swarm_sizing",
        Skill::Off,
        "swarms compete with our orchestration",
    ),
    (
        "native_swarm_coordination",
        Skill::Off,
        "swarms compete with our orchestration",
    ),
    (
        "swarm_monitor",
        Skill::Off,
        "a swarm role; swarms compete with our orchestration",
    ),
    (
        "swarm_narrator",
        Skill::Off,
        "a swarm role; swarms compete with our orchestration",
    ),
    (
        "swarm_pane",
        Skill::Off,
        "a swarm role; swarms compete with our orchestration",
    ),
    (
        "generative_ui",
        Skill::Doubt,
        "renders HTML widgets in agy's chat; our surfaces may not show them",
    ),
    (
        "ui-plugin-navigation",
        Skill::Doubt,
        "opens panels of agy's UI, which localharness has not",
    ),
    (
        "theme",
        Skill::Doubt,
        "themes of agy's UI, which localharness has not",
    ),
    (
        "plugin",
        Skill::Doubt,
        "installs agy plugins into the account's HOME, outside the owner's selection",
    ),
    (
        "migrate-agent-settings",
        Skill::Doubt,
        "rewrites agy settings from other agents; overlaps the owner's selection",
    ),
    (
        "migrate-workflows",
        Skill::Doubt,
        "rewrites agy workflows into skills in the account's HOME",
    ),
    (
        "swarm (plugin)",
        Skill::Off,
        "agy's swarm plugin competes with our orchestration; plugins are never loaded",
    ),
];

/// What becomes of a built-in skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skill {
    /// Given.
    On,
    /// Left out: it competes with ours.
    Off,
    /// Left out until the owner decides.
    Doubt,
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

/// The `InitializeConversationEvent`.
pub fn initialize(s: &Setup) -> Value {
    let mut endpoint = json!({ "baseUrl": s.bridge, "apiKey": "dummy" });
    if let Some(e) = s.effort {
        endpoint["options"] = json!({ "thinkingLevel": e });
    }
    let on = json!({ "enabled": true });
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
        "models": [{
            "name": s.model,
            "types": ["MODEL_TYPE_TEXT"],
            "geminiApiEndpoint": endpoint,
        }],
        "workspaces": [{ "filesystemWorkspace": { "directory": s.workspace } }],
        // agy's own tools, without those that compete with the daimon's
        // orchestration (subagents, workflows, schedules) or ask a person
        // nobody relays (questions), or need a model of images.
        "harnessSideTools": {
            "find": on, "runCommand": { "enabled": true, "enableDaemonCommands": true },
            "fileEdit": on, "viewFile": on, "writeToFile": on, "grepSearch": on,
            "listDir": on, "searchWeb": on, "readUrlContent": on, "manageTask": on,
            "subagents": { "enabled": false }, "runWorkflow": { "enabled": false },
            "schedule": { "enabled": false }, "userQuestions": { "enabled": false },
            "generateImage": { "enabled": false },
        },
        "appDataDir": s.app_data,
        "mcpServers": s.servers.iter().map(mcp).collect::<Vec<_>>(),
        "enabledHooks": ["LIFECYCLE_HOOK_PRE_TOOL", "LIFECYCLE_HOOK_STOP"],
        // A refusal for quota surfaces at once instead of after minutes of
        // retries; the core decides what follows.
        "retryConfig": { "apiRetry": { "maxRetries": 2, "initialSleepDurationMs": 1000 } },
        "agentBehavior": "AGENT_BEHAVIOR_AUTONOMOUS",
    });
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
        assert_eq!(c["harnessSideTools"]["subagents"]["enabled"], false);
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
        assert!(
            BUILTIN_SKILLS
                .iter()
                .all(|(n, s, _)| *n != "memory" || *s == Skill::Off)
        );
    }
}
