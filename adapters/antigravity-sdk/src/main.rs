//! # Antigravity over its SDK runtime (#1789)
//!
//! An adapter of the Daimon core contract (core-spec A.3) that drives
//! `localharness`, the runtime of the Antigravity SDK (`PyPI`
//! `google-antigravity`, pinned), instead of `agy acp`. Its model calls go
//! through a local bridge to Code Assist on the account's signed-in
//! subscription (`bridge`), with the OAuth token agy keeps in the account's
//! HOME (`token`). No API key, no Vertex.
//!
//! The kit runs this same executable as the native program (`--relay`): it
//! starts localharness, makes its handshake and relays its WebSocket as JSON
//! lines (`relay`). Over it the adapter has what ACP lacks: a message written
//! during a turn is a user input the running turn takes (steer); a halt
//! stops the turn and its commands (interrupt); a session resumes by its id;
//! the STOP hook asks the core before each continuation of a goal (native
//! goal, like Claude's Stop hook), and the `PRE_TOOL` hook holds the first tool
//! of a person's turn until the model has said what it understood.
//!
//! Modes: the adapter (`--profile sdk ...`, see the kit), `--relay
//! LOCALHARNESS ...`, `--relay-version PROGRAM [ARGS...]` and
//! `--check-bridge HOME [--oauth-client FILE] [--model M]` (the health of
//! the account's route, with no model call).

#![forbid(unsafe_code)]

mod bridge;
mod config;
mod proto;
mod relay;
mod session;
mod token;
mod ua;

use std::sync::Arc;

use daimon_adapter_kit::commands::WorkScope;
use daimon_adapter_kit::{Backend, Kit, Native, OpenReq, Picture, Runs};
use daimon_core::contract::{
    BackgroundSupport, Capabilities, CompactionSupport, InterruptSupport, NativeGoal,
};
use daimon_core::ids::AttemptId;
use daimon_core::model::RefusalReason;
use serde_json::{Value, json};

/// Capabilities per profile.
pub fn capabilities(profile: &str) -> Option<Capabilities> {
    (profile == "sdk").then(|| Capabilities {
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
        attachments: vec!["image/png".into(), "image/jpeg".into(), "image/webp".into()],
        halt: true,
        background: Some(BackgroundSupport { wakes: true }),
        compaction: Some(CompactionSupport { at_once: false }),
        ..Capabilities::default()
    })
}

#[derive(Default)]
struct AgySdk(session::Session);

impl Backend for AgySdk {
    fn harness(&self) -> &'static str {
        "antigravity"
    }
    fn capabilities(&self, profile: &str) -> Option<Capabilities> {
        capabilities(profile)
    }
    /// localharness runs each command by the `bash` of its `PATH`.
    fn through(
        &self,
        scope: &WorkScope,
        args: &daimon_adapter_kit::Args,
    ) -> Option<(String, String)> {
        let path = args.env.iter().rev().find(|(k, _)| k == "PATH");
        let path = path.map_or("/usr/local/bin:/usr/bin:/bin", |(_, v)| v.as_str());
        let bash = format!("{}:", scope.bash.display());
        let path = path.strip_prefix(&bash).unwrap_or(path);
        Some(("PATH".into(), format!("{bash}{path}")))
    }
    /// localharness starts only the servers of its configuration: it reads
    /// no `mcp_config.json` of the account or the workspace (checked with
    /// 0.1.24).
    fn takes_mcp_servers(&self, _profile: &str) -> bool {
        true
    }
    /// The owner's plugin directories give their skills (`skills_paths`).
    fn takes_plugins(&self, _profile: &str) -> bool {
        true
    }
    fn new_native_id(&mut self) -> Option<String> {
        Some(session::new_id())
    }
    fn open(&mut self, kit: &mut Kit, req: &OpenReq) -> Result<String, String> {
        self.0.open(kit, req)
    }
    fn revive(&mut self, kit: &mut Kit) -> Result<(), String> {
        self.0.revive(kit)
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
    fn submit(&mut self, _kit: &mut Kit, text: &str) -> Result<(), String> {
        self.0.submit(text)
    }
    fn steer(&mut self, _kit: &mut Kit, attempt: &AttemptId, text: &str) -> Result<(), String> {
        self.0.steer(attempt, text)
    }
    fn result_follows_stop(&self) -> bool {
        true
    }
    fn interrupt(&mut self, _kit: &mut Kit) {
        self.0.interrupt();
    }
    fn runs(&mut self, _kit: &mut Kit) -> Runs {
        self.0.runs()
    }
    fn bridged(&self, _kit: &Kit) -> bool {
        true // The relay.
    }
    fn translate(&mut self, kit: &mut Kit, generation: u64, value: Value) -> Vec<Native> {
        self.0.translate(kit, generation, &value)
    }
    /// What ended with a process that the adapter replaced, and what the
    /// model cancelled where localharness never says that it is idle.
    fn tick(&mut self, kit: &mut Kit) -> Vec<Native> {
        self.0.tell_work(kit);
        let mut out = self.0.lost();
        out.extend(self.0.cancelled(kit));
        out
    }
    fn exited(&mut self, _kit: &mut Kit, generation: u64) -> Vec<Native> {
        self.0.exited(generation)
    }
    fn answer_stop(&mut self, _kit: &mut Kit, token: &str, prompt: Option<&str>) {
        self.0.answer_stop(token, prompt);
    }
    fn answer_tool(&mut self, _kit: &mut Kit, token: &str, refuse: Option<&str>) {
        self.0.answer_tool(token, refuse);
    }
    fn relocate(&mut self, kit: &mut Kit, workspace: &str) -> Result<(), String> {
        self.0.relocate(kit, workspace)
    }
    fn shutdown(&mut self, _kit: &mut Kit) {
        self.0.shutdown();
    }
    fn kill(&mut self, _kit: &mut Kit) {
        self.0.kill();
    }
}

/// `--check-bridge HOME [--oauth-client FILE] [--model M] [--agy PATH]
/// [--user-agent UA] [--upstream URL] [--token-url URL]`: whether the
/// account's token can be had (refreshed if due), its project and the
/// model's quota, asked with the `User-Agent` the relay would send. No model
/// is called.
fn check_bridge(argv: &[String]) -> i32 {
    let mut it = argv.iter();
    let Some(home) = it.next() else {
        eprintln!("--check-bridge needs the account's HOME");
        return 2;
    };
    let (mut client, mut model) = (None, config::DEFAULT_MODEL.to_string());
    let (mut agy, mut user_agent) = (None::<std::path::PathBuf>, None::<String>);
    let (mut upstream, mut token_url) = (
        bridge::CODE_ASSIST.to_string(),
        token::GOOGLE_TOKEN_URL.to_string(),
    );
    while let Some(flag) = it.next() {
        let Some(v) = it.next() else {
            eprintln!("{flag} needs a value");
            return 2;
        };
        match flag.as_str() {
            "--oauth-client" => client = Some(std::path::PathBuf::from(v)),
            "--model" => model.clone_from(v),
            "--agy" => agy = Some(v.into()),
            "--user-agent" => user_agent = Some(v.clone()),
            "--upstream" => upstream.clone_from(v),
            "--token-url" => token_url.clone_from(v),
            _ => {
                eprintln!("unknown argument {flag}");
                return 2;
            }
        }
    }
    let file = token::token_file(std::path::Path::new(home));
    let report = (|| -> Result<Value, String> {
        let client = client
            .as_deref()
            .map(token::OAuthClient::load)
            .transpose()?;
        let stored = token::read_stored(&file)?;
        let source = token::TokenSource::new(file.clone(), client, &token_url)?;
        let (_, origin) = source.access(None)?;
        let path = std::env::var("PATH").ok();
        let (ua, why_not) = ua::resolve(
            user_agent.as_deref(),
            agy.as_deref(),
            path.as_deref(),
            std::path::Path::new(home),
        );
        let b = bridge::Bridge::new(source, &upstream, None, &ua, Arc::new(|_| {}))?;
        let project = b.project()?;
        let models = b.models()?;
        let m = &models["models"][&model];
        Ok(json!({
            "ok": !m.is_null(),
            "token": { "origin": format!("{origin:?}").to_lowercase(),
                       "file_expiry_ms": stored.expiry, "refreshable": stored.refresh.is_some() },
            "project": project,
            "model": model,
            "user_agent": ua,
            "user_agent_error": why_not,
            "quota": m["quotaInfo"],
            "models": models["models"].as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()),
        }))
    })();
    match report {
        Ok(r) => {
            println!("{r}");
            i32::from(r["ok"] != true)
        }
        Err(e) => {
            println!("{}", json!({ "ok": false, "error": e }));
            1
        }
    }
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let code = match argv.first().map(String::as_str) {
        Some("--relay") => relay::main(&argv[1..]),
        Some("--relay-version") => relay::version(&argv[1..]),
        Some("--check-bridge") => check_bridge(&argv[1..]),
        _ => daimon_adapter_kit::main_with(AgySdk::default()),
    };
    std::process::exit(code);
}
