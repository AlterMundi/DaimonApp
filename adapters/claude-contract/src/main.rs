//! # Claude adapter of the Daimon core contract (core-spec A.3, M3)
//!
//! One adapter, two profiles:
//!
//! - `sdk`: Claude Code in stream-JSON mode. Steers are written into the
//!   running turn and acknowledged by their replay; interrupt is the
//!   control request; the Stop hook is a control callback.
//! - `agent-sdk`: the same mode through the official Agent SDK (#1628), in
//!   standard mode (no Code Mode). The native program is Node running
//!   `agent-sdk-bridge.mjs`, which takes the same stream-JSON lines and
//!   arguments and drives the SDK's `query()`; the options `agent-sdk` (the
//!   SDK's module) and `claude` (the Claude Code executable) are required.
//!
//! With the owner's account pool (`pool.rs`, #1628) both take the
//! session's Claude seat before each turn, and run a turn that its seat
//! refused for quota before any work on another one.
//!
//! The Stop hook asks the core before every native
//! continuation of a goal (J5/J7): the turn's outcome is written first, then
//! the adapter sends `continuation_request` and holds the hook until the
//! core decides.

#![forbid(unsafe_code)]

mod pool;
mod sdk;
mod transcript;
mod trial;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use daimon_adapter_kit::commands::{NOT_A_COMMAND, WorkScope};
use daimon_adapter_kit::{
    Args, Backend, Continues, Kit, Offer, OpenReq, Picture, Runs, Server, Transport,
};
use daimon_core::contract::{
    BackgroundSupport, Capabilities, CompactionSupport, InterruptSupport, NativeGoal,
};
use daimon_core::ids::{AttemptId, ConversationId};
use daimon_core::model::RefusalReason;
use serde_json::json;

/// Capabilities per profile.
pub fn capabilities(profile: &str) -> Option<Capabilities> {
    matches!(profile, "sdk" | "agent-sdk").then(|| Capabilities {
        resume: true,
        steer: true,
        interrupt: Some(InterruptSupport::Native),
        native_goal: Some(NativeGoal {
            set: true,
            clear: true,
            pause: false,
        }),
        acceptance_receipt: true,
        work_receipt: true,
        controller_tools: true,
        halt: true,
        attachments: vec!["image/*".into(), "audio/*".into()],
        // Claude lists its tasks, says how each ended and reopens its own
        // session then.
        background: Some(BackgroundSupport { wakes: true }),
        compaction: Some(CompactionSupport { at_once: true }),
        ..Capabilities::default()
    })
}

/// A new native session or message id (a random UUID, as Claude Code expects).
pub fn new_id() -> String {
    let mut b = [0u8; 16];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = std::io::Read::read_exact(&mut f, &mut b);
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = b.iter().fold(String::new(), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    });
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

fn mcp_path(kit: &Kit, native: &str) -> PathBuf {
    kit.args.state_dir.join(format!(
        "mcp-{}.json",
        daimon_adapter_kit::journal::safe(native)
    ))
}

/// Writes the MCP configuration of a start: the controller and the owner's
/// servers. It holds paths and no secret.
pub fn mcp_config(
    kit: &Kit,
    controller: &[String],
    conversation: &ConversationId,
    native: &str,
) -> Result<Offer, String> {
    let offer = kit.mcp_servers(controller, conversation);
    let servers: serde_json::Map<_, _> = offer
        .servers
        .iter()
        .map(|s| {
            let config = match &s.transport {
                Transport::Stdio { command, args } => {
                    // Claude starts these too through what `through` sets.
                    let (mark, on) = NOT_A_COMMAND;
                    json!({ "type": "stdio", "command": command, "args": args, "env": { mark: on } })
                }
                Transport::Http { url } => json!({ "type": "http", "url": url }),
            };
            (s.name.clone(), config)
        })
        .collect();
    let body = json!({ "mcpServers": servers });
    std::fs::write(mcp_path(kit, native), body.to_string()).map_err(|e| e.to_string())?;
    Ok(offer)
}

/// Claude's `--allowedTools`: its file search tools, and the permission rules
/// for the owner's servers. The selection is the approval
/// a permission mode other than the default would ask for. One names a whole
/// server, which has no other tools than the listed ones: the helper it starts
/// through refuses the rest. The controller's own are not the owner's to approve.
pub fn approved(servers: &[Server]) -> Vec<String> {
    SEARCH_TOOLS
        .iter()
        .map(ToString::to_string)
        .chain(servers.iter().map(|s| format!("mcp__{}", s.name)))
        .collect()
}

/// Claude Code (seen in 2.1.354) leaves its file search tools out of its own
/// catalog unless they are named; the old engine named them too.
const SEARCH_TOOLS: [&str; 2] = ["Glob", "Grep"];

/// Claude Code's tools that publish on claude.ai: a daimon publishes from its
/// own home, as in the old engine (#1616).
const PUBLICATION_TOOLS: &str = "Artifact,ArtifactData,ArtifactComments,ArtifactCheck";

/// Claude Code's native capabilities stay on (Nicolás, 2026-12-20: every
/// harness runs with all it has unless it conflicts with a piece of ours).
/// Subagents (`Agent`), background shells and their wakes, skills, the
/// owner's plugins, web search and fetch, todos and tasks, workflows, slash
/// commands, pictures and compaction are Claude's defaults and are left so.
/// What follows are the conflicts, each kept off for its reason.
///
/// Fast mode is billed to the account's extra usage, never to the plan: a
/// `/fast` in a person's message must not turn it on.
pub const BILLED_ELSEWHERE: [(&str, &str); 1] = [("CLAUDE_CODE_DISABLE_FAST_MODE", "1")];

/// When a safety filter flags a request, Claude Code runs it again on an older
/// model and the session stays there, with nobody told (#2048). A daimon never
/// changes its model by itself (Nicolás, 2026-12-27): the flagged turn ends
/// with its refusal instead. The second is the same for an account without
/// access to the chosen model.
pub const KEEPS_ITS_MODEL: [(&str, &str); 2] = [
    ("CLAUDE_CODE_DISABLE_REFUSAL_FALLBACK", "1"),
    ("CLAUDE_CODE_DISABLE_MODEL_ACCESS_FALLBACK", "1"),
];

/// Claude Code's auto-memory (its own memory directory under the seat's
/// configuration, and its background consolidation, auto-dream) competes
/// with DMK, our memory, which the daimon reads through the DMK MCP server.
/// The old engine's SDK turns keep it off (`adapters/claude/turn.mjs`);
/// its consoles leave it on. The new core has left it on so far, and
/// daimons write durable feedback there, so the default stays as it was
/// until those records move to DMK: `--option auto-memory=off` turns it off,
/// `on` (or no option) leaves Claude's default.
pub fn flag_settings(kit: &Kit) -> Result<Option<serde_json::Value>, String> {
    match kit.args.option("auto-memory") {
        None | Some("on") => Ok(None),
        Some("off") => Ok(Some(
            json!({ "autoMemoryEnabled": false, "autoDreamEnabled": false }),
        )),
        Some(other) => Err(format!("auto-memory is on or off, not {other}")),
    }
}

/// Where the standing text goes: replacing Claude Code's system prompt
/// (identity first) or appended to it. Nothing without one.
pub fn system_args(args: &Args, version: &str, standing: &str) -> Result<Vec<String>, String> {
    placed_args(args, version, standing).map(|(a, _)| a)
}

/// [`system_args`] with the placement chosen, for the receipt of the start
/// that carries it.
pub fn placed_args(
    args: &Args,
    version: &str,
    standing: &str,
) -> Result<(Vec<String>, daimon_adapter_kit::context::Placement), String> {
    if standing.is_empty() {
        return Ok((
            Vec::new(),
            daimon_adapter_kit::context::Placement::default(),
        ));
    }
    let placed = daimon_adapter_kit::context::placement(args, version, "claude", standing)?;
    let a = match &placed.first {
        Some(first) => vec!["--system-prompt".into(), first.clone()],
        None => vec!["--append-system-prompt".into(), standing.into()],
    };
    Ok((a, placed))
}

/// The arguments for a new session, with where they put the standing text.
pub fn common_args(
    kit: &Kit,
    req: &OpenReq,
    native: &str,
) -> Result<(Vec<String>, daimon_adapter_kit::context::Placement), String> {
    let mut a = vec![
        "--session-id".to_string(),
        native.to_string(),
        "--strict-mcp-config".into(),
        "--mcp-config".into(),
        mcp_path(kit, native).display().to_string(),
        "--disallowedTools".into(),
        PUBLICATION_TOOLS.into(),
        "--permission-mode".into(),
        kit.args
            .option("permission-mode")
            .unwrap_or("bypassPermissions")
            .into(),
    ];
    // Identity first (kit `context`): the standing text replaces Claude
    // Code's own system prompt ("You are Claude Code..."), followed by the
    // reviewed appendix of the version and the operating guidance. Without
    // an appendix it is appended to that prompt, as before. Given at every
    // start of the process, a resumed session's too.
    let (system, placed) = placed_args(&kit.args, &kit.version, &req.identity)?;
    a.extend(system);
    if let Some(m) = kit.args.option("model") {
        a.push("--model".into());
        a.push(m.into());
    }
    // The session's reasoning effort (low, medium, high, xhigh, max), given
    // by the entry's configuration like the model.
    if let Some(e) = kit.args.option("effort") {
        a.push("--effort".into());
        a.push(e.into());
    }
    if let Some(settings) = flag_settings(kit)? {
        a.push("--settings".into());
        a.push(settings.to_string());
    }
    Ok((a, placed))
}

#[derive(Default)]
struct Claude(sdk::Sdk);

impl Backend for Claude {
    fn harness(&self) -> &'static str {
        "claude"
    }
    /// The login it finds may be of an account of the pool all the same.
    fn may_share_an_account(&self) -> bool {
        true
    }
    fn capabilities(&self, profile: &str) -> Option<Capabilities> {
        capabilities(profile)
    }
    /// Claude gives it each command as one line of shell.
    fn through(
        &self,
        scope: &WorkScope,
        _args: &daimon_adapter_kit::Args,
    ) -> Option<(String, String)> {
        let program = scope.program.display().to_string();
        Some(("CLAUDE_CODE_SHELL_PREFIX".into(), program))
    }
    /// `--strict-mcp-config` keeps out every server of Claude's own.
    fn takes_mcp_servers(&self, _profile: &str) -> bool {
        true
    }
    fn takes_plugins(&self, _profile: &str) -> bool {
        true
    }
    /// Claude Code's `--effort` levels (#1846).
    fn check_options(&self, args: &daimon_adapter_kit::Args) -> Result<(), String> {
        const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
        match args.option("effort") {
            Some(e) if !EFFORTS.contains(&e) => {
                Err(format!("effort {e} is not one of {}", EFFORTS.join(", ")))
            }
            _ => Ok(()),
        }
    }
    fn new_native_id(&mut self) -> Option<String> {
        Some(new_id())
    }
    fn open(&mut self, kit: &mut Kit, req: &OpenReq) -> Result<String, String> {
        self.0.open(kit, req)
    }
    fn revive(&mut self, kit: &mut Kit) -> Result<(), String> {
        self.0.revive(kit)
    }
    fn elsewhere(&mut self, kit: &mut Kit) -> Result<bool, String> {
        self.0.elsewhere(kit)
    }
    fn refusal(&self) -> (RefusalReason, Option<u64>) {
        self.0.refusal.unwrap_or((RefusalReason::Unavailable, None))
    }
    fn opens_files(&self) -> bool {
        true
    }
    fn show(&mut self, text: &str, pictures: Vec<Picture>, steer: bool) -> Result<(), String> {
        self.0.show(text, &pictures, steer)
    }
    fn submit(&mut self, kit: &mut Kit, text: &str) -> Result<(), String> {
        self.0.submit(kit, text)
    }
    fn steer(&mut self, _kit: &mut Kit, attempt: &AttemptId, text: &str) -> Result<(), String> {
        self.0.steer(attempt, text)
    }
    fn result_follows_stop(&self) -> bool {
        true
    }
    fn interrupt(&mut self, kit: &mut Kit) {
        self.0.interrupt(kit);
    }
    fn translate(
        &mut self,
        kit: &mut Kit,
        generation: u64,
        value: serde_json::Value,
    ) -> Vec<daimon_adapter_kit::Native> {
        self.0.translate(generation, &value, kit.project.as_deref())
    }
    /// Every process of Claude starts with our `SubagentStart` hook.
    fn gives_subagents(&self) -> bool {
        true
    }
    fn exited(&mut self, _kit: &mut Kit, generation: u64) -> Vec<daimon_adapter_kit::Native> {
        self.0.exited(generation)
    }
    fn continues(&mut self, kit: &mut Kit) -> Continues {
        self.0.continues(kit)
    }
    fn native_turn_over(&mut self, kit: &mut Kit) -> bool {
        self.0.native_turn_over(kit)
    }
    fn after_quota(&self) -> String {
        let stopped = self.0.transcript();
        stopped.map_or_else(String::new, |t| transcript::after_quota(Path::new(&t)))
    }
    fn answer_stop(&mut self, _kit: &mut Kit, token: &str, prompt: Option<&str>) {
        self.0.answer_stop(token, prompt);
    }
    fn answer_tool(&mut self, _kit: &mut Kit, token: &str, refuse: Option<&str>) {
        self.0.answer_tool(token, refuse);
    }
    fn answer_restore(
        &mut self,
        _kit: &mut Kit,
        token: &str,
        text: Option<&str>,
    ) -> daimon_adapter_kit::Handed {
        self.0.answer_restore(token, text)
    }
    fn relocate(&mut self, kit: &mut Kit, workspace: &str) -> Result<(), String> {
        self.0.relocate(kit, workspace)
    }
    fn transcript(&self, _kit: &Kit) -> Option<String> {
        self.0.transcript()
    }
    fn runs(&mut self, _kit: &mut Kit) -> Runs {
        self.0.runs()
    }
    /// The Agent SDK's profile, whose bridge starts the `claude` it names.
    fn bridged(&self, kit: &Kit) -> bool {
        kit.args.option("claude").is_some()
    }
    fn shutdown(&mut self, _kit: &mut Kit) {
        self.0.shutdown();
    }
    fn kill(&mut self, kit: &mut Kit) {
        self.0.kill(kit);
    }
}

fn main() {
    std::process::exit(daimon_adapter_kit::main_with(Claude::default()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_owners_list_can_name_every_profile() {
        for profile in ["sdk", "agent-sdk"] {
            let named = Claude::default().listed_as(profile);
            assert!(daimon_adapter_kit::HARNESSES.contains(&named), "{profile}");
        }
    }

    /// A person's effort is checked before the entry keeps it (#1846).
    #[test]
    fn the_efforts_claude_takes_are_checked() {
        let with = |effort: &str| daimon_adapter_kit::Args {
            options: vec![("effort".into(), effort.into())],
            ..daimon_adapter_kit::Args::default()
        };
        let b = Claude::default();
        for ok in ["low", "medium", "high", "xhigh", "max"] {
            assert!(b.check_options(&with(ok)).is_ok(), "{ok}");
        }
        for refused in ["minimal", "extreme"] {
            assert!(b.check_options(&with(refused)).is_err(), "{refused}");
        }
        assert!(
            b.check_options(&daimon_adapter_kit::Args::default())
                .is_ok()
        );
    }

    fn standing() -> String {
        let base = daimon_core::contract::BaseContext {
            engine: "the new core: daimon-entry".into(),
            conversation_name: Some("Rewrite".into()),
            dmk_writer: None,
            ..Default::default()
        };
        let facts = daimon_adapter_kit::context::Facts {
            harness: "claude",
            profile: "agent-sdk",
            version: "2.1.346 (Claude Code)",
            model: Some("claude-opus-5-5"),
            conversation: "160773344:483421",
            workspace: "/w",
            ..Default::default()
        };
        let block = daimon_adapter_kit::context::block(&base, &facts);
        daimon_adapter_kit::driver::compose_standing(
            "I am CompAII.\n\nOrientation.",
            Some(&block),
            None,
        )
    }

    /// Identity first: the standing text (identity, orientation, the block
    /// of this body) replaces Claude Code's prompt, then the appendix and the
    /// operating guidance. The same arguments start a new session and a
    /// resumed one (`transcript::resume` only renames the session flag).
    #[test]
    fn the_standing_text_replaces_claude_codes_prompt() {
        let text = standing();
        let a = system_args(&Args::default(), "2.1.346 (Claude Code)", &text)
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(a[0], "--system-prompt");
        assert!(a[1].starts_with("I am CompAII.\n\nOrientation.\n\n# This body\n"));
        assert!(a[1].contains("Harness: claude (agent-sdk profile), version 2.1.346"));
        assert!(a[1].contains("# Harness\n"), "the appendix");
        assert!(a[1].ends_with(daimon_adapter_kit::context::CLAUDE_OPERATING_GUIDANCE));
        assert!(!a[1].contains("You are Claude Code"));
        let mut resumed = vec!["--session-id".to_string(), "s".into()];
        resumed.extend(a.clone());
        transcript::resume(&mut resumed);
        assert_eq!(resumed[0], "--resume");
        assert_eq!(resumed[2..], a[..]);
        // Off, or with a version it cannot read: appended, as before.
        let off = Args {
            options: vec![("identity-first".into(), "off".into())],
            ..Args::default()
        };
        let appended = ["--append-system-prompt".to_string(), text.clone()];
        assert_eq!(
            system_args(&off, "2.1.346", &text).unwrap_or_else(|e| panic!("{e}")),
            appended
        );
        assert_eq!(
            system_args(&Args::default(), "fixture-1", &text).unwrap_or_else(|e| panic!("{e}")),
            appended
        );
        assert!(
            system_args(&Args::default(), "2.1.346", "")
                .unwrap_or_else(|e| panic!("{e}"))
                .is_empty()
        );
    }

    #[test]
    fn fast_mode_is_kept_off() {
        assert!(BILLED_ELSEWHERE.contains(&("CLAUDE_CODE_DISABLE_FAST_MODE", "1")));
    }

    #[test]
    fn the_search_tools_and_only_the_listed_servers_are_approved() {
        let server = |name: &str, tools: &[&str]| Server {
            name: name.into(),
            transport: Transport::Http { url: String::new() },
            tools: tools.iter().map(ToString::to_string).collect(),
        };
        let servers = [
            server("docs", &[]),
            server("drive", &["drive_search", "x,Bash(*)"]),
        ];
        assert_eq!(
            approved(&servers),
            ["Glob", "Grep", "mcp__docs", "mcp__drive"]
        );
    }
}
