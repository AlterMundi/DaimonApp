//! # Adapter conformance suite (core-spec A.4)
//!
//! Black-box tests of the adapter contract and of the core invariants,
//! run through the real core on a scratch store. Any adapter executable can
//! be checked: the suite starts it with `--profile PROFILE --state-dir DIR`
//! and an empty environment, and drives its fixture harness with the
//! directive vocabulary of the reference adapter (`[fixture:...]`, see
//! `adapters/reference/src/fixture.rs`). Each case declares the capabilities
//! it needs and runs under every profile that declares them.
//!
//! Every adapter passes this suite before it serves a conversation (R4,
//! `docs/runbooks/core-adapter-conformance.md`).

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod cases;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use daimon_core::contract::Capabilities;
use daimon_core::engine::NewConversation;
use daimon_core::host::{Host, Launcher};
use daimon_core::ids::{
    ConversationId, HarnessName, HumanId, OriginalId, SessionId, SystemClock, Timestamp,
};
use daimon_core::model::{Audience, Author, Embodiment, InputKind, ReturnAddress, Surface};
use daimon_core::observe::{Observation, OriginalView};
use daimon_core::{Core, CoreConfig, Store};

pub use cases::{Case, all_cases};

/// The adapter under test.
#[derive(Debug, Clone)]
pub struct AdapterSpec {
    /// Executable.
    pub program: PathBuf,
    /// Arguments after `--profile P --state-dir D` (an adapter's own
    /// configuration, for example its native harness).
    pub args: Vec<String>,
}

struct SuiteLauncher {
    program: PathBuf,
    args: Vec<String>,
    profile: String,
    state_dir: PathBuf,
}

impl Launcher for SuiteLauncher {
    fn command(&self, _session: &SessionId, harness: &HarnessName) -> Option<Command> {
        let mut cmd = Command::new(&self.program);
        cmd.arg("--harness")
            .arg(harness.as_str())
            .arg("--profile")
            .arg(&self.profile)
            .arg("--state-dir")
            .arg(&self.state_dir)
            .args(&self.args)
            .env_clear();
        Some(cmd)
    }
}

/// One case's context: a core on a scratch store, three conversations
/// (`c1`, `c2` and the arbiter `arbiter`), each served by the adapter.
pub struct Ctx {
    /// The host (core and workers).
    pub host: Option<Host>,
    dir: tempfile::TempDir,
    adapter: AdapterSpec,
    /// Profile under test.
    pub profile: String,
    /// Capabilities the adapter declared for the profile.
    pub caps: Capabilities,
    config: CoreConfig,
    seq: u32,
}

/// The suite's human.
pub const HUMAN: &str = "100";

/// A case failure.
pub type Outcome = Result<(), String>;

/// Fails the case with a message unless `cond` holds.
#[macro_export]
macro_rules! ensure {
    ($cond:expr, $($fmt:tt)+) => {
        if !$cond {
            return Err(format!($($fmt)+));
        }
    };
}

impl Ctx {
    /// A fresh context.
    pub fn new(
        adapter: &AdapterSpec,
        profile: &str,
        caps: Capabilities,
        tune: impl FnOnce(&mut CoreConfig),
    ) -> Result<Self, String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let mut config = CoreConfig {
            turn_deadline_ms: 2_000,
            interrupt_grace_ms: 400,
            retry_backoff_ms: 300,
            consultation_deadline_ms: 15_000,
            // The adapters' behaviour, not the core's pacing: a continuation
            // that ran no tool is granted again at once.
            wait_backoff_ms: 0,
            ..CoreConfig::default()
        };
        config.adapter.placeholders =
            vec![("seat_proxy".into(), "seat-proxy-placeholder-7".into())];
        tune(&mut config);
        let mut ctx = Self {
            host: None,
            dir,
            adapter: adapter.clone(),
            profile: profile.into(),
            caps,
            config,
            seq: 0,
        };
        ctx.boot()?;
        let now = Timestamp::now();
        let workspaces: std::collections::HashMap<&str, String> = ["c1", "c2", "arbiter"]
            .iter()
            .map(|id| (*id, ctx.workspace(id)))
            .collect();
        let core = ctx.core();
        for (id, arbiter) in [("c1", false), ("c2", false), ("arbiter", true)] {
            core.create_conversation(
                now,
                NewConversation {
                    id: ConversationId::new(id),
                    owner: "suite".into(),
                    participants: vec![HumanId::new(HUMAN)],
                    workspace: workspaces[id].clone(),
                    embodiment: Embodiment {
                        being: "suite-being".into(),
                        embodiment: "suite-body".into(),
                    },
                    arbiter,
                },
            )
            .map_err(|e| e.to_string())?;
            core.select_harness(
                now,
                &ConversationId::new(id),
                HarnessName::new("reference"),
                Some(Author::Human {
                    id: HumanId::new(HUMAN),
                }),
                None,
            )
            .map_err(|e| e.to_string())?;
        }
        core.set_reachable(
            now,
            &ConversationId::new("c1"),
            vec![ConversationId::new("arbiter"), ConversationId::new("c2")],
        )
        .map_err(|e| e.to_string())?;
        ctx.apply();
        ctx.wait("sessions open", Duration::from_secs(10), |o| {
            o.conversations.iter().all(|c| c.native_session.is_some())
        })?;
        Ok(ctx)
    }

    fn store_path(&self) -> PathBuf {
        self.dir.path().join("core.sqlite")
    }

    /// The adapter's state directory.
    pub fn state_dir(&self) -> PathBuf {
        self.dir.path().join("adapter")
    }

    /// A workspace directory of this context, created (real harnesses run
    /// in their workspace). Names ending in `#silent` or `#fail` are the
    /// relocation directives: a fixture harness never confirms, or refuses,
    /// that workspace.
    pub fn workspace(&self, name: &str) -> String {
        let p = self.dir.path().join("workspaces").join(name);
        let _ = std::fs::create_dir_all(&p);
        p.display().to_string()
    }

    fn boot(&mut self) -> Result<(), String> {
        let store = Store::open(&self.store_path()).map_err(|e| e.to_string())?;
        let core =
            Core::open(store, self.config.clone(), Timestamp::now()).map_err(|e| e.to_string())?;
        let launcher = SuiteLauncher {
            program: self.adapter.program.clone(),
            args: self.adapter.args.clone(),
            profile: self.profile.clone(),
            state_dir: self.state_dir(),
        };
        self.host = Some(Host::new(core, Box::new(launcher), Box::new(SystemClock)));
        Ok(())
    }

    /// Restarts the core on the same store: the workers' input closes, they
    /// end, and the new core recovers.
    pub fn restart(&mut self) -> Result<(), String> {
        if let Some(mut host) = self.host.take() {
            host.shutdown();
        }
        self.boot()
    }

    /// The core process is killed and starts again on the same store: its
    /// workers see their input close, and nobody ends them.
    pub fn crash(&mut self) -> Result<(), String> {
        if let Some(mut host) = self.host.take() {
            host.abandon();
        }
        self.boot()
    }

    /// The host.
    ///
    /// # Panics
    /// Only between a failed restart and the next boot.
    pub fn host(&mut self) -> &mut Host {
        self.host.as_mut().expect("host is running")
    }

    /// The core.
    pub fn core(&mut self) -> &mut Core {
        &mut self.host().core
    }

    /// Carries out pending effects.
    pub fn apply(&mut self) {
        self.host().apply();
    }

    /// The observation view.
    pub fn obs(&mut self) -> Observation {
        self.core().observe()
    }

    /// Steps the host until `pred` holds.
    pub fn wait(
        &mut self,
        what: &str,
        timeout: Duration,
        mut pred: impl FnMut(&Observation) -> bool,
    ) -> Outcome {
        let held = self
            .host()
            .run_until(timeout, |core| pred(&core.observe()))
            .map_err(|e| e.to_string())?;
        if held {
            Ok(())
        } else {
            let trace = self
                .host()
                .trace
                .iter()
                .rev()
                .take(25)
                .cloned()
                .collect::<Vec<_>>();
            Err(format!(
                "timed out waiting for {what}; last frames: {trace:#?}"
            ))
        }
    }

    /// Steps the host for a while, for "never happens" checks.
    pub fn idle(&mut self, ms: u64) -> Outcome {
        self.host()
            .run_until(Duration::from_millis(ms), |_| false)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// A human original on Telegram.
    pub fn say(&mut self, conv: &str, text: &str) -> Result<OriginalId, String> {
        self.say_as(
            conv,
            text,
            Surface::Telegram,
            InputKind::Text,
            Audience::Everyone,
        )
    }

    /// A human original with a chosen surface, kind and audience.
    pub fn say_as(
        &mut self,
        conv: &str,
        text: &str,
        surface: Surface,
        kind: InputKind,
        audience: Audience,
    ) -> Result<OriginalId, String> {
        self.seq += 1;
        let seq = self.seq;
        let received = self
            .core()
            .receive(
                Timestamp::now(),
                daimon_core::engine::Incoming {
                    conversation: ConversationId::new(conv),
                    author: Author::Human {
                        id: HumanId::new(HUMAN),
                    },
                    surface,
                    kind,
                    text: text.into(),
                    attachments: Vec::new(),
                    return_address: ReturnAddress {
                        surface,
                        conversation: format!("{conv}-on-{surface:?}"),
                        message: Some(format!("m{seq}")),
                    },
                    audience,
                    dedup: Some(format!("u{seq}")),
                    envelope: None,
                    wake: daimon_core::model::WakeClass::Evidence,
                },
            )
            .map_err(|e| e.to_string())?;
        self.apply();
        Ok(received.original)
    }

    /// One original's view.
    ///
    /// # Panics
    /// When the original does not exist (a case bug).
    pub fn original(&mut self, id: &OriginalId) -> OriginalView {
        self.obs()
            .originals
            .into_iter()
            .find(|o| &o.id == id)
            .expect("original exists")
    }

    /// Waits until an original has an outcome.
    pub fn wait_outcome(&mut self, id: &OriginalId, outcome: &str) -> Outcome {
        let id2 = id.clone();
        let res = self.wait(&format!("{id} {outcome}"), Duration::from_secs(10), |o| {
            o.originals
                .iter()
                .any(|x| x.id == id2 && x.outcome == outcome)
        });
        if let Err(e) = res {
            let o = self.original(id);
            return Err(format!("{e} (now {} {:?})", o.outcome, o.attempts));
        }
        Ok(())
    }

    /// Publishes every pending surface delivery (a fake surface that
    /// acknowledges everything).
    pub fn publish_all(&mut self) -> Outcome {
        for surface in [Surface::Telegram, Surface::Web, Surface::Matrix] {
            for d in self.core().pending_deliveries(surface) {
                let now = Timestamp::now();
                self.core()
                    .delivery_sending(now, &d.id)
                    .map_err(|e| e.to_string())?;
                self.core()
                    .delivery_published(now, &d.id, Some(format!("msg-{}", d.id)))
                    .map_err(|e| e.to_string())?;
            }
        }
        self.apply();
        Ok(())
    }

    /// Number of submit or steer attempts that reached the harness
    /// (exposed) for an original.
    pub fn exposures(&mut self, id: &OriginalId) -> usize {
        self.original(id)
            .attempts
            .iter()
            .filter(|a| {
                a.evidence
                    .iter()
                    .any(|e| e.kind == daimon_core::model::EvidenceKind::Exposed)
            })
            .count()
    }
}

impl Drop for Ctx {
    fn drop(&mut self) {
        if let Some(mut host) = self.host.take() {
            host.shutdown();
        }
    }
}

/// The result of one case under one profile.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CaseResult {
    /// Case name.
    pub case: String,
    /// Profile.
    pub profile: String,
    /// Passed, failed or skipped (capability not declared).
    pub status: String,
    /// Failure detail.
    pub detail: Option<String>,
    /// Duration in milliseconds.
    pub ms: u128,
}

/// Reads the descriptor an adapter declares for a profile.
pub fn descriptor(
    adapter: &AdapterSpec,
    profile: &str,
) -> Result<daimon_core::contract::Descriptor, String> {
    use std::io::{BufRead, BufReader};
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut child = Command::new(&adapter.program)
        .arg("--profile")
        .arg(profile)
        .arg("--state-dir")
        .arg(dir.path())
        .args(&adapter.args)
        .env_clear()
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start adapter: {e}"))?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let mut line = String::new();
    BufReader::new(stdout)
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    let _ = child.kill();
    let _ = child.wait();
    match serde_json::from_str(&line)
        .map_err(|e| format!("first frame is not a descriptor: {e}"))?
    {
        daimon_core::contract::AdapterEvent::Descriptor { descriptor } => Ok(descriptor),
        other => Err(format!("first frame is not a descriptor: {other:?}")),
    }
}

/// Runs every case under one profile, in parallel. Cases whose needs the
/// profile does not declare are reported as skipped.
pub fn run_profile(
    adapter: &AdapterSpec,
    profile: &str,
    filter: Option<&str>,
) -> Result<Vec<CaseResult>, String> {
    let d = descriptor(adapter, profile)?;
    if !d
        .contract
        .compatible_with(daimon_core::contract::CONTRACT_VERSION)
    {
        return Err(format!("contract {:?} is incompatible", d.contract));
    }
    let caps = d.capabilities;
    let cases: Vec<Case> = all_cases()
        .into_iter()
        .filter(|c| filter.is_none_or(|f| c.name.contains(f)))
        .collect();
    let mut results = Vec::new();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut running = 0usize;
    let mut queue = cases.into_iter();
    let parallel = 6;
    loop {
        while running < parallel {
            let Some(case) = queue.next() else { break };
            if !(case.needs)(&caps) {
                results.push(CaseResult {
                    case: case.name.into(),
                    profile: profile.into(),
                    status: "skipped".into(),
                    detail: None,
                    ms: 0,
                });
                continue;
            }
            let tx = tx.clone();
            let adapter = adapter.clone();
            let profile = profile.to_string();
            let caps = caps.clone();
            running += 1;
            std::thread::spawn(move || {
                let start = std::time::Instant::now();
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    (case.run)(&adapter, &profile, &caps)
                }))
                .unwrap_or_else(|_| Err("panicked".into()));
                let _ = tx.send(CaseResult {
                    case: case.name.into(),
                    profile,
                    status: if outcome.is_ok() { "passed" } else { "failed" }.into(),
                    detail: outcome.err(),
                    ms: start.elapsed().as_millis(),
                });
            });
        }
        if running == 0 {
            break;
        }
        if let Ok(r) = rx.recv() {
            results.push(r);
            running -= 1;
        }
    }
    results.sort_by(|a, b| a.case.cmp(&b.case));
    Ok(results)
}

/// Finds an executable of this build: in `CARGO_TARGET_DIR` when it is set, for the test itself may
/// have been built in another tree, or else next to the running one's build directory.
pub fn sibling_executable(name: &str) -> Option<PathBuf> {
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let finished = std::env::var_os("CARGO_TARGET_DIR")
        .map(|target| Path::new(&target).join(profile).join(name))
        .filter(|program| program.is_file());
    if finished.is_some() {
        return finished;
    }
    let exe = std::env::current_exe().ok()?;
    let mut dir: &Path = exe.parent()?;
    for _ in 0..3 {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
        dir = dir.parent()?;
    }
    None
}
