//! SDK mode: Claude Code over stream-JSON.

use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use daimon_adapter_kit::{
    BackgroundTask, Continues, End, Handed, Kit, Msg, Native, OpenReq, Picture, Proc, Runs, Server,
    SteerAnswer, Waited, bridge,
};
use daimon_core::contract::TaskEnded;
use daimon_core::ids::{AttemptId, ConversationId};
use daimon_core::model::Spend;
use serde_json::{Value, json};

use crate::pool::{self, Cut, Pool, Refusal, Session, Taken};
use crate::transcript::{self, Aside, Before, Refused};
use crate::trial::{self, Trials};

/// The background work a prompt of the harness's own reports: one wake for
/// each `<task-notification>`, by its tool call where it names one, and the
/// task the model reads there that it ended. `call` gives the tool call from
/// the one the notice names, if any, and its task.
fn woken_by(
    prompt: &str,
    mut call: impl FnMut(Option<String>, &str) -> Option<String>,
) -> impl Iterator<Item = Native> {
    const TAG: &str = "<task-notification>";
    fn named(one: &str, (open, close): (&str, &str)) -> Option<String> {
        let (id, _) = one.split_once(open)?.1.split_once(close)?;
        Some(id.trim().to_string()).filter(|id| !id.is_empty())
    }
    prompt
        .trim_start()
        .strip_prefix(TAG)
        .into_iter()
        .flat_map(|all| all.split(TAG))
        .flat_map(move |one| {
            let task = named(one, ("<task-id>", "</task-id>"));
            let tool = named(one, ("<tool-use-id>", "</tool-use-id>"));
            let tool = call(tool, task.as_deref().unwrap_or_default());
            std::iter::once(Native::Woken(tool)).chain(task.map(Native::Told))
        })
}

/// A task Claude keeps in the background.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Task {
    id: String,
    /// The tool call that started it, where Claude names it: a move that
    /// cuts the task tells Claude of it by this id (#1794).
    tool: Option<String>,
    /// How it is described (its description and kind): what the core is told.
    described: String,
    /// A command, which works for nobody. Any other kind, a subagent first of
    /// all, is work as a turn is; so is one that Claude does not name.
    command: bool,
    /// The subagent that started it, by its task id: its end is told there.
    owner: Option<String>,
}

/// The longest a task is called.
const LABEL: usize = 100;

/// What a task is called: its description, which is the whole command where
/// the model gave none, so its first line, cut short.
fn label(description: &str) -> String {
    let mut lines = description.trim().lines();
    let first = lines.next().unwrap_or_default().trim_end();
    let more = lines.next().is_some() || first.chars().count() > LABEL;
    let short: String = first.chars().take(LABEL).collect();
    format!("{}{}", short.trim_end(), if more { "…" } else { "" })
}

/// Claude Code's list of background tasks: each one's ids, and how it is
/// described.
fn background_tasks(tasks: &Value) -> Vec<Task> {
    let Some(tasks) = tasks.as_array() else {
        return Vec::new();
    };
    tasks
        .iter()
        .enumerate()
        .map(|(n, t)| {
            let id = t["task_id"]
                .as_str()
                .map_or_else(|| format!("#{n}"), Into::into);
            let what = t["description"].as_str().filter(|d| !d.trim().is_empty());
            let described = match (what, t["task_type"].as_str()) {
                (Some(d), Some(kind)) => format!("{} ({kind})", label(d)),
                (Some(d), None) => label(d),
                (None, Some(kind)) => format!("{kind} {id}"),
                (None, None) => id.clone(),
            };
            let tool = t["tool_use_id"].as_str().map(String::from);
            Task {
                id,
                tool,
                described,
                command: t["task_type"] == "local_bash",
                owner: t["parent_task_id"].as_str().map(String::from),
            }
        })
        .collect()
}

/// The subagents that ended their turn and wait for what they left running.
fn waiting(list: &Value) -> impl Iterator<Item = &str> {
    let ids = list["waiting_task_ids"].as_array().into_iter().flatten();
    ids.filter_map(Value::as_str)
}

/// How many of each kind of thing Claude said of its tasks are remembered.
const OVER: usize = 50;

fn bound<T>(kept: &mut Vec<T>) {
    kept.drain(..kept.len().saturating_sub(OVER));
}

/// How a task ended, by Claude's notification: its status, the exit code its
/// summary gives ("... completed (exit code 0)") and its output file.
fn task_ended(task: Task, v: &Value) -> TaskEnded {
    let given = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(String::from);
    let exit_code = given("summary").and_then(|s| {
        let (_, after) = s.rsplit_once("exit code ")?;
        let n: String = after
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '-')
            .collect();
        n.parse().ok()
    });
    TaskEnded {
        task: task.described,
        id: Some(task.id),
        status: given("status"),
        exit_code,
        path: given("output_file"),
        untold: false,
    }
}

#[derive(Default)]
pub struct Sdk {
    proc: Option<Proc>,
    native: String,
    workspace: PathBuf,
    args: Vec<String>,
    /// Where `args` put the standing text, and the standing text, for the
    /// receipt of each start.
    placement: daimon_adapter_kit::context::Placement,
    standing: String,
    /// The last start resumed the session.
    resuming: bool,
    /// What the MCP servers of each start are made from: the controller's
    /// command line and the conversation.
    mcp: Option<(Vec<String>, ConversationId)>,
    transcript: Option<String>,
    draft: String,
    limited: bool,
    limit_reset: Option<u64>,
    interrupting: bool,
    /// The id of the model's message being read.
    message: String,
    /// The identities of the messages written: the latest turn's prompt, its
    /// steers without and with an answer, and everything of the turns before it.
    /// Claude Code gives a message's identity back in its replay and in the
    /// result of the turn that consumed it, so equal texts stay apart.
    prompt: String,
    steers: Vec<(String, AttemptId)>,
    answered: Vec<String>,
    past: VecDeque<String>,
    /// The text blocks of the turn's latest message since its latest tool,
    /// and that message's id: what its end is compared with.
    last: Vec<String>,
    last_id: Value,
    /// Claude cancels queued messages when it is interrupted: it says so as
    /// its first turn starts, before it replays the prompt.
    cancels: bool,
    /// The owner's account pool, and why it last gave no seat.
    pool: Option<Pool>,
    pub refusal: Option<Refusal>,
    /// The native session took a turn: its history must exist.
    started: bool,
    /// Nothing came of the turn's prompt: a seat that refuses it for quota has
    /// done nothing, and another one may run it.
    unserved: bool,
    /// That prompt reached Claude.
    reached: bool,
    /// Work Claude keeps in the background, as Claude lists it; it ends
    /// with its process. A move that cuts it keeps this list (#1794).
    background: Vec<Task>,
    /// The subagents Claude listed, to name those that only wait now; and the
    /// ones it runs inside a tool call, which it never lists.
    agents: Vec<Task>,
    inside: Vec<String>,
    /// The tool call each end was told by, task and call, oldest first. The
    /// prompt that tells the model of it does not always name the call.
    ends: Vec<(String, String)>,
    /// The last ones that left that list, until Claude says how they ended.
    over: Vec<Task>,
    /// The process a move cut: its end tells the core that its background
    /// work is over, unless a newer Claude already listed work of its own.
    cut_generation: Option<u64>,
    /// Where the work a move cut is kept until Claude reads that it was cut,
    /// over a restart of the worker; and the message that told it.
    cut_file: Option<PathBuf>,
    waking: Option<String>,
    /// Where the wake-ups Claude has set are kept (`ScheduleWakeup`), as its
    /// last Stop hook listed them; and those that ended with the process
    /// before this one, until Claude is told.
    wakes_file: Option<PathBuf>,
    /// The prompts that were refused before any work, which Claude keeps in
    /// its history: a session goes on from what came before them
    /// (`transcript::before`) only for a prompt that says all that they did.
    /// Kept in a file for the next worker, with the history that was set
    /// aside where they opened the session.
    refused: Vec<Refused>,
    aside: Option<Aside>,
    /// The session has timers of `CronCreate`, which wake any Claude of it.
    timers: bool,
    refused_file: Option<PathBuf>,
    /// Those of them that this Claude does not have, until it reads the prompt
    /// they are given again with: for any other one it is of no use.
    left_out: Vec<Refused>,
    /// The latest prompt, and its originals.
    asked: (String, Vec<String>),
    /// The latest prompt was the reason a Stop hook gave, as Claude keeps it.
    hook_said: Option<String>,
    ended_wakes: Vec<Value>,
    /// A prompt written while Claude reads what a move cut: it goes once that
    /// native turn ends, so that neither turn takes the other's words.
    held: Option<Value>,
    /// Claude is in a turn, ours or one its background work woke.
    working: bool,
    /// The latest compaction whose hooks wait for what it lost, or were
    /// given it.
    restore: Option<Restore>,
    /// Those hooks said it: the boundary that follows tells nothing new.
    hooked: bool,
    /// What Claude last said of its session (`session_state_changed`): idle,
    /// once a turn and all that follows it is over, or running, from the
    /// moment work in the background wakes it, seconds before its first word.
    /// None: it never said.
    idles: Option<bool>,
    /// A task of its ended, and it has not ended a turn or said that it is
    /// idle since: a Claude that says no state may be about to open one.
    woken: bool,
    /// This process was given a message: from then on only its own word says
    /// that it is idle.
    given: bool,
    /// The MCP servers this process was given, and whether it is yet to be
    /// asked for the first time which of them it connected.
    given_servers: Vec<Server>,
    connecting: bool,
    /// The ones of them that were slow or hung.
    trials: Trials,
    /// The model of the last message of the session and how many tokens of
    /// context it read and wrote.
    context: Option<(String, u64)>,
    /// The pictures of this turn's messages, by the text they go with.
    pictures: HashMap<String, Vec<Value>>,
}

/// What Claude is given back after a compaction. It takes about 10,000
/// characters from one hook and puts a longer text in a file, so several are
/// registered, each for one part.
#[derive(Default)]
struct Restore {
    token: String,
    /// The callbacks that came, by part, and the request of those that wait.
    came: [Option<Value>; RESTORE_PARTS],
    /// What each part says, once the core answered.
    parts: Option<Vec<String>>,
    /// The parts that Claude was handed.
    handed: usize,
}

/// Enough for the longest block of the core
/// ([`daimon_core::engine::continuity::BLOCK_MAX`]).
const RESTORE_PARTS: usize = 8;
const RESTORE_PART: usize = 9_500;

/// The text in parts of at most [`RESTORE_PART`] bytes, cut at line ends
/// where that does not take more hooks than there are. `None`: it does not fit
/// in them either way.
fn in_parts(text: &str) -> Option<Vec<String>> {
    [RESTORE_PART, 500]
        .into_iter()
        .find_map(|spare| parts_sparing(text, spare))
}

/// In parts, where a line that does not fit in what is left of one goes to the
/// next if that leaves at most `spare` bytes empty, and is cut otherwise.
fn parts_sparing(text: &str, spare: usize) -> Option<Vec<String>> {
    let mut parts = vec![String::new()];
    for line in text.split_inclusive('\n') {
        let mut rest = line;
        while !rest.is_empty() {
            let last = parts.last_mut()?;
            let left = RESTORE_PART - last.len();
            if !last.is_empty() && rest.len() > left && left <= spare {
                parts.push(String::new());
                continue;
            }
            let mut end = rest.len().min(left);
            while !rest.is_char_boundary(end) {
                end -= 1;
            }
            last.push_str(&rest[..end]);
            rest = &rest[end..];
        }
    }
    let n = parts.len();
    if n > 1 {
        for (i, part) in parts.iter_mut().enumerate() {
            part.insert_str(
                0,
                &format!("[Given back after the compaction, part {} of {n}]\n", i + 1),
            );
        }
    }
    (n <= RESTORE_PARTS).then_some(parts)
}

/// The most picture bytes one message carries, as in the old engine. Claude
/// opens any other by the path its text gives.
const MAX_PICTURE_BYTES: u64 = 4 * 1024 * 1024;

/// How long a new Claude may take to connect its MCP servers before the turn
/// starts without them (the old engine's), and how long a later turn waits
/// for the ones that failed to connect again.
const CONNECT: Duration = Duration::from_secs(15);
const RECONNECT: Duration = Duration::from_secs(5);

/// The adapter waits for the servers ([`Sdk::servers`]), so that Claude does
/// not hold a prompt for them as well, and a slow one goes on connecting
/// across turns instead of failing after 27 seconds. Claude documents neither
/// for this: `tests/core_routes/claude_servers_real.py` notices when they stop
/// working. Then turns are held longer, and nothing the model is told is false.
fn waits() -> [(&'static str, String); 2] {
    [
        ("CLAUDE_CODE_MCP_STARTUP_WAIT_MS", "1000".into()),
        ("MCP_TIMEOUT", trial::START.as_millis().to_string()),
    ]
}

/// How long the end of a native turn may follow its Stop hook.
const NATIVE_END: Duration = Duration::from_secs(10);

/// How many messages of earlier turns are remembered.
const PAST: usize = 256;

impl Sdk {
    /// Starts Claude, and records where its arguments put the standing text
    /// once Claude answered the start (its `initialize`), refused included.
    fn start(&mut self, kit: &mut Kit, workspace: &PathBuf) -> Result<(), String> {
        let mut started = self.spawn(kit, workspace);
        if started.is_err() && !self.left_out.is_empty() {
            // A second copy of a message is better than one nobody serves.
            eprintln!("Claude does not go on from before what was refused: its copy stays");
            self.refused.clear();
            self.bring_back();
            started = self.spawn(kit, workspace);
        }
        let sent = self
            .args
            .iter()
            .position(|a| a == "--system-prompt")
            .and_then(|i| self.args.get(i + 1))
            .map(String::as_str);
        daimon_adapter_kit::context::receipt(
            &kit.args,
            &daimon_adapter_kit::context::Receipt {
                harness: "claude",
                version: &kit.version,
                operation: if self.resuming { "resume" } else { "start" },
                session: &self.native,
                placement: &self.placement,
                standing: &self.standing,
                sent,
                outcome: started.clone(),
            },
        );
        started
    }

    fn spawn(&mut self, kit: &mut Kit, workspace: &PathBuf) -> Result<(), String> {
        self.proc = None; // nothing of the process before it is left
        self.trials.end(); // nor of the servers tried beside it
        self.cancels = false;
        self.background.clear();
        self.over.clear();
        (self.restore, self.hooked) = (None, false);
        self.agents.clear();
        self.inside.clear();
        self.ends.clear();
        self.working = false;
        (self.idles, self.woken, self.given) = (None, false, false);
        self.held = None;
        self.left_out.clear();
        let mut extra = vec![
            "-p".into(),
            "--input-format".into(),
            "stream-json".into(),
            "--output-format".into(),
            "stream-json".into(),
            "--verbose".into(),
            "--replay-user-messages".into(),
            "--include-partial-messages".into(),
        ];
        // The Agent SDK profile: the bridge takes the same lines and
        // arguments, plus where the SDK and the Claude executable are.
        let bridged = kit.args.profile == "agent-sdk";
        if bridged {
            let module = kit
                .args
                .option("agent-sdk")
                .ok_or("the agent-sdk profile needs the option agent-sdk (the SDK module)")?;
            let claude = kit
                .args
                .option("claude")
                .ok_or("the agent-sdk profile needs the option claude (the Claude executable)")?;
            extra.splice(
                0..0,
                [
                    "--agent-sdk-module".to_string(),
                    module.to_string(),
                    "--claude-executable".to_string(),
                    claude.to_string(),
                ],
            );
        }
        // Checked again at each start: a grant or a secret may have changed.
        let (controller, conversation) = self.mcp.as_ref().ok_or("the session is not open")?;
        let offer = crate::mcp_config(kit, controller, conversation, &self.native)?;
        // The standing text follows the servers this start runs with: the
        // label only while its DMK binding is given, the DMK write line only
        // while the curation route is.
        if let Some(standing) = kit.standing_for(&offer)
            && standing != self.standing
        {
            let (system, placed) = crate::placed_args(&kit.args, &kit.version, &standing)?;
            let at = self
                .args
                .iter()
                .position(|a| a == "--system-prompt" || a == "--append-system-prompt");
            match at {
                Some(at) => {
                    self.args.splice(at..at + 2, system);
                }
                None => self.args.extend(system),
            }
            self.placement = placed;
            self.standing = standing;
        }
        extra.extend(self.args.iter().cloned());
        let approved = crate::approved(offer.selected());
        extra.extend(["--allowedTools".into(), approved.join(",")]);
        let plugins = kit.plugins(&self.native);
        for directory in &plugins.directories {
            extra.extend(["--plugin-dir".into(), directory.display().to_string()]);
        }
        // Nothing of the seat's or the workspace's settings, a conflict with
        // ours on each count: their hooks (a Stop hook of theirs would decide
        // continuations that are the core's, J5/J7), their `apiKeyHelper`
        // and `env` (a route to usage billing instead of the seat's plan),
        // their CLAUDE.md, agents and output styles (words beside the
        // owner's identity), their plugins and MCP servers (the owner's
        // selection). Claude's own skills, agents and tools stay; the owner's
        // plugins come with `--plugin-dir`. The bridge tells the SDK the same.
        if !bridged {
            extra.extend(["--setting-sources".into(), String::new()]);
        }
        let mut record = transcript::find(&kit.args.env, &self.native)?;
        let again = self.given_again(kit);
        let ids: Vec<String> = again.iter().map(|r| r.id.clone()).collect();
        let before = record.as_deref().filter(|_| !ids.is_empty());
        let before = before.and_then(|at| transcript::before(Path::new(at), &ids));
        let begins = before == Some(Before::Nothing);
        if begins && self.set_aside(record.as_deref().unwrap_or_default()) {
            (record, self.started) = (None, false);
            self.left_out = again;
        } else if matches!(before, Some(Before::Entry(_))) {
            self.left_out = again;
        }
        self.resuming = self.started || record.is_some();
        if self.resuming {
            transcript::resume(&mut extra);
            if let Some(Before::Entry(id)) = before {
                extra.extend(["--resume-session-at".into(), id]);
            }
        }
        self.transcript = record.or(self.transcript.take());
        // The bridge runs Claude as its child: its end takes Claude with it.
        let mut p = if bridged {
            kit.spawn_tree(&extra, workspace)?
        } else {
            kit.spawn(&extra, workspace)?
        };
        let init = json!({ "type": "control_request", "request_id": "init",
            "request": { "subtype": "initialize", "hooks": {
                "PreToolUse": [{ "matcher": null, "hookCallbackIds": ["tool"] }],
                "Stop": [{ "matcher": null, "hookCallbackIds": ["stop"] }],
                "UserPromptSubmit": [{ "matcher": null, "hookCallbackIds": ["prompt"] }],
                "SessionStart": [{ "matcher": "compact", "timeout": daimon_adapter_kit::RESTORE_HOOK_S,
                    "hookCallbackIds": (0..RESTORE_PARTS).map(|n| format!("restore{n}")).collect::<Vec<_>>() }],
                "SubagentStart": [{ "matcher": null, "hookCallbackIds": ["subagent"] }] } } });
        if !p.send(&init) {
            return Err("the harness does not read".into());
        }
        let wait = kit
            .args
            .option("start-timeout-ms")
            .and_then(|v| v.parse().ok())
            .unwrap_or(30_000);
        let g = p.generation;
        // Claude's own words for a session it has no transcript of; it says
        // them before it answers anything.
        let missing = format!("No conversation found with session ID: {}", self.native);
        let mut gone = false;
        let init = kit.wait_for_or_end(g, Duration::from_millis(wait), |v| {
            let ours = v["type"] == "control_response" && v["response"]["request_id"] == "init";
            if ours || v["type"] == "result" {
                gone |= v.to_string().contains(&missing);
            }
            ours
        });
        kit.history_gone = gone && self.resuming;
        let init = match init {
            Ok(init) => init,
            Err(ended) => {
                // Started and silent for the whole window, or ended (a
                // refused workspace): read from its output, not raced
                // against its exit.
                let silent = !ended && p.alive();
                p.kill();
                return Err(if silent {
                    "unconfirmed"
                } else {
                    "the harness did not start in the workspace"
                }
                .into());
            }
        };
        if init["response"]["subtype"] != "success" {
            p.kill();
            return Err(format!(
                "the harness did not initialize: {}",
                init["response"]["error"]
                    .as_str()
                    .unwrap_or("no reason given")
            ));
        }
        kit.mcp_applied(&offer);
        self.given_servers.clone_from(&offer.servers);
        self.connecting = true;
        kit.plugins_applied(&plugins);
        // Each row has the name it is chosen by and the model it is now.
        let rows = init["response"]["response"]["models"].as_array();
        let names = rows
            .into_iter()
            .flatten()
            .flat_map(|row| [&row["value"], &row["resolvedModel"]])
            .filter_map(|name| name.as_str().map(String::from));
        let mut models: Vec<String> = Vec::new();
        for name in names {
            if name != "default" && !models.contains(&name) {
                models.push(name);
            }
        }
        kit.report_models(&models);
        kit.report(
            "harness.json",
            &offers(&init["response"]["response"], &kit.version),
        );
        if !self.resuming {
            kit.report("context.json", &json!({}));
        }
        self.proc = Some(p);
        self.workspace.clone_from(workspace);
        self.waking = None;
        let kept = self.wakes_file.as_ref().and_then(|f| std::fs::read(f).ok());
        self.ended_wakes = kept
            .and_then(|kept| serde_json::from_slice(&kept).ok())
            .unwrap_or_default();
        Ok(())
    }

    /// The result of the native turn that told Claude what a move cut. Only
    /// a turn that ended well proves Claude heard it: then the record goes;
    /// otherwise it stays, and is told with the next prompt that is given
    /// (never on the adapter's own, after a Stop). A prompt held for it
    /// goes now. Where a Stop ended that native turn, the held prompt never
    /// went: its turn ends interrupted, and no other.
    fn woke(&mut self, v: &Value) -> Vec<Native> {
        self.waking = None;
        self.limited = false;
        let heard = v["terminal_reason"] == "hook_stopped"
            || (v["is_error"] != true && v["subtype"] == "success");
        let mut out = Vec::new();
        if heard {
            if let Some(file) = &self.cut_file {
                let _ = std::fs::remove_file(file);
            }
            out.extend(self.said(&v["result"]));
        } else {
            eprintln!("Claude did not hear what the move cut; it is told with the next prompt");
        }
        if let Some(pool) = self.pool.as_mut() {
            pool.record();
        }
        self.last.clear();
        let held = self.held.take();
        if held.is_some() && self.interrupting {
            self.interrupting = false;
            out.push(Native::Ended(End::Interrupted));
            return out;
        }
        // Work outside any turn is over; a turn whose prompt has not reached
        // Claude yet does not end by it.
        out.push(Native::Ended(End::Completed));
        if let Some(m) = held {
            if self.proc.as_mut().is_some_and(|p| p.send(&m)) {
                (self.unserved, self.reached) = (true, false);
            } else {
                out.push(Native::Gone); // the prompt went nowhere
            }
        }
        out
    }

    /// The timers Claude lists as a turn ends (seen in 2.1.354). A resumed
    /// session brings those of `CronCreate` back by itself; one of
    /// `ScheduleWakeup` (`loop`) ends with the process, and nobody says so.
    fn keep_wakes(&mut self, listed: &Value) {
        let (Some(file), Some(listed)) = (&self.wakes_file, listed.as_array()) else {
            return; // It does not say: what was kept stays.
        };
        self.timers = listed.iter().any(|c| c["loop"] != true);
        let wakes: Vec<_> = listed.iter().filter(|c| c["loop"] == true).collect();
        let done = if wakes.is_empty() {
            match std::fs::remove_file(file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        } else {
            std::fs::write(file, json!(wakes).to_string())
        };
        if let Err(e) = done {
            eprintln!("the wake-ups of Claude are not kept: {e}");
        }
    }

    /// The answer to a prompt's hook: which wake-ups ended with the process
    /// before, told once. The list goes with the next Stop hook.
    fn tell_wakes(&mut self) -> Value {
        let ended = std::mem::take(&mut self.ended_wakes);
        if ended.is_empty() {
            return json!({});
        }
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let each = ended.iter().map(|w| {
            let (at, prompt) = (text(&w["schedule"]), text(&w["prompt"]));
            format!("- at `{at}` (cron, local time), with the prompt: {prompt}")
        });
        let each = each.collect::<Vec<_>>().join("\n");
        let told = format!(
            "Your process was started again since your last turn. What you had set with ScheduleWakeup ended with it and will not fire, unless it did before:\n{each}\nSet it again if it still serves. Timers of CronCreate go on."
        );
        json!({ "hookSpecificOutput": { "hookEventName": "UserPromptSubmit", "additionalContext": told } })
    }

    /// Tells a new Claude what a move cut (#1794), as Claude Code tells of
    /// background work that ended: one `<task-notification>` for each, by its
    /// tool call where it is known. It wakes the session on its own, outside
    /// any turn of the core, and what it says goes where that work belonged;
    /// no prompt of anyone else carries it. It is written only as a
    /// committed prompt is given, which authorizes work again, just before
    /// that prompt, which waits for it.
    fn wake_cut(&mut self) {
        self.waking = None;
        let Some(file) = &self.cut_file else { return };
        let Ok(text) = std::fs::read_to_string(file) else {
            return;
        };
        let Ok(kept) = serde_json::from_str::<Value>(&text) else {
            eprintln!("what the move cut cannot be read: {}", file.display());
            return;
        };
        match self.write(&notification(&kept)) {
            Ok(id) => self.waking = Some(id),
            Err(e) => eprintln!("what the move cut was not told: {e}"),
        }
    }

    pub fn open(&mut self, kit: &mut Kit, req: &OpenReq) -> Result<String, String> {
        let native = req
            .native
            .clone()
            .or_else(|| req.fresh.clone())
            .unwrap_or_else(crate::new_id);
        self.native.clone_from(&native);
        (self.args, self.placement) = crate::common_args(kit, req, &native)?;
        self.standing.clone_from(&req.identity);
        // The last: Claude says when its session is idle (`runs`).
        for (name, value) in crate::BILLED_ELSEWHERE
            .into_iter()
            .chain(crate::KEEPS_ITS_MODEL)
            .chain([("CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS", "1")])
            .map(|(name, value)| (name, value.to_string()))
            .chain(waits())
        {
            kit.args.env.retain(|(k, _)| k != name);
            kit.args.env.push((name.into(), value));
        }
        self.started = req.started;
        self.mcp = Some((req.mcp.clone(), req.conversation.clone()));
        self.pool = Pool::configured(&mut kit.args, &native)?;
        self.cut_file = Some(kit.args.state_dir.join(format!(
            "seat-cut-{}.json",
            daimon_adapter_kit::journal::safe(&native)
        )));
        self.refused_file = Some(kit.args.state_dir.join(format!(
            "refused-{}.json",
            daimon_adapter_kit::journal::safe(&native)
        )));
        let refused = self.refused_file.as_ref().map(std::fs::read);
        (self.refused, self.aside, self.timers) = refused
            .and_then(|kept| serde_json::from_slice(&kept.ok()?).ok())
            .unwrap_or_default();
        self.wakes_file = Some(kit.args.state_dir.join(format!(
            "wake-ups-{}.json",
            daimon_adapter_kit::journal::safe(&native)
        )));
        if self.pool.is_some() {
            // Claude starts with the turn that needs it: a session opens
            // also while no seat has quota. Work a move cut before this
            // worker is told with that turn's prompt.
            self.workspace = PathBuf::from(&req.workspace);
            return Ok(native);
        }
        self.bring_back();
        self.start(kit, &PathBuf::from(&req.workspace))?;
        Ok(native)
    }

    /// Takes the session's seat for a turn, where the owner gave a pool:
    /// at every turn boundary, so that a move that is due (the seat is out,
    /// or past the pool's early threshold) happens there. `ending`: the
    /// native turn is at its end (its Stop hook), so it is not cut. Claude
    /// ends if it runs on another one, or if its work was cut for the move;
    /// says whether Claude must start again.
    fn sit(&mut self, kit: &mut Kit, ending: bool) -> Result<bool, String> {
        self.refusal = None;
        let idle = self.idle();
        let turning = !ending && self.proc.is_some() && self.working;
        let busy = turning || (self.proc.is_some() && !self.background.is_empty());
        let Some(pool) = self.pool.as_mut() else {
            return Ok(false);
        };
        let session = Session {
            native: &self.native,
            workspace: &self.workspace,
            started: self.started,
            idle,
            busy,
            human: kit.from_person,
        };
        let (proc, background, file) = (
            &mut self.proc,
            &mut self.background,
            self.cut_file.as_deref(),
        );
        let cut_generation = &mut self.cut_generation;
        let mut outgoing = None;
        let cut = |c: &Cut| {
            // What ran is kept on the disk first, from the list of background
            // tasks Claude gave (#1798), each as not settled yet: the new
            // Claude is told of it whenever it starts, by this worker or the
            // next one. Work that cannot be kept is not ended.
            let file = file.ok_or("no place to keep it")?;
            let id = crate::new_id();
            keep_cut(file, c, &id, background, turning).map_err(|e| e.to_string())?;
            // Claude ends with its background work (the bridge's tree, or
            // Claude's own children with it) before its history is copied.
            // That work is over: the core hears it as that process ends.
            let tasks = std::mem::take(background);
            if let Some(mut p) = proc.take() {
                *cut_generation = Some(p.generation);
                p.kill();
                outgoing = Some((p.generation, id, tasks));
            }
            Ok(())
        };
        let taken = pool.take(&mut kit.args, &session, cut);
        // What that process said of its tasks before it ended, while the
        // broker was asked, is read now, before anything tells the new
        // Claude of the cut (#1801 review r2).
        if let (Some((generation, id, tasks)), Some(file)) = (outgoing, self.cut_file.as_deref()) {
            settle_cut(kit, file, generation, &id, tasks);
        }
        match taken {
            Ok(Taken {
                moved,
                transcript,
                usage,
            }) => {
                if moved {
                    self.proc = None;
                }
                self.transcript = transcript;
                // The slot alone: the account stays with the pool.
                kit.report("seat.json", &json!({ "slot": pool.slot() }));
                kit.usage_of_account(usage);
                Ok(moved)
            }
            Err(refusal) => {
                self.refusal = Some(refusal);
                Err("no Claude seat".into())
            }
        }
    }

    /// Claude does nothing that would end with it: no work in the background
    /// and no turn of its own.
    fn idle(&self) -> bool {
        self.proc.is_none() || (self.background.is_empty() && !self.working)
    }

    /// What Claude runs, by its own word (contract 1.15): `idle` is never said
    /// while a turn runs, nor once a task that ended opened one, nor while a
    /// subagent works. A Claude that never said its state is not known to rest,
    /// unless its process was given nothing and did nothing.
    pub fn runs(&self) -> Runs {
        if self.proc.is_none() {
            return Runs::default();
        }
        let (commands, agents): (Vec<_>, Vec<_>) = self.background.iter().partition(|t| t.command);
        let quiet = !self.given && !self.working && !self.woken && self.background.is_empty();
        let works = match self.idles {
            _ if !agents.is_empty() => Some("Claude has a subagent at work"),
            Some(false) => Some("Claude is at work by itself"),
            None if self.working || self.woken => Some("Claude is at work by itself"),
            None if !quiet => Some("Claude does not say whether it is at work"),
            _ => None,
        };
        Runs {
            works: works.map(Into::into),
            background: commands.iter().map(|t| t.described.clone()).collect(),
        }
    }

    /// Claude's list of background tasks, with the subagents that wait for
    /// one of them: they go on by themselves, some milliseconds after a list
    /// that has neither.
    fn listed(&mut self, v: &Value) -> Vec<Task> {
        let mut now = background_tasks(&v["tasks"]);
        for t in now.iter().filter(|t| !t.command) {
            self.agents.retain(|a| a.id != t.id);
            self.agents.push(t.clone());
        }
        bound(&mut self.agents);
        for id in waiting(v) {
            if !now.iter().any(|t| t.id == id) {
                // One never listed is work all the same: Claude says so.
                let known = self.agents.iter().find(|a| a.id == id);
                now.push(known.cloned().unwrap_or_else(|| Task {
                    id: id.into(),
                    tool: None,
                    described: format!("local_agent {id}"),
                    command: false,
                    owner: None,
                }));
            }
        }
        now
    }

    /// What the model reads of the ends of tasks, each with the tool call it
    /// is of. A subagent that Claude itself resumed ends again in a prompt
    /// that names only the subagent (seen with 2.1.354, #1961): the frame of
    /// that end named the call. Where two calls of one subagent could be
    /// meant, none is: a report never goes to another request.
    fn read(&mut self, prompt: &str) -> Vec<Native> {
        let ends = &mut self.ends;
        woken_by(prompt, |named, task| {
            let mine = || ends.iter().filter(|(t, _)| t == task);
            if let Some(call) = named {
                // Prompts come in order: what came before it was read.
                let before = mine().take_while(|(_, c)| *c != call).count();
                if before < mine().count() {
                    let mut n = 0;
                    ends.retain(|(t, _)| {
                        n += usize::from(t == task);
                        t != task || n > before
                    });
                }
                return Some(call);
            }
            let (_, call) = mine().next()?;
            mine().all(|(_, c)| c == call).then(|| call.clone())
        })
        .collect()
    }

    /// Whether the subagent that started this task hears of its end (seen
    /// with 2.1.354): while it works, and while it waits for it. One that
    /// failed or was stopped hears nothing, and Claude tells nobody else.
    fn heard(&self, t: &Task) -> bool {
        t.owner.as_ref().is_some_and(|o| {
            self.inside.contains(o) || self.background.iter().any(|a| !a.command && a.id == *o)
        })
    }

    /// A frame about Claude's background tasks: a new list of them, or one
    /// task's notification (the task is over whether or not a new list
    /// follows). It wakes the session, unless a subagent started that task.
    fn background_frame(&mut self, v: &Value) -> Vec<Native> {
        let mut out = Vec::new();
        if v["subtype"] == "background_tasks_changed" {
            let now = self.listed(v);
            let left = std::mem::replace(&mut self.background, now);
            self.over.extend(
                left.into_iter()
                    .filter(|t| !self.background.iter().any(|n| n.id == t.id)),
            );
            bound(&mut self.over);
            out.push(Native::Background(self.tasks()));
            return out;
        }
        // It may have left the list just before.
        let id = v["task_id"].as_str().unwrap_or_default();
        self.inside.retain(|a| a != id);
        let at = self.background.iter().position(|task| task.id == id);
        let task = at.map(|i| self.background.remove(i)).or_else(|| {
            let i = self.over.iter().position(|task| task.id == id)?;
            Some(self.over.remove(i))
        });
        // Claude tells the end of a command of the turn itself the same way,
        // cut or not (seen with 2.1.354): it was in no list and has no file.
        // It wakes nobody.
        if task.is_none() && v["output_file"] == "" {
            return out;
        }
        let heard = task.as_ref().is_some_and(|t| self.heard(t));
        if !heard && v["owned_by_subagent"] != true {
            self.woken = true;
            let call = v["tool_use_id"].as_str().map(String::from);
            if let Some(call) = &call {
                self.ends.push((id.into(), call.clone()));
                bound(&mut self.ends);
            }
            out.push(Native::Woken(call));
        }
        if let Some(task) = task {
            let untold = !heard && v["owned_by_subagent"] == true;
            out.push(Native::TaskEnded {
                ended: TaskEnded {
                    untold,
                    ..task_ended(task, v)
                },
                heard,
                tasks: self.tasks(),
            });
        }
        out
    }

    /// The background tasks, as the core is told of them.
    fn tasks(&self) -> Vec<BackgroundTask> {
        self.background
            .iter()
            .map(|t| BackgroundTask {
                // One Claude gave no id is known by its place in one list only.
                id: Some(&t.id)
                    .filter(|id| !id.starts_with('#'))
                    .cloned()
                    .unwrap_or_default(),
                what: t.described.clone(),
            })
            .collect()
    }

    /// The turn's prompt, that nobody served, stays in Claude's history. Whether
    /// it comes again is not known here.
    fn refuse(&mut self) {
        if !self.background.is_empty() {
            // The next Claude is told of that work, or has some of it left: a
            // turn of its own, which would go on without what it left out.
            return self.forget_refused();
        }
        let (text, of) = self.asked.clone();
        let id = self
            .hook_said
            .clone()
            .unwrap_or_else(|| self.prompt.clone());
        self.refused.push(Refused { id, text, of });
        self.keep_refused();
    }

    /// Those that were refused and that the prompt which is about to go may
    /// have, by its originals: `fits` looks at its words. None where Claude may
    /// begin with a turn of its own.
    fn given_again(&self, kit: &Kit) -> Vec<Refused> {
        if self.timers || self.cut_file.as_deref().is_some_and(Path::exists) {
            return Vec::new();
        }
        let refused = self.refused.iter();
        refused
            .filter(|r| r.comes_with(&kit.giving))
            .cloned()
            .collect()
    }

    /// The prompt that goes now has all that this Claude was not given of the
    /// history. If not, another one takes its place, with the whole history:
    /// what a person wrote is never left out of it.
    pub fn fits(&mut self, kit: &mut Kit, prompt: &str) -> Result<bool, String> {
        let missing = |r: &Refused| !r.is_in(prompt);
        if !self.left_out.iter().any(missing) {
            return Ok(true);
        }
        eprintln!("what was refused is not all given again: it stays in the history");
        self.refused.retain(|r| !missing(r));
        self.proc = None;
        self.bring_back();
        self.revive_here(kit)?;
        self.servers(kit);
        Ok(false)
    }

    /// The session begins again: its history so far gets a name that nobody
    /// takes for a session, written down first, and the seats it left keep
    /// nothing of it.
    fn set_aside(&mut self, history: &str) -> bool {
        let pool = self.pool.as_ref();
        if pool.is_some_and(|p| !p.remove_copies(&self.native, history)) {
            return false;
        }
        let aside = Aside::of(history);
        let older = self.aside.replace(aside.clone());
        let put = self.keep_refused() && aside.put();
        if let Some(older) = older.filter(|_| put) {
            older.gone_into(&aside.kept);
        }
        put
    }

    /// The history that was set aside is the session's again: no prompt that
    /// says all of it was read. Before the session takes a seat.
    fn bring_back(&mut self) {
        if self.aside.as_ref().is_some_and(Aside::back) {
            (self.started, self.aside) = (true, None);
        }
        self.left_out.clear();
        self.keep_refused();
    }

    fn forget_refused(&mut self) {
        self.refused.clear();
        if let Some(aside) = self.aside.take() {
            aside.gone_into(&aside.history);
        }
        self.keep_refused();
    }

    /// False where it could not.
    fn keep_refused(&self) -> bool {
        let Some(file) = &self.refused_file else {
            return false;
        };
        if self.refused.is_empty() && self.aside.is_none() && !file.exists() {
            return true;
        }
        std::fs::write(
            file,
            json!([self.refused, self.aside, self.timers]).to_string(),
        )
        .inspect_err(|e| eprintln!("the prompts that were refused are not kept: {e}"))
        .is_ok()
    }

    /// The model answers: the turn's prompt is served.
    fn works(&mut self) {
        if !self.refused.is_empty() {
            self.forget_refused();
        }
        self.left_out.clear();
        self.unserved = false;
        self.working = true;
    }

    /// Claude runs on another seat, in the same native session, for a prompt
    /// that the one before refused. False when nothing told the pool that this
    /// one is out. A continuation goes where the session has a seat now. The
    /// new process connects its servers anew, for the prompt that comes next.
    pub fn elsewhere(&mut self, kit: &mut Kit) -> Result<bool, String> {
        let moved = self.sit(kit, false)?;
        self.revive_here(kit)?;
        if moved {
            self.servers(kit);
        }
        Ok(moved)
    }

    pub fn revive(&mut self, kit: &mut Kit) -> Result<(), String> {
        let again = self.given_again(kit);
        if !self.left_out.is_empty() && self.left_out != again {
            self.proc = None; // what it was brought for does not come
        }
        if self.proc.is_none() {
            self.bring_back();
        }
        self.sit(kit, false)?;
        if !again.is_empty() && self.left_out.is_empty() && self.idle() {
            self.proc = None; // the next one goes on from before them
        }
        self.follow_model(kit);
        self.revive_here(kit)?;
        self.servers(kit);
        Ok(())
    }

    /// Asks Claude which of its MCP servers it has connected, for the prompt
    /// that is about to go. One that is missing never holds the turn: a new
    /// Claude gets time to connect them, and later one that is connecting gets
    /// less. One that failed is connected again once it answers a trial.
    fn servers(&mut self, kit: &mut Kit) {
        let Some(p) = self.proc.as_mut() else { return };
        let fresh = std::mem::take(&mut self.connecting);
        let mut until = Instant::now() + if fresh { CONNECT } else { RECONNECT };
        let mut now = mcp_status(kit, p, until);
        let failed = now.iter().flatten().filter(|(_, s)| s == "failed");
        let failed = self
            .given_servers
            .iter()
            .filter(|s| !fresh && failed.clone().any(|(name, _)| *name == s.name));
        let ready: Vec<&Server> = failed
            .filter(|s| {
                self.trials
                    .answers(s, &kit.args.env, &self.workspace, until)
            })
            .collect();
        if !ready.is_empty() {
            until = Instant::now() + RECONNECT; // for all of them
        }
        for server in &ready {
            let again = json!({ "subtype": "mcp_reconnect", "serverName": server.name });
            if ask(kit, p, &again, until).is_none() && Instant::now() >= until {
                self.trials.over(&server.name);
            }
        }
        if !ready.is_empty() {
            let soon = until.max(Instant::now() + Duration::from_secs(1));
            now = mcp_status(kit, p, soon).or(now);
        }
        while now.iter().flatten().any(|(_, s)| s == "pending") && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(200));
            now = mcp_status(kit, p, until).or(now);
        }
        for (name, state) in now.iter().flatten() {
            match state.as_str() {
                "connected" => self.trials.connected(name),
                "pending" => self.trials.slow(name),
                _ => {}
            }
        }
        let connected: Option<Vec<String>> = now.map(|all| {
            let connected = all.into_iter().filter(|(_, s)| s == "connected");
            connected.map(|(name, _)| name).collect()
        });
        let given: Vec<String> = self.given_servers.iter().map(|s| s.name.clone()).collect();
        kit.mcp_connected(&given, connected.as_deref());
    }

    /// Claude starts again on the same session for a newer model, once it does
    /// nothing that would end with it.
    fn follow_model(&mut self, kit: &Kit) {
        let model = self.args.iter().position(|a| a == "--model");
        if self.idle()
            && let Some(given) = model.and_then(|at| self.args.get_mut(at + 1))
            && let Some(now) = kit.args.option("model").filter(|now| *given != **now)
        {
            *given = now.into();
            self.proc = None;
        }
    }

    fn revive_here(&mut self, kit: &mut Kit) -> Result<(), String> {
        if self.proc.as_mut().is_some_and(Proc::alive) {
            return Ok(());
        }
        let ws = self.workspace.clone();
        self.start(kit, &ws)
    }

    /// Reads the pictures that go with a message, while they fit.
    pub fn show(&mut self, text: &str, pictures: &[Picture], steer: bool) -> Result<(), String> {
        if !steer {
            self.pictures.clear();
        }
        let mut left = MAX_PICTURE_BYTES;
        let mut blocks = Vec::new();
        for p in pictures {
            let Some(data) = p.read(left)? else { continue };
            left -= data.len() as u64;
            blocks.push(json!({ "type": "image", "source": { "type": "base64",
                "media_type": p.media_type, "data": STANDARD.encode(data) } }));
        }
        if !blocks.is_empty() {
            self.pictures.insert(text.into(), blocks);
        }
        Ok(())
    }

    pub fn submit(&mut self, kit: &mut Kit, text: &str) -> Result<(), String> {
        self.interrupting = false;
        self.asked = (text.into(), kit.giving.clone());
        self.hook_said = None;
        self.last.clear();
        self.past.extend(self.steers.drain(..).map(|(id, _)| id));
        self.past.extend(self.answered.drain(..));
        self.past.push_back(std::mem::take(&mut self.prompt));
        while self.past.len() > PAST {
            self.past.pop_front();
        }
        // Work a move cut and Claude has not heard of is told first, now that
        // a prompt authorizes work; the prompt waits for it.
        if self.waking.is_none() && self.cut_file.as_deref().is_some_and(Path::exists) {
            self.wake_cut();
        }
        self.prompt = self.send_user(text, self.waking.is_some())?;
        self.unserved = true;
        self.reached = false;
        Ok(())
    }

    pub fn steer(&mut self, attempt: &AttemptId, text: &str) -> Result<(), String> {
        if self.interrupting {
            // It would run after the Stop, as a turn of its own.
            return Err("the turn is being stopped".into());
        }
        if !self.cancels {
            // In Claude's queue no Stop could take it back.
            return Err("Claude does not cancel queued messages".into());
        }
        let id = self.write(text)?;
        self.steers.push((id, attempt.clone()));
        self.unserved = false; // the prompt alone is no longer the turn
        Ok(())
    }

    /// The message with this identity reached the model (`ran`) or is proven
    /// never to have run. Each counts once.
    fn settled(&mut self, id: &str, ran: bool) -> Option<Native> {
        self.started |= ran;
        if id == self.prompt {
            self.reached |= ran;
            if ran {
                self.left_out.clear(); // it has them now
            }
            return Some(if ran {
                Native::Echoed
            } else {
                Native::NeverRan
            });
        }
        let i = self.steers.iter().position(|(s, _)| s == id)?;
        let (id, attempt) = self.steers.remove(i);
        self.answered.push(id);
        let answer = if ran {
            SteerAnswer::Queued
        } else {
            SteerAnswer::Declined
        };
        Some(Native::SteerAck { attempt, answer })
    }

    /// Writes a user message; its identity.
    fn write(&mut self, text: &str) -> Result<String, String> {
        self.send_user(text, false)
    }

    /// Writes a user message, or holds it (`hold`) until the native turn
    /// that reads what a move cut ends; its identity.
    fn send_user(&mut self, text: &str, hold: bool) -> Result<String, String> {
        let id = crate::new_id();
        // It is about to run: what it said of its session before is over.
        self.idles = self.idles.map(|_| false);
        self.given = true;
        let mut content = vec![json!({ "type": "text", "text": text })];
        content.extend(self.pictures.get(text).into_iter().flatten().cloned());
        let m = json!({ "type": "user", "uuid": id, "message": { "role": "user", "content": content },
                        "parent_tool_use_id": null, "session_id": self.native });
        if hold && self.proc.as_mut().is_some_and(Proc::alive) {
            self.held = Some(m);
            Ok(id)
        } else if self.proc.as_mut().is_some_and(|p| p.send(&m)) {
            Ok(id)
        } else {
            Err("the harness does not read".into())
        }
    }

    pub fn interrupt(&mut self, kit: &mut Kit) {
        self.interrupting = true;
        self.trials.stop();
        let id = kit.next_id("interrupt");
        if let Some(p) = self.proc.as_mut() {
            p.send(
                &json!({ "type": "control_request", "request_id": id, "request": {
                "subtype": "interrupt", "cancel_queued": true } }),
            );
        }
    }

    /// False: Claude no longer reads.
    fn respond(&mut self, id: &Value, response: &Value) -> bool {
        self.proc.as_mut().is_some_and(|p| {
            p.send(&json!({ "type": "control_response",
                "response": { "subtype": "success", "request_id": id, "response": response } }))
        })
    }

    /// Its seat may be out since the turn began, or the pool cannot say. A
    /// server never ends the process, which would connect them all again and
    /// lose the one that took long: Claude gives the tools of one that came
    /// back with its next native turn, not in a continuation that its Stop
    /// hook takes (seen in 2.1.354), so that continuation is the next turn.
    pub fn continues(&mut self, kit: &mut Kit) -> Continues {
        if self.pool.is_some() && self.sit(kit, true) != Ok(false) {
            return Continues::NewProcess;
        }
        let missed = kit.not_connected.clone();
        self.servers(kit);
        if missed.iter().all(|n| kit.not_connected.contains(n)) {
            Continues::AtTheHook
        } else {
            Continues::NextNativeTurn
        }
    }

    /// Waits for the result of the native turn that the Stop hook let end. If
    /// it comes later it is known as an earlier turn's (`past`).
    pub fn native_turn_over(&mut self, kit: &mut Kit) -> bool {
        let Some(generation) = self.proc.as_ref().map(|p| p.generation) else {
            return false;
        };
        match kit.wait_for_or_end(generation, NATIVE_END, |v| v["type"] == "result") {
            Ok(result) => {
                // Its answer was given at the hook.
                let _ = self.frame(&result, None);
                true
            }
            Err(ended) => !ended,
        }
    }

    pub fn answer_stop(&mut self, token: &str, prompt: Option<&str>) {
        if let Some(prompt) = prompt {
            let said = format!("Stop hook feedback:\n{prompt}");
            self.asked = (said.clone(), Vec::new());
            self.hook_said = Some(said);
            self.last.clear(); // the continuation answers for itself
            (self.unserved, self.reached) = (true, true);
        }
        let r = prompt.map_or(json!({}), |p| json!({ "decision": "block", "reason": p }));
        self.respond(&json!(token), &r);
    }

    pub fn answer_tool(&mut self, token: &str, refuse: Option<&str>) {
        let r = refuse.map_or(json!({}), |_| bridge::tool_answer(refuse));
        self.respond(&json!(token), &r);
    }

    /// A hook that runs once Claude compacted, before its model goes on, asks
    /// for its part of what that lost.
    fn restore_asked(&mut self, part: usize, v: &Value) -> Vec<Native> {
        let (id, input) = (&v["request_id"], &v["request"]["input"]);
        // A subagent's own compaction is not the session's.
        let session = input["agent_id"].is_null();
        if input["source"] != "compact" || !session || part >= RESTORE_PARTS {
            self.respond(id, &json!({}));
            return Vec::new();
        }
        if let Some(r) = self.restore.as_mut().filter(|r| r.came[part].is_none()) {
            r.came[part] = Some(id.clone());
            if r.parts.is_some() {
                return self.hand_over(part).into_iter().collect();
            }
            return Vec::new();
        }
        // The first of its hooks: another compaction.
        let token = id.as_str().unwrap_or_default().to_string();
        let before = self.restore.replace(Restore {
            token: token.clone(),
            ..Restore::default()
        });
        for id in before
            .filter(|r| r.parts.is_none())
            .iter()
            .flat_map(|r| r.came.iter().flatten())
        {
            self.respond(id, &json!({}));
        }
        if let Some(r) = self.restore.as_mut() {
            r.came[part] = Some(id.clone());
        }
        self.hooked = true;
        vec![Native::Compacted, Native::RestoreAsk(token)]
    }

    /// Hands Claude one part of what the core answered. A hook may come only
    /// once the one before it was answered, so none waits for the others; that
    /// all were handed over is told with the last one.
    fn hand_over(&mut self, part: usize) -> Option<Native> {
        let r = self.restore.as_ref()?;
        let (id, parts) = (r.came[part].clone()?, r.parts.as_ref()?);
        let (text, n) = (parts.get(part).cloned(), parts.len());
        let sent = self.respond(&id, &bridge::restore_answer(text.as_deref()));
        let r = self.restore.as_mut()?;
        r.handed += usize::from(sent && text.is_some());
        (sent && text.is_some() && r.handed == n).then(|| Native::RestoreTaken(r.token.clone()))
    }

    /// The hooks of a compaction are over: what one of them did not come for
    /// is given to no later compaction, and was not given.
    fn restore_over(&mut self) {
        let left = self.restore.take().filter(|r| r.parts.is_none());
        for id in left.iter().flat_map(|r| r.came.iter().flatten()) {
            self.respond(id, &json!({}));
        }
    }

    pub fn answer_restore(&mut self, token: &str, text: Option<&str>) -> Handed {
        let Some(r) = self
            .restore
            .as_mut()
            .filter(|r| r.token == token && r.parts.is_none())
        else {
            return Handed::Nothing("Claude no longer waits for it");
        };
        let parts = text.and_then(in_parts);
        let given = parts.is_some();
        r.parts = Some(parts.unwrap_or_default());
        let all = (0..RESTORE_PARTS).filter_map(|n| self.hand_over(n)).count() > 0;
        match (all, given && self.proc.is_some()) {
            (true, _) => Handed::All,
            (_, true) => Handed::Underway,
            _ if given => Handed::Nothing("Claude ended"),
            _ => Handed::Nothing("it is too long for the hooks of Claude"),
        }
    }

    pub fn translate(&mut self, generation: u64, v: &Value, project: Option<&str>) -> Vec<Native> {
        if self
            .proc
            .as_ref()
            .is_none_or(|p| p.generation != generation)
        {
            return Vec::new();
        }
        self.frame(v, project)
    }

    /// A frame of Claude's current process. `project`: what a subagent that
    /// starts now is given.
    fn frame(&mut self, v: &Value, project: Option<&str>) -> Vec<Native> {
        let mut out = Vec::new();
        match v["type"].as_str().unwrap_or_default() {
            "control_request" => {
                let r = &v["request"];
                if let Some(t) = r["input"]["transcript_path"].as_str() {
                    self.transcript = Some(t.to_string());
                }
                match (r["subtype"].as_str(), r["callback_id"].as_str()) {
                    (Some("hook_callback"), Some("stop")) => {
                        self.keep_wakes(&r["input"]["session_crons"]);
                        out.extend(self.said(&r["input"]["last_assistant_message"]));
                        if let Some(id) = v["request_id"].as_str() {
                            out.push(Native::StopHook(id.to_string()));
                        }
                    }
                    // The prompt hook names no message: its replay is the
                    // evidence, and follows before any answer. It only tells
                    // whose background work woke the session.
                    (Some("hook_callback"), Some("prompt")) => {
                        out.extend(self.read(r["input"]["prompt"].as_str().unwrap_or_default()));
                        let told = self.tell_wakes();
                        self.respond(&v["request_id"], &told);
                    }
                    (Some("hook_callback"), Some(id)) if id.starts_with("restore") => {
                        let part = id["restore".len()..].parse().unwrap_or(RESTORE_PARTS);
                        out.extend(self.restore_asked(part, v));
                    }
                    // A subagent starts with the project of the turn (#1914).
                    (Some("hook_callback"), Some("subagent")) => {
                        self.respond(&v["request_id"], &bridge::subagent_answer(project));
                    }
                    // A subagent speaks to nobody: its tools are not held.
                    (Some("hook_callback"), Some("tool")) if r["input"]["agent_id"].is_null() => {
                        out.push(Native::ToolAsk {
                            token: v["request_id"].as_str().unwrap_or_default().into(),
                            step: Some(self.message.clone()),
                        });
                    }
                    // Claude Code's own policy decides; nobody here can
                    // grant more than it does.
                    (Some("can_use_tool"), _) => {
                        self.respond(
                            &v["request_id"],
                            &json!({ "behavior": "deny", "message": "no one can grant this here" }),
                        );
                    }
                    _ => {
                        self.respond(&v["request_id"], &json!({}));
                    }
                }
            }
            "control_response" => out.extend(self.stopped(&v["response"])),
            "user" if v["isReplay"] == true && v["parent_tool_use_id"].is_null() => {
                out.extend(self.read(&transcript::text(&v["message"]["content"])));
                // What Claude did before it read the prompt served something
                // else, for example work its last process left (#1921).
                if v["uuid"] == self.prompt.as_str()
                    && !self.reached
                    && self.steers.is_empty()
                    && self.answered.is_empty()
                {
                    self.unserved = true;
                }
                out.extend(v["uuid"].as_str().and_then(|id| self.settled(id, true)));
            }
            "system" if v["subtype"] == "init" => {
                // Claude says init as each prompt starts, not only as its
                // process does: the tasks it runs are told as they are. A new
                // process starts with none (`start`), so its first init tells
                // the core that nothing of the old one's work is left; a later
                // one on the same process erases nothing that still runs.
                out.push(Native::Background(self.tasks()));
                let can = v["capabilities"].as_array();
                let can = can.is_some_and(|c| c.iter().any(|x| x == "interrupt_cancel_queued_v1"));
                self.cancels = can;
            }
            "system" if v["subtype"] == "session_state_changed" => {
                self.idles = Some(v["state"] == "idle");
                self.woken &= v["state"] != "idle";
            }
            // Claude compacted its context (auto or /compact): what the
            // summary lost goes with the next prompt (#1802), unless its
            // hooks asked for it already.
            "system" if v["subtype"] == "compact_boundary" => {
                self.restore_over();
                if !std::mem::take(&mut self.hooked) {
                    out.push(Native::Compacted);
                }
            }
            "system"
                if v["subtype"] == "task_notification"
                    || v["subtype"] == "background_tasks_changed" =>
            {
                out.extend(self.background_frame(v));
            }
            "system" if v["subtype"] == "task_started" => {
                if v["task_type"] == "local_agent"
                    && v["is_backgrounded"] == false
                    && let Some(id) = v["task_id"].as_str()
                {
                    self.inside.push(id.into());
                    bound(&mut self.inside);
                }
            }
            // A subagent works: its frames say nothing else about this
            // turn's answer or end. A message's end is not the turn's.
            "user" | "assistant" | "stream_event" if !v["parent_tool_use_id"].is_null() => {
                self.unserved = false;
                out.push(Native::Busy);
            }
            "user" => {
                let ended =
                    transcript::tools(&v["message"]["content"], "tool_result", "tool_use_id");
                out.extend(ended.into_iter().map(Native::ToolEnd));
            }
            "tool_progress" => out.push(Native::Busy),
            "stream_event" => {
                out.push(Native::Busy);
                let e = &v["event"];
                if e["type"] != "ping" {
                    self.works();
                }
                if e["type"] == "message_start" {
                    self.draft.clear();
                }
                if e["type"] == "content_block_delta" && e["delta"]["type"] == "text_delta" {
                    self.draft
                        .push_str(e["delta"]["text"].as_str().unwrap_or_default());
                    out.push(Native::Text(self.draft.clone()));
                }
            }
            "assistant" => {
                let error = v["error"]
                    .as_str()
                    .or_else(|| (v["message"]["model"] == "<synthetic>").then_some("synthetic"));
                if let Some(e) = error {
                    if e.contains("rate_limit") || e.contains("billing") {
                        self.limited = true;
                    }
                } else {
                    self.works();
                    self.message = v["message"]["id"].as_str().unwrap_or_default().into();
                    if v["parent_tool_use_id"].is_null() {
                        self.context = context(&v["message"]).or(self.context.take());
                    }
                    let content = &v["message"]["content"];
                    let tools = transcript::tools(content, "tool_use", "id");
                    let ran = !tools.is_empty();
                    if ran {
                        let u = &v["message"]["usage"];
                        out.push(Native::Work(Spend {
                            tokens: u["output_tokens"].as_u64().unwrap_or(0)
                                + u["input_tokens"].as_u64().unwrap_or(0),
                            seconds: 0,
                        }));
                        out.extend(tools.into_iter().map(Native::ToolStart));
                    }
                    let t = transcript::text(content);
                    if !t.trim().is_empty() {
                        let id = &v["message"]["id"];
                        if id.is_null() || *id != self.last_id {
                            self.last.clear(); // another message
                            self.last_id = id.clone();
                        }
                        self.last.push(t.clone());
                        out.push(Native::Part(t));
                    }
                    if ran {
                        self.last.clear(); // what came before it is not the end
                    }
                }
            }
            "rate_limit_event" => {
                let i = &v["rate_limit_info"];
                self.limited = i["status"] == "rejected";
                self.limit_reset = i["resetsAt"].as_u64().map(|s| s * 1000);
                let told = pool::told(i);
                out.extend((!told.is_empty()).then_some(Native::Usage(told)));
                if let Some(pool) = self.pool.as_mut()
                    && pool.read(i)
                {
                    pool.record();
                }
            }
            "result" => {
                self.working = false;
                self.woken = false;
                let ids: Vec<&str> = v["user_message_uuids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .chain([&v["user_message_uuid"]])
                    .filter_map(Value::as_str)
                    .collect();
                if !ids.is_empty() && ids.iter().all(|i| self.past.iter().any(|p| p == i)) {
                    return out; // the late result of an earlier turn
                }
                self.restore_over();
                // The end of the native turn that told Claude what a move
                // cut is that turn's alone: no turn of the core ends by it.
                if self.waking.is_some()
                    && ids.contains(&self.waking.as_deref().unwrap_or_default())
                {
                    return self.woke(v);
                }
                out.extend(ids.into_iter().filter_map(|id| self.settled(id, true)));
                if let Some((model, used)) = &self.context
                    && let Some(window) = window(&v["modelUsage"], model)
                {
                    let used = *used;
                    out.push(Native::Context { used, window });
                }
                let busy = v["api_error_status"] == 529 || v["api_error_status"] == 503;
                let quota_out = self.limited || v["api_error_status"] == 429;
                if (busy || quota_out)
                    && v["is_error"] == true
                    && self.unserved
                    && self.reached
                    && !self.interrupting
                {
                    self.refuse();
                }
                let end = if v["terminal_reason"] == "hook_stopped" && !self.interrupting {
                    transcript::hook_stopped()
                } else if v["is_error"] != true && v["subtype"] == "success" {
                    End::Completed
                } else if self.interrupting {
                    End::Interrupted
                } else if quota_out {
                    let limit = self.limit_reset.filter(|_| self.limited);
                    // A seat that is out serves no background work either: the
                    // prompt goes to another one, which cuts that work (#1794).
                    if self.pool.is_some() && self.unserved && self.reached {
                        self.limited = false;
                        out.push(Native::Refused(quota(limit)));
                        return out;
                    }
                    // The next turn takes a seat: it need not wait for this one's.
                    quota(limit.filter(|_| self.pool.is_none()))
                } else if busy {
                    End::Busy
                } else {
                    End::Failed(v["subtype"].as_str().unwrap_or("error").into())
                };
                self.interrupting = false;
                self.limited = false;
                self.unserved = false;
                if let Some(pool) = self.pool.as_mut() {
                    pool.record();
                }
                if matches!(end, End::Completed | End::Incomplete(_)) {
                    out.extend(self.said(&v["result"]));
                }
                self.last.clear();
                out.push(Native::Ended(end));
            }
            _ => {}
        }
        out
    }

    /// The turn's final text as its end gives it: part of the answer unless
    /// its last message, or the end of that message, said exactly the same
    /// (`echoes`). The drafts were provisional.
    fn said(&mut self, last: &Value) -> Vec<Native> {
        let mut out = vec![Native::DraftsOver];
        let t = last.as_str().unwrap_or_default();
        let given = (0..self.last.len()).any(|i| echoes(&self.last[i..], t));
        if !given && !t.trim().is_empty() {
            self.last = vec![t.to_string()];
            out.push(Native::Part(t.to_string()));
        }
        out
    }

    /// The answer to an interrupt: the messages it cancelled never ran (no
    /// result follows for them). When the Stop could not be proven, the
    /// bridge terminated Claude first (`terminated`); Claude is terminated
    /// here when it keeps a message, which would run next. What was neither
    /// cancelled nor answered stays unanswered: uncertain.
    fn stopped(&mut self, r: &Value) -> Vec<Native> {
        let (id, answer) = (r["request_id"].as_str(), &r["response"]);
        if r["subtype"] != "success" || !id.is_some_and(|i| i.starts_with("interrupt")) {
            return Vec::new();
        }
        let cancelled = answer["cancelled"].as_array().into_iter().flatten();
        let mut ids: Vec<&str> = cancelled.filter_map(Value::as_str).collect();
        // The steers first: the prompt's end closes the turn.
        ids.sort_by_key(|i| *i == self.prompt);
        let ended = ids.iter().filter_map(|id| self.settled(id, false));
        let mut out: Vec<Native> = ended.collect();
        let mut kept = answer["still_queued"].as_array().into_iter().flatten();
        let keeps = !self.steers.is_empty() || kept.any(|id| *id == self.prompt);
        if answer["terminated"] == true || keeps {
            // Nothing more goes to this process: the next turn starts another.
            self.proc = None;
            out.push(Native::Ended(End::Interrupted));
            out.extend(self.process_ended());
        }
        out
    }

    pub fn exited(&mut self, generation: u64) -> Vec<Native> {
        let ours = self.proc.as_ref().map(|p| p.generation == generation);
        if ours == Some(true) {
            self.proc = None;
            (self.held, self.waking) = (None, None);
            return self.process_ended();
        }
        // The Claude a move cut: its background work ended with it. A newer
        // Claude that listed work of its own already told the core.
        if self.cut_generation == Some(generation) {
            self.cut_generation = None;
            if self.background.is_empty() {
                return vec![Native::Background(Vec::new())];
            }
        }
        Vec::new()
    }

    /// Claude's process ended (the adapter goes on): its background work
    /// ended with it, and the core is told, so no goal waits for a
    /// notification that cannot come.
    fn process_ended(&mut self) -> Vec<Native> {
        self.working = false;
        let mut out = Vec::new();
        if !self.background.is_empty() {
            self.background.clear();
            out.push(Native::Background(Vec::new()));
        }
        out.push(Native::Gone);
        out
    }

    pub fn relocate(&mut self, kit: &mut Kit, workspace: &str) -> Result<(), String> {
        let target = PathBuf::from(workspace);
        if !target.is_dir() {
            return Err(format!("{workspace} is not a directory"));
        }
        if self.proc.is_none() {
            self.sit(kit, false)?;
        }
        let old = self.workspace.clone();
        if let Some(mut p) = self.proc.take() {
            p.finish(2_000);
        }
        let moved = self
            .transcript
            .as_deref()
            .and_then(|t| transcript::relocate(t, workspace));
        if let Some(t) = moved {
            self.transcript = Some(t);
        }
        let mut quick = kit.args.clone();
        quick
            .options
            .push(("start-timeout-ms".into(), "1500".into()));
        let saved = std::mem::replace(&mut kit.args, quick);
        let r = self.start(kit, &target);
        kit.args = saved;
        match r {
            Ok(()) => Ok(()),
            Err(e) => {
                if let Some(t) = self
                    .transcript
                    .as_deref()
                    .and_then(|t| transcript::relocate(t, &old.display().to_string()))
                {
                    self.transcript = Some(t);
                }
                let _ = self.start(kit, &old);
                // Started but never confirmed: unsettled, not proven failed.
                Err(if e == "unconfirmed" {
                    "silent".into()
                } else {
                    e
                })
            }
        }
    }

    /// Where Claude Code keeps this session's transcript, once it is there.
    pub fn transcript(&self) -> Option<String> {
        self.transcript.clone()
    }

    pub fn shutdown(&mut self) {
        if let Some(mut p) = self.proc.take() {
            p.finish(1_000);
        }
    }

    pub fn kill(&mut self, _kit: &mut Kit) {
        if let Some(mut p) = self.proc.take() {
            p.kill();
        }
    }
}

/// The frames of Claude that this adapter was read against, as
/// `tests/core_routes/claude_tasks_real.py` records them: the version they
/// are of is the one place that says which Claude is qualified.
const SAMPLE: &str = include_str!("../tests/samples/claude-tasks.json");

/// What Claude said of itself as it started: its version, beside the
/// qualified one and how to qualify another, and the models and commands it
/// offers. `asked` is what its executable said, for a Claude that does not.
fn offers(init: &Value, asked: &str) -> Value {
    let sample: Value = serde_json::from_str(SAMPLE).unwrap_or_default();
    let asked = asked.split_whitespace().next().unwrap_or("unknown");
    let names = |list: &Value, key: &str| -> Vec<Value> {
        let all = list.as_array().into_iter().flatten();
        all.map(|x| x[key].clone())
            .filter(Value::is_string)
            .collect()
    };
    json!({
        "version": init["claude_code_version"].as_str().unwrap_or(asked),
        "qualified": sample["claude"],
        "requalify": "Run tests/core_routes/claude_tasks_real.py with the version that runs. If it says the same, record the sample again with it (adapters/claude-contract/tests/samples/claude-tasks.json), which qualifies it; if not, the adapter has to learn the difference first.",
        "models": names(&init["models"], "value"),
        "commands": names(&init["commands"], "name"),
    })
}

/// The context a message of the model read and wrote, with its model.
fn context(message: &Value) -> Option<(String, u64)> {
    let u = &message["usage"];
    let of = |key: &str| u[key].as_u64().unwrap_or(0);
    let read = u["input_tokens"].as_u64()?
        + of("cache_read_input_tokens")
        + of("cache_creation_input_tokens");
    Some((
        message["model"].as_str()?.into(),
        read + of("output_tokens"),
    ))
}

/// The context window of this model, as a result names it (`NAME[1m]` too).
fn window(usage: &Value, model: &str) -> Option<u64> {
    let mut all = usage.as_object()?.iter();
    let (_, of) = all.find(|(name, of)| {
        name.split('[').next() == Some(model) || of["canonicalModel"] == *model
    })?;
    of["contextWindow"].as_u64().filter(|w| *w > 0)
}

/// Asks Claude's process something, and waits for its answer until then.
fn ask(kit: &mut Kit, p: &mut Proc, request: &Value, until: Instant) -> Option<Value> {
    let id = kit.next_id("ask");
    if !p.send(&json!({ "type": "control_request", "request_id": id, "request": request })) {
        return None;
    }
    let left = until.saturating_duration_since(Instant::now());
    let answer = kit.wait_for_or_end(p.generation, left, |v| {
        v["type"] == "control_response" && v["response"]["request_id"] == *id
    });
    let answer = answer.ok()?["response"].take();
    (answer["subtype"] == "success").then(|| answer["response"].clone())
}

/// Claude's MCP servers and the state it gives each: `connected`, `pending`,
/// `failed`, `needs-auth` or `disabled`. None where it does not say: it answers
/// at once, so one that is silent is not waited for as a server that connects.
fn mcp_status(kit: &mut Kit, p: &mut Proc, until: Instant) -> Option<Vec<(String, String)>> {
    let until = until.min(Instant::now() + RECONNECT);
    let said = ask(kit, p, &json!({ "subtype": "mcp_status" }), until)?;
    let word = |s: &Value, key: &str| s[key].as_str().unwrap_or_default().to_string();
    let all = said["mcpServers"].as_array()?.iter();
    Some(all.map(|s| (word(s, "name"), word(s, "status"))).collect())
}

/// Keeps what a move cut, added to what an earlier one cut and nobody told
/// yet. Nothing is kept when nothing was cut. Each task is kept as not
/// settled, under this cut's own id: the process may still tell its end
/// before it is gone, and only this cut's entries are settled by it. Task
/// ids may repeat across processes (or be the positional `#0`), so an entry
/// of an earlier cut is never taken for one of this cut.
fn keep_cut(
    file: &Path,
    cut: &Cut,
    id: &str,
    tasks: &[Task],
    turning: bool,
) -> std::io::Result<()> {
    if tasks.is_empty() && !turning {
        return Ok(());
    }
    let mut kept = read_cut(file).unwrap_or_else(|| json!({ "tasks": [] }));
    kept["why"] = json!(cut.why);
    kept["reply"] = json!(turning || kept["reply"] == true);
    let mut list = kept_tasks(&mut kept);
    list.extend(tasks.iter().map(|t| entry(t, id, &Value::Null, UNSETTLED)));
    kept["tasks"] = json!(list);
    write_cut(file, &kept)
}

/// A task as the record keeps it: its ids, the cut it belongs to, its state,
/// and what its notification said where one came.
fn entry(t: &Task, cut: &str, frame: &Value, state: &str) -> Value {
    let mut e = json!({ "task": t.id, "tool": t.tool, "described": t.described,
                        "cut": cut, "state": state });
    for (from, to) in [
        ("status", "status"),
        ("summary", "summary"),
        ("output_file", "output"),
    ] {
        if let Some(v) = frame[from].as_str() {
            e[to] = json!(v);
        }
    }
    // Claude names a command by its whole script there: how it ended is enough.
    if let Some(s) = frame["summary"].as_str().filter(|_| t.command) {
        e["summary"] = json!(label(s.rsplit_once("\" ").map_or(s, |(_, end)| end)));
    }
    e
}

/// The same task: the same id, and no two different tool calls.
fn same(t: &Task, id: &str, tool: Option<&str>) -> bool {
    t.id == id && (t.tool.is_none() || tool.is_none() || t.tool.as_deref() == tool)
}

/// A task the cut process may still have finished: what it is told as until
/// that process's own frames say otherwise.
const UNSETTLED: &str = "unsettled";

/// How long the frames of a cut process are read for, up to its end.
const SETTLE: Duration = Duration::from_secs(5);

fn read_cut(file: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(file).ok()?;
    serde_json::from_str::<Value>(&text).ok()
}

fn kept_tasks(kept: &mut Value) -> Vec<Value> {
    kept["tasks"]
        .as_array_mut()
        .map(std::mem::take)
        .unwrap_or_default()
}

fn write_cut(file: &Path, kept: &Value) -> std::io::Result<()> {
    let new = file.with_extension("tmp");
    std::fs::write(&new, kept.to_string())?;
    std::fs::rename(&new, file)
}

/// A frame of Claude's about its background tasks.
fn task_frame(v: &Value) -> bool {
    v["type"] == "system"
        && (v["subtype"] == "task_notification" || v["subtype"] == "background_tasks_changed")
}

/// What the cut process said of its tasks, through its end (#1801 review
/// r2): frames queued while the broker was asked are read before the cut is
/// told. A completion wins: that task is told as ended, never as killed. A
/// task still listed when the process ended was killed by the cut. Where the
/// end does not come in time, the tasks stay unsettled: told as possibly
/// finished, never as surely failed. The other frames of that process stay
/// in the stream, its end included.
fn settle_cut(kit: &mut Kit, file: &Path, generation: u64, cut: &str, tasks: Vec<Task>) {
    let deadline = Instant::now() + SETTLE;
    // Each task, with how it ended: `None` while it runs, `Some(Null)` for a
    // list that left it out, else its notification.
    let mut settling: Vec<(Task, Option<Value>)> = tasks.into_iter().map(|t| (t, None)).collect();
    let complete = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let got = kit.wait_msg(
            left,
            |m| matches!(m, Msg::Native { generation: g, value } if *g == generation && task_frame(value)),
            |m| matches!(m, Msg::NativeExit { generation: g } if *g == generation),
        );
        match got {
            Waited::Took(Msg::Native { value, .. }) => settle_frame(&value, &mut settling),
            Waited::Took(_) => {}
            Waited::Ended => break true,
            Waited::Timeout => break false,
        }
    };
    if !complete {
        eprintln!("the cut Claude did not end in time: its tasks are told as possibly finished");
    }
    if let Err(e) = settle_kept(file, cut, &settling, complete) {
        // The record stays as kept: unsettled, so nothing is told as failed.
        eprintln!("what the move cut could not be settled: {e}");
    }
}

/// One frame of the cut process about its tasks. A tool id first given by a
/// later list or by the notification is kept: the answer about that work
/// goes to the turn that started it.
fn settle_frame(v: &Value, settling: &mut Vec<(Task, Option<Value>)>) {
    if v["subtype"] == "background_tasks_changed" {
        let now = background_tasks(&v["tasks"]);
        for (t, end) in settling.iter_mut() {
            match now.iter().find(|n| same(t, &n.id, n.tool.as_deref())) {
                Some(n) if t.tool.is_none() => t.tool.clone_from(&n.tool),
                None if end.is_none() && !waiting(v).any(|id| id == t.id) => {
                    *end = Some(Value::Null);
                }
                _ => {}
            }
        }
        for n in now {
            if !settling
                .iter()
                .any(|(t, _)| same(t, &n.id, n.tool.as_deref()))
            {
                settling.push((n, None));
            }
        }
        return;
    }
    let Some(id) = v["task_id"].as_str() else {
        return;
    };
    let tool = v["tool_use_id"].as_str();
    if let Some((t, end)) = settling.iter_mut().find(|(t, _)| same(t, id, tool)) {
        if t.tool.is_none() {
            t.tool = tool.map(String::from);
        }
        *end = Some(v.clone());
    }
}

/// Writes how the cut process's tasks ended: the entries of this cut only.
/// An earlier cut's entries, settled or not, stay as they are.
fn settle_kept(
    file: &Path,
    cut: &str,
    settling: &[(Task, Option<Value>)],
    complete: bool,
) -> std::io::Result<()> {
    let Some(mut kept) = read_cut(file) else {
        return Ok(()); // nothing was kept, so nothing was cut
    };
    let mut list = kept_tasks(&mut kept);
    list.retain(|k| k["cut"] != cut);
    for (t, end) in settling {
        list.push(match end {
            Some(frame) => entry(t, cut, frame, "ended"),
            None if complete => entry(t, cut, &Value::Null, "killed"),
            None => entry(t, cut, &Value::Null, UNSETTLED),
        });
    }
    kept["tasks"] = json!(list);
    write_cut(file, &kept)
}

/// The message that tells Claude what a move cut: one notification for each
/// task, by its own ids, and one for a reply of its own that it was writing.
/// A task that ended before the cut is told as ended, never to be started
/// again; one whose end is not known, as possibly finished.
fn notification(kept: &Value) -> String {
    let why = if kept["why"] == "quota" {
        "its Claude account ran out of quota"
    } else {
        "its Claude account had used most of its quota window"
    };
    let killed = |what: &str| {
        format!(
            "<status>killed</status><summary>Stopped when this session moved to another Claude \
             account, because {why}; it did not finish: {what}. Start it again if it is still \
             needed.</summary>"
        )
    };
    let mut text = String::new();
    for t in kept["tasks"].as_array().into_iter().flatten() {
        let what = t["described"].as_str().unwrap_or("background work");
        text.push_str("<task-notification>");
        if let Some(id) = t["task"].as_str() {
            let _ = write!(text, "<task-id>{id}</task-id>");
        }
        if let Some(tool) = t["tool"].as_str() {
            let _ = write!(text, "<tool-use-id>{tool}</tool-use-id>");
        }
        match t["state"].as_str() {
            Some("killed") => text.push_str(&killed(what)),
            Some("ended") => {
                if let Some(output) = t["output"].as_str() {
                    let _ = write!(text, "<output-file>{output}</output-file>");
                }
                let status = t["status"].as_str().unwrap_or("ended");
                let said = t["summary"]
                    .as_str()
                    .map(|s| format!(" It reported: {s}."))
                    .unwrap_or_default();
                let _ = write!(
                    text,
                    "<status>{status}</status><summary>{what} ended before this session moved \
                     to another Claude account, because {why}; the move did not stop it.{said} \
                     Read its output if you have not; do not start it again because of the \
                     move.</summary>"
                );
            }
            // Unsettled, or kept by a release that did not settle it.
            _ => {
                let _ = write!(
                    text,
                    "<status>unknown</status><summary>Stopped when this session moved to another \
                     Claude account, because {why}: {what}. It may have finished before it was \
                     stopped. Check its output and its effects before starting it again; do not \
                     repeat work that already took effect.</summary>"
                );
            }
        }
        text.push_str("</task-notification>\n");
    }
    if kept["reply"] == true {
        text.push_str("<task-notification>");
        text.push_str(&killed(
            "the reply you were writing when your background work woke you",
        ));
        text.push_str("</task-notification>\n");
    }
    text
}

/// A refusal for quota, before any work as far as Claude says: the kit knows.
fn quota(reset: Option<u64>) -> End {
    let worked = false;
    End::Quota { reset, worked }
}

/// Whether `text` is these blocks of a message said again. Claude may join
/// them and trim the ends of the whole; any other difference, spaces too,
/// makes it another text.
fn echoes(blocks: &[String], text: &str) -> bool {
    ["", "\n", "\n\n"].iter().any(|between| {
        let own = blocks.join(between);
        own.trim_end() == text.trim_end() || own.trim() == text
    })
}

#[cfg(test)]
#[path = "../tests/unit/sdk.rs"]
mod tests;
