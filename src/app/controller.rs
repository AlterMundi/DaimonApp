//! Scoped live-turn fallback for native threads with persisted older tool sets.
//! Uses the same controller handlers; neither owner commands nor fake human input.
use super::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone)]
pub(super) struct Lease {
    key: SessionKey,
    human: i64,
    local_turn: i64,
    physical: Arc<StdMutex<Option<String>>>,
    closed: CancellationToken,
}

/// A live controller access for tests of the controller's admission.
#[cfg(test)]
pub(super) fn test_lease(shared: &AppShared, token: &str, key: SessionKey, human: i64) {
    lease(shared, token, key, human, 1, None);
}

/// The live access of one running turn; what closes it is returned.
#[cfg(test)]
pub(super) fn test_turn_lease(
    shared: &AppShared,
    token: &str,
    key: SessionKey,
    human: i64,
    local_turn: i64,
    physical: &str,
) -> CancellationToken {
    lease(shared, token, key, human, local_turn, Some(physical.into()))
}

#[cfg(test)]
fn lease(
    shared: &AppShared,
    token: &str,
    key: SessionKey,
    human: i64,
    local_turn: i64,
    physical: Option<String>,
) -> CancellationToken {
    let closed = CancellationToken::new();
    let lease = Lease {
        key,
        human,
        local_turn,
        physical: Arc::new(StdMutex::new(physical)),
        closed: closed.clone(),
    };
    let mut leases = shared
        .controller_leases
        .lock()
        .expect("controller leases poisoned");
    leases.insert(token.into(), lease);
    closed
}

pub(super) struct Guard {
    shared: Arc<AppShared>,
    token: String,
    file: PathBuf,
    closed: CancellationToken,
}

/// Observe the physical writer already owned by this enrolled collector. This
/// grants no lease, starts no input and exposes no controller access material.
pub(super) fn collecting_native_turn(
    shared: &AppShared,
    human: i64,
    key: SessionKey,
    local: i64,
) -> Option<String> {
    shared
        .controller_leases
        .lock()
        .expect("controller leases poisoned")
        .values()
        .find(|lease| {
            lease.human == human
                && lease.key == key
                && lease.local_turn == local
                && !lease.closed.is_cancelled()
        })
        .and_then(|lease| {
            lease
                .physical
                .lock()
                .expect("physical turn poisoned")
                .clone()
        })
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Access {
    pub schema: String,
    pub socket: PathBuf,
    pub token: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    token: String,
    operation: String,
    arguments: Value,
}

impl Guard {
    pub(super) fn prepare(
        shared: Arc<AppShared>,
        request: &mut TurnRequest,
        local_turn: i64,
        workspace: &TurnWorkspace,
        physical: Arc<StdMutex<Option<String>>>,
        cancel: &CancellationToken,
        selected: bool,
    ) -> Result<Option<Self>> {
        if !selected {
            return Ok(None);
        }
        let Some(config) = shared.config.session_control.as_ref() else {
            // Existing dynamic tools still work. Do not invent an available fallback.
            return Ok(None);
        };
        let token = format!("{}{}", Uuid::now_v7().simple(), Uuid::now_v7().simple());
        let file = workspace.root.join("controller-access.json");
        let access = Access {
            schema: "telecodex.turn-controller/v1".into(),
            socket: config.socket_path.clone(),
            token: token.clone(),
        };
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        use std::io::Write;
        let mut output = options.open(&file)?;
        output.write_all(&serde_json::to_vec(&access)?)?;
        let closed = cancel.child_token();
        shared
            .controller_leases
            .lock()
            .expect("controller leases poisoned")
            .insert(
                token.clone(),
                Lease {
                    key: request.session_key,
                    human: request.from_user_id,
                    local_turn,
                    physical,
                    closed: closed.clone(),
                },
            );
        let guard = Self {
            shared,
            token,
            file,
            closed,
        };
        let executable = std::env::current_exe()?;
        request.runtime_instructions.get_or_insert_with(String::new).push_str(&format!(
            "\n\nLive controller fallback when the dynamic tool is absent: {} --controller {} '{{\"operation\":\"capabilities\",\"arguments\":{{}}}}'. Use the same command with the selected operation/arguments JSON. Same handlers, scoped to this execution. Do not reveal/copy the private access file or token. Read actual outcomes; never poll helpers or replay uncertain operations.",
            shell_arg(&executable), shell_arg(&guard.file)
        ));
        Ok(Some(guard))
    }
}
fn shell_arg(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\"'\"'"))
}
impl Drop for Guard {
    fn drop(&mut self) {
        self.closed.cancel();
        self.shared
            .controller_leases
            .lock()
            .expect("controller leases poisoned")
            .remove(&self.token);
        let _ = fs::remove_file(&self.file);
    }
}

pub(super) async fn command(app: &App, human: i64, raw: &str) -> Result<Value> {
    if raw.len() > 20000 {
        bail!("Controller request too large");
    }
    let call: Call = serde_json::from_str(raw)?;
    let lease = app
        .shared
        .controller_leases
        .lock()
        .expect("controller leases poisoned")
        .get(&call.token)
        .cloned()
        .context("Live controller access expired")?;
    if human != lease.human || lease.closed.is_cancelled() {
        bail!("Live controller access closed");
    }
    // Core M4: a controller call belongs to the session of the owning engine,
    // and it mutates that session: it holds a direct admission for its whole
    // run (refused while a handover is in progress, Begun..Verified), so a
    // handover cannot reach rest under it. The guard releases it on every
    // exit, also an error or the timeout below.
    let route = app.shared.engine_flag.try_direct(lease.key)?;
    if route == crate::engine_flag::Route::Journaled {
        bail!("This conversation is served by the other engine or is being handed over");
    }
    let _direct = app.shared.engine_flag.confirm_on_drop(route);
    let execution = app
        .shared
        .store
        .controller_execution(lease.local_turn, lease.key, human)?;
    let native = execution
        .native_session
        .context("Controller execution has no native session")?;
    let physical = lease
        .physical
        .lock()
        .expect("physical turn poisoned")
        .clone()
        .context("Native turn has not started")?;
    let request = crate::execution::ToolInvocation {
        local_turn: lease.local_turn,
        harness: execution.harness,
        native_session: native,
        native_turn: physical,
        tool: "interaction_controller".into(),
        namespace: None,
        arguments: json!({"operation":call.operation,"arguments":call.arguments}),
    };
    // Same role checks, original input reservations and scoped mutations as dynamic tools.
    let response =
        super::dialogue::tool_call(app.clone(), lease.key, human, request, lease.closed.clone());
    tokio::time::timeout(Duration::from_secs(25), response)
        .await
        .context("Controller outcome unavailable; inspect retained state before recovery")?
        .context("Controller response closed")
        .map(crate::codex::encode_tool_reply)
}
