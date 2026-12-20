//! Waiting goals: determinism before inference. A goal whose model has
//! nothing to do until something happens waits, as a state of its own,
//! instead of being continued over and over to say that nothing changed.
//! A continuation request is not turned into a turn while the goal waits;
//! something deterministic wakes it:
//!
//! - any inbound item (a human message, a session request, a consultation's
//!   result, a message of the core): [`Core::inbound_arrived`];
//! - the end of the harness's own background work, which the harness reports
//!   ([`AdapterEvent::Background`](crate::contract::AdapterEvent)) and whose
//!   notification reopens the native turn: [`Core::on_background`];
//! - a time, a deadline, or a condition (a systemd unit, a file, a command)
//!   that the host checks for the core without a model: [`Core::wait_tick`],
//!   [`Core::watched`].
//!
//! A goal waits because the harness reported pending background work at a
//! continuation request, because the model said so (`goal_wait`), or because
//! a continuation ran no tool: the core then backs off, each time longer,
//! and the loop brake stays a last resort. The wait is stored with the goal,
//! so it survives a restart; what only a gone worker could have woken is
//! re-checked on a timer instead.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, UNIX_EPOCH};

use super::{Core, Effect};
use crate::contract::{
    ContinuationRefusal, ControllerRefusal, ControllerReply, WaitCondition, continuation_prompt,
};
use crate::error::CoreError;
use crate::events::EventKind;
use crate::ids::{ConversationId, SessionId, Timestamp, TurnId};
use crate::model::{GoalStatus, GoalWait, TurnKind, TurnResult, WaitBy, WakeOn};

/// How often a polled condition is checked when the call does not say.
const EVERY: u64 = 30_000;
/// The bounds of that interval.
const EVERY_MIN: u64 = 10_000;
const EVERY_MAX: u64 = 60 * 60 * 1000;
/// The longest wait or deadline one call may ask for.
const LONGEST: u64 = 7 * 24 * 60 * 60 * 1000;
/// The longest reason kept.
const REASON_MAX: usize = 300;
/// How long one command check may run.
const COMMAND_TIME: Duration = Duration::from_secs(30);
/// How much of a check's output is kept as evidence.
const EVIDENCE_MAX: usize = 400;

/// The checks and wake prompts of waiting goals (not stored).
#[derive(Debug, Clone, Default)]
pub(crate) struct Waits {
    /// The prompt of the core's own turn for a wake, until that turn starts.
    pub prompts: BTreeMap<ConversationId, String>,
    /// Polled conditions: when each is checked next, and the check out.
    pub checks: BTreeMap<ConversationId, Check>,
    /// The last check's number.
    pub seq: u64,
}

/// A polled condition's schedule.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Check {
    /// Not before then.
    pub next: Timestamp,
    /// The check the host is running, if one is.
    pub flight: Option<u64>,
}

/// What the host checks for a waiting goal ([`Effect::Watch`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Watch {
    /// A systemd unit is no longer active.
    Unit {
        /// Unit name.
        unit: String,
        /// The user's manager.
        user: bool,
    },
    /// A file exists and was modified at or after `since`.
    File {
        /// Absolute path.
        path: String,
        /// When the wait began.
        since: Timestamp,
    },
    /// A command exits 0.
    Command {
        /// Program and arguments.
        argv: Vec<String>,
        /// Where it runs.
        workspace: String,
    },
}

/// How a wake goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Then {
    /// A turn follows anyway (the inbound item's own).
    Nothing,
    /// The harness's notification reopens the native turn; the core
    /// continues the goal itself only if nothing did within the grace.
    Harness,
    /// The core continues the goal now, in a turn of its own.
    Core,
}

impl Core {
    /// Parks the conversation's active goal. False when it has none.
    pub(crate) fn park(
        &mut self,
        conversation: &ConversationId,
        reason: String,
        on: WakeOn,
        deadline: Option<Timestamp>,
        every_ms: Option<u64>,
        by: WaitBy,
    ) -> bool {
        let Some(mut g) = self
            .state
            .goals
            .get(conversation)
            .filter(|g| g.status == GoalStatus::Active)
            .cloned()
        else {
            return false;
        };
        let wait = GoalWait {
            reason,
            on,
            deadline,
            every_ms,
            by,
            since: self.now,
        };
        let line = wait.describe();
        g.waiting = Some(wait);
        self.put_goal(g);
        // Nothing continues a waiting goal: not the core's own resume either.
        self.resume.remove(conversation);
        self.waits.prompts.remove(conversation);
        self.waits.checks.remove(conversation);
        self.emit(EventKind::ContinuationDecided {
            conversation: conversation.clone(),
            decision: line,
        });
        true
    }

    /// Ends a goal's wait, with what woke it.
    fn wake_goal(&mut self, conversation: &ConversationId, evidence: &str, then: Then) {
        let Some(mut g) = self.state.goals.get(conversation).cloned() else {
            return;
        };
        let Some(wait) = g.waiting.take() else {
            return;
        };
        let objective = g.objective.clone();
        self.put_goal(g);
        self.waits.checks.remove(conversation);
        self.emit(EventKind::ContinuationDecided {
            conversation: conversation.clone(),
            decision: format!("woke: {evidence}"),
        });
        if then == Then::Nothing {
            self.waits.prompts.remove(conversation);
            return;
        }
        let prompt = format!(
            "[core] The goal's wait is over: {evidence}. It waited because: {}.\n\n{}\n\n\
             If you still have to wait for something, call goal_wait with what should wake \
             you instead of ending the turn to check again.",
            wait.reason,
            continuation_prompt(&objective)
        );
        self.waits.prompts.insert(conversation.clone(), prompt);
        self.arm_resume(conversation);
        if then == Then::Harness {
            let due = self.now.plus(self.config.wait_background_grace_ms);
            if let Some(r) = self.resume.get_mut(conversation) {
                r.due = due;
            }
        }
    }

    /// The prompt of the core's own continuation, if a wake gave one; taken
    /// when the turn starts. A wake whose resume is gone has none.
    pub(crate) fn wake_prompt(&mut self, conversation: &ConversationId) -> Option<String> {
        if self.resume.contains_key(conversation) {
            self.waits.prompts.get(conversation).cloned()
        } else {
            self.waits.prompts.remove(conversation);
            None
        }
    }

    /// A new inbound item of the conversation: a waiting goal is active
    /// again, and the item's turn comes first.
    pub(crate) fn inbound_arrived(&mut self, conversation: &ConversationId) {
        if self
            .state
            .goals
            .get(conversation)
            .is_some_and(|g| g.waiting.is_some())
        {
            self.wake_goal(conversation, "a new message arrived", Then::Nothing);
        }
    }

    /// At a continuation request that passed every other check: with the
    /// harness's background work pending the goal waits for its end.
    pub(crate) fn background_check(&mut self, sid: &SessionId) -> Result<(), ContinuationRefusal> {
        let tasks = self.link(sid).background.unwrap_or_default();
        if tasks.is_empty() {
            return Ok(());
        }
        let Some(conversation) = self.state.sessions.get(sid).map(|s| s.conversation.clone())
        else {
            return Ok(());
        };
        let reason = format!(
            "{} background task{} of the harness pending",
            tasks.len(),
            if tasks.len() == 1 { "" } else { "s" }
        );
        if self.park(
            &conversation,
            reason,
            WakeOn::Background { tasks },
            None,
            None,
            WaitBy::Harness,
        ) {
            Err(ContinuationRefusal::Waiting)
        } else {
            Ok(())
        }
    }

    /// The harness reported its background work. Its end wakes a goal that
    /// waits for it: that is a new result, as late text is.
    pub(crate) fn on_background(&mut self, sid: &SessionId, tasks: Vec<String>) {
        if let Some(link) = self.links.get_mut(sid) {
            link.background = Some(tasks.clone());
        }
        let Some(conversation) = self.state.sessions.get(sid).map(|s| s.conversation.clone())
        else {
            return;
        };
        let Some(mut g) = self
            .state
            .goals
            .get(&conversation)
            .filter(|g| &g.session == sid)
            .cloned()
        else {
            return;
        };
        let Some(wait) = g.waiting.as_mut() else {
            return;
        };
        let WakeOn::Background { tasks: waited } = &mut wait.on else {
            return;
        };
        if tasks.is_empty() {
            self.background_ended(&conversation);
            self.wake_goal(
                &conversation,
                "the harness's background work ended",
                Then::Harness,
            );
        } else if *waited != tasks {
            *waited = tasks;
            self.put_goal(g);
        }
    }

    /// A continuation that ran no tool and so made no progress: the goal
    /// waits, each time twice as long, before the core continues it again.
    /// At the loop brake's bound the brake decides instead.
    pub(crate) fn back_off_idle(&mut self, turn: &TurnId, result: &TurnResult, ran: Option<bool>) {
        if self.config.wait_backoff_ms == 0
            || ran != Some(false)
            || !matches!(result, TurnResult::Completed { .. })
        {
            return;
        }
        let Some(t) = self
            .state
            .turns
            .get(turn)
            .filter(|t| t.is_live() && matches!(t.kind, TurnKind::Continuation { .. }))
        else {
            return;
        };
        let conversation = t.conversation.clone();
        let Some(conv) = self.state.conversations.get(&conversation) else {
            return;
        };
        let free = self.state.goals.get(&conversation).is_some_and(|g| {
            g.status == GoalStatus::Active && g.waiting.is_none() && g.braked.is_none()
        });
        if !free || self.loop_braked(conv) {
            return;
        }
        let idle = conv.automatic.idle.max(1);
        let doublings = (idle - 1).min(32);
        let base = self.config.wait_backoff_ms;
        let delay = base
            .saturating_mul(1u64 << doublings)
            .min(self.config.wait_backoff_max_ms.max(base));
        let reason = if idle == 1 {
            "the last continuation ran no tool".to_string()
        } else {
            format!("the last {idle} continuations ran no tool")
        };
        self.park(
            &conversation,
            reason,
            WakeOn::Time {
                at: self.now.plus(delay),
            },
            None,
            None,
            WaitBy::Core,
        );
    }

    /// The clock: deadlines and times wake their goals, polled conditions
    /// are handed to the host, and a wait for background work that only a
    /// gone worker could end becomes a timed re-check.
    pub(crate) fn wait_tick(&mut self) {
        let now = self.now;
        let waiting: Vec<(ConversationId, SessionId, GoalWait)> = self
            .state
            .goals
            .values()
            .filter(|g| g.status == GoalStatus::Active)
            .filter_map(|g| {
                Some((
                    g.conversation.clone(),
                    g.session.clone(),
                    g.waiting.clone()?,
                ))
            })
            .collect();
        for (conversation, sid, wait) in waiting {
            if wait.deadline.is_some_and(|d| d <= now) {
                let evidence = format!(
                    "its deadline was reached ({} did not happen)",
                    wait.on.describe()
                );
                self.wake_goal(&conversation, &evidence, Then::Core);
                continue;
            }
            match &wait.on {
                WakeOn::Message => {}
                WakeOn::Time { at } => {
                    if *at <= now {
                        let waited = now.0.saturating_sub(wait.since.0) / 1000;
                        let evidence = format!("its time came, after {waited} s");
                        self.wake_goal(&conversation, &evidence, Then::Core);
                    }
                }
                WakeOn::Background { .. } => {
                    let link = self.link(&sid);
                    if !link.opened {
                        continue;
                    }
                    match link.background {
                        // A worker that never reported it: what ran it is gone.
                        None => {
                            let reason = format!(
                                "{}; it ended with the worker that ran it, so it is checked again",
                                wait.reason
                            );
                            let at = now.plus(self.config.wait_backoff_ms);
                            self.park(
                                &conversation,
                                reason,
                                WakeOn::Time { at },
                                wait.deadline,
                                None,
                                WaitBy::Core,
                            );
                        }
                        Some(tasks) if tasks.is_empty() => self.wake_goal(
                            &conversation,
                            "the harness's background work ended",
                            Then::Harness,
                        ),
                        Some(_) => {}
                    }
                }
                WakeOn::Unit { unit, user } => {
                    let watch = Watch::Unit {
                        unit: unit.clone(),
                        user: *user,
                    };
                    self.poll(&conversation, watch);
                }
                WakeOn::File { path } => {
                    let watch = Watch::File {
                        path: path.clone(),
                        since: wait.since,
                    };
                    self.poll(&conversation, watch);
                }
                WakeOn::Command { argv } => {
                    let workspace = self
                        .state
                        .conversations
                        .get(&conversation)
                        .map(|c| c.workspace.clone())
                        .unwrap_or_default();
                    let watch = Watch::Command {
                        argv: argv.clone(),
                        workspace,
                    };
                    self.poll(&conversation, watch);
                }
            }
        }
    }

    /// Hands a polled condition to the host when it is due and none is out.
    fn poll(&mut self, conversation: &ConversationId, watch: Watch) {
        let now = self.now;
        let check = self.waits.checks.entry(conversation.clone()).or_default();
        if check.flight.is_some() || check.next > now {
            return;
        }
        self.waits.seq += 1;
        let seq = self.waits.seq;
        check.flight = Some(seq);
        self.effect(Effect::Watch {
            conversation: conversation.clone(),
            check: seq,
            watch,
        });
    }

    /// The host checked a waiting goal's condition: held, with its evidence;
    /// not held; or not checked, and why. Only the check out is taken.
    pub fn watched(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        check: u64,
        outcome: Result<Option<String>, String>,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            let Some(c) = core
                .waits
                .checks
                .get_mut(conversation)
                .filter(|c| c.flight == Some(check))
            else {
                return Ok(());
            };
            c.flight = None;
            let every = core
                .state
                .goals
                .get(conversation)
                .and_then(|g| g.waiting.as_ref())
                .and_then(|w| w.every_ms)
                .unwrap_or(EVERY);
            match outcome {
                Ok(Some(evidence)) => {
                    // A condition that holds is a new result from outside.
                    core.background_ended(conversation);
                    core.wake_goal(conversation, &evidence, Then::Core);
                }
                Ok(None) => c.next = now.plus(every),
                Err(why) => {
                    c.next = now.plus(every);
                    core.emit(EventKind::ContinuationDecided {
                        conversation: conversation.clone(),
                        decision: format!("wait not checked: {why}"),
                    });
                }
            }
            Ok(())
        })
    }

    /// The model's `goal_wait`: parks the active goal until the condition,
    /// the deadline or any inbound item.
    pub(crate) fn goal_wait(
        &mut self,
        conversation: &ConversationId,
        reason: &str,
        on: WaitCondition,
        deadline_ms: Option<u64>,
        every_ms: Option<u64>,
    ) -> ControllerReply {
        let refused = |reason| ControllerReply::Refused { reason };
        let active = self
            .state
            .goals
            .get(conversation)
            .is_some_and(|g| g.status == GoalStatus::Active);
        if !active {
            return refused(ControllerRefusal::NoGoal);
        }
        let reason = reason.trim();
        if reason.is_empty()
            || reason.chars().count() > REASON_MAX
            || reason.chars().any(char::is_control)
        {
            return refused(ControllerRefusal::InvalidArguments);
        }
        if deadline_ms.is_some_and(|d| !(1_000..=LONGEST).contains(&d)) {
            return refused(ControllerRefusal::InvalidArguments);
        }
        let Some(on) = self.wake_on(on) else {
            return refused(ControllerRefusal::InvalidArguments);
        };
        let polled = matches!(
            on,
            WakeOn::Unit { .. } | WakeOn::File { .. } | WakeOn::Command { .. }
        );
        let every = polled.then(|| every_ms.unwrap_or(EVERY).clamp(EVERY_MIN, EVERY_MAX));
        let deadline = deadline_ms.map(|d| self.now.plus(d));
        self.park(
            conversation,
            reason.to_string(),
            on,
            deadline,
            every,
            WaitBy::Model,
        );
        ControllerReply::Ok {
            goal: Some(super::control::goal_view(
                self.state.goals.get(conversation),
            )),
            consultation: None,
            topic: None,
        }
    }

    /// A call's condition, made absolute; `None` when it is not acceptable.
    fn wake_on(&self, on: WaitCondition) -> Option<WakeOn> {
        let plain = |s: &str| !s.is_empty() && s.len() <= 4096 && !s.contains('\0');
        Some(match on {
            WaitCondition::Message => WakeOn::Message,
            WaitCondition::Time { after_ms } if (1_000..=LONGEST).contains(&after_ms) => {
                WakeOn::Time {
                    at: self.now.plus(after_ms),
                }
            }
            WaitCondition::Unit { unit, user } if unit_name(&unit) => WakeOn::Unit { unit, user },
            WaitCondition::File { path } if plain(&path) && Path::new(&path).is_absolute() => {
                WakeOn::File { path }
            }
            WaitCondition::Command { argv }
                if !argv.is_empty() && argv.len() <= 32 && argv.iter().all(|a| plain(a)) =>
            {
                WakeOn::Command { argv }
            }
            _ => return None,
        })
    }
}

/// A systemd unit name: no option, no path, no space.
fn unit_name(unit: &str) -> bool {
    !unit.is_empty()
        && unit.len() <= 256
        && !unit.starts_with('-')
        && unit
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "@._:-\\".contains(c))
}

fn clip(text: &str) -> String {
    let text = text.trim();
    match text.char_indices().nth(EVIDENCE_MAX) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

/// The environment a check runs with: nothing of the host's but where to
/// find programs and the user's service manager.
fn minimal(cmd: &mut Command) {
    cmd.env_clear();
    for key in [
        "PATH",
        "HOME",
        "LANG",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    if std::env::var_os("PATH").is_none() {
        cmd.env("PATH", "/usr/local/bin:/usr/bin:/bin");
    }
}

/// Checks a condition once, on the host and off the core's thread: held,
/// with its evidence; not held; or why it could not be checked. Never a
/// model: a unit's state, a file's time, a command's exit status.
pub fn look(watch: &Watch) -> Result<Option<String>, String> {
    match watch {
        Watch::Unit { unit, user } => look_unit(unit, *user),
        Watch::File { path, since } => look_file(path, *since),
        Watch::Command { argv, workspace } => look_command(argv, workspace),
    }
}

fn look_unit(unit: &str, user: bool) -> Result<Option<String>, String> {
    let mut cmd = Command::new("systemctl");
    minimal(&mut cmd);
    if user {
        cmd.arg("--user");
    }
    cmd.args([
        "show",
        "--property=LoadState",
        "--property=ActiveState",
        "--property=Result",
        "--",
        unit,
    ]);
    let out = cmd
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("systemctl: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("systemctl show {unit}: {}", clip(&err)));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let field = |name: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix('='))
            .unwrap_or_default()
            .to_string()
    };
    let (load, active, result) = (field("LoadState"), field("ActiveState"), field("Result"));
    if load == "not-found" {
        return Ok(Some(format!(
            "unit {unit} is gone (not found: ended, or never existed)"
        )));
    }
    if matches!(active.as_str(), "inactive" | "failed") {
        return Ok(Some(format!("unit {unit} is {active} (result {result})")));
    }
    Ok(None)
}

fn look_file(path: &str, since: Timestamp) -> Result<Option<String>, String> {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{path}: {e}")),
    };
    let modified = meta
        .modified()
        .ok()
        .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    // File times are coarser than the clock: a second's slack.
    if modified.saturating_add(1_000) >= since.0 {
        Ok(Some(format!(
            "file {path} is there, modified at {}",
            Timestamp(modified).rfc3339()
        )))
    } else {
        Ok(None)
    }
}

fn look_command(argv: &[String], workspace: &str) -> Result<Option<String>, String> {
    use std::os::unix::process::CommandExt;

    let Some((program, rest)) = argv.split_first() else {
        return Err("no command".into());
    };
    let mut cmd = Command::new(program);
    minimal(&mut cmd);
    cmd.args(rest)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    if Path::new(workspace).is_dir() {
        cmd.current_dir(workspace);
    }
    let mut child = cmd.spawn().map_err(|e| format!("{program}: {e}"))?;
    let end = Instant::now() + COMMAND_TIME;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(100)),
            Ok(None) => {
                if let Some(pid) = i32::try_from(child.id())
                    .ok()
                    .and_then(rustix::process::Pid::from_raw)
                {
                    let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
                }
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "`{}` ran longer than {} s",
                    argv.join(" "),
                    COMMAND_TIME.as_secs()
                ));
            }
            Err(e) => return Err(format!("{program}: {e}")),
        }
    };
    let mut out = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout.by_ref().take(4096).read_to_string(&mut out);
    }
    if status.success() {
        let shown = clip(&out);
        Ok(Some(if shown.is_empty() {
            format!("`{}` exited 0", argv.join(" "))
        } else {
            format!("`{}` exited 0: {shown}", argv.join(" "))
        }))
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::{Watch, look, unit_name};
    use crate::ids::Timestamp;

    #[test]
    fn unit_names_carry_no_option_or_path() {
        assert!(unit_name("daimon-ci-wait@1.service"));
        assert!(unit_name("run-u42.scope"));
        assert!(!unit_name("--all"));
        assert!(!unit_name("a b"));
        assert!(!unit_name("../x"));
        assert!(!unit_name(""));
    }

    #[test]
    fn a_file_wakes_once_it_is_there_after_the_wait_began() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("done").display().to_string();
        let since = Timestamp::now();
        let watch = Watch::File {
            path: path.clone(),
            since,
        };
        assert_eq!(look(&watch), Ok(None));
        std::fs::write(&path, "x").unwrap();
        assert!(look(&watch).unwrap().is_some());
        // One that was there long before the wait did not change.
        let later = Watch::File {
            path,
            since: since.plus(60_000),
        };
        assert_eq!(look(&later), Ok(None));
    }

    #[test]
    fn a_command_wakes_on_exit_zero_with_its_output() {
        let ws = std::env::temp_dir().display().to_string();
        let yes = Watch::Command {
            argv: vec!["sh".into(), "-c".into(), "echo ready".into()],
            workspace: ws.clone(),
        };
        assert_eq!(
            look(&yes),
            Ok(Some("`sh -c echo ready` exited 0: ready".into()))
        );
        let no = Watch::Command {
            argv: vec!["false".into()],
            workspace: ws.clone(),
        };
        assert_eq!(look(&no), Ok(None));
        // Nothing of the host's environment reaches it.
        let env = Watch::Command {
            argv: vec!["sh".into(), "-c".into(), "test -z \"$CARGO\"".into()],
            workspace: ws,
        };
        assert!(look(&env).unwrap().is_some());
    }
}
