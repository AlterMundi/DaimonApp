//! Connect-only owner-local client. It starts no listener or model turn.
use anyhow::{Context, Result, bail};
#[cfg(unix)]
pub async fn run(config: &crate::config::Config, command: &str) -> Result<()> {
    let cfg = config
        .session_control
        .as_ref()
        .context("No receiving session_control configured")?;
    if matches!(command.trim(), "all" | "stop all") {
        if !GLOBAL_STOP_ENABLED {
            bail!("{GLOBAL_STOP_DISABLED}");
        }
        confirm_global_stop_on_terminal()?;
        return exchange_with(
            &cfg.socket_path,
            command,
            serde_json::json!({"confirm": GLOBAL_STOP_CONFIRMATION, "origin": "human-terminal"}),
        )
        .await;
    }
    exchange(&cfg.socket_path, command).await
}

/// Global Stop is off on every route until it is rewritten (human direction,
/// 2026-12-10). On 2026-12-08 one left the heartbeat producer retired and alert
/// attention dead for 17 hours after its hold was lifted. The rewrite is a
/// bounded transaction (stop, fixed hold, automatic resume that re-arms and
/// verifies every producer, revert and alert on failure), proven end to end on
/// a fixture Gateway before this switch is turned back on.
pub const GLOBAL_STOP_ENABLED: bool = false;

/// The refusal every route gives while global Stop is disabled.
pub const GLOBAL_STOP_DISABLED: &str = "Global Stop is disabled on every route (Telegram, dashboard, terminal client, owner socket, daimon tools) until it is rewritten as a bounded transaction that resumes and verifies by itself. Nothing was stopped. Stop one conversation with /stop or /interrupt in its topic. An existing operation still answers /stop status ID, /stop release ID and /stop resume ID.";

/// The exact confirmation the receiver requires before a socket-side global Stop.
pub const GLOBAL_STOP_CONFIRMATION: &str = "stop-all-owned-sessions";

/// A global Stop holds every owned conversation, so the terminal client sends it
/// only after a person types the confirmation at an interactive prompt. A
/// script, agent or pipe has no terminal and is refused before any request.
#[cfg(unix)]
fn confirm_global_stop_on_terminal() -> Result<()> {
    use std::io::{BufRead, IsTerminal, Write};
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        bail!(
            "A global Stop needs a person at an interactive terminal (or Telegram /stop all). Nothing was stopped."
        );
    }
    let mut err = std::io::stderr().lock();
    write!(
        err,
        "This stops EVERY owned conversation and holds new messages until /stop release ID or /stop resume ID.\nType STOP ALL to confirm: "
    )?;
    err.flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    if line.trim() != "STOP ALL" {
        bail!("Not confirmed. Nothing was stopped.");
    }
    Ok(())
}

/// Read the owner-only turn credential without putting its token in argv/output.
#[cfg(unix)]
pub async fn controller(path: &std::path::Path, payload: &str) -> Result<()> {
    use std::{
        io::Read,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };
    if payload.len() > 16000 {
        bail!("Controller arguments exceed bound");
    }
    let mut envelope: serde_json::Value = serde_json::from_str(payload)?;
    let object = envelope
        .as_object_mut()
        .context("Controller envelope required")?;
    if object.len() != 2
        || !object.get("operation").is_some_and(|v| v.is_string())
        || !object.get("arguments").is_some_and(|v| v.is_object())
    {
        bail!("Expected operation and arguments only");
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o077 != 0
        || meta.len() > 16384
    {
        bail!("Unsafe live controller credential");
    }
    let mut bytes = Vec::new();
    file.take(16385).read_to_end(&mut bytes)?;
    let access: crate::app::controller::Access = serde_json::from_slice(&bytes)?;
    if access.schema != "telecodex.turn-controller/v1" || access.token.len() != 64 {
        bail!("Unsupported live controller credential");
    }
    object.insert("token".into(), serde_json::json!(access.token));
    exchange(&access.socket, &format!("controller {}", envelope)).await
}

/// The `interaction_controller` tool of a conversation the new core owns
/// (#1785): a stdio MCP server (`daimon-gateway --new-core-mcp CONFIG
/// CHAT:THREAD`) that hands each call to this Gateway's owner socket as
/// `new-core controller`, for that conversation only. The kit's
/// `gateway_controller` custody writes the conversation into its command
/// line; the Gateway authorizes every call itself.
#[cfg(unix)]
pub async fn new_core_mcp(config: &crate::config::Config, conversation: &str) -> Result<()> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let socket = config
        .session_control
        .as_ref()
        .context("No receiving session_control configured")?
        .socket_path
        .clone();
    let (chat, thread) = conversation
        .split_once(':')
        .context("Expected the conversation as CHAT:THREAD")?;
    chat.parse::<i64>()?;
    thread.parse::<i64>()?;
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut out = tokio::io::stdout();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        let Some(reply) = new_core_mcp_reply(&socket, conversation, &message).await else {
            continue;
        };
        let mut bytes = serde_json::to_vec(&reply)?;
        bytes.push(b'\n');
        out.write_all(&bytes).await?;
        out.flush().await?;
    }
    Ok(())
}

/// The tool the new core's harness is given.
pub(crate) fn new_core_tool() -> serde_json::Value {
    serde_json::json!({
        "name": "interaction_controller",
        "description": "The Gateway's duties of the daimon's general conversation, served while the new core owns it: heartbeat control and sources, Matrix responses and requests, workflows, attention returns, goal inspection of any topic, the coordination graph, and the configured private projection and alerts repair (status, inspect, and run for the Heartbeat batch you hold). Call operation \"capabilities\" first for the catalog. Never repeat an uncertain operation; inspect its retained outcome instead.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "operation": {"type": "string", "description": "One operation of the catalog"},
                "arguments": {"type": "object", "description": "The operation's arguments"}
            },
            "required": ["operation"],
            "additionalProperties": false
        }
    })
}

#[cfg(unix)]
async fn new_core_mcp_reply(
    socket: &std::path::Path,
    conversation: &str,
    message: &serde_json::Value,
) -> Option<serde_json::Value> {
    use serde_json::json;
    let id = message.get("id")?.clone();
    let method = message["method"].as_str().unwrap_or_default();
    let result = match method {
        "initialize" => json!({
            "protocolVersion": message["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "gateway", "version": env!("CARGO_PKG_VERSION")}
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools": [new_core_tool()]}),
        "tools/call" => {
            let params = &message["params"];
            if params["name"] != "interaction_controller" {
                return Some(json!({"jsonrpc": "2.0", "id": id,
                    "error": {"code": -32602, "message": "Unknown tool"}}));
            }
            let call = json!({
                "conversation": conversation,
                "operation": params["arguments"]["operation"],
                "arguments": params["arguments"].get("arguments").cloned().unwrap_or(json!({})),
            });
            let request = json!({
                "command": format!("new-core controller {call}"),
                "nonce": uuid::Uuid::now_v7().to_string(),
            });
            let (text, error) = match request_with_timeout(socket, request, 60).await {
                Ok(reply) if reply["ok"] == true => (
                    serde_json::to_string_pretty(&reply["result"]).unwrap_or_default(),
                    false,
                ),
                Ok(reply) => (
                    reply["error"].as_str().unwrap_or("Refused").to_owned(),
                    true,
                ),
                Err(e) => (format!("{e:#}"), true),
            };
            json!({"content": [{"type": "text", "text": text}], "isError": error})
        }
        _ => {
            return Some(json!({"jsonrpc": "2.0", "id": id,
                "error": {"code": -32601, "message": "Method not found"}}));
        }
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

#[cfg(unix)]
async fn exchange(path: &std::path::Path, command: &str) -> Result<()> {
    exchange_with(path, command, serde_json::json!({})).await
}

#[cfg(unix)]
async fn exchange_with(
    path: &std::path::Path,
    command: &str,
    extra: serde_json::Value,
) -> Result<()> {
    let nonce = uuid::Uuid::now_v7().to_string();
    // A selected native run includes bounded Matrix host and worker calls.
    let timeout = if [
        "matrix claude run ",
        "matrix goose run ",
        "matrix antigravity run ",
    ]
    .iter()
    .any(|prefix| command.starts_with(prefix))
    {
        320
    } else {
        30
    };
    let mut request = serde_json::json!({"command": command, "nonce": nonce});
    if let (Some(object), Some(extra)) = (request.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            object.insert(key.clone(), value.clone());
        }
    }
    let reply = request_with_timeout(path, request, timeout).await?;
    println!("{}", serde_json::to_string_pretty(&reply)?);
    if reply["ok"] != true {
        bail!("Receiving control did not confirm success");
    }
    if reply["result"]["success"] == false {
        bail!("Selected controller operation was refused");
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) async fn request(
    path: &std::path::Path,
    request: serde_json::Value,
) -> Result<serde_json::Value> {
    request_with_timeout(path, request, 30).await
}

/// A busy Gateway did nothing with the request. The words "Connection reset"
/// are for the callers of this program: an installed `daimon-deploy` of an
/// earlier release asks again on them, and takes any other error for final.
#[cfg(unix)]
fn busy() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::ConnectionReset,
        "Gateway control busy: nothing was done, ask again (Connection reset)",
    )
}

#[cfg(unix)]
async fn request_with_timeout(
    path: &std::path::Path,
    mut request: serde_json::Value,
    timeout: u64,
) -> Result<serde_json::Value> {
    // An envelope takes no other field; there a busy Gateway resets.
    if request.get("command").is_some() {
        request["accepts"] = serde_json::json!(["busy"]);
    }
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    tokio::time::timeout(std::time::Duration::from_secs(timeout), async {
        let mut stream = connect_owner(path).await?;
        let mut bytes = serde_json::to_vec(&request)?;
        if bytes.len() as u64 >= crate::tele_daimon::INGRESS_FRAME_LIMIT {
            bail!("Control request exceeds receiving bound");
        }
        bytes.push(b'\n');
        stream.write_all(&bytes).await?;
        let mut bytes = Vec::new();
        BufReader::new(stream.take(262145))
            .read_until(b'\n', &mut bytes)
            .await?;
        if bytes.is_empty() {
            return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
        }
        if bytes.len() > 262144 {
            bail!("Control reply exceeds bound");
        }
        let reply: serde_json::Value = serde_json::from_slice(&bytes)?;
        if reply["busy"] == true {
            return Err(busy().into());
        }
        Ok(reply)
    })
    .await
    .context("Control acceptance unavailable; inspect the retained operation before retrying")?
}
#[cfg(unix)]
pub(crate) async fn connect_owner(path: &std::path::Path) -> Result<tokio::net::UnixStream> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let uid = unsafe { libc::geteuid() };
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.file_type().is_socket() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        bail!("Unsafe receiving owner socket");
    }
    let stream = tokio::net::UnixStream::connect(path).await?;
    if stream.peer_cred()?.uid() != uid {
        bail!("Receiving socket peer owner mismatch");
    }
    Ok(stream)
}

// A supervised listener keeps the pathname and kernel backlog across a
// Gateway restart. TeleDaimon continues to own its separate projection socket.
#[cfg(target_os = "linux")]
pub(crate) fn inherited_owner_socket(
    path: Option<&std::path::Path>,
) -> Result<Option<tokio::net::UnixListener>> {
    use std::{
        os::fd::FromRawFd,
        os::unix::fs::{FileTypeExt, MetadataExt},
    };
    if std::env::var("LISTEN_PID")
        .ok()
        .and_then(|value| value.parse().ok())
        != Some(std::process::id())
    {
        return Ok(None);
    }
    anyhow::ensure!(
        std::env::var("LISTEN_FDS").as_deref() == Ok("1")
            && std::env::var("LISTEN_FDNAMES").as_deref() == Ok("daimon-owner"),
        "Gateway requires one activation descriptor named daimon-owner"
    );
    let path = path.context("The activation descriptor requires a session_control path")?;
    let uid = unsafe { libc::geteuid() };
    check_owner_socket_parent(path, uid)?;
    let meta = std::fs::symlink_metadata(path)?;
    anyhow::ensure!(
        meta.file_type().is_socket() && meta.uid() == uid && meta.mode() & 0o077 == 0,
        "Unsafe activated owner socket"
    );

    // systemd assigned descriptor 3 to this process. Mark it close-on-exec
    // before bootstrap starts any harness or calls an external provider.
    let fd = 3;
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let listener = unsafe { std::os::unix::net::UnixListener::from_raw_fd(fd) };
    fn socket_option(fd: libc::c_int, option: libc::c_int) -> Result<libc::c_int> {
        let mut value: libc::c_int = 0;
        let mut size = std::mem::size_of_val(&value) as libc::socklen_t;
        let status = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                option,
                std::ptr::from_mut(&mut value).cast(),
                &mut size,
            )
        };
        if status < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(value)
    }
    anyhow::ensure!(
        socket_option(fd, libc::SO_TYPE)? == libc::SOCK_STREAM
            && socket_option(fd, libc::SO_ACCEPTCONN)? == 1
            && listener.local_addr()?.as_pathname() == Some(path),
        "Activated owner socket does not match the configured listener"
    );
    listener.set_nonblocking(true)?;
    Ok(Some(tokio::net::UnixListener::from_std(listener)?))
}

#[cfg(all(unix, not(target_os = "linux")))]
pub(crate) fn inherited_owner_socket(
    _path: Option<&std::path::Path>,
) -> Result<Option<tokio::net::UnixListener>> {
    Ok(None)
}

#[cfg(unix)]
fn check_owner_socket_parent(path: &std::path::Path, uid: libc::uid_t) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let parent = path.parent().context("Owner socket parent missing")?;
    let meta = std::fs::symlink_metadata(parent)?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        bail!("Owner socket needs an owner-only directory");
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) async fn bind_owner(path: &std::path::Path) -> Result<tokio::net::UnixListener> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
    use tokio::net::{UnixListener, UnixStream};
    let uid = unsafe { libc::geteuid() };
    check_owner_socket_parent(path, uid)?;
    if let Ok(old) = std::fs::symlink_metadata(path) {
        if !old.file_type().is_socket() || old.uid() != uid {
            bail!("Refusing to replace an unsafe owner socket path");
        }
        if UnixStream::connect(path).await.is_ok() {
            bail!("A listener already owns this path");
        }
        std::fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

#[cfg(not(unix))]
pub async fn run(_config: &crate::config::Config, _command: &str) -> Result<()> {
    bail!("Owner-local session control requires Unix")
}
#[cfg(not(unix))]
pub async fn controller(_path: &std::path::Path, _payload: &str) -> Result<()> {
    bail!("Live turn controller requires Unix")
}
#[cfg(not(unix))]
pub async fn new_core_mcp(_config: &crate::config::Config, _conversation: &str) -> Result<()> {
    bail!("The new core's controller requires Unix")
}

#[cfg(test)]
mod new_core_tool_tests {
    /// The words the daimon reads must not keep it from running the owner's
    /// two actions, which it can.
    #[test]
    fn the_tool_says_that_the_owner_actions_can_be_run() {
        let tool = super::new_core_tool();
        let said = tool["description"].as_str().unwrap();
        assert!(!said.contains("status/inspect of"), "{said}");
        assert!(
            said.contains("private projection and alerts repair (status, inspect, and run"),
            "{said}"
        );
    }
}
