//! # Claude adapter of the Daimon core contract (core-spec A.3, M3)
//!
//! One adapter, three profiles in two modes:
//!
//! - `sdk`: Claude Code in stream-JSON mode. Steers are written into the
//!   running turn and acknowledged by their replay; interrupt is the
//!   control request; the Stop hook is a control callback.
//! - `agent-sdk`: the same mode through the official Agent SDK (#1628), in
//!   standard mode (no Code Mode). The native program is Node running
//!   `agent-sdk-bridge.mjs`, which takes the same stream-JSON lines and
//!   arguments and drives the SDK's `query()`; the options `agent-sdk` (the
//!   SDK's module) and `claude` (the Claude Code executable) are required.
//! - `console`: the interactive console in its own tmux server. Input is
//!   pasted, the transcript is followed, and command hooks reach the
//!   adapter through the bridge socket. Someone typing into the console is
//!   reported as an attributed original (`external_writer`).
//!
//! With the owner's account pool (`pool.rs`, #1628) the first two take the
//! session's Claude seat before each turn, and run a turn that its seat
//! refused for quota before any work on another one.
//!
//! In both modes the Stop hook asks the core before every native
//! continuation of a goal (J5/J7): the turn's outcome is written first, then
//! the adapter sends `continuation_request` and holds the hook until the
//! core decides.

#![forbid(unsafe_code)]

mod console;
mod pool;
mod sdk;
mod transcript;

use std::fmt::Write as _;
use std::path::PathBuf;

use daimon_adapter_kit::{Backend, Kit, Offer, OpenReq, Picture, Server, Transport};
use daimon_core::contract::{Capabilities, InterruptSupport, NativeGoal};
use daimon_core::ids::{AttemptId, ConversationId};
use daimon_core::model::RefusalReason;
use serde_json::json;

/// Capabilities per profile.
pub fn capabilities(profile: &str) -> Option<Capabilities> {
    let sdk = Capabilities {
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
        attachments: vec!["image/*".into(), "audio/*".into()],
        ..Capabilities::default()
    };
    match profile {
        "sdk" | "agent-sdk" => Some(sdk),
        "console" => Some(Capabilities {
            external_writer: true,
            ..sdk
        }),
        _ => None,
    }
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
    let offer = kit.mcp_servers("claude", controller, conversation);
    let servers: serde_json::Map<_, _> = offer
        .servers
        .iter()
        .map(|s| {
            let config = match &s.transport {
                Transport::Stdio { command, args } => {
                    json!({ "type": "stdio", "command": command, "args": args, "env": {} })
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

/// The permission rules for the owner's servers: the selection is the approval
/// a permission mode other than the default would ask for. One names a whole
/// server, which has no other tools than the listed ones: the helper it starts
/// through refuses the rest. The controller's own are not the owner's to approve.
pub fn approved(servers: &[Server]) -> Vec<String> {
    servers.iter().map(|s| format!("mcp__{}", s.name)).collect()
}

/// Claude Code's tools that publish on claude.ai: a daimon publishes from its
/// own home, as in the old engine (#1616).
const PUBLICATION_TOOLS: &str = "Artifact,ArtifactData,ArtifactComments,ArtifactCheck";

/// The arguments shared by both modes.
pub fn common_args(
    kit: &Kit,
    req: &OpenReq,
    native: &str,
    resume: bool,
) -> Result<Vec<String>, String> {
    let mut a = vec![
        if resume { "--resume" } else { "--session-id" }.to_string(),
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
    if !req.identity.is_empty() {
        a.push("--append-system-prompt".into());
        a.push(req.identity.clone());
    }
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
    Ok(a)
}

/// The argument of the model, where it is not the model of now.
fn other_model<'a>(args: &'a mut [String], kit: &Kit) -> Option<(&'a mut String, String)> {
    let at = args.iter().position(|a| a == "--model")? + 1;
    let now = kit.args.option("model")?;
    let given = args.get_mut(at).filter(|given| *given != now)?;
    Some((given, now.into()))
}

enum Mode {
    Sdk(Box<sdk::Sdk>),
    Console(Box<console::Console>),
}

/// The mode, and where the transcript was counted up to (a2).
struct Claude(Option<Mode>, transcript::Cursor);

impl Claude {
    fn mode(&mut self, kit: &Kit) -> &mut Mode {
        self.0.get_or_insert_with(|| {
            if kit.args.profile == "console" {
                Mode::Console(Box::default())
            } else {
                Mode::Sdk(Box::default())
            }
        })
    }
}

macro_rules! each {
    ($self:ident, $kit:ident, $m:ident => $e:expr) => {
        match $self.mode($kit) {
            Mode::Sdk($m) => $e,
            Mode::Console($m) => $e,
        }
    };
}

impl Backend for Claude {
    fn harness(&self) -> &'static str {
        "claude"
    }
    fn capabilities(&self, profile: &str) -> Option<Capabilities> {
        capabilities(profile)
    }
    /// `--strict-mcp-config` keeps out every server of Claude's own. The
    /// console, where a person can add one, is not proven.
    fn takes_mcp_servers(&self, profile: &str) -> bool {
        profile != "console"
    }
    fn takes_plugins(&self, profile: &str) -> bool {
        profile != "console"
    }
    fn new_native_id(&mut self) -> Option<String> {
        Some(new_id())
    }
    fn open(&mut self, kit: &mut Kit, req: &OpenReq) -> Result<String, String> {
        if kit.args.profile == "console" && kit.args.option("account-pool").is_some() {
            return Err("the console profile runs on one seat: it takes no account pool".into());
        }
        each!(self, kit, m => m.open(kit, req))
    }
    fn left(
        &mut self,
        kit: &mut Kit,
        journal: &daimon_adapter_kit::Journal,
    ) -> Result<Vec<daimon_adapter_kit::Native>, String> {
        match self.mode(kit) {
            Mode::Console(m) => m.left(kit, journal),
            Mode::Sdk(_) => Ok(Vec::new()),
        }
    }
    fn rest(&mut self, kit: &mut Kit) -> Option<String> {
        let Some(Mode::Console(m)) = &self.0 else {
            return None;
        };
        let read = m.offset;
        self.anchor(kit)?;
        self.1.boundary().filter(|_| self.1.offset() == read)
    }
    fn revive(&mut self, kit: &mut Kit) -> Result<(), String> {
        each!(self, kit, m => m.revive(kit))
    }
    fn refusal(&self) -> (RefusalReason, Option<u64>) {
        match &self.0 {
            Some(Mode::Sdk(m)) => m.refusal,
            _ => None,
        }
        .unwrap_or((RefusalReason::Unavailable, None))
    }
    fn yield_writer(&mut self, kit: &mut Kit, handover: Option<&str>) -> Option<String> {
        match self.mode(kit) {
            Mode::Console(m) => m.yield_writer(handover),
            Mode::Sdk(_) => None,
        }
    }
    fn opens_files(&self) -> bool {
        true
    }
    fn show(&mut self, text: &str, pictures: Vec<Picture>, steer: bool) -> Result<(), String> {
        match &mut self.0 {
            Some(Mode::Sdk(m)) => m.show(text, &pictures, steer),
            // A console takes text only: Claude opens them by their path.
            _ => Ok(()),
        }
    }
    fn submit(&mut self, kit: &mut Kit, text: &str) -> Result<(), String> {
        each!(self, kit, m => m.submit(kit, text))
    }
    fn steer_attempt(
        &mut self,
        kit: &mut Kit,
        attempt: &AttemptId,
        text: &str,
    ) -> Result<(), String> {
        match self.mode(kit) {
            Mode::Sdk(m) => m.steer(attempt, text),
            Mode::Console(m) => m.submit(kit, text),
        }
    }
    fn answers_steers(&self) -> bool {
        matches!(self.0, Some(Mode::Sdk(_)))
    }
    fn result_follows_stop(&self) -> bool {
        matches!(self.0, Some(Mode::Sdk(_)))
    }
    fn interrupt(&mut self, kit: &mut Kit) {
        each!(self, kit, m => m.interrupt(kit));
    }
    fn translate(
        &mut self,
        kit: &mut Kit,
        generation: u64,
        value: serde_json::Value,
    ) -> Vec<daimon_adapter_kit::Native> {
        match self.mode(kit) {
            Mode::Sdk(m) => m.translate(kit, generation, &value),
            Mode::Console(_) => Vec::new(),
        }
    }
    fn exited(&mut self, kit: &mut Kit, generation: u64) -> Vec<daimon_adapter_kit::Native> {
        match self.mode(kit) {
            Mode::Sdk(m) => m.exited(kit, generation),
            Mode::Console(_) => Vec::new(),
        }
    }
    fn hook(
        &mut self,
        kit: &mut Kit,
        event: &str,
        input: &serde_json::Value,
        reply: std::sync::mpsc::Sender<serde_json::Value>,
    ) -> Vec<daimon_adapter_kit::Native> {
        match self.mode(kit) {
            Mode::Console(m) => m.hook(event, input, reply),
            Mode::Sdk(_) => {
                let _ = reply.send(serde_json::json!({}));
                Vec::new()
            }
        }
    }
    fn answer_stop(&mut self, kit: &mut Kit, token: &str, prompt: Option<&str>) {
        match self.mode(kit) {
            Mode::Sdk(m) => m.answer_stop(kit, token, prompt),
            Mode::Console(m) => m.answer_stop(token, prompt),
        }
    }
    fn answer_tool(&mut self, kit: &mut Kit, token: &str, refuse: Option<&str>) {
        each!(self, kit, m => m.answer_tool(token, refuse));
    }
    fn words_lag(&self) -> std::time::Duration {
        // The console's hook runs while the transcript, which shows the
        // text of the same message, is still being written.
        match self.0 {
            Some(Mode::Console(_)) => std::time::Duration::from_millis(500),
            _ => std::time::Duration::ZERO,
        }
    }
    fn relocate(&mut self, kit: &mut Kit, workspace: &str) -> Result<(), String> {
        each!(self, kit, m => m.relocate(kit, workspace))
    }
    fn history(
        &mut self,
        _kit: &mut Kit,
        journal: &daimon_adapter_kit::Journal,
    ) -> Vec<(u64, String)> {
        transcript::history(journal)
    }
    fn anchor(&mut self, _kit: &mut Kit) -> Option<u64> {
        let path = self.transcript();
        self.1.lines(path.as_deref())
    }
    fn anchor_id(&mut self, _kit: &mut Kit) -> Option<String> {
        self.1.boundary()
    }
    fn anchors_by_reference(&self) -> bool {
        true
    }
    fn history_with_anchors(
        &mut self,
        _kit: &mut Kit,
        journal: &daimon_adapter_kit::Journal,
        refs: &[String],
    ) -> (Vec<(u64, String)>, Vec<Option<u64>>) {
        transcript::history_with_anchors(journal, refs)
    }
    fn shutdown(&mut self, kit: &mut Kit) {
        if let Mode::Sdk(m) = self.mode(kit) {
            m.shutdown();
        }
    }
    fn kill(&mut self, kit: &mut Kit) {
        each!(self, kit, m => m.kill(kit));
    }
    fn transcript(&self) -> Option<String> {
        match &self.0 {
            Some(Mode::Sdk(m)) => m.transcript.clone(),
            Some(Mode::Console(m)) => m.transcript.clone(),
            None => None,
        }
    }
    fn late_text(&self) -> bool {
        // The console is followed by its transcript, which a new worker
        // reads again from the start; its human sees that text there.
        matches!(self.0, Some(Mode::Sdk(_)))
    }
    fn tick(&mut self, kit: &mut Kit) -> Vec<daimon_adapter_kit::Native> {
        match self.mode(kit) {
            Mode::Console(m) => m.tick(kit),
            Mode::Sdk(_) => Vec::new(),
        }
    }
}

fn main() {
    std::process::exit(daimon_adapter_kit::main_with(Claude(
        None,
        transcript::Cursor::default(),
    )));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_listed_servers_are_approved() {
        let server = |name: &str, tools: &[&str]| Server {
            name: name.into(),
            transport: Transport::Http { url: String::new() },
            tools: tools.iter().map(ToString::to_string).collect(),
        };
        let servers = [
            server("docs", &[]),
            server("drive", &["drive_search", "x,Bash(*)"]),
        ];
        assert_eq!(approved(&servers), ["mcp__docs", "mcp__drive"]);
    }
}
