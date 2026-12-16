//! Console mode: the interactive Claude Code console in its own tmux
//! server, which outlives any one worker. Hooks reach the adapter through
//! the bridge socket; the transcript is followed for drafts and answers.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::Sender;
use std::time::Duration;

use daimon_adapter_kit::{End, Kit, Msg, Native, Offer, OpenReq, Server, Transport, bridge};
use daimon_core::ids::ConversationId;
use daimon_core::model::Spend;
use serde_json::{Value, json};

use crate::transcript;

const CONTROLLER: &str = daimon_adapter_kit::servers::CONTROLLER;
/// How long a console may keep working before it is taken for wedged.
const UNSETTLED: Duration = Duration::from_secs(600);

#[derive(Default)]
pub struct Console {
    tmux: String,
    socket: PathBuf,
    workspace: PathBuf,
    args: Vec<String>,
    /// The controller's command line and the conversation it serves.
    mcp: Vec<String>,
    conversation: String,
    /// The MCP configuration the running console was launched with.
    mcp_config: PathBuf,
    /// The native session holds turns of an earlier worker.
    started: bool,
    survived: bool,
    /// Since when a console with other MCP servers is seen working.
    unsettled: Option<std::time::Instant>,
    pub transcript: Option<String>,
    offset: u64,
    stops: HashMap<String, Sender<Value>>,
    parts_since_prompt: usize,
    seq: u64,
    ticks: u32,
}

/// Claude Code's MCP configuration with these servers.
pub fn servers_config(servers: &[Server]) -> Value {
    let servers: serde_json::Map<String, Value> = servers
        .iter()
        .cloned()
        .map(|s| {
            let config = match s.transport {
                Transport::Stdio { command, args } => {
                    json!({ "type": "stdio", "command": command, "args": args, "env": {} })
                }
                Transport::Http { url } => json!({ "type": "http", "url": url }),
            };
            (s.name, config)
        })
        .collect();
    json!({ "mcpServers": servers })
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Writes the console's launch command as a script only its owner can read
/// or run (mode 0700). An existing file, or a link put in its place, is
/// removed first and the script is created anew, never written through.
fn write_launch_script(path: &std::path::Path, cmd: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(path)?;
    writeln!(out, "{cmd}")?;
    out.flush()
}

/// The console's edit field on a screen: the last line that starts with
/// its prompt (`>` or `❯`, inside a box border or not) and the lines
/// below it up to the box's bottom border. None when no such line is
/// shown: the field cannot be identified.
fn edit_field(screen: &str) -> Option<String> {
    let lines: Vec<&str> = screen.lines().collect();
    let inner = |l: &str| l.trim_start_matches(['│', '|', ' ']).to_string();
    let start = lines.iter().rposition(|l| {
        let s = inner(l);
        s == ">" || s == "❯" || s.starts_with("> ") || s.starts_with("❯ ")
    })?;
    let field: Vec<String> = lines[start..]
        .iter()
        .take_while(|l| !l.trim_start().starts_with(['─', '╰', '└']))
        .map(|l| inner(l))
        .collect();
    Some(field.join("\n"))
}

/// How much of a paste the console's edit field shows: occurrences of its
/// last characters (up to 12) and of the long-paste placeholder inside the
/// field only (review of #1579 r2: a status line elsewhere that contains
/// the same text is not the field). None when the field is not identified.
fn paste_shown(screen: &[u8], text: &str) -> Option<usize> {
    let last = text
        .trim_end()
        .lines()
        .last()
        .unwrap_or_default()
        .trim_end();
    let n = last.chars().count();
    let tail: String = last.chars().skip(n.saturating_sub(12)).collect();
    let field = edit_field(&String::from_utf8_lossy(screen))?;
    let t = if tail.is_empty() {
        0
    } else {
        field.matches(tail.as_str()).count()
    };
    Some(t + field.matches("[Pasted text").count())
}

/// The short command tmux runs: the shell reading the launch script.
fn launch_command(script: &std::path::Path) -> String {
    format!("/bin/sh {}", quote(&script.display().to_string()))
}

impl Console {
    fn tmux(&self, args: &[&str]) -> bool {
        Command::new(&self.tmux)
            .arg("-S")
            .arg(&self.socket)
            .args(args)
            .env_clear()
            .env("TERM", "xterm-256color")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    /// A start-up confirmation the console holds on.
    fn dialog(&self) -> bool {
        Command::new(&self.tmux)
            .arg("-S")
            .arg(&self.socket)
            .args(["capture-pane", "-p", "-t", "main"])
            .env_clear()
            .output()
            .is_ok_and(|o| {
                let screen = String::from_utf8_lossy(&o.stdout);
                screen.contains("Yes, I trust this folder") || screen.contains("Yes, I accept")
            })
    }

    fn alive(&self) -> bool {
        self.tmux(&["has-session", "-t", "main"])
    }

    /// The clients attached to the console (people who can type into it).
    fn clients(&self) -> Option<Vec<String>> {
        let out = Command::new(&self.tmux)
            .arg("-S")
            .arg(&self.socket)
            .args(["list-clients", "-t", "main", "-F", "#{client_name}"])
            .env_clear()
            .output()
            .ok()
            .filter(|o| o.status.success())?;
        Some(
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::to_owned)
                .collect(),
        )
    }

    /// For one handover (core M4, contract 1.3): no one else may write into
    /// the native session until the handover ends. The console refuses new
    /// attachments (a tmux hook detaches any client that attaches, with a
    /// message naming the handover), every attached client is detached, and
    /// the evidence is that none is attached now. `None` reclaims: people
    /// may attach again. Without a running console, or if a client stays
    /// attached, there is no evidence.
    pub fn yield_writer(&mut self, handover: Option<&str>) -> Option<String> {
        let Some(handover) = handover else {
            self.reclaim_writer();
            return None;
        };
        if !self.alive() {
            return None;
        }
        let refuse = format!(
            "display-message 'This conversation is moving to another engine (handover {}); try again later.' ; detach-client",
            handover.replace('\'', "")
        );
        if !self.tmux(&["set-hook", "-t", "main", "client-attached", &refuse]) {
            return None;
        }
        let attached = self.clients()?;
        for client in &attached {
            self.tmux(&["detach-client", "-t", client]);
        }
        let after = self.clients()?;
        after.is_empty().then(|| {
            format!(
                "console: {} attached client(s) detached and new attachments refused for handover {handover}; none attached now",
                attached.len()
            )
        })
    }

    fn offer(&self, kit: &Kit) -> Offer {
        let conversation = ConversationId::new(&self.conversation);
        kit.mcp_servers("claude", true, &self.mcp, &conversation)
    }

    /// The running console was launched with exactly these servers of the
    /// owner (filters and custody are in their command lines).
    fn runs_with(&self, offer: &Offer) -> bool {
        let mut launched = std::fs::read(&self.mcp_config)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .unwrap_or_else(|| servers_config(&[]));
        if let Some(servers) = launched["mcpServers"].as_object_mut() {
            servers.remove(CONTROLLER);
        }
        launched == servers_config(offer.selected())
    }

    /// The console shows that it is working: the status line under the edit
    /// field or just above it offers to stop it.
    fn working(&self) -> bool {
        let screen = self.screen().unwrap_or_default();
        let screen = String::from_utf8_lossy(&screen);
        let shown = screen.lines().rev().filter(|l| !l.trim().is_empty());
        shown
            .take(10)
            .any(|l| l.contains("esc to interrupt") || l.contains("esc to cancel"))
    }

    /// Waits for a turn typed into the console (the worker's own has ended), as
    /// long as for a recovered turn. One that takes longer is not cut until
    /// [`UNSETTLED`]: the console is replaced at a later call.
    fn settled(&mut self, kit: &mut Kit) -> bool {
        let wait = kit
            .args
            .option("recover-wait-ms")
            .and_then(|v| v.parse().ok())
            .unwrap_or(8_000);
        let deadline = std::time::Instant::now() + Duration::from_millis(wait);
        while self.working() && std::time::Instant::now() < deadline {
            let hook = kit.wait_msg(
                Duration::from_millis(200),
                |m| matches!(m, Msg::Bridge { request, .. } if request["kind"] == "hook"),
            );
            if let Some(Msg::Bridge { reply, .. }) = hook {
                let _ = reply.send(json!({}));
            }
        }
        if !self.working() {
            return true;
        }
        let since = self.unsettled.get_or_insert_with(std::time::Instant::now);
        since.elapsed() > UNSETTLED
    }

    /// The native session can be resumed: Claude Code has written it.
    fn resumable(&self) -> bool {
        self.transcript
            .as_ref()
            .map_or(self.started, |t| std::path::Path::new(t).exists())
    }

    /// People may attach to the console again.
    fn reclaim_writer(&mut self) {
        if self.alive() {
            self.tmux(&["set-hook", "-u", "-t", "main", "client-attached"]);
        }
    }

    fn launch(
        &mut self,
        kit: &mut Kit,
        workspace: &PathBuf,
        resume: bool,
        timeout_ms: u64,
    ) -> Result<(), String> {
        let program = kit.args.native.clone().ok_or("no --native program")?;
        let mut argv: Vec<String> = kit.args.native_args.clone();
        argv.extend(self.args.iter().cloned());
        if let Some(i) = argv
            .iter()
            .position(|a| a == "--session-id" || a == "--resume")
        {
            argv[i] = if resume { "--resume" } else { "--session-id" }.into();
        }
        let offer = self.offer(kit);
        std::fs::write(&self.mcp_config, servers_config(&offer.servers).to_string())
            .map_err(|e| format!("MCP configuration: {e}"))?;
        let env: Vec<String> = kit
            .args
            .env
            .iter()
            .map(|(k, v)| quote(&format!("{k}={v}")))
            .collect();
        let cmd = format!(
            "exec /usr/bin/env -i {} {} {}",
            env.join(" "),
            quote(&program),
            argv.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")
        );
        let ws = workspace.display().to_string();
        // tmux refuses a command longer than its message limit ("command too
        // long"), which a long standing identity passed as
        // --append-system-prompt exceeds: the command goes through a private
        // script and tmux runs only "/bin/sh <script>" (old engine #1531,
        // docs/core-forward-port.md).
        let script = self.socket.with_extension("launch.sh");
        write_launch_script(&script, &cmd).map_err(|e| format!("launch script: {e}"))?;
        let launch = launch_command(&script);
        let new_session = [
            "new-session",
            "-d",
            "-s",
            "main",
            "-x",
            "200",
            "-y",
            "50",
            "-c",
            &ws,
            &launch,
        ];
        // A server killed just before may still answer on the socket.
        if !(0..20).any(|n| {
            std::thread::sleep(Duration::from_millis(if n > 0 { 50 } else { 0 }));
            self.tmux(&new_session)
        }) {
            return Err("tmux could not start the console".into());
        }
        // Wait for the console's SessionStart hook; an unattended start may
        // first show a confirmation (folder trust, bypass mode), accepted here.
        let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
        let mut started = None;
        while started.is_none() && std::time::Instant::now() < deadline {
            started = kit.wait_msg(Duration::from_millis(500), |m| {
                matches!(m, Msg::Bridge { request, .. } if request["kind"] == "hook" && request["event"] == "SessionStart")
            });
            if started.is_none() && self.dialog() {
                self.tmux(&["send-keys", "-t", "main", "Down"]);
                std::thread::sleep(Duration::from_millis(400));
                self.tmux(&["send-keys", "-t", "main", "Enter"]);
            }
        }
        match started {
            Some(Msg::Bridge { request, reply }) => {
                if let Some(t) = request["input"]["transcript_path"].as_str() {
                    self.transcript = Some(t.into());
                }
                let _ = reply.send(json!({}));
                self.workspace.clone_from(workspace);
                kit.mcp_applied(&offer);
                Ok(())
            }
            _ if self.alive() => {
                self.tmux(&["kill-server"]);
                Err("unconfirmed".into())
            }
            _ => Err("the console did not start in the workspace".into()),
        }
    }

    fn timeout(kit: &Kit) -> u64 {
        kit.args
            .option("start-timeout-ms")
            .and_then(|v| v.parse().ok())
            .unwrap_or(30_000)
    }

    pub fn open(&mut self, kit: &mut Kit, req: &OpenReq) -> Result<String, String> {
        let native = req
            .native
            .clone()
            .or_else(|| req.fresh.clone())
            .unwrap_or_else(crate::new_session_id);
        self.tmux = kit.args.option("tmux").unwrap_or("tmux").into();
        self.socket = bridge::socket_path(&kit.args.state_dir, &format!("tmux:{native}"));
        let hook = |event: &str| {
            let command = [
                req.helper.as_str(),
                "--hook",
                &req.socket.display().to_string(),
                event,
            ]
            .iter()
            .map(|a| quote(a))
            .collect::<Vec<_>>()
            .join(" ");
            json!([{ "hooks": [{ "type": "command", "command": command, "timeout": 3600 }] }])
        };
        let settings = json!({
            // The console starts unattended: the bypass mode's confirmation
            // dialog would hold it before any hook runs.
            "skipDangerousModePermissionPrompt": true,
            "hooks": {
            "SessionStart": hook("SessionStart"), "UserPromptSubmit": hook("UserPromptSubmit"), "Stop": hook("Stop") } });
        let path = kit.args.state_dir.join(format!(
            "console-{}.json",
            daimon_adapter_kit::journal::safe(&native)
        ));
        std::fs::write(&path, settings.to_string()).map_err(|e| e.to_string())?;
        self.args = crate::common_args(kit, req, &native, req.started)?;
        // common_args wrote the controller alone; the `sdk` profile still
        // starts with that (#1630, #1674). The console's own file is written
        // at each launch, so it says what the running console has.
        self.mcp_config = path.with_extension("mcp.json");
        if let Some(i) = self.args.iter().position(|a| a == "--mcp-config") {
            self.args[i + 1] = self.mcp_config.display().to_string();
        }
        self.mcp.clone_from(&req.mcp);
        self.conversation = req.conversation.to_string();
        self.started = req.started;
        self.args.push("--settings".into());
        self.args.push(path.display().to_string());
        self.workspace = PathBuf::from(&req.workspace);
        if self.alive() {
            // The console outlived the previous worker: take it over, and
            // let people attach again (a handover that ended with this
            // worker's start no longer holds the writer).
            self.survived = true;
            self.reclaim_writer();
            let offer = self.offer(kit);
            if self.runs_with(&offer) {
                kit.mcp_applied(&offer);
            }
        } else {
            let ws = self.workspace.clone();
            self.launch(kit, &ws, req.started, Self::timeout(kit))?;
        }
        Ok(native)
    }

    pub fn busy(&mut self, _kit: &mut Kit) -> bool {
        self.survived && self.alive()
    }

    /// The console, running with the servers that may run now: one launched
    /// with others is replaced, resuming its session. While it works, an error:
    /// the turn is refused before work and the core offers it again.
    pub fn revive(&mut self, kit: &mut Kit) -> Result<(), String> {
        let unheard = self.transcript.is_none();
        if self.alive() {
            if self.runs_with(&self.offer(kit)) {
                return Ok(());
            }
            if !self.settled(kit) {
                return Err("the console still runs a turn with its earlier MCP servers".into());
            }
            self.unsettled = None;
            self.tmux(&["kill-server"]);
            self.survived = false;
        }
        let ws = self.workspace.clone();
        self.launch(kit, &ws, self.resumable(), Self::timeout(kit))?;
        if unheard {
            self.skip_to_end();
        }
        Ok(())
    }

    /// The console's screen now (None when tmux cannot show it).
    fn screen(&self) -> Option<Vec<u8>> {
        Command::new(&self.tmux)
            .arg("-S")
            .arg(&self.socket)
            .args(["capture-pane", "-p", "-t", "main"])
            .env_clear()
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| o.stdout)
    }

    /// Waits until the console's edit field shows the paste (cross-check
    /// a5; review of #1579): the paste's last characters, or Claude Code's
    /// placeholder for a long paste, appear in the identified edit field
    /// ([`edit_field`]) once more than before the paste. Only that ends
    /// the wait early; any other change of the screen (a redraw, a status
    /// line) is not evidence, and the wait runs to `settle` (the fixed
    /// wait it replaces). So Enter is never sent before the input field
    /// shows the paste, unless the fallback runs out, and never later than
    /// before.
    fn await_paste(&self, before: Option<&[u8]>, text: &str, settle: Duration) -> &'static str {
        let start = std::time::Instant::now();
        let step = Duration::from_millis(5);
        // Before the paste the field shows none of it (or what it showed).
        let had = before.and_then(|b| paste_shown(b, text)).unwrap_or(0);
        while start.elapsed() < settle {
            std::thread::sleep(step);
            let Some(now) = self.screen() else {
                break;
            };
            if paste_shown(&now, text).is_some_and(|n| n > had) {
                return "shown";
            }
        }
        let left = settle.saturating_sub(start.elapsed());
        std::thread::sleep(left);
        "timeout"
    }

    pub fn submit(&mut self, kit: &mut Kit, text: &str) -> Result<(), String> {
        let settle = kit
            .args
            .option("paste-settle-ms")
            .and_then(|v| v.parse().ok())
            .unwrap_or(150);
        let dir = kit.args.state_dir.clone();
        self.paste_and_enter(&dir, text, Duration::from_millis(settle))
    }

    /// Pastes `text` into the console and presses Enter once the input
    /// field shows it (or `settle` has passed).
    fn paste_and_enter(
        &self,
        dir: &std::path::Path,
        text: &str,
        settle: Duration,
    ) -> Result<(), String> {
        let buffer = dir.join(format!("paste-{}", std::process::id()));
        std::fs::write(&buffer, text).map_err(|e| e.to_string())?;
        let b = buffer.display().to_string();
        // One tmux call (each costs 18 ms p50 on a loaded ITACA): the screen
        // before the paste, then the paste.
        let before = Command::new(&self.tmux)
            .arg("-S")
            .arg(&self.socket)
            .args(["capture-pane", "-p", "-t", "main", ";"])
            .args(["load-buffer", "-b", "gw", &b, ";"])
            .args(["paste-buffer", "-p", "-d", "-b", "gw", "-t", "main"])
            .env_clear()
            .env("TERM", "xterm-256color")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| o.stdout);
        let _ = std::fs::remove_file(&buffer);
        if before.is_none() {
            return Err("the console did not take the paste".into());
        }
        let how = self.await_paste(before.as_deref(), text, settle);
        if how != "shown" {
            eprintln!(
                "console: the input field did not show the paste within {} ms; Enter follows",
                settle.as_millis()
            );
        }
        if self.tmux(&["send-keys", "-t", "main", "Enter"]) {
            Ok(())
        } else {
            Err("the console did not take Enter".into())
        }
    }

    pub fn interrupt(&mut self, _kit: &mut Kit) {
        self.tmux(&["send-keys", "-t", "main", "Escape"]);
    }

    /// New transcript entries as native events.
    fn drain(&mut self) -> Vec<Native> {
        let Some(path) = self.transcript.clone() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for e in transcript::read_new(&path, &mut self.offset) {
            let text = transcript::text(&e["message"]["content"]);
            match e["type"].as_str() {
                Some("user") if text.starts_with("[Request interrupted") => {
                    out.push(Native::Ended(End::Interrupted));
                }
                Some("user") if !text.trim().is_empty() => {
                    self.parts_since_prompt = 0;
                    out.push(Native::Prompted(text));
                }
                Some("assistant") if e["isApiErrorMessage"] == true => {
                    let low = text.to_lowercase();
                    out.push(Native::Ended(if low.contains("limit") {
                        End::Quota {
                            reset: None,
                            worked: false,
                        }
                    } else if low.contains("overload") {
                        End::Busy
                    } else {
                        End::Failed(text)
                    }));
                }
                Some("assistant") => {
                    let content = &e["message"]["content"];
                    if content
                        .as_array()
                        .is_some_and(|b| b.iter().any(|x| x["type"] == "tool_use"))
                    {
                        let tokens = e["message"]["usage"]["output_tokens"].as_u64().unwrap_or(0);
                        out.push(Native::Work(Spend { tokens, seconds: 0 }));
                    }
                    let has_text = !text.trim().is_empty();
                    if has_text {
                        self.parts_since_prompt += 1;
                        out.push(Native::Part(text));
                    }
                    // A thinking-only entry can carry end_turn before the
                    // text is written: only an answer with text ends the turn.
                    if e["message"]["stop_reason"] == "end_turn" && has_text {
                        out.push(Native::Ended(End::Completed));
                    }
                }
                _ => {}
            }
        }
        out
    }

    pub fn tick(&mut self, _kit: &mut Kit) -> Vec<Native> {
        let mut out = self.drain();
        self.ticks += 1;
        if self.ticks.is_multiple_of(20) && !self.workspace.as_os_str().is_empty() && !self.alive()
        {
            out.push(Native::Gone);
        }
        out
    }

    pub fn hook(&mut self, event: &str, input: &Value, reply: Sender<Value>) -> Vec<Native> {
        if let Some(t) = input["transcript_path"].as_str() {
            if self.transcript.as_deref() != Some(t) {
                self.offset = 0;
            }
            self.transcript = Some(t.into());
        }
        let mut out = self.drain();
        match event {
            "UserPromptSubmit" => {
                out.push(Native::Prompted(
                    input["prompt"].as_str().unwrap_or_default().into(),
                ));
                let _ = reply.send(json!({}));
            }
            "Stop" => {
                // The hook may run before the transcript holds the answer.
                if self.parts_since_prompt == 0
                    && let Some(text) = input["last_assistant_message"]
                        .as_str()
                        .filter(|t| !t.trim().is_empty())
                {
                    out.push(Native::Part(text.to_string()));
                }
                self.parts_since_prompt = 0;
                self.seq += 1;
                let token = format!("stop-{}", self.seq);
                self.stops.insert(token.clone(), reply);
                out.push(Native::StopHook(token));
            }
            _ => {
                let _ = reply.send(json!({}));
            }
        }
        out
    }

    pub fn answer_stop(&mut self, token: &str, prompt: Option<&str>) {
        if let Some(reply) = self.stops.remove(token) {
            let output =
                prompt.map_or(Value::Null, |p| json!({ "decision": "block", "reason": p }));
            let _ = reply.send(json!({ "output": output }));
        }
    }

    pub fn relocate(&mut self, kit: &mut Kit, workspace: &str) -> Result<(), String> {
        let target = PathBuf::from(workspace);
        if !target.is_dir() {
            return Err(format!("{workspace} is not a directory"));
        }
        let old = self.workspace.clone();
        self.tmux(&["kill-server"]);
        let moved = self
            .transcript
            .as_deref()
            .and_then(|t| transcript::relocate(t, workspace));
        let resume = moved.is_some();
        if let Some(t) = moved {
            self.transcript = Some(t);
            self.offset = u64::MAX;
        }
        match self.launch(kit, &target, resume, 1_500) {
            Ok(()) => {
                self.skip_to_end();
                Ok(())
            }
            Err(e) => {
                if let Some(t) = self
                    .transcript
                    .as_deref()
                    .and_then(|t| transcript::relocate(t, &old.display().to_string()))
                {
                    self.transcript = Some(t);
                }
                let _ = self.launch(kit, &old, resume, Self::timeout(kit));
                self.skip_to_end();
                Err(if e == "unconfirmed" {
                    "silent".into()
                } else {
                    e
                })
            }
        }
    }

    fn skip_to_end(&mut self) {
        self.offset = self
            .transcript
            .as_deref()
            .and_then(|t| std::fs::metadata(t).ok())
            .map_or(0, |m| m.len());
    }

    pub fn kill(&mut self, _kit: &mut Kit) {
        self.tmux(&["kill-server"]);
    }

    pub fn reset(&mut self, kit: &mut Kit) {
        self.tmux(&["kill-server"]);
        self.survived = false;
        let ws = self.workspace.clone();
        let _ = self.launch(kit, &ws, self.resumable(), Self::timeout(kit));
        self.skip_to_end();
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    /// Review of #1579 (r1 and r2), P1: a visible change of the screen
    /// before the console has read a multi-line paste is not evidence that
    /// it took the paste, even a status line that shows the paste's own
    /// text. The console here redraws such a status line at once, reads the
    /// paste 100 ms later and drops an Enter that came before it drew the
    /// paste in its edit field (as a busy console can lose it): exactly one
    /// complete original must arrive, within a 500 ms wait.
    #[test]
    fn an_unrelated_redraw_does_not_send_enter_early() {
        if std::process::Command::new("tmux")
            .arg("-V")
            .output()
            .is_err()
        {
            eprintln!("tmux not installed: skipped");
            return;
        }
        let dir = std::env::temp_dir().join(format!("console-redraw-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let got = dir.join("submitted.txt");
        let app = dir.join("app.py");
        let script = r"
import os, sys, termios, time, tty
out = sys.argv[1]
fd = 0
tty.setraw(fd)
w = lambda s: (sys.stdout.write(s), sys.stdout.flush())
w('\x1b[?2004h\r\nstatus: idle\r\n> ')
first = os.read(fd, 1)               # the paste starts arriving
# An unrelated redraw that even contains the pasted text's end.
w('\x1b[2A\r\x1b[2Kstatus: busy with line 5 of the note\x1b[2B\r> ')
time.sleep(0.1)                      # busy: the paste waits (under 150 ms)
buf = first
while True:
    import select
    r, _, _ = select.select([fd], [], [], 0.05)
    if not r: break
    buf += os.read(fd, 65536)
end = buf.find(b'\x1b[201~')
paste = buf[:end].replace(b'\x1b[200~', b'').replace(b'\r', b'\n') if end >= 0 else buf
rest = buf[end + 6:] if end >= 0 else b''
# An Enter that came before the paste was drawn is lost.
w('\r\x1b[2K> [Pasted text #1 +%d lines]' % (paste.count(b'\n') + 1))
while True:
    ch = os.read(fd, 1)
    if ch == b'\r':
        with open(out, 'ab') as f:
            f.write(b'[' + paste + b']\n')
";
        assert!(std::fs::write(&app, script).is_ok());
        let console = super::Console {
            tmux: "tmux".into(),
            socket: dir.join("t.sock"),
            ..super::Console::default()
        };
        let cmd = format!("python3 {} {}", app.display(), got.display());
        assert!(console.tmux(&[
            "new-session",
            "-d",
            "-s",
            "main",
            "-x",
            "100",
            "-y",
            "30",
            &cmd
        ]));
        std::thread::sleep(std::time::Duration::from_millis(500));
        let text = (0..6)
            .map(|i| format!("line {i} of the note"))
            .collect::<Vec<_>>()
            .join("\n");
        let r = console.paste_and_enter(&dir, &text, std::time::Duration::from_millis(500));
        assert!(r.is_ok(), "{r:?}");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !got.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        let submitted = std::fs::read_to_string(&got).unwrap_or_default();
        console.tmux(&["kill-server"]);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(submitted, format!("[{text}]\n"), "one complete original");
    }

    /// Old engine #1531: a standing identity longer than tmux's message
    /// limit still launches, because tmux gets only "/bin/sh <script>".
    #[test]
    fn the_console_launches_through_a_private_script() {
        let dir = std::env::temp_dir().join(format!("console-launch-test-{}", std::process::id()));
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let script = dir.join("tmux.launch.sh");
        let identity = "x".repeat(64 * 1024);
        let cmd = format!(
            "exec /usr/bin/env -i 'HOME=/h' 'claude' '--append-system-prompt' {}",
            super::quote(&identity)
        );
        assert!(super::write_launch_script(&script, &cmd).is_ok());
        let launch = super::launch_command(&script);
        assert!(launch.len() < 1024, "tmux receives a short command");
        assert!(launch.starts_with("/bin/sh "));
        let mode = std::fs::metadata(&script).map(|m| m.permissions().mode() & 0o777);
        assert_eq!(mode.ok(), Some(0o700));
        let text = std::fs::read_to_string(&script).unwrap_or_default();
        assert_eq!(text.lines().next(), Some(cmd.as_str()));
        // A restart replaces the script, also when a link stands in its place.
        assert!(std::fs::remove_file(&script).is_ok());
        assert!(std::os::unix::fs::symlink(dir.join("elsewhere"), &script).is_ok());
        assert!(super::write_launch_script(&script, "exec true").is_ok());
        assert_eq!(
            std::fs::read_to_string(&script).unwrap_or_default(),
            "exec true\n"
        );
        assert!(
            !dir.join("elsewhere").exists(),
            "never written through a link"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
