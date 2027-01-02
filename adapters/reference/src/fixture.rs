//! The deterministic fixture backend.
//!
//! Directives in an original's text select scripted behaviour. They are
//! written `[fixture:key=value,key]` and may be combined:
//!
//! | Directive | Behaviour |
//! |---|---|
//! | `reply=TEXT` | answer with TEXT; `{FILE}` in it is a `script=` directive, which whoever receives the answer follows |
//! | `slow=MS` | answer (or begin the `texts`) after MS milliseconds; in a goal's objective, each continuation |
//! | `hold` | keep the turn running until interrupted; in a goal's objective, each continuation |
//! | `parts=N` | answer in N parts |
//! | `private=HUMAN` | add a part visible only to HUMAN |
//! | `fail` | end the turn with an unknown outcome |
//! | `quota_once` | refuse before work with a quota reset, the first time; `quota_once=MS`: that far away |
//! | `busy_once` | refuse before work as busy, the first time |
//! | `quota_after_work` | accept, do work, then run out of quota |
//! | `crash_before_commit_once` | the worker dies at prepare, the first time |
//! | `crash_after_accept_once` | the worker dies after accepting, the first time |
//! | `lost_outcome_once` | accept, draft, then never send an outcome (and ignore interrupts), the first time |
//! | `consult=CONV` / `consult=A+B` / `arbiter=CONV` | consult another conversation (or each of them), then say so |
//! | `consulted_slow=MS` | the consulted side answers after MS |
//! | `goal=OBJECTIVE` | set the session goal through the controller |
//! | `goal_consult=CONV` | with `goal=`: the goal's first continuation consults CONV (#1778) |
//! | `goal_clear` | clear it |
//! | `worker=LABEL\|PATH` | register external work whose end is the file PATH; `{FILE}` in the label is a `script=` directive, which the message of its end carries |
//! | `person=WHAT/WHY` | open something that waits for the person |
//! | `report=STATE` / `report=STATE:TEXT` | report the commission the input names as still open, or else the one the turn serves |
//! | `wait_files=PATH\|PATH` | wait for all those files (`goal_wait`) |
//! | `script=FILE` | the directives (and text) in FILE, read when the input comes |
//! | `hand_over` | with `consult`: no question of its own, the message as it came |
//! | `until=FILE` | answer once FILE exists |
//! | `consulted_script=FILE` | the consulted side follows the script FILE |
//! | `topic_goal=TO/CHANGE` / `topic_goal=TO/set:OBJECTIVE` | change another conversation's goal (`pause`, `resume`, `clear`), or read it (`show`); `N?CHANGE` only at revision N |
//! | `acts` | steered into a running turn, the input's own directives call their tools in it (without it a steered input only joins the answer) |
//! | `held=TO\|SECONDS\|CONDITION...` | consult TO once all conditions hold, or never after SECONDS: `file:PATH`, `after:COMMISSION`, `any:COMMISSION`, `time:SECONDS` |
//! | `create_topic=NAME` | ask the core to create a topic named NAME (#1778) |
//! | `hook_delay=MS` | the stop hook asks to continue only after MS |
//! | `external=TEXT` | after the turn, someone types TEXT into the console |
//! | `env_probe` | run a helper process with a stripped environment (F16) |
//! | `steer_silent` | incorporate steers without acknowledging them |
//! | `steer_drop` | lose steers: neither record nor acknowledge them |
//! | `repeat_continuations` | goal continuations give the same answer (no progress) |
//! | `reply_empty` | in a goal's objective: its continuations say nothing |
//! | `tool_steps` | goal continuations run a tool |
//! | `about=PROJECT` | the consult names PROJECT; `consult=own` asks the conversation's own side for it |
//! | `step_delay=MS` | after every turn from now on, the stop hook asks to continue only after MS |
//! | `finish_after=N` | the session completes its goal at continuation N |
//! | `slow_prepare=MS` | answer `prepare` only after MS |
//! | `slow_interrupt=MS` | confirm an interrupt only after MS |
//! | `consulted_private=HUMAN` | the consulted side adds a part only HUMAN may see |
//! | `private_only=HUMAN` | every part of the answer is restricted to HUMAN |
//! | `steer_ack_late` / `steer_ack_late=MS` | acknowledge incorporated steers only after the outcome, MS later |
//! | `typed` | with `texts`: while the next one is awaited, send its first half as a draft |
//! | `draft=TEXT` | send TEXT as a draft (progress) when the turn starts |
//! | `background=MS` | report a background task of the harness as the turn ends, which ends (and is recorded as ended) MS later |
//! | `late=MS:TEXT` | say TEXT outside any turn, MS after this one ends, as of work it left |
//! | `subagent` | leave a subagent at work as the turn ends, which never ends and is told only to a core that asks what runs (1.27) |
//! | `texts=A+B` | complete each of these messages while it runs, `every` MS (100) apart, and end `linger` MS (40) after the last, which is the answer, saying that `tools` run; `A~900` is A and filling up to 900 characters |
//! | `declare=complete` / `declare=defer` / `declare=uncovered` | end the answer's last part with a `<daimon-result>` declaration completing (or deferring) the session request it answers, named in the input's author (`session_request <id> from ...`); `uncovered` completes it without covering it |
//!
//! A question whose words a test does not choose (another program's) carries no
//! directive: `answers.json` in the state directory, `{"WORDS": "ANSWER"}`,
//! answers whatever input contains WORDS. `directives.json`, `{"WORDS":
//! "DIRECTIVES"}`, says what to do with an input that begins with WORDS, which
//! stay as they were written wherever they are handed on.
//!
//! Every native session has a record (`native-<id>.json`) of what the harness
//! received and how each turn ended; it survives the worker and is the
//! evidence reported when the core reopens the session.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use daimon_core::contract::{
    AdapterConfig, AdapterEvent, CONTRACT_VERSION, ContinuationDecision, ControllerOp,
    ControllerReply, Descriptor, GoalView, HoldCondition, IdentityCheck, ProbeResult,
    ProjectContext, RecoveredTurn, Request, SteerAck, TaskEnded, TopicGoalChange, TurnInput,
    WaitCondition,
};
use daimon_core::ids::{AttemptId, ConversationId, HumanId, RequestId, SessionId, TurnId};
use daimon_core::model::{
    Audience, ConsultScope, GoalStatus, InterruptCause, RefusalReason, ReportState, ResultPart,
    Spend, TurnFile, TurnResult, Visibility,
};
use serde::{Deserialize, Serialize};

use crate::profile::{Profile, SteerMode};

#[derive(Debug, Clone, Default)]
struct Directives {
    reply: Option<String>,
    declare: Option<String>,
    slow_ms: Option<u64>,
    until: Option<String>,
    hold: bool,
    parts: u32,
    private: Option<String>,
    fail: bool,
    quota_once: bool,
    quota_ms: Option<u64>,
    busy_once: bool,
    quota_after_work: bool,
    crash_before_commit_once: bool,
    crash_after_accept_once: bool,
    lost_outcome_once: bool,
    consult: Option<(String, ConsultScope)>,
    /// The project the consult is about.
    about: Option<String>,
    goal_consult: Option<String>,
    consulted_slow: Option<u64>,
    goal: Option<String>,
    goal_clear: bool,
    create_topic: Option<String>,
    topic_goal: Option<String>,
    acts: bool,
    held: Option<String>,
    workers: Vec<String>,
    report: Option<String>,
    person: Option<String>,
    wait_files: Option<String>,
    consulted_script: Option<String>,
    hook_delay_ms: Option<u64>,
    external: Option<String>,
    env_probe: bool,
    steer_silent: bool,
    slow_prepare_ms: Option<u64>,
    slow_interrupt_ms: Option<u64>,
    consulted_private: Option<String>,
    private_only: Option<String>,
    steer_drop: bool,
    repeat_continuations: bool,
    reply_empty: bool,
    tool_steps: bool,
    step_delay_ms: Option<u64>,
    finish_after: Option<u32>,
    steer_ack_late: Option<u64>,
    draft: Option<String>,
    texts: Vec<String>,
    typed: bool,
    /// Consult with no question of its own.
    hand_over: bool,
    every_ms: Option<u64>,
    linger_ms: Option<u64>,
    tools: Option<u32>,
    file: Option<String>,
    /// Work of the harness's own that outlives the turn by that long.
    background_ms: Option<u64>,
    late: Option<(u64, String)>,
    subagent: bool,
}

/// The reasoning efforts the fixture takes (`--check-config`).
pub const EFFORTS: [&str; 5] = ["minimal", "low", "medium", "high", "xhigh"];

/// The profile that serves a deploy canary's conversation on the production
/// entry: no model, no quota, and an answer that proves the whole way
/// (docs/daimon-deploy.md, Canary).
const CANARY: &str = "canary";
const CANARY_EXPLANATION: &str = "Soy el topic de prueba de los despliegues: acá no converso. / This is the deploy test topic: I don't chat here.";

/// The nonce daimon-deploy sent (`canary-` and 32 hexadecimal digits).
fn canary_nonce(text: &str) -> Option<&str> {
    text.match_indices("canary-").find_map(|(at, _)| {
        let nonce = text.get(at..at + 39)?;
        let hex = |c: char| c.is_ascii_digit() || ('a'..='f').contains(&c);
        nonce[7..].chars().all(hex).then_some(nonce)
    })
}

#[cfg(test)]
#[test]
fn the_canary_finds_its_nonce_and_nothing_else() {
    let nonce = format!("canary-{}", "0a".repeat(16));
    assert_eq!(
        canary_nonce(&format!("the canary-topic {nonce}.")),
        Some(nonce.as_str())
    );
    assert_eq!(canary_nonce("canary-ñandú says canary-0a0a"), None);
}

fn parse(text: &str) -> Directives {
    let text = &scripted(text);
    let mut d = Directives::default();
    let mut rest: &str = text;
    while let Some(start) = rest.find("[fixture:") {
        let after = &rest[start + 9..];
        let Some(end) = after.find(']') else { break };
        for item in after[..end].split(',') {
            let (key, value) = item.split_once('=').unwrap_or((item, ""));
            let value = value.trim().to_string();
            match key.trim() {
                "reply" => d.reply = Some(value),
                "declare" => d.declare = Some(value),
                "slow" => d.slow_ms = value.parse().ok(),
                "until" => d.until = Some(value),
                "hold" => d.hold = true,
                "parts" => d.parts = value.parse().unwrap_or(1),
                "private" => d.private = Some(value),
                "fail" => d.fail = true,
                "quota_once" => (d.quota_once, d.quota_ms) = (true, value.parse().ok()),
                "busy_once" => d.busy_once = true,
                "quota_after_work" => d.quota_after_work = true,
                "crash_before_commit_once" => d.crash_before_commit_once = true,
                "crash_after_accept_once" => d.crash_after_accept_once = true,
                "lost_outcome_once" => d.lost_outcome_once = true,
                "consult" => d.consult = Some((value, ConsultScope::Conversation)),
                "arbiter" => d.consult = Some((value, ConsultScope::Arbiter)),
                "about" => d.about = Some(value),
                "consulted_slow" => d.consulted_slow = value.parse().ok(),
                "goal" => d.goal = Some(value),
                "goal_consult" => d.goal_consult = Some(value),
                "goal_clear" => d.goal_clear = true,
                "worker" => d.workers.push(value),
                "report" => d.report = Some(value),
                "person" => d.person = Some(value),
                "wait_files" => d.wait_files = Some(value),
                "consulted_script" => d.consulted_script = Some(value),
                "hand_over" => d.hand_over = true,
                "create_topic" => d.create_topic = Some(value),
                "topic_goal" => d.topic_goal = Some(value),
                "acts" => d.acts = true,
                "held" => d.held = Some(value),
                "hook_delay" => d.hook_delay_ms = value.parse().ok(),
                "external" => d.external = Some(value),
                "env_probe" => d.env_probe = true,
                "steer_silent" => d.steer_silent = true,
                "steer_drop" => d.steer_drop = true,
                "repeat_continuations" => d.repeat_continuations = true,
                "reply_empty" => d.reply_empty = true,
                "tool_steps" => d.tool_steps = true,
                "step_delay" => d.step_delay_ms = value.parse().ok(),
                "finish_after" => d.finish_after = value.parse().ok(),
                "slow_prepare" => d.slow_prepare_ms = value.parse().ok(),
                "slow_interrupt" => d.slow_interrupt_ms = value.parse().ok(),
                "consulted_private" => d.consulted_private = Some(value),
                "private_only" => d.private_only = Some(value),
                "steer_ack_late" => d.steer_ack_late = Some(value.parse().unwrap_or(0)),
                "draft" => d.draft = Some(filled(&value)),
                "texts" => d.texts = value.split('+').map(filled).collect(),
                "typed" => d.typed = true,
                "every" => d.every_ms = value.parse().ok(),
                "tools" => d.tools = value.parse().ok(),
                "linger" => d.linger_ms = value.parse().ok(),
                "file" => d.file = Some(value),
                "late" => {
                    d.late = (value.split_once(':'))
                        .and_then(|(ms, text)| Some((ms.parse().ok()?, text.to_string())));
                }
                "background" => d.background_ms = value.parse().ok(),
                "subagent" => d.subagent = true,
                _ => {}
            }
        }
        rest = &after[end..];
    }
    d
}

/// `A~900`: A, filled up to 900 characters.
fn filled(text: &str) -> String {
    match text.split_once('~') {
        Some((text, n)) => format!("{text:x<0$}", n.parse().unwrap_or(0)),
        None => text.into(),
    }
}

/// The text with what its `script` directives name after it.
fn scripted(text: &str) -> String {
    let mut out = text.to_string();
    for part in text.split("[fixture:script=").skip(1) {
        if let Some((path, _)) = part.split_once(']')
            && let Ok(script) = std::fs::read_to_string(path)
        {
            out.push_str(&script);
        }
    }
    out
}

/// `{FILE}` as the `script=` directive that a directive cannot hold.
fn as_script(text: &str) -> String {
    text.replace('{', "[fixture:script=").replace('}', "]")
}

/// The calls a turn makes about its own external work and commissions.
fn own_work(d: &Directives, inputs: &[TurnInput]) -> Vec<ControllerOp> {
    let file = |path: &str| WaitCondition::File {
        path: path.to_string(),
    };
    let mut ops: Vec<ControllerOp> = d
        .workers
        .iter()
        .filter_map(|w| w.split_once('|'))
        .map(|(label, path)| ControllerOp::Worker {
            label: as_script(label),
            on: file(path),
            check_ms: None,
            every_ms: Some(10_000),
        })
        .collect();
    if let Some(paths) = &d.wait_files {
        ops.push(ControllerOp::GoalWait {
            reason: "files of the test".into(),
            on: WaitCondition::All {
                of: paths.split('|').map(file).collect(),
            },
            deadline_ms: None,
            every_ms: Some(10_000),
        });
    }
    if let Some((what, why)) = d.person.as_ref().and_then(|p| p.split_once('/')) {
        ops.push(ControllerOp::ForPerson {
            what: what.into(),
            why: why.into(),
        });
    }
    if let Some((to, asked)) = (d.topic_goal.as_ref()).and_then(|g| g.split_once('/')) {
        let change = |change: &str| match change.split_once(':') {
            Some((_, objective)) => TopicGoalChange::Set {
                objective: objective.into(),
            },
            None if change == "show" => TopicGoalChange::Show,
            None if change == "pause" => TopicGoalChange::Pause,
            None if change == "resume" => TopicGoalChange::Resume,
            None => TopicGoalChange::Clear,
        };
        // `N?CHANGE`: only while it is at revision N.
        let asked = match asked
            .split_once('?')
            .and_then(|(n, c)| Some((n.parse().ok()?, c)))
        {
            Some((revision, then)) => TopicGoalChange::IfRevision {
                revision,
                then: Box::new(change(then)),
            },
            None => change(asked),
        };
        ops.push(ControllerOp::TopicGoal {
            to: ConversationId::new(to),
            change: asked,
        });
    }
    if let Some(held) = &d.held {
        let mut parts = held.split('|');
        let to = ConversationId::new(parts.next().unwrap_or_default());
        let ms = |s: &str| s.parse::<u64>().unwrap_or_default() * 1000;
        let until_ms = parts.next().map_or(0, ms);
        let when = parts
            .filter_map(|p| p.split_once(':'))
            .map(|(kind, of)| match kind {
                "file" => HoldCondition::File { path: of.into() },
                "time" => HoldCondition::Time { after_ms: ms(of) },
                _ => HoldCondition::Commission {
                    commission: of.into(),
                    any: kind == "any",
                },
            })
            .collect();
        ops.push(ControllerOp::HeldConsult {
            to,
            question: "The held question".into(),
            scope: ConsultScope::Conversation,
            visibility: Visibility::Private,
            project: d.about.clone(),
            when,
            until_ms,
        });
    }
    if let Some(report) = &d.report {
        let (state, text) = report.split_once(':').unwrap_or((report, ""));
        let state = match state {
            "done" => ReportState::Done,
            "blocked" => ReportState::Blocked,
            "declined" => ReportState::Declined,
            _ => ReportState::Progress,
        };
        ops.push(ControllerOp::Report {
            commission: inputs
                .iter()
                .find_map(|i| commission_in(&i.text))
                .unwrap_or_default(),
            state,
            text: text.to_string(),
        });
    }
    ops
}

/// The commission an input names as still open for this conversation.
fn commission_in(text: &str) -> Option<String> {
    let (before, _) = text.split_once(", which is still open")?;
    let (_, id) = before.rsplit_once("commission ")?;
    Some(id.to_string())
}

fn strip(text: &str) -> String {
    let mut out = String::new();
    let mut rest: &str = text;
    while let Some(start) = rest.find("[fixture:") {
        out.push_str(&rest[..start]);
        match rest[start..].find(']') {
            Some(end) => rest = &rest[start + end + 1..],
            None => {
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// What the harness received, in order.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Received {
    turn: TurnId,
    original: String,
    attempt: AttemptId,
    via: String,
    text: String,
    /// Whether whoever wrote it is the paired human, where the core says it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paired: Option<bool>,
    /// The model and effort options the worker was started with (#1825).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    options: Vec<String>,
}

/// One native turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct NativeTurn {
    turn: TurnId,
    attempts: Vec<(AttemptId, SteerAck)>,
    outcome: Option<TurnResult>,
    /// Acknowledgements never sent to the core.
    unreported: bool,
    /// False while the turn is only prepared: nothing reached the model, so
    /// its attempts are proven not sent.
    #[serde(default = "committed_default")]
    committed: bool,
}

fn committed_default() -> bool {
    true
}

/// The native record of one native session.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct NativeRecord {
    id: String,
    workspace: String,
    seed: Option<String>,
    history: Vec<Received>,
    turns: Vec<NativeTurn>,
    once: Vec<String>,
    continuations: u32,
    #[serde(default)]
    repeat: bool,
    #[serde(default)]
    tool_steps: bool,
    #[serde(default)]
    step_delay_ms: Option<u64>,
    #[serde(default)]
    finish_after: Option<u32>,
    /// Background tasks that ran to their end in this native session, and
    /// reported it (#1846): a worker ended under one never gets here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    background_ended: Vec<String>,
    /// What each turn was given of a project, in order (#1784).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    projects: Vec<Option<ProjectContext>>,
}

struct Current {
    turn: TurnId,
    inputs: Vec<TurnInput>,
    steered: Vec<TurnInput>,
    directives: Directives,
    committed: bool,
    waiting: usize,
    consulted: Option<String>,
    /// What the core said beside it.
    consult_note: Option<String>,
    continuation: bool,
    lost: bool,
    hook_output: Option<String>,
    late_acks: Vec<AttemptId>,
}

enum Timer {
    Complete(TurnId),
    Text(TurnId, u32),
    Hook(u64),
    Prepared(TurnId),
    Interrupted(TurnId),
    /// A background task of the harness ends.
    Background(String),
    /// Text of a turn's work, after it.
    Late(TurnId, String),
    /// The acknowledgement of a steer.
    Steered(AttemptId),
}

pub struct Fixture {
    harness: String,
    profile: Profile,
    state_dir: PathBuf,
    version: String,
    session: Option<SessionId>,
    identity: String,
    config: AdapterConfig,
    record: NativeRecord,
    record_path: Option<PathBuf>,
    lock: Option<File>,
    current: Option<Current>,
    /// A person's Stop waits for the answer that no turn runs (1.15).
    halted: Option<u64>,
    /// A subagent goes on, and nobody was told (`subagent`).
    subagent: bool,
    timers: Vec<(Instant, Timer)>,
    goal: GoalView,
    /// What the goal's next continuation consults (`goal_consult`, #1778).
    goal_consult: Option<String>,
    calls: HashMap<RequestId, TurnId>,
    seq: u64,
    /// The `model=` and `effort=` options given (#1825).
    options: Vec<String>,
}

impl Fixture {
    /// Keeps the `model` and `effort` options it was given, in each record.
    pub fn with_options(mut self, options: Vec<String>) -> Self {
        self.options = options
            .into_iter()
            .filter(|o| o.starts_with("model=") || o.starts_with("effort="))
            .collect();
        self
    }

    pub fn new(profile: Profile, state_dir: PathBuf, version: String, harness: String) -> Self {
        Self {
            harness,
            profile,
            state_dir,
            version,
            session: None,
            identity: String::new(),
            config: AdapterConfig::default(),
            record: NativeRecord::default(),
            record_path: None,
            lock: None,
            current: None,
            halted: None,
            subagent: false,
            timers: Vec::new(),
            goal_consult: None,
            goal: GoalView {
                objective: String::new(),
                revision: 0,
                status: None,
                waiting: None,
            },
            calls: HashMap::new(),
            seq: 0,
            options: Vec::new(),
        }
    }

    fn emit(event: &AdapterEvent) {
        if let Ok(line) = serde_json::to_string(event) {
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "{line}");
            let _ = out.flush();
        }
    }

    fn next(&mut self, prefix: &str) -> String {
        self.seq += 1;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        format!("{prefix}-{}-{}-{nanos}", std::process::id(), self.seq)
    }

    fn persist(&self) {
        let Some(path) = &self.record_path else {
            return;
        };
        let tmp = path.with_extension("tmp");
        if let Ok(body) = serde_json::to_vec_pretty(&self.record)
            && std::fs::write(&tmp, body).is_ok()
        {
            let _ = std::fs::rename(&tmp, path);
        }
    }

    fn once(&mut self, key: &str, original: &str) -> bool {
        let tag = format!("{key}@{original}");
        if self.record.once.contains(&tag) {
            return false;
        }
        self.record.once.push(tag);
        self.persist();
        true
    }

    pub fn run(&mut self, rx: &Receiver<Option<Request>>) {
        Self::emit(&AdapterEvent::Descriptor {
            descriptor: Descriptor {
                contract: CONTRACT_VERSION,
                harness: self.harness.clone(),
                version: self.version.clone(),
                profile: self.profile.name.clone(),
                capabilities: self.profile.caps.clone(),
            },
        });
        loop {
            if self.current.is_none()
                && let Some(order) = self.halted.take()
            {
                Self::emit(&AdapterEvent::Halted {
                    order,
                    runs: None,
                    background: Vec::new(),
                });
            }
            let now = Instant::now();
            let wait = self
                .timers
                .iter()
                .map(|(at, _)| at.saturating_duration_since(now))
                .min()
                .unwrap_or(Duration::from_millis(500))
                .min(Duration::from_millis(500));
            match rx.recv_timeout(wait) {
                Ok(Some(request)) => self.handle(request),
                Ok(None) | Err(RecvTimeoutError::Disconnected) => {
                    self.finish_on_close();
                    return;
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            let now = Instant::now();
            let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.timers)
                .into_iter()
                .partition(|(at, _)| *at <= now);
            self.timers = later;
            for (_, timer) in due {
                match timer {
                    Timer::Complete(turn) if self.awaits(&turn) => self.timers.push((
                        Instant::now() + Duration::from_millis(100),
                        Timer::Complete(turn),
                    )),
                    Timer::Complete(turn) => self.complete(&turn),
                    Timer::Text(turn, number) => self.text(&turn, number),
                    Timer::Hook(revision) => self.hook(revision),
                    Timer::Prepared(turn) => {
                        if self.current.as_ref().is_some_and(|c| c.turn == turn) {
                            Self::emit(&AdapterEvent::Prepared { turn });
                        }
                    }
                    Timer::Interrupted(turn) => self.confirm_interrupt(&turn),
                    Timer::Late(turn, text) => Self::emit(&AdapterEvent::LateText {
                        id: format!("late of {turn}"),
                        turn: Some(turn),
                        text,
                    }),
                    Timer::Steered(attempt) => Self::emit(&AdapterEvent::Steered {
                        attempt,
                        ack: SteerAck::Incorporated,
                        unread: false,
                    }),
                    Timer::Background(task) => {
                        self.record.background_ended.push(task.clone());
                        self.persist();
                        Self::emit(&AdapterEvent::Background {
                            reading: Vec::new(),
                            tasks: Vec::new(),
                            ids: Vec::new(),
                            told: vec![task.clone()],
                            ended: vec![TaskEnded {
                                id: Some(task.clone()),
                                task,
                                status: None,
                                exit_code: None,
                                path: None,
                                untold: false,
                            }],
                        });
                    }
                }
            }
        }
    }

    fn handle(&mut self, request: Request) {
        match request {
            Request::Open {
                session,
                workspace,
                identity,
                native_session,
                seed,
                config,
                recovering,
                ..
            } => self.open(
                session,
                &workspace,
                identity,
                native_session,
                seed,
                *config,
                &recovering,
            ),
            // The reference harness has no context to compact (1.13).
            Request::Prepare {
                turn,
                inputs,
                project,
                ..
            } => {
                if project.is_some() || !self.record.projects.is_empty() {
                    self.record.projects.push(project.map(|p| *p));
                }
                self.prepare(turn, inputs);
            }
            Request::Commit { turn } => self.commit(&turn),
            Request::Steer { turn, input } => self.steer(&turn, input),
            Request::Interrupt { turn } => self.interrupt(&turn),
            // The fixture runs no tool: a committed turn is always at rest.
            Request::InterruptAtRest { turn } if self.profile.caps.interrupt_at_rest => {
                if self
                    .current
                    .as_ref()
                    .is_some_and(|c| c.turn == turn && c.committed)
                {
                    self.interrupt(&turn);
                }
            }
            // Nor does it compact, so it asks for nothing back.
            Request::InterruptAtRest { .. } | Request::Restore { .. } => {}
            Request::Rest => {
                let task = |t: &(Instant, Timer)| matches!(t.1, Timer::Background(_));
                let runs = if self.subagent {
                    Some("a subagent of the fixture is at work")
                } else if self.timers.iter().any(task) {
                    Some("a background task of the fixture")
                } else if self.current.is_some() || !self.timers.is_empty() {
                    Some("a turn of the fixture")
                } else {
                    None
                };
                let runs = runs.map(Into::into);
                Self::emit(&AdapterEvent::Rests { runs });
            }
            Request::Halt { order, on } => self.halted = on.then_some(order),
            Request::GoalSync { goal } => {
                let revision = goal.revision;
                self.goal = goal;
                Self::emit(&AdapterEvent::GoalSynced { revision });
            }
            Request::Relocate { workspace } => {
                let unmoved = if workspace.ends_with("#silent") {
                    Some("the fixture did not confirm the move")
                } else {
                    let refused = workspace.ends_with("#fail");
                    refused.then_some("fixture refused the move")
                };
                if let Some(reason) = unmoved {
                    Self::emit(&AdapterEvent::RelocateFailed {
                        reason: reason.into(),
                        workspace: Some(workspace),
                    });
                    return;
                }
                self.record.workspace.clone_from(&workspace);
                self.persist();
                Self::emit(&AdapterEvent::Relocated { workspace });
            }
            Request::Probe => Self::emit(&AdapterEvent::Probed {
                result: ProbeResult {
                    healthy: true,
                    version: self.version.clone(),
                    identity: self.identity_check(),
                    quota: None,
                },
            }),
            Request::Continuation {
                request: _,
                decision,
            } => match decision {
                ContinuationDecision::Continue { turn, .. } => {
                    // A goal turn consults on its first continuation (#1778).
                    let consult = self.goal_consult.take();
                    let mut waiting = 0;
                    if let Some(to) = consult {
                        let call = RequestId::new(self.next("call"));
                        self.calls.insert(call.clone(), turn.clone());
                        waiting = 1;
                        Self::emit(&AdapterEvent::ControllerCall {
                            call,
                            turn: Some(turn.clone()),
                            op: ControllerOp::Consult {
                                to: ConversationId::new(to),
                                question: strip(&self.goal.objective),
                                scope: ConsultScope::Conversation,
                                visibility: Visibility::Private,
                                project: None,
                            },
                        });
                    }
                    // Its objective says how long a step takes and what comes
                    // after it, whoever starts it: this stop hook, or the core
                    // with its own prompt.
                    let Directives {
                        slow_ms,
                        hold,
                        steer_ack_late,
                        file,
                        late,
                        ..
                    } = parse(&self.goal.objective);
                    self.current = Some(Current {
                        turn: turn.clone(),
                        inputs: Vec::new(),
                        steered: Vec::new(),
                        directives: Directives {
                            slow_ms,
                            hold,
                            steer_ack_late,
                            file,
                            late,
                            ..Directives::default()
                        },
                        committed: true,
                        waiting,
                        consulted: None,
                        consult_note: None,
                        continuation: true,
                        lost: false,
                        hook_output: None,
                        late_acks: Vec::new(),
                    });
                    self.record.turns.push(NativeTurn {
                        turn: turn.clone(),
                        attempts: Vec::new(),
                        outcome: None,
                        unreported: false,
                        committed: true,
                    });
                    self.persist();
                    if !hold {
                        self.timers.push((
                            Instant::now() + Duration::from_millis(slow_ms.unwrap_or(30)),
                            Timer::Complete(turn),
                        ));
                    }
                }
                ContinuationDecision::Refuse { .. } => {}
            },
            Request::Controller { call, reply } => {
                let Some(turn) = self.calls.remove(&call) else {
                    return;
                };
                if let Some(c) = self.current.as_mut().filter(|c| c.turn == turn) {
                    c.waiting = c.waiting.saturating_sub(1);
                    if let ControllerReply::Ok {
                        consultation: Some(id),
                        note,
                        ..
                    } = &reply
                    {
                        c.consulted = Some(id.0.clone());
                        c.consult_note.clone_from(note);
                    }
                    if let ControllerReply::Refused { reason } = &reply {
                        c.consulted = Some(format!("refused:{reason:?}"));
                    }
                    if let ControllerReply::WhichMessage { messages } = &reply {
                        c.consulted = Some(format!("refused:which of {}", messages.len()));
                    }
                }
            }
        }
    }

    fn identity_check(&self) -> IdentityCheck {
        if self.profile.caps.identity_readback {
            IdentityCheck::Readback {
                identity: self.identity.clone(),
            }
        } else {
            IdentityCheck::Attestation {
                identity: self.identity.clone(),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn open(
        &mut self,
        session: SessionId,
        workspace: &str,
        identity: String,
        native_session: Option<String>,
        seed: Option<String>,
        config: AdapterConfig,
        recovering: &[TurnId],
    ) {
        let id = native_session.unwrap_or_else(|| self.next("native"));
        let safe: String = id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let _ = std::fs::create_dir_all(&self.state_dir);
        // One writer per native session: wait for a previous worker.
        if let Ok(lock) = File::create(self.state_dir.join(format!("native-{safe}.lock"))) {
            let _ = lock.lock();
            self.lock = Some(lock);
        }
        // The models a harness lists, as the kit reports them: the lines of a
        // file of the test. Without it this harness gives no list.
        if let Ok(names) = std::fs::read_to_string(self.state_dir.join("harness-models")) {
            let names: Vec<&str> = names.lines().collect();
            let list = serde_json::json!({ "harness": self.harness, "models": names });
            let _ = std::fs::write(self.state_dir.join("models.json"), list.to_string());
        }
        let path = self.state_dir.join(format!("native-{safe}.json"));
        // Its history went away under it, as a harness's own cleanup does.
        if self.state_dir.join(format!("native-{safe}.gone")).exists() {
            return Self::emit(&AdapterEvent::OpenFailed {
                holder: None,
                reason: "no such native session".into(),
                ended: true,
                account: false,
                gone: true,
                waits: false,
            });
        }
        self.record = load(&path).unwrap_or_else(|| NativeRecord {
            id: id.clone(),
            workspace: workspace.to_string(),
            seed,
            ..NativeRecord::default()
        });
        self.record_path = Some(path);
        self.session = Some(session);
        // A fixture harness signed in as someone else (conformance case).
        self.identity = std::fs::read_to_string(self.state_dir.join("identity-override"))
            .map_or(identity, |s| s.trim().to_string());
        self.config = config;
        let mut recovered = Vec::new();
        for t in &mut self.record.turns {
            if recovering.contains(&t.turn) || t.unreported {
                recovered.push(RecoveredTurn {
                    turn: t.turn.clone(),
                    attempts: t.attempts.clone(),
                    outcome: t.outcome.clone(),
                    stopped_early: None,
                    given: None,
                });
                t.unreported = false;
            }
        }
        for turn in recovering {
            if !recovered.iter().any(|r| &r.turn == turn) {
                recovered.push(RecoveredTurn {
                    turn: turn.clone(),
                    attempts: Vec::new(),
                    outcome: None,
                    stopped_early: None,
                    given: None,
                });
            }
        }
        self.persist();
        Self::emit(&AdapterEvent::Opened {
            native_session: id,
            identity: self.identity_check(),
            recovered,
        });
    }

    fn prepare(&mut self, turn: TurnId, inputs: Vec<TurnInput>) {
        let text: String = inputs
            .iter()
            .map(|i| i.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        // The deploy canary follows nothing it reads.
        let directives = if self.profile.name == CANARY {
            Directives::default()
        } else {
            parse(
                &self
                    .given("directives.json", |w| text.starts_with(w))
                    .unwrap_or(text),
            )
        };
        if directives.repeat_continuations {
            self.record.repeat = true;
        }
        self.record.tool_steps |= directives.tool_steps;
        if directives.step_delay_ms.is_some() {
            self.record.step_delay_ms = directives.step_delay_ms;
        }
        if directives.finish_after.is_some() {
            self.record.finish_after = directives.finish_after;
        }
        let first = inputs
            .first()
            .map(|i| i.original.0.clone())
            .unwrap_or_default();
        if directives.crash_before_commit_once && self.once("crash_before_commit", &first) {
            std::process::exit(3);
        }
        if directives.quota_once && self.once("quota", &first) {
            Self::emit(&AdapterEvent::Outcome {
                turn,
                result: TurnResult::RefusedBeforeWork {
                    reason: RefusalReason::Quota,
                    reset: Some(
                        daimon_core::ids::Timestamp::now().plus(directives.quota_ms.unwrap_or(600)),
                    ),
                },
                ran_tool: Some(false),
                stopped_early: None,
            });
            return;
        }
        if directives.busy_once && self.once("busy", &first) {
            Self::emit(&AdapterEvent::Outcome {
                turn,
                result: TurnResult::RefusedBeforeWork {
                    reason: RefusalReason::Busy,
                    reset: Some(daimon_core::ids::Timestamp::now().plus(300)),
                },
                ran_tool: Some(false),
                stopped_early: None,
            });
            return;
        }
        // The native record knows the turn was only prepared: if the core
        // goes away before commit, the recovery proves its inputs unsent.
        self.record.turns.push(NativeTurn {
            turn: turn.clone(),
            attempts: inputs
                .iter()
                .map(|i| (i.attempt.clone(), SteerAck::Declined))
                .collect(),
            outcome: None,
            unreported: false,
            committed: false,
        });
        self.persist();
        self.current = Some(Current {
            turn: turn.clone(),
            inputs,
            steered: Vec::new(),
            directives,
            committed: false,
            waiting: 0,
            consulted: None,
            consult_note: None,
            continuation: false,
            lost: false,
            hook_output: None,
            late_acks: Vec::new(),
        });
        if let Some(ms) = self
            .current
            .as_ref()
            .and_then(|c| c.directives.slow_prepare_ms)
        {
            self.timers.push((
                Instant::now() + Duration::from_millis(ms),
                Timer::Prepared(turn),
            ));
            return;
        }
        Self::emit(&AdapterEvent::Prepared { turn });
    }

    fn commit(&mut self, turn: &TurnId) {
        let Some(mut c) = self.current.take().filter(|c| &c.turn == turn) else {
            return;
        };
        c.committed = true;
        let mut attempts = Vec::new();
        for input in &c.inputs {
            self.record.history.push(Received {
                turn: turn.clone(),
                original: input.original.0.clone(),
                attempt: input.attempt.clone(),
                via: "submit".into(),
                text: input.text.clone(),
                paired: input.speaker.as_ref().map(|s| s.paired),
                options: self.options.clone(),
            });
            attempts.push((input.attempt.clone(), SteerAck::Incorporated));
        }
        self.record.turns.retain(|t| &t.turn != turn);
        self.record.turns.push(NativeTurn {
            turn: turn.clone(),
            attempts,
            outcome: None,
            unreported: false,
            committed: true,
        });
        self.persist();
        if self.profile.caps.acceptance_receipt {
            for input in &c.inputs {
                Self::emit(&AdapterEvent::Accepted {
                    turn: turn.clone(),
                    attempt: input.attempt.clone(),
                });
            }
        }
        let first = c
            .inputs
            .first()
            .map(|i| i.original.0.clone())
            .unwrap_or_default();
        if c.directives.crash_after_accept_once && self.once("crash_after_accept", &first) {
            std::process::exit(4);
        }
        if c.directives.lost_outcome_once && self.once("lost_outcome", &first) {
            Self::emit(&AdapterEvent::Progress {
                turn: turn.clone(),
                text: "Draft of an answer whose outcome will be lost".into(),
            });
            c.lost = true;
            self.current = Some(c);
            return;
        }
        if c.directives.fail {
            self.record_outcome(turn, &TurnResult::Uncertain);
            Self::emit(&AdapterEvent::Outcome {
                turn: turn.clone(),
                result: TurnResult::Uncertain,
                ran_tool: Some(true),
                stopped_early: None,
            });
            return;
        }
        if c.directives.quota_after_work && self.once("quota_after_work", &first) {
            let spend = Spend {
                tokens: 1234,
                seconds: 3,
            };
            Self::emit(&AdapterEvent::Work {
                turn: turn.clone(),
                spend,
                tools: None,
            });
            let result = TurnResult::interrupted(InterruptCause::QuotaAfterWork {
                observed_spend: spend.tokens,
            });
            self.record_outcome(turn, &result);
            Self::emit(&AdapterEvent::Outcome {
                turn: turn.clone(),
                result,
                ran_tool: Some(true),
                stopped_early: None,
            });
            return;
        }
        let (asked, scope) = (c.directives.consult.clone()).unzip();
        let asked = asked.unwrap_or_default();
        for to in asked.split('+').filter(|to| !to.is_empty()) {
            let scope = scope.unwrap_or(ConsultScope::Conversation);
            let call = RequestId::new(self.next("call"));
            self.calls.insert(call.clone(), turn.clone());
            c.waiting += 1;
            let mut question = c
                .inputs
                .iter()
                .map(|i| strip(&i.text))
                .collect::<Vec<_>>()
                .join(" / ");
            if let Some(human) = &c.directives.consulted_private {
                let _ = write!(question, " [fixture:private={human}]");
            }
            if let Some(script) = &c.directives.consulted_script {
                let _ = write!(question, " [fixture:script={script}]");
            }
            if let Some(ms) = c.directives.consulted_slow {
                let _ = write!(question, " [fixture:slow={ms}]");
            }
            let mut visibility = Visibility::Private;
            if c.directives.hand_over {
                visibility = Visibility::Shared;
            }
            let to = ConversationId::new(if to == "own" { "" } else { to });
            let project = c.directives.about.clone();
            Self::emit(&AdapterEvent::ControllerCall {
                call,
                turn: Some(turn.clone()),
                op: if c.directives.hand_over {
                    ControllerOp::HandOver {
                        to,
                        message: None,
                        scope,
                        visibility,
                        project,
                    }
                } else {
                    ControllerOp::Consult {
                        to,
                        question,
                        scope,
                        visibility,
                        project,
                    }
                },
            });
        }
        if let Some(to) = c.directives.goal_consult.clone() {
            self.goal_consult = Some(to);
        }
        if let Some(objective) = c.directives.goal.clone() {
            let call = RequestId::new(self.next("call"));
            self.calls.insert(call.clone(), turn.clone());
            c.waiting += 1;
            Self::emit(&AdapterEvent::ControllerCall {
                call,
                turn: Some(turn.clone()),
                op: ControllerOp::GoalSet { objective },
            });
        }
        if c.directives.goal_clear {
            let call = RequestId::new(self.next("call"));
            self.calls.insert(call.clone(), turn.clone());
            c.waiting += 1;
            Self::emit(&AdapterEvent::ControllerCall {
                call,
                turn: Some(turn.clone()),
                op: ControllerOp::GoalClear,
            });
        }
        for op in own_work(&c.directives, &c.inputs) {
            let call = RequestId::new(self.next("call"));
            self.calls.insert(call.clone(), turn.clone());
            c.waiting += 1;
            Self::emit(&AdapterEvent::ControllerCall {
                call,
                turn: Some(turn.clone()),
                op,
            });
        }
        if let Some(name) = c.directives.create_topic.clone() {
            let call = RequestId::new(self.next("call"));
            self.calls.insert(call.clone(), turn.clone());
            c.waiting += 1;
            Self::emit(&AdapterEvent::ControllerCall {
                call,
                turn: Some(turn.clone()),
                op: ControllerOp::CreateTopic { name },
            });
        }
        if c.directives.env_probe {
            c.hook_output = Some(self.run_hook());
        }
        if let Some(text) = c.directives.draft.clone() {
            Self::emit(&AdapterEvent::Progress {
                turn: turn.clone(),
                text,
            });
        }
        let hold = c.directives.hold || !c.directives.texts.is_empty();
        let texts = c.directives.texts.len();
        let slow = c.directives.slow_ms;
        let delay = slow.unwrap_or(40);
        self.current = Some(c);
        match slow {
            _ if texts == 0 => {}
            None => self.text(turn, 0),
            Some(ms) => self.timers.push((
                Instant::now() + Duration::from_millis(ms),
                Timer::Text(turn.clone(), 0),
            )),
        }
        if !hold {
            self.timers.push((
                Instant::now() + Duration::from_millis(delay),
                Timer::Complete(turn.clone()),
            ));
        }
    }

    /// Whether the turn still waits for its file (`until`).
    fn awaits(&self, turn: &TurnId) -> bool {
        self.current.as_ref().is_some_and(|c| {
            let file = c.directives.until.as_ref();
            &c.turn == turn && file.is_some_and(|f| !std::path::Path::new(f).exists())
        })
    }

    /// Completes one of the messages of `texts`, and sets when the next one, or
    /// the end of the turn, comes.
    fn text(&mut self, turn: &TurnId, number: u32) {
        let Some(c) = self.current.as_ref().filter(|c| &c.turn == turn) else {
            return;
        };
        let texts = &c.directives.texts;
        let Some(text) = texts.get(number as usize) else {
            return;
        };
        Self::emit(&AdapterEvent::Message {
            turn: turn.clone(),
            number,
            text: text.clone(),
        });
        if c.directives.tools.is_some() {
            Self::emit(&AdapterEvent::Work {
                turn: turn.clone(),
                spend: Spend::default(),
                tools: c.directives.tools,
            });
        }
        if let Some(next) = (texts.get(number as usize + 1)).filter(|_| c.directives.typed) {
            Self::emit(&AdapterEvent::Progress {
                turn: turn.clone(),
                text: next.chars().take(next.chars().count() / 2).collect(),
            });
        }
        let (after, next) = if number as usize + 1 < texts.len() {
            let every = c.directives.every_ms.unwrap_or(100);
            (every, Timer::Text(turn.clone(), number + 1))
        } else {
            let linger = c.directives.linger_ms.unwrap_or(40);
            (linger, Timer::Complete(turn.clone()))
        };
        self.timers
            .push((Instant::now() + Duration::from_millis(after), next));
    }

    /// Runs a helper the way a harness launches hooks: with its environment
    /// stripped. The placeholder it needs comes from the contract's explicit
    /// configuration, passed as an argument (F16).
    fn run_hook(&self) -> String {
        let placeholder = self
            .config
            .placeholders
            .iter()
            .find(|(k, _)| k == "seat_proxy")
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        let Ok(exe) = std::env::current_exe() else {
            return "hook failed: no executable".into();
        };
        match Command::new(exe)
            .arg("--hook")
            .arg(placeholder)
            .env_clear()
            .stdin(Stdio::null())
            .output()
        {
            Ok(out) if out.status.success() => {
                String::from_utf8_lossy(&out.stdout).trim().to_string()
            }
            Ok(out) => format!(
                "hook failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
            Err(e) => format!("hook failed: {e}"),
        }
    }

    fn steer(&mut self, turn: &TurnId, input: TurnInput) {
        let decline = |attempt| {
            Self::emit(&AdapterEvent::Steered {
                attempt,
                ack: SteerAck::Declined,
                unread: false,
            });
        };
        if self.profile.steer != SteerMode::Incorporate {
            decline(input.attempt);
            return;
        }
        let told = self.given("directives.json", |w| input.text.contains(w));
        let Some(c) = self
            .current
            .as_mut()
            .filter(|c| &c.turn == turn && c.committed)
        else {
            decline(input.attempt);
            return;
        };
        if c.directives.steer_drop {
            return; // the harness loses it: no record, no acknowledgement
        }
        let silent = c.directives.steer_silent || c.directives.steer_ack_late.is_some();
        if c.directives.steer_ack_late.is_some() {
            c.late_acks.push(input.attempt.clone());
        }
        c.steered.push(input.clone());
        let acts = parse(told.as_deref().unwrap_or(&input.text));
        if acts.acts {
            for op in own_work(&acts, std::slice::from_ref(&input)) {
                self.seq += 1;
                let call = RequestId::new(format!("steered-{}", self.seq));
                self.calls.insert(call.clone(), turn.clone());
                c.waiting += 1;
                Self::emit(&AdapterEvent::ControllerCall {
                    call,
                    turn: Some(turn.clone()),
                    op,
                });
            }
        }
        self.record.history.push(Received {
            turn: turn.clone(),
            original: input.original.0.clone(),
            attempt: input.attempt.clone(),
            via: "steer".into(),
            text: input.text.clone(),
            paired: input.speaker.as_ref().map(|s| s.paired),
            options: self.options.clone(),
        });
        if let Some(t) = self.record.turns.iter_mut().find(|t| &t.turn == turn) {
            t.attempts
                .push((input.attempt.clone(), SteerAck::Incorporated));
            t.unreported |= silent;
        }
        self.persist();
        if !silent {
            Self::emit(&AdapterEvent::Steered {
                attempt: input.attempt,
                ack: SteerAck::Incorporated,
                unread: false,
            });
        }
    }

    fn interrupt(&mut self, turn: &TurnId) {
        let Some(c) = self.current.as_ref().filter(|c| &c.turn == turn) else {
            return;
        };
        if c.lost {
            return; // The outcome is lost: nothing answers.
        }
        if let Some(ms) = c.directives.slow_interrupt_ms {
            self.timers.push((
                Instant::now() + Duration::from_millis(ms),
                Timer::Interrupted(turn.clone()),
            ));
            return;
        }
        self.confirm_interrupt(turn);
    }

    fn confirm_interrupt(&mut self, turn: &TurnId) {
        if self.current.as_ref().is_none_or(|c| &c.turn != turn) {
            return;
        }
        self.current = None;
        self.timers
            .retain(|(_, t)| !matches!(t, Timer::Complete(id) | Timer::Prepared(id) if id == turn));
        let result = TurnResult::interrupted(InterruptCause::Requested);
        self.record_outcome(turn, &result);
        Self::emit(&AdapterEvent::Outcome {
            turn: turn.clone(),
            result,
            ran_tool: None,
            stopped_early: None,
        });
    }

    fn record_outcome(&mut self, turn: &TurnId, result: &TurnResult) {
        if let Some(t) = self.record.turns.iter_mut().find(|t| &t.turn == turn) {
            t.outcome = Some(result.clone());
        }
        self.persist();
    }

    /// The file a directive asks for, made in the workspace. Its content is its
    /// name, but for one named `big`, which no surface takes.
    fn make(&self, c: &Current) -> Vec<TurnFile> {
        let Some(name) = &c.directives.file else {
            return Vec::new();
        };
        let path = Path::new(&self.record.workspace).join(name);
        let body = name.as_bytes();
        let mut bytes = body.len() as u64;
        let mut made = std::fs::write(&path, body);
        if name.starts_with("big") {
            bytes = daimon_core::files::MAX_FILE_BYTES + 1;
            made = made.and_then(|()| File::options().write(true).open(&path)?.set_len(bytes));
        }
        if let Err(e) = made {
            eprintln!("{name} was not made: {e}");
        }
        vec![TurnFile {
            path: path.display().to_string(),
            name: name.clone(),
            media_type: match name.rsplit_once('.').map_or("", |(_, end)| end) {
                "png" => "image/png",
                "webp" => "image/webp",
                "mp4" => "video/mp4",
                "mov" => "video/quicktime",
                "mp3" => "audio/mpeg",
                "m4a" => "audio/mp4",
                "wav" => "audio/wav",
                _ => "application/octet-stream",
            }
            .into(),
            bytes,
            digest: daimon_core::files::digest(body),
            audience: None,
        }]
    }

    /// What `answers.json` says to one of this turn's inputs.
    fn given_answer(&self, c: &Current) -> Option<String> {
        (c.inputs.iter()).find_map(|i| self.given("answers.json", |w| i.text.contains(w)))
    }

    /// What that file says of a text, by its WORDS (`says`).
    fn given(&self, file: &str, says: impl Fn(&str) -> bool) -> Option<String> {
        let file = std::fs::read_to_string(self.state_dir.join(file)).ok()?;
        let said: HashMap<String, String> = serde_json::from_str(&file).ok()?;
        said.into_iter().find(|(w, _)| says(w)).map(|(_, a)| a)
    }

    fn compose(&self, c: &Current) -> Vec<ResultPart> {
        if self.profile.name == CANARY {
            let asked = c.inputs.iter().find_map(|i| canary_nonce(&i.text));
            return vec![ResultPart {
                text: asked.map_or(CANARY_EXPLANATION.into(), |n| format!("Canary reply {n}")),
                audience: None,
            }];
        }
        if c.continuation && parse(&self.goal.objective).reply_empty {
            return Vec::new();
        }
        if !c.directives.texts.is_empty() {
            return (c.directives.texts.iter())
                .map(|text| ResultPart {
                    text: text.clone(),
                    audience: None,
                })
                .collect();
        }
        let earlier = self
            .record
            .history
            .iter()
            .filter(|r| r.turn != c.turn)
            .count();
        let mut text = if c.continuation && self.record.repeat {
            format!("Continuing goal: {}", self.goal.objective)
        } else if c.continuation {
            format!(
                "Continuing goal: {} (step {})",
                self.goal.objective,
                self.record.continuations + 1
            )
        } else if let Some(reply) = &c.directives.reply {
            as_script(reply)
        } else if let Some(answer) = self.given_answer(c) {
            answer
        } else if let Some(consulted) = &c.consulted {
            let note = c.consult_note.iter().map(|n| format!(" {n}"));
            let note = note.collect::<String>();
            format!("Consulting ({consulted}); I will answer when it returns.{note}")
        } else {
            let said = c
                .inputs
                .iter()
                .map(|i| format!("{} said \"{}\"", i.author, strip(&i.text)))
                .collect::<Vec<_>>()
                .join("; ");
            format!("Reply: {said} (I remember {earlier} earlier messages)")
        };
        for s in &c.steered {
            let _ = write!(
                text,
                " Also incorporated, from {}: \"{}\".",
                s.author,
                strip(&s.text)
            );
        }
        if let Some(out) = &c.hook_output {
            let _ = write!(text, " [{out}]");
        }
        // The harness's own disposition of the session request it answers,
        // once, at the end of its last part.
        let mut declaration = String::new();
        if let Some(how) = &c.directives.declare {
            let request = c.inputs.iter().find_map(|i| {
                let author = i.author.strip_prefix("module:").unwrap_or(&i.author);
                let rest = author.strip_prefix("session_request ")?;
                Some(rest.split_once(" from ")?.0.to_string())
            });
            if let Some(id) = request {
                let (field, covered) = match how.as_str() {
                    "defer" => ("deferred", id.as_str()),
                    "uncovered" => ("completed", ""),
                    _ => ("completed", id.as_str()),
                };
                let covered = if covered.is_empty() {
                    String::new()
                } else {
                    format!("\"{covered}\"")
                };
                declaration = format!(
                    "\n<daimon-result>{{\"requests\":[\"{id}\"],\"covered\":[{covered}],\"{field}\":[\"{id}\"]}}</daimon-result>"
                );
            }
        }
        let n = c.directives.parts.max(1);
        let mut parts: Vec<ResultPart> = (1..=n)
            .map(|i| ResultPart {
                text: match (n, i == n) {
                    (1, _) => format!("{text}{declaration}"),
                    (_, true) => format!("({i}/{n}) {text}{declaration}"),
                    _ => format!("({i}/{n}) {text}"),
                },
                audience: None,
            })
            .collect();
        if let Some(human) = &c.directives.private_only {
            for part in &mut parts {
                part.audience = Some(Audience::Human {
                    id: HumanId::new(human.clone()),
                });
            }
        }
        if let Some(human) = &c.directives.private {
            parts.push(ResultPart {
                text: format!("Private note for {human}."),
                audience: Some(Audience::Human {
                    id: HumanId::new(human.clone()),
                }),
            });
        }
        parts
    }

    fn complete(&mut self, turn: &TurnId) {
        let Some(c) = self.current.as_ref().filter(|c| &c.turn == turn) else {
            return;
        };
        if c.lost {
            return;
        }
        if c.waiting > 0 {
            self.timers.push((
                Instant::now() + Duration::from_millis(20),
                Timer::Complete(turn.clone()),
            ));
            return;
        }
        let parts = self.compose(c);
        let files = self.make(c);
        let continuation = c.continuation;
        let external = c.directives.external.clone();
        let hook_delay = c.directives.hook_delay_ms;
        let late_acks = c.late_acks.clone();
        let ack_after = c.directives.steer_ack_late.unwrap_or(0);
        self.subagent |= c.directives.subagent;
        if let Some(ms) = c.directives.background_ms {
            // Started by the turn, it goes on after it (#1846): reported as
            // the turn ends, before its outcome.
            let task = format!("fixture task of {turn}");
            Self::emit(&AdapterEvent::Background {
                reading: Vec::new(),
                tasks: vec![task.clone()],
                ids: vec![task.clone()],
                ended: Vec::new(),
                told: Vec::new(),
            });
            self.timers.push((
                Instant::now() + Duration::from_millis(ms),
                Timer::Background(task),
            ));
        }
        if let Some((ms, text)) = c.directives.late.clone() {
            let at = Instant::now() + Duration::from_millis(ms);
            self.timers.push((at, Timer::Late(turn.clone(), text)));
        }
        self.current = None;
        let ran_tool = continuation && self.record.tool_steps;
        if continuation {
            self.record.continuations += 1;
            if self
                .record
                .finish_after
                .is_some_and(|n| self.record.continuations >= n)
                && self.profile.caps.controller_tools
            {
                // The session decides its goal is done (an explicit decision).
                let call = RequestId::new(self.next("done"));
                Self::emit(&AdapterEvent::ControllerCall {
                    call,
                    turn: Some(turn.clone()),
                    op: ControllerOp::GoalClear,
                });
            }
        }
        let result = TurnResult::Completed { parts, files };
        self.record_outcome(turn, &result);
        Self::emit(&AdapterEvent::Outcome {
            turn: turn.clone(),
            result,
            ran_tool: Some(ran_tool),
            stopped_early: None,
        });
        for attempt in late_acks {
            if ack_after > 0 {
                let at = Instant::now() + Duration::from_millis(ack_after);
                self.timers.push((at, Timer::Steered(attempt)));
                continue;
            }
            Self::emit(&AdapterEvent::Steered {
                attempt,
                ack: SteerAck::Incorporated,
                unread: false,
            });
        }
        if let Some(text) = external {
            Self::emit(&AdapterEvent::ExternalOriginal {
                id: None,
                label: "console".into(),
                text,
            });
        }
        self.arm_hook(hook_delay.or(self.record.step_delay_ms));
    }

    /// The stop hook: at the end of a turn, a harness with an active goal
    /// asks the core whether to continue, holding the revision it knows.
    fn arm_hook(&mut self, delay: Option<u64>) {
        let Some(native) = self.profile.caps.native_goal else {
            return;
        };
        if self.goal.status != Some(GoalStatus::Active) {
            return; // Paused or complete: a harness that can pause stops itself.
        }
        if native.pause && self.goal.status == Some(GoalStatus::Paused) {
            return;
        }
        let revision = self.goal.revision;
        self.timers.push((
            Instant::now() + Duration::from_millis(delay.unwrap_or(20)),
            Timer::Hook(revision),
        ));
    }

    fn hook(&mut self, revision: u64) {
        if self.current.is_some() {
            return;
        }
        let request = RequestId::new(self.next("continue"));
        Self::emit(&AdapterEvent::ContinuationRequest {
            request,
            goal_revision: revision,
        });
    }

    /// The core went away (its pipe closed). A real harness keeps working:
    /// the running turn finishes and its outcome is kept in the native
    /// record, unless that outcome is the one being lost.
    fn finish_on_close(&mut self) {
        if let Some(c) = self.current.take()
            && c.committed
            && !c.lost
        {
            let (parts, files) = (self.compose(&c), self.make(&c));
            self.record_outcome(&c.turn, &TurnResult::Completed { parts, files });
        }
        self.persist();
    }
}

fn load(path: &Path) -> Option<NativeRecord> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}
