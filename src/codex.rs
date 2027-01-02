use crate::{
    config::{SearchMode, SessionModelProfile},
    limits::default_codex_home,
    models::SessionRecord,
};
use anyhow::{Context, Result, anyhow, bail};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, VecDeque},
    fs,
    path::{Path, PathBuf},
    pin::Pin,
    process::Stdio,
    sync::Arc,
    task::{Context as TaskContext, Poll},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Mutex,
    task::JoinHandle,
    time::Duration,
};
use tokio_tungstenite::{
    WebSocketStream, client_async_with_config,
    tungstenite::{
        Error as WsError, Message as WsMessage, error::CapacityError, protocol::WebSocketConfig,
    },
};

mod goals;
pub use goals::NativeGoal;

/// App Server rejected metadata resume for the exact selected thread before
/// accepting any input. Keep this distinct from later failures mentioning a rollout.
#[derive(Debug)]
pub(crate) struct MissingNativeRollout;

impl std::fmt::Display for MissingNativeRollout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the selected Codex native history is unavailable")
    }
}

impl std::error::Error for MissingNativeRollout {}

#[derive(Clone)]
pub struct CodexRunner {
    binary: PathBuf,
    shared_app_server: bool,
    /// The Gateway is switched off: turns already running are only read.
    turns_refused: bool,
    session_profiles: Vec<SessionModelProfile>,
    standing_identity: Option<Arc<crate::identity_prompt::IdentityPromptConfig>>,
    home_publisher: Option<Arc<crate::home_publisher::HomePublisherSelection>>,
}

/// Only model routing is taken from the existing native profile. Bridge-owned
/// instructions, tools, approvals and sandbox remain authoritative.
struct NativeModelProfile {
    model: String,
    provider: String,
    effort: Option<String>,
    config: serde_json::Map<String, Value>,
}

/// The `(model, effort)` that a turn starts with: the conversation's own native
/// profile, else what its session has. Model families (and older lineage pins)
/// resolve to the registry's current model.
fn turn_model(
    model: Option<&str>,
    effort: Option<String>,
    profile: Option<&NativeModelProfile>,
) -> Result<(Option<String>, Option<String>)> {
    let model = crate::model_registry::resolve_opt(model)?;
    Ok(match profile {
        Some(profile) => (Some(profile.model.clone()), profile.effort.clone()),
        None => (model, effort),
    })
}

impl NativeModelProfile {
    fn load(home: &Path, selected: &SessionModelProfile) -> Result<Self> {
        selected.validate()?;
        let path = home.join(format!("{}.config.toml", selected.profile));
        let raw = fs::read_to_string(path).context("Selected native model profile unavailable")?;
        let parsed: toml::Value = toml::from_str(&raw)
            .map_err(|_| anyhow!("Selected native model profile could not be parsed"))?;
        let model = parsed
            .get("model")
            .and_then(toml::Value::as_str)
            .filter(|s| !s.is_empty())
            .context("Native model profile requires a model")?;
        // A profile may name a model family; the registry resolves it here.
        let model = crate::model_registry::resolve(model)?;
        let provider = parsed
            .get("model_provider")
            .and_then(toml::Value::as_str)
            .filter(|s| !s.is_empty())
            .context("Native model profile requires a provider")?
            .to_owned();
        let effort = selected.reasoning_effort.clone().or_else(|| {
            parsed
                .get("model_reasoning_effort")
                .and_then(toml::Value::as_str)
                .map(str::to_owned)
        });
        let mut config = serde_json::Map::new();
        for key in ["model_providers", "model_catalog_json"] {
            if let Some(value) = parsed.get(key) {
                let mut value = serde_json::to_value(value)?;
                if key == "model_catalog_json" {
                    let catalog = Path::new(
                        value
                            .as_str()
                            .context("Native model catalog must be a path")?,
                    );
                    if catalog.is_relative() {
                        value = json!(home.join(catalog));
                    }
                }
                config.insert(key.into(), value);
            }
        }
        // Subagent defaults travel with the scoped profile (for example a
        // cheaper model for an expensive topic's spawned agents). Other
        // [agents] settings stay with the Bridge.
        if let Some(agents) = parsed.get("agents").and_then(toml::Value::as_table) {
            let mut selected = serde_json::Map::new();
            for key in [
                "default_subagent_model",
                "default_subagent_reasoning_effort",
            ] {
                if let Some(value) = agents.get(key) {
                    let value = value
                        .as_str()
                        .filter(|value| !value.is_empty() && value.len() <= 160)
                        .with_context(|| {
                            format!("Native model profile agents.{key} must be a name")
                        })?;
                    let value = if key == "default_subagent_model" {
                        crate::model_registry::resolve(value)?
                    } else {
                        value.to_owned()
                    };
                    selected.insert(key.into(), json!(value));
                }
            }
            if !selected.is_empty() {
                config.insert("agents".into(), Value::Object(selected));
            }
        }
        config.insert("model_provider".into(), json!(provider));
        config.insert("model".into(), json!(model));
        if let Some(effort) = &effort {
            config.insert("model_reasoning_effort".into(), json!(effort));
        }
        Ok(Self {
            model,
            provider,
            effort,
            config,
        })
    }

    fn apply(&self, params: &mut Value) {
        params["model"] = json!(self.model);
        params["modelProvider"] = json!(self.provider);
        params["config"]
            .as_object_mut()
            .expect("native thread configuration object")
            .extend(self.config.clone());
    }

    fn verify(&self, response: &Value) -> Result<()> {
        if response["model"].as_str() != Some(&self.model)
            || response["modelProvider"].as_str() != Some(&self.provider)
            || self
                .effort
                .as_deref()
                .is_some_and(|e| response["reasoningEffort"].as_str() != Some(e))
        {
            bail!(
                "Native thread has not adopted the selected model profile; no input was submitted. An active or subscribed thread may retain its current settings."
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct CommandSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub current_dir: Option<PathBuf>,
}
struct AppServerProcess {
    bounded_idle_turn: bool,
    child: Child,
    transport: AppServerTransport,
    stderr_buffer: Arc<Mutex<String>>,
    stderr_task: JoinHandle<()>,
    next_id: u64,
    buffered: VecDeque<RpcMessage>,
}

struct ProxyIo {
    stdin: ChildStdin,
    stdout: ChildStdout,
}

impl AsyncRead for ProxyIo {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().stdout).poll_read(cx, buf)
    }
}

impl AsyncWrite for ProxyIo {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.get_mut().stdin).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().stdin).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().stdin).poll_shutdown(cx)
    }
}

enum AppServerTransport {
    Stdio {
        stdin: ChildStdin,
        stdout_lines: tokio::io::Lines<BufReader<ChildStdout>>,
    },
    Shared(Box<WebSocketStream<ProxyIo>>),
}
enum RpcMessage {
    Response {
        id: u64,
        result: Option<Value>,
        error: Option<RpcError>,
    },
    /// A notification or a question of the server: nobody here acts on it.
    Other,
}
#[derive(Debug, Clone, Deserialize)]
struct RpcError {
    #[serde(default)]
    code: Option<i64>,
    message: String,
    #[serde(default)]
    data: Option<Value>,
}
impl RpcError {
    /// App Server is still closing this thread (for example after an idle
    /// unload) and asks for a new resume once the close completes.
    fn is_thread_closing_for(&self, thread: &str) -> bool {
        self.code == Some(-32600)
            && self
                .message
                .strip_prefix("thread ")
                .and_then(|rest| rest.strip_prefix(thread))
                .is_some_and(|rest| rest.starts_with(" is closing"))
    }
    fn is_missing_rollout_for(&self, thread: &str) -> bool {
        self.code == Some(-32600)
            && self.message.strip_prefix("no rollout found for thread id ") == Some(thread)
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&format_rpc_error(self))
    }
}
impl std::error::Error for RpcError {}

impl CodexRunner {
    pub async fn live_native_turn(&self, thread: &str) -> Result<Option<String>> {
        tokio::time::timeout(Duration::from_secs(8),async {
            let mut process=AppServerProcess::spawn(&self.binary,self.shared_app_server).await?;process.initialize().await?;
            // An idle thread can have more historical turns than the bounded
            // search below. Absence from that window is not an idle receipt;
            // use the owner's current status instead of scanning its archive.
            let id=process.send_request("thread/read",json!({"threadId":thread,"includeTurns":false})).await?;
            let state=process.await_response(id).await?;
            if state["thread"]["id"]!=thread {bail!("Native activity binding mismatch");}
            if state["thread"]["status"]["type"]=="idle" {
                process.shutdown().await?;return Ok(None);
            }
            let mut cursor=None::<String>;let mut seen=std::collections::HashSet::new();
            for _ in 0..6 {
                let id=process.send_request("thread/turns/list",json!({"threadId":thread,"limit":20,"sortDirection":"desc","itemsView":"notLoaded","cursor":cursor})).await?;
                let page=process.await_response(id).await?;
                for turn in page["data"].as_array().context("Native turn page malformed")? {
                    if turn["status"]=="inProgress" {let active=turn["id"].as_str().context("Native physical turn missing")?.to_string();process.shutdown().await?;return Ok(Some(active));}
                }
                cursor=page["nextCursor"].as_str().map(str::to_string);
                if let Some(c)=&cursor {if !seen.insert(c.clone()){bail!("Native turn pagination repeated");}} else {process.shutdown().await?;return Ok(None);}
            }
            bail!("Native active turn selection incomplete")
        }).await.context("Native physical turn selection unavailable")?
    }

    pub fn new(binary: PathBuf) -> Self {
        Self {
            binary,
            shared_app_server: false,
            turns_refused: false,
            session_profiles: vec![],
            standing_identity: None,
            home_publisher: None,
        }
    }
    /// Starts no turn: only observes, collects and interrupts.
    pub fn with_turns_refused(mut self, refused: bool) -> Self {
        self.turns_refused = refused;
        self
    }
    /// Owner-selected per-topic Home publisher registration.
    pub fn with_home_publisher(
        mut self,
        selection: Option<crate::home_publisher::HomePublisherSelection>,
    ) -> Self {
        self.home_publisher = selection.map(Arc::new);
        self
    }
    /// Thread config that registers the publisher while this topic holds a
    /// current grant. Every load of the topic's thread uses the same set.
    fn home_publisher_config(
        &self,
        session: &SessionRecord,
    ) -> Option<serde_json::Map<String, Value>> {
        self.home_publisher.as_deref().and_then(|selection| {
            selection.codex_overrides(
                session.key,
                Path::new(&std::env::var_os("HOME")?),
                chrono::Utc::now().timestamp(),
            )
        })
    }
    pub fn with_shared_app_server(mut self, shared: bool) -> Self {
        self.shared_app_server = shared;
        self
    }
    /// Owner-selected standing identity for native Codex topics.
    pub(crate) fn with_standing_identity(
        mut self,
        identity: Option<crate::identity_prompt::IdentityPromptConfig>,
    ) -> Self {
        self.standing_identity = identity.map(Arc::new);
        self
    }

    /// Place the selected standing identity for this session. Identity first
    /// returns base instructions (identity, then the reviewed Codex appendix
    /// for the model) that replace Codex's own. Otherwise, or when no
    /// appendix matches the model, the identity opens the developer
    /// instructions.
    fn place_standing_identity(&self, session: &mut SessionRecord) -> Result<Option<String>> {
        let Some(config) = &self.standing_identity else {
            return Ok(None);
        };
        let Some(identity) = config.for_codex(session.id)? else {
            return Ok(None);
        };
        if identity.identity_first
            && let Some(base) = crate::identity_prompt::codex_base_instructions(
                &identity.text,
                session.model.as_deref(),
            )
        {
            return Ok(Some(base));
        }
        session.session_prompt =
            merge_instruction_sections(Some(&identity.text), session.session_prompt.as_deref());
        Ok(None)
    }

    pub fn with_session_profiles(mut self, profiles: Vec<SessionModelProfile>) -> Self {
        self.session_profiles = profiles;
        self
    }
    fn session_profile(&self, key: crate::models::SessionKey) -> Option<&SessionModelProfile> {
        self.session_profiles
            .iter()
            .find(|profile| profile.key() == key)
    }

    /// Initialize a configured fresh conversation with metadata only. The
    /// durable owner claim runs after transport setup, immediately before the
    /// single thread/start. No turn/start, prompt or inference is submitted.
    pub async fn initialize_voice_context<F>(
        &self,
        session: &SessionRecord,
        claim: F,
    ) -> Result<String>
    where
        F: FnOnce() -> Result<()>,
    {
        let fresh = (session.codex_thread_id.as_deref()).is_none_or(crate::store::no_thread);
        anyhow::ensure!(
            self.shared_app_server && fresh && !session.busy,
            "Select a fresh idle shared native entry"
        );
        let profile = self
            .session_profile(session.key)
            .map(|p| NativeModelProfile::load(&default_codex_home(), p))
            .transpose()?;
        let mut selected = session.clone();
        selected.codex_thread_id = None;
        (selected.model, selected.reasoning_effort) = turn_model(
            session.model.as_deref(),
            session.reasoning_effort.clone(),
            profile.as_ref(),
        )?;
        let base = self.place_standing_identity(&mut selected)?;
        let publisher = self.home_publisher_config(session);
        let mut process = AppServerProcess::spawn(&self.binary, true).await?;
        let outcome = async {
            process.initialize().await?;
            claim()?;
            let (native, _) = tokio::time::timeout(
                Duration::from_secs(15),
                process.start_or_resume_thread(
                    &selected,
                    false,
                    &[],
                    profile.as_ref(),
                    base.as_deref(),
                    publisher.as_ref(),
                ),
            )
            .await
            .context("Native voice initialization response is unconfirmed")??;
            Ok(native)
        }
        .await;
        process.shutdown().await?;
        outcome
    }
}

fn build_app_server_command(binary: &Path) -> CommandSpec {
    CommandSpec {
        program: binary.to_path_buf(),
        args: vec!["app-server".to_string()],
        current_dir: None,
    }
}

/// Waits before resuming a thread App Server reported as closing (about 16 s
/// in total). Each attempt is metadata only; no input has been written.
const THREAD_CLOSING_RESUME_DELAYS_MS: [u64; 6] = [250, 500, 1000, 2000, 4000, 8000];

fn build_thread_request(session: &SessionRecord) -> (&'static str, Value) {
    // Runtime context changes every turn. A warm thread/resume can ignore overrides.
    // Keep only the durable session preference here; send runtime context with turn/start.
    let developer_instructions = session.session_prompt.as_deref();
    let mut params = json!({"threadId":session.codex_thread_id,"model":session.model,"cwd":sanitize_arg_path(&session.cwd),"approvalPolicy":session.approval_policy,"sandbox":session.sandbox_mode,"config":build_config_overrides(session.search_mode),"serviceName":"telecodex","developerInstructions":developer_instructions});
    if session.codex_thread_id.is_some() {
        // The bridge needs metadata and live events, not a copy of persisted turns.
        params["excludeTurns"] = Value::Bool(true);
        ("thread/resume", params)
    } else {
        ("thread/start", params)
    }
}

fn build_config_overrides(search_mode: SearchMode) -> Value {
    json!({"web_search":search_mode.as_codex_value()})
}

fn merge_instruction_sections(
    session_prompt: Option<&str>,
    runtime_instructions: Option<&str>,
) -> Option<String> {
    let sections = [session_prompt, runtime_instructions]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|section| !section.is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
    if sections.is_empty() {
        None
    } else {
        Some(sections.join("\n\n"))
    }
}
// Resume responses may contain a long thread history in one frame. Keep the
// existing 64 MiB message bound, and permit one frame up to that same bound.
fn native_proxy_websocket_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(64 * 1024 * 1024))
        .max_frame_size(Some(64 * 1024 * 1024))
}

impl AppServerProcess {
    async fn spawn(binary: &Path, shared: bool) -> Result<Self> {
        let mut spec = build_app_server_command(binary);
        if shared {
            spec.args.push("proxy".to_string());
        }
        let mut command = spawnable_command(&spec);
        command.kill_on_drop(true);
        let mut child = command.spawn().with_context(|| {
            format!(
                "failed to spawn codex app-server: {} {}",
                spec.program.display(),
                spec.args.join(" ")
            )
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("codex app-server stdin pipe unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("codex app-server stdout pipe unavailable"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| anyhow!("codex app-server stderr pipe unavailable"))?;
        let stderr_buffer = Arc::new(Mutex::new(String::new()));
        let stderr_buffer_task = stderr_buffer.clone();
        let stderr_task = tokio::spawn(async move {
            let mut stderr_lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = stderr_lines.next_line().await {
                let mut buffer = stderr_buffer_task.lock().await;
                if !buffer.is_empty() {
                    buffer.push('\n');
                }
                buffer.push_str(&line);
                tracing::warn!("codex stderr: {line}");
            }
        });
        let transport = if shared {
            let handshake = tokio::time::timeout(
                Duration::from_secs(10),
                client_async_with_config(
                    "ws://localhost/",
                    ProxyIo { stdin, stdout },
                    Some(native_proxy_websocket_config()),
                ),
            )
            .await;
            match handshake {
                Ok(Ok((socket, _response))) => AppServerTransport::Shared(Box::new(socket)),
                outcome => {
                    terminate_child(&mut child).await;
                    stderr_task.abort();
                    match outcome {
                        Err(_) => bail!("native Codex proxy WebSocket handshake timed out"),
                        Ok(Err(_)) => bail!("native Codex proxy WebSocket handshake failed"),
                        Ok(Ok(_)) => unreachable!(),
                    }
                }
            }
        } else {
            AppServerTransport::Stdio {
                stdin,
                stdout_lines: BufReader::new(stdout).lines(),
            }
        };
        Ok(Self {
            bounded_idle_turn: false,
            child,
            transport,
            stderr_buffer,
            stderr_task,
            next_id: 1,
            buffered: VecDeque::new(),
        })
    }
    async fn initialize(&mut self) -> Result<()> {
        let request_id=self.send_request("initialize",json!({"clientInfo":{"name":"telecodex","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}})).await?;
        let response =
            tokio::time::timeout(Duration::from_secs(15), self.await_response(request_id))
                .await
                .context("Codex App Server initialize timed out")??;
        self.bounded_idle_turn = response["boundedIdleTurn"] == true;
        self.send_notification("initialized").await?;
        Ok(())
    }
    async fn start_or_resume_thread(
        &mut self,
        session: &SessionRecord,
        bounded: bool,
        dynamic_tools: &[Value],
        profile: Option<&NativeModelProfile>,
        base_instructions: Option<&str>,
        extra_config: Option<&serde_json::Map<String, Value>>,
    ) -> Result<(String, Option<String>)> {
        let (method, mut params) = build_thread_request(session);
        // Callers resolve at turn start; never send a family name to Codex.
        if let Some(model) = params["model"].as_str() {
            params["model"] = json!(crate::model_registry::resolve(model)?);
        }
        if let Some(profile) = profile {
            profile.apply(&mut params);
        }
        // Owner-granted per-topic tools. A thread already loaded by a shared
        // App Server keeps its MCP set until it is next loaded.
        for (key, value) in extra_config.into_iter().flatten() {
            params["config"][key] = value.clone();
        }
        // Identity first: the standing identity and the reviewed operational
        // appendix replace Codex's base instructions on start and resume.
        if let Some(base) = base_instructions {
            params["baseInstructions"] = json!(base);
        }
        // Tools are declared only for a new thread. Native rollout metadata
        // restores them on resume; existing bindings are never replaced here.
        if method == "thread/start" && !dynamic_tools.is_empty() {
            params["dynamicTools"] = json!(dynamic_tools);
        }
        if bounded {
            params["config"]["features.goals"] = json!(false);
            params["config"]["features.multi_agent"] = json!(false);
        }
        // A resume sent while App Server is still closing the thread is
        // refused before any input exists: wait for the close and resume
        // again. Only metadata is repeated; turn/start follows once.
        let mut closing_waits = THREAD_CLOSING_RESUME_DELAYS_MS.iter();
        let response = loop {
            let request_id = self.send_request(method, params.clone()).await?;
            match self.await_response(request_id).await {
                Err(error)
                    if method == "thread/resume"
                        && session.codex_thread_id.as_deref().is_some_and(|thread| {
                            error
                                .downcast_ref::<RpcError>()
                                .is_some_and(|rpc| rpc.is_thread_closing_for(thread))
                        }) =>
                {
                    let Some(delay) = closing_waits.next() else {
                        return Err(error);
                    };
                    tracing::debug!(
                        delay_ms = delay,
                        "Codex thread is closing; resuming after it closes"
                    );
                    tokio::time::sleep(Duration::from_millis(*delay)).await;
                }
                result => {
                    break result.map_err(|error| {
                        if let Some(thread) = &session.codex_thread_id
                            && error
                                .downcast_ref::<RpcError>()
                                .is_some_and(|rpc| rpc.is_missing_rollout_for(thread))
                        {
                            return error.context(MissingNativeRollout);
                        }
                        error
                    })?;
                }
            }
        };
        if let Some(profile) = profile {
            profile.verify(&response)?;
        }
        let thread_id = response
            .get("thread")
            .and_then(|thread| thread.get("id"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| anyhow!("app-server `{method}` response missing thread id"))?;
        if method == "thread/resume" {
            anyhow::ensure!(
                session.codex_thread_id.as_deref() == Some(thread_id.as_str()),
                "Native Codex returned a different session; the input was not submitted"
            );
        }
        let model = response
            .get("model")
            .and_then(Value::as_str)
            .map(str::to_string);
        Ok((thread_id, model))
    }
    async fn send_request(&mut self, method: &str, params: Value) -> Result<u64> {
        let id = self.next_id;
        self.next_id += 1;
        self.write_line(&json!({"method":method,"id":id,"params":params}))
            .await?;
        Ok(id)
    }
    async fn send_notification(&mut self, method: &str) -> Result<()> {
        self.write_line(&json!({"method":method})).await
    }
    async fn await_response(&mut self, expected_id: u64) -> Result<Value> {
        if let Some(index) = self
            .buffered
            .iter()
            .position(|m| matches!(m,RpcMessage::Response{id,..} if *id==expected_id))
        {
            if let Some(RpcMessage::Response { result, error, .. }) = self.buffered.remove(index) {
                if let Some(error) = error {
                    return Err(error.into());
                }
                return Ok(result.unwrap_or(Value::Null));
            }
        }
        loop {
            let message = self
                .read_message()
                .await?
                .context("codex app-server closed before metadata acknowledgment")?;
            if let RpcMessage::Response { id, result, error } = &message {
                if *id == expected_id {
                    if let Some(error) = error {
                        return Err(error.clone().into());
                    }
                    return Ok(result.clone().unwrap_or(Value::Null));
                }
            }
            if matches!(message, RpcMessage::Other) {
                continue;
            }
            // The answer of another request, kept for whoever awaits it.
            self.buffered.push_back(message);
            if self.buffered.len() > 256 {
                bail!("native metadata response queue exceeded its bound");
            }
        }
    }
    async fn read_message(&mut self) -> Result<Option<RpcMessage>> {
        let line = match &mut self.transport {
            AppServerTransport::Stdio { stdout_lines, .. } => {
                let Some(line) = stdout_lines
                    .next_line()
                    .await
                    .context("reading app-server stdout failed")?
                else {
                    return Ok(None);
                };
                line
            }
            AppServerTransport::Shared(socket) => loop {
                match socket.next().await {
                    Some(Ok(WsMessage::Text(text))) => break text.to_string(),
                    Some(Ok(WsMessage::Ping(_) | WsMessage::Pong(_))) => continue,
                    Some(Ok(WsMessage::Close(_))) | None => return Ok(None),
                    Some(Ok(_)) => bail!("native Codex proxy returned an unsupported frame"),
                    Some(Err(WsError::Capacity(CapacityError::MessageTooLong {
                        size,
                        max_size,
                    }))) => {
                        bail!(
                            "native Codex proxy WebSocket receive limit exceeded: {size} bytes > {max_size} bytes"
                        );
                    }
                    Some(Err(WsError::Io(error))) => {
                        bail!(
                            "native Codex proxy WebSocket read failed (I/O: {:?})",
                            error.kind()
                        );
                    }
                    Some(Err(_)) => bail!("native Codex proxy WebSocket read failed"),
                }
            },
        };
        parse_rpc_message(&line)
    }
    async fn write_line(&mut self, value: &Value) -> Result<()> {
        match &mut self.transport {
            AppServerTransport::Stdio { stdin, .. } => {
                let mut line = serde_json::to_vec(value)?;
                line.push(b'\n');
                stdin
                    .write_all(&line)
                    .await
                    .context("writing app-server request failed")?;
                stdin
                    .flush()
                    .await
                    .context("flushing app-server stdin failed")
            }
            AppServerTransport::Shared(socket) => socket
                .send(WsMessage::Text(serde_json::to_string(value)?.into()))
                .await
                .map_err(|_| anyhow!("native Codex proxy WebSocket write failed")),
        }
    }
    async fn shutdown(mut self) -> Result<String> {
        terminate_child(&mut self.child).await;
        if tokio::time::timeout(Duration::from_secs(2), &mut self.stderr_task)
            .await
            .is_err()
        {
            tracing::debug!("codex app-server stderr task did not exit promptly; aborting");
            self.stderr_task.abort();
        }
        Ok(self.stderr_buffer.lock().await.trim().to_string())
    }
}

/// Explicit owner-run native attachment qualification; never starts inference.
pub async fn probe_native(binary: &Path, cwd: &Path, create_threads: bool) -> Result<Value> {
    let mut process = AppServerProcess::spawn(binary, true).await?;
    let qualification = async {
        process.initialize().await?;
        let request_id = process.send_request("skills/list", json!({"cwds": [cwd], "forceReload": true})).await?;
        let skills = process.await_response(request_id).await?;
        let mut names = BTreeSet::new();
        let mut errors = 0;
        for surface in skills["data"].as_array().into_iter().flatten() {
            errors += surface["errors"].as_array().map_or(0, Vec::len);
            for skill in surface["skills"].as_array().into_iter().flatten() {
                if skill["enabled"].as_bool().unwrap_or(true) {
                    if let Some(name) = skill["name"].as_str() { names.insert(name.to_string()); }
                }
            }
        }
        let mut threads = Vec::new();
        if create_threads {
            for _ in 0..2 {
                let id = process.send_request("thread/start", json!({"cwd": cwd, "approvalPolicy": "never", "sandbox": "read-only", "serviceName": "telecodex-qualification", "ephemeral": false})).await?;
                let started = process.await_response(id).await?;
                let thread = started["thread"]["id"].as_str().context("native probe thread missing")?.to_string();
                threads.push(thread);
            }
            if threads[0] == threads[1] { bail!("native probe contexts were not distinct"); }
        }
        Ok(json!({"proxy": "existing native control socket, WebSocket framing", "skills_force_reload": true, "enabled_skills": names, "skill_errors": errors, "model_turns_started": 0, "created_probe_threads": threads, "thread_persistence_qualified": false, "note": "Empty contexts have no persisted rollout history; resume acceptance requires a first native turn"}))
    }.await;
    process.shutdown().await?;
    qualification
}

fn parse_rpc_message(line: &str) -> Result<Option<RpcMessage>> {
    let value: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(_) => {
            tracing::debug!("ignoring non-json app-server stdout line: {line}");
            return Ok(None);
        }
    };
    if value.get("method").and_then(Value::as_str).is_some() {
        return Ok(Some(RpcMessage::Other));
    }
    let id = value.get("id").and_then(Value::as_u64);
    let result = value.get("result").cloned();
    let error = value
        .get("error")
        .cloned()
        .map(serde_json::from_value)
        .transpose()?;
    Ok(id.map(|id| RpcMessage::Response { id, result, error }))
}
fn format_rpc_error(error: &RpcError) -> String {
    let mut parts = vec![error.message.clone()];
    if let Some(code) = error.code {
        parts.push(format!("code {code}"));
    }
    if let Some(data) = &error.data {
        parts.push(data.to_string());
    }
    parts.join(" | ")
}
fn spawnable_command(spec: &CommandSpec) -> Command {
    #[cfg(windows)]
    {
        let ext = spec
            .program
            .extension()
            .and_then(|value| value.to_str())
            .map(|value| value.to_ascii_lowercase());
        if matches!(ext.as_deref(), Some("cmd" | "bat")) {
            let mut command = Command::new("cmd.exe");
            command.arg("/C").arg(&spec.program).args(&spec.args);
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            if let Some(current_dir) = &spec.current_dir {
                command.current_dir(current_dir);
            }
            return command;
        }
    }
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(current_dir) = &spec.current_dir {
        command.current_dir(current_dir);
    }
    command
}
fn sanitize_arg_path(path: &Path) -> String {
    #[cfg(windows)]
    {
        let raw = path.as_os_str().to_string_lossy();
        if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{rest}");
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            return rest.to_string();
        }
    }
    path.display().to_string()
}
async fn terminate_child(child: &mut Child) {
    match child.try_wait() {
        Ok(Some(_)) => {}
        Ok(None) => {
            if let Err(error) = child.kill().await {
                tracing::warn!("failed to kill codex child: {error}");
            }
        }
        Err(error) => {
            tracing::warn!("failed to inspect codex child status: {error}");
        }
    }
    let _ = child.wait().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_rollout_requires_the_native_code_and_exact_thread() {
        for (code, message, missing) in [
            (
                Some(-32600),
                "no rollout found for thread id selected",
                true,
            ),
            (Some(-32600), "no rollout found for thread id other", false),
            (
                Some(-32600),
                "no rollout found for thread id selected-suffix",
                false,
            ),
            (
                Some(-32603),
                "no rollout found for thread id selected",
                false,
            ),
            (
                Some(-32600),
                "failed to load rollout for thread id selected",
                false,
            ),
        ] {
            let error = RpcError {
                code,
                message: message.into(),
                data: None,
            };
            assert_eq!(error.is_missing_rollout_for("selected"), missing, "{error}");
        }
    }

    #[cfg(unix)]
    fn proxy_fixture(root: &Path, port: u16) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = root.join("codex-proxy");
        fs::write(
            &path,
            format!(
                r#"#!/usr/bin/env python3
import os,socket,sys,threading
if sys.argv[1:] != ['app-server','proxy']: sys.exit(7)
s=socket.create_connection(('127.0.0.1',{port}), timeout=3)
# Only connecting is bounded: a large answer may take longer to read.
s.settimeout(None)
def upload():
    while True:
        data=os.read(0,8192)
        if not data: break
        s.sendall(data)
threading.Thread(target=upload,daemon=True).start()
while True:
    data=s.recv(8192)
    if not data: break
    os.write(1,data)
"#
            ),
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn native_proxy_handshake_and_rpc_use_real_websocket_frames() {
        let root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let binary = proxy_fixture(root.path(), listener.local_addr().unwrap().port());
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            let init: Value =
                serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(init["method"], "initialize");
            socket
                .send(WsMessage::Text(
                    json!({"id": init["id"], "result": {}}).to_string().into(),
                ))
                .await
                .unwrap();
            let notification: Value =
                serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(notification["method"], "initialized");
            let request: Value =
                serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(request["method"], "skills/list");
            assert_eq!(request["params"]["forceReload"], true);
            socket
                .send(WsMessage::Text(
                    json!({"id": request["id"], "result": {"data": []}})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();
        });
        let mut process = AppServerProcess::spawn(&binary, true).await.unwrap();
        process.initialize().await.unwrap();
        let id = process
            .send_request("skills/list", json!({"forceReload": true}))
            .await
            .unwrap();
        assert_eq!(
            process.await_response(id).await.unwrap(),
            json!({"data": []})
        );
        process.shutdown().await.unwrap();
        server.await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn native_proxy_receives_history_above_default_frame_limit() {
        let root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let binary = proxy_fixture(root.path(), listener.local_addr().unwrap().port());
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            let request: Value =
                serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(request["method"], "thread/read");
            socket
                .send(WsMessage::Text(
                    json!({
                        "id": request["id"],
                        "result": {"history": "x".repeat(17 * 1024 * 1024)}
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .unwrap();
        });
        let mut process = AppServerProcess::spawn(&binary, true).await.unwrap();
        let id = process
            .send_request(
                "thread/read",
                json!({"threadId":"fixture-thread","includeTurns":true}),
            )
            .await
            .unwrap();
        let result = tokio::time::timeout(Duration::from_secs(15), process.await_response(id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result["history"].as_str().unwrap().len(), 17 * 1024 * 1024);
        process.shutdown().await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn native_proxy_rejects_frame_above_bounded_receive_limit() {
        use tokio_tungstenite::tungstenite::protocol::Role;
        let (client, mut server) = tokio::io::duplex(1024);
        let mut socket = WebSocketStream::from_raw_socket(
            client,
            Role::Client,
            Some(native_proxy_websocket_config()),
        )
        .await;
        let size = 64 * 1024 * 1024 + 1;
        let mut header = vec![0x81, 127];
        header.extend_from_slice(&(size as u64).to_be_bytes());
        server.write_all(&header).await.unwrap();
        let error = tokio::time::timeout(Duration::from_secs(1), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(
            matches!(error, WsError::Capacity(CapacityError::MessageTooLong { size: actual, max_size }) if actual == size && max_size == 64 * 1024 * 1024)
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_native_proxy_handshake_is_bounded_and_does_not_fallback() {
        let root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let binary = proxy_fixture(root.path(), listener.local_addr().unwrap().port());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            stream.write_all(b"HTTP/1.1 400 Refused\r\nContent-Length: 21\r\nConnection: close\r\n\r\nSYNTHETIC_PRIVATE_KEY").await.unwrap();
            drop(stream);
            assert!(
                tokio::time::timeout(Duration::from_millis(200), listener.accept())
                    .await
                    .is_err()
            );
        });
        let error = tokio::time::timeout(
            Duration::from_secs(5),
            AppServerProcess::spawn(&binary, true),
        )
        .await
        .unwrap()
        .err()
        .unwrap();
        assert_eq!(
            error.to_string(),
            "native Codex proxy WebSocket handshake failed"
        );
        assert!(!format!("{error:?}").contains("SYNTHETIC_PRIVATE_KEY"));
        server.await.unwrap();
    }

    fn sample_workspace() -> PathBuf {
        std::env::temp_dir()
            .join("telecodex-tests")
            .join("workspace")
    }

    fn session_with_sandbox(mode: &str) -> SessionRecord {
        SessionRecord {
            id: 1,
            key: crate::models::SessionKey {
                chat_id: 1,
                thread_id: 2,
            },
            session_title: None,
            codex_thread_id: None,
            force_fresh_thread: false,
            cwd: sample_workspace(),
            model: Some("gpt-5.4".to_string()),
            reasoning_effort: None,
            session_prompt: None,
            sandbox_mode: mode.to_string(),
            approval_policy: "never".to_string(),
            search_mode: SearchMode::Disabled,
            busy: false,
        }
    }

    fn model_profile_selector() -> SessionModelProfile {
        SessionModelProfile {
            chat_id: 1,
            topic_id: 2,
            profile: "fixture".into(),
            reasoning_effort: Some("high".into()),
        }
    }

    #[test]
    fn native_model_profile_is_scoped_and_preserves_bridge_policy() {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("fixture.config.toml"),
            r#"
model = "fixture-model"
model_provider = "fixture-provider"
model_reasoning_effort = "xhigh"
model_catalog_json = "catalog.json"
approval_policy = "on-request"
sandbox_mode = "danger-full-access"
[model_providers.fixture-provider]
wire_api = "responses"
[model_providers.fixture-provider.auth]
file = "retained-key-reference"
[agents]
default_subagent_model = "fixture-small"
max_threads = 64
[tui]
model = "ignored-tui-field"
"#,
        )
        .unwrap();
        let selector = model_profile_selector();
        let profile = NativeModelProfile::load(root.path(), &selector).unwrap();
        let runner =
            CodexRunner::new(PathBuf::from("unused")).with_session_profiles(vec![selector]);
        let mut session = session_with_sandbox("workspace-write");
        session.codex_thread_id = Some("same-history".into());
        for key in [
            session.key,
            crate::models::SessionKey::new(1, Some(3)),
            crate::models::SessionKey::new(9, Some(2)),
        ] {
            let mut candidate = session.clone();
            candidate.key = key;
            let (_, mut params) = build_thread_request(&candidate);
            if runner.session_profile(key).is_some() {
                profile.apply(&mut params);
            }
            assert_eq!(params["threadId"], "same-history");
            assert_eq!(params["approvalPolicy"], "never");
            assert_eq!(params["sandbox"], "workspace-write");
            if key == session.key {
                assert_eq!(params["modelProvider"], "fixture-provider");
                assert_eq!(params["config"]["model_reasoning_effort"], "high");
                assert_eq!(
                    params["config"]["model_catalog_json"],
                    json!(root.path().join("catalog.json"))
                );
                assert!(params["config"].get("tui").is_none());
                assert_eq!(
                    params["config"]["agents"],
                    json!({"default_subagent_model":"fixture-small"})
                );
                assert!(params["config"].get("approval_policy").is_none());
                assert!(params["config"].get("sandbox_mode").is_none());
            } else {
                assert_eq!(params["model"], "gpt-5.4");
                assert!(params.get("modelProvider").is_none());
                assert!(params["config"].get("model_providers").is_none());
            }
        }
        assert_eq!(session.model.as_deref(), Some("gpt-5.4"));
        let mut invalid = model_profile_selector();
        invalid.profile = "../other".into();
        assert!(invalid.validate().is_err());
        profile.verify(&json!({"model":"fixture-model","modelProvider":"fixture-provider","reasoningEffort":"high"})).unwrap();
        assert!(profile.verify(&json!({"model":"fixture-model","modelProvider":"openai","reasoningEffort":"high"})).is_err());
    }

    #[test]
    fn native_model_profile_resolves_model_families_from_the_registry() {
        let root = tempfile::tempdir().unwrap();
        let write = |model: &str| {
            fs::write(
                root.path().join("fixture.config.toml"),
                format!(
                    "model = \"{model}\"\nmodel_provider = \"openai\"\n[agents]\ndefault_subagent_model = \"openai:terra\"\n"
                ),
            )
            .unwrap();
        };
        write("openai:astra");
        let profile = NativeModelProfile::load(root.path(), &model_profile_selector()).unwrap();
        let astra = crate::model_registry::resolve("openai:astra").unwrap();
        assert!(
            astra.starts_with("gpt-") && astra.ends_with("-astra"),
            "{astra}"
        );
        assert_eq!(profile.model, astra);
        assert_eq!(
            profile.config["agents"]["default_subagent_model"],
            json!(crate::model_registry::resolve("openai:terra").unwrap())
        );
        let mut params = json!({"model": "openai:sol", "config": {}});
        profile.apply(&mut params);
        assert_eq!(params["model"], json!(astra));
        write("openai:nova");
        let missing = NativeModelProfile::load(root.path(), &model_profile_selector())
            .err()
            .unwrap()
            .to_string();
        assert!(missing.contains("openai:nova"), "{missing}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn closing_thread_is_resumed_after_it_closes_before_any_input() {
        let root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let binary = proxy_fixture(root.path(), listener.local_addr().unwrap().port());
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            let mut methods = Vec::new();
            let mut closing = 2;
            while let Some(Ok(frame)) = socket.next().await {
                if !frame.is_text() {
                    continue;
                }
                let value: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                let method = value["method"].as_str().unwrap_or("").to_owned();
                methods.push(method.clone());
                let reply = match method.as_str() {
                    "initialize" => json!({"id":value["id"],"result":{}}),
                    "thread/resume" if closing > 0 => {
                        closing -= 1;
                        json!({"id":value["id"],"error":{"code":-32600,
                            "message":"thread same-history is closing; retry thread/resume after the thread is closed"}})
                    }
                    "thread/resume" => {
                        json!({"id":value["id"],"result":{"thread":{"id":"same-history"},"model":"gpt-5.4"}})
                    }
                    _ => continue,
                };
                socket
                    .send(WsMessage::Text(reply.to_string().into()))
                    .await
                    .unwrap();
            }
            methods
        });
        let mut session = session_with_sandbox("read-only");
        session.codex_thread_id = Some("same-history".into());
        let mut process = AppServerProcess::spawn(&binary, true).await.unwrap();
        process.initialize().await.unwrap();
        let (thread, _) = process
            .start_or_resume_thread(&session, false, &[], None, None, None)
            .await
            .unwrap();
        assert_eq!(thread, "same-history");
        process.shutdown().await.unwrap();
        let methods = server.await.unwrap();
        assert_eq!(
            methods
                .iter()
                .filter(|method| method.as_str() == "thread/resume")
                .count(),
            3
        );
        assert!(!methods.iter().any(|method| method.starts_with("turn/")));
        // Another thread's closing message is not this thread's.
        let other = RpcError {
            code: Some(-32600),
            message: "thread other is closing; retry thread/resume after the thread is closed"
                .into(),
            data: None,
        };
        assert!(!other.is_thread_closing_for("same-history"));
        assert!(other.is_thread_closing_for("other"));
    }

    #[test]
    fn standing_identity_replaces_codex_base_instructions_when_selected() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("standing.md");
        std::fs::write(&file, "Standing identity.\n").unwrap();
        let runner = |extra: &str| {
            let config: crate::identity_prompt::IdentityPromptConfig = toml::from_str(&format!(
                "being_ref = \"dm:being:v1:fixture\"\nfile = {:?}\ncodex_topics = [5]\n{extra}",
                file
            ))
            .unwrap();
            CodexRunner::new(PathBuf::from("unused")).with_standing_identity(Some(config))
        };
        let mut session = session_with_sandbox("read-only");
        session.id = 5;
        session.model = None;
        session.session_prompt = Some("Topic instructions.".into());

        let mut first = session.clone();
        let base = runner("")
            .place_standing_identity(&mut first)
            .unwrap()
            .unwrap();
        assert!(base.starts_with("Standing identity.\n\n"));
        assert_eq!(first.session_prompt, session.session_prompt);
        let (_, mut params) = build_thread_request(&first);
        params["baseInstructions"] = json!(base);
        assert_eq!(params["developerInstructions"], "Topic instructions.");

        for rollback in [
            "identity_first = false\n",
            "identity_first = true\nidentity_first_disabled_topics = [5]\n",
        ] {
            let mut appended = session.clone();
            assert!(
                runner(rollback)
                    .place_standing_identity(&mut appended)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                appended.session_prompt,
                merge_instruction_sections(
                    Some(&format!(
                        "Standing identity.\n\n{}",
                        crate::identity_prompt::SHARED_CONVERSATION_STYLE
                    )),
                    Some("Topic instructions.")
                )
            );
            assert!(
                appended
                    .session_prompt
                    .as_deref()
                    .unwrap()
                    .ends_with("\n\nTopic instructions.")
            );
        }

        let mut unreviewed = session.clone();
        unreviewed.model = Some("unreviewed-model".into());
        assert!(
            runner("")
                .place_standing_identity(&mut unreviewed)
                .unwrap()
                .is_none()
        );
        assert!(
            unreviewed
                .session_prompt
                .unwrap()
                .starts_with("Standing identity.")
        );

        let mut unselected = session.clone();
        unselected.id = 6;
        assert!(
            runner("")
                .place_standing_identity(&mut unselected)
                .unwrap()
                .is_none()
        );
        assert_eq!(unselected.session_prompt, session.session_prompt);
    }
}
