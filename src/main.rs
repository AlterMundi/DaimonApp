mod app;
mod ascii;
mod backend;
mod client_surface;
mod codex;
mod commands;
mod config;
mod control_client;
mod engine_door;
mod engine_flag;
mod execution;
mod files;
mod home_publisher;
mod identity_prompt;
mod installed;
mod interaction;
mod limits;
mod model_registry;
mod models;
mod render;
mod store;
mod tele_daimon;
mod telegram;
mod visual;
mod voice;

use anyhow::{Context, Result};
use tracing_subscriber::EnvFilter;

/// Stack of each runtime worker thread. Tokio's default is 2 MiB. An
/// unoptimised build's largest dispatch frames (the Telegram command and
/// update handlers' poll frames, about 1.4 MiB together, measured under gdb
/// at the overflow) leave no room under it, while a release build needs a
/// small part of it. One explicit size makes both builds run the same paths.
const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;

fn main() -> Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(WORKER_STACK_BYTES)
        .build()
        .context("Could not start the async runtime")?
        .block_on(run())
}

async fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    let executable = std::path::Path::new(&args[0])
        .file_stem()
        .and_then(std::ffi::OsStr::to_str);
    let gateway = executable == Some("daimon-gateway");
    let first = args.get(1).map(String::as_str);
    let adapter_config = match (executable, first) {
        (Some("teledaimon"), Some(path)) if args.len() == 2 && !path.starts_with('-') => Some(path),
        (Some("teledaimon"), _) => anyhow::bail!("Usage: teledaimon CONFIG"),
        (Some("daimon-gateway"), Some("--tele-daimon-poll")) => {
            anyhow::bail!("Run Telegram polling with teledaimon CONFIG")
        }
        (_, Some("--tele-daimon-poll")) if args.len() == 3 => Some(args[2].as_str()),
        (_, Some("--tele-daimon-poll")) => {
            anyhow::bail!("Usage: telecodex --tele-daimon-poll CONFIG")
        }
        _ => None,
    };
    if let Some(path) = adapter_config {
        init_logging(true);
        let path = std::path::Path::new(path);
        return tele_daimon::run_external(config::TelegramPollConfig::load(path)?).await;
    }
    let load_config: fn(std::path::PathBuf) -> Result<config::Config> = if gateway {
        config::Config::load_gateway
    } else {
        config::Config::load
    };
    if gateway && first == Some("--identity-prompt") {
        anyhow::ensure!(
            args.len() == 4 || args.len() == 5,
            "Usage: daimon-gateway --identity-prompt CONFIG TOPIC_ID|matrix [claude|antigravity|muse|codex]"
        );
        let harness = match args.get(4) {
            Some(name) => identity_prompt::IdentityHarness::parse(name)
                .context("Unknown standing identity harness")?,
            None => identity_prompt::IdentityHarness::Claude,
        };
        let config = config::Config::load_gateway_preflight(args[2].clone().into())?;
        let topic = if args[3] == "matrix" {
            None
        } else {
            Some(args[3].parse::<i64>()?)
        };
        let preview = config
            .identity_prompt
            .as_ref()
            .map(|identity| identity.preview(harness, topic))
            .transpose()?
            .flatten();
        if preview.is_none() {
            // stdout stays `null` for scripts; say why on stderr.
            eprintln!(
                "Not selected: {} is read as a Gateway session record ID (sessions.id, not a Telegram thread ID), and this config does not give that session the standing identity on {}.",
                args[3],
                args.get(4).map_or("claude", String::as_str)
            );
        }
        println!("{}", serde_json::to_string_pretty(&preview)?);
        return Ok(());
    }
    if gateway && matches!(first, Some("--identity-check" | "--identity-write")) {
        anyhow::ensure!(
            args.len() == 4,
            "Usage: daimon-gateway --identity-check|--identity-write CONFIG CANDIDATE_FILE"
        );
        let config = config::Config::load_gateway_preflight(args[2].clone().into())?;
        let identity = config
            .identity_prompt
            .as_ref()
            .context("This config selects no standing identity")?;
        let candidate = std::path::Path::new(&args[3]);
        let report = if first == Some("--identity-write") {
            identity.write_checked(candidate)?
        } else {
            identity.check_candidate(candidate)?
        };
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    if gateway && first == Some("--preflight") {
        anyhow::ensure!(args.len() == 3, "Usage: daimon-gateway --preflight CONFIG");
        let config = config::Config::load_gateway_preflight(args[2].clone().into())?;
        if store::Store::preflight_receiving(&config)? {
            println!("Gateway profile and selected Reports record are readable.");
        } else {
            println!("Gateway profile is readable. No selected Reports record exists.");
        }
        return Ok(());
    }
    if first == Some("--new-core-mcp") {
        if args.len() != 4 {
            anyhow::bail!(
                "Usage: {} --new-core-mcp CONFIG CHAT:THREAD",
                executable.unwrap_or("daimon-gateway")
            );
        }
        let config = load_config(args[2].clone().into())?;
        return control_client::new_core_mcp(&config, &args[3]).await;
    }
    if first == Some("--control") {
        if owner_control_command(&args).is_none() {
            anyhow::bail!(
                "Usage: {} --control CONFIG stop status [ID]|resume [ID]|release [ID]; arbiter usage [LIMIT]; coordination graph [JSON]; presentation list|before DELIVERY_CURSOR NATIVE_CURSOR [MATRIX_CURSOR]|part SOURCE REVISION OFFSET; input submit|retry JSON|status UUID|list CURSOR|delivery UUID|retire-unsent UUID; requests list CURSOR|detail ID OFFSET [REVISION]|decide JSON; matrix status UUID|return JSON; topics list DAYS|publications|archive|restore|archived; heartbeat status|pause|resume GENERATION|select-review GENERATION CONTRACT_JSON|configure-resources GENERATION CONTRACT_JSON|renew-window GENERATION PREVIOUS_EXPIRY_MS NEW_EXPIRY_MS|renew-observation GENERATION PREVIOUS_EXPIRY_MS NEW_EXPIRY_MS [MAX_CHECKS]",
                executable.unwrap_or("daimon-gateway")
            );
        }
        let config = load_config(args[2].clone().into())?;
        if args.get(3).map(String::as_str) == Some("matrix")
            && args.get(4).map(String::as_str) == Some("publication")
            && matches!(args.get(5).map(String::as_str), Some("commit" | "complete"))
        {
            use std::io::Read;
            anyhow::ensure!(args.len() == 6, "Pass the exact publication JSON on stdin");
            let mut raw = String::new();
            std::io::stdin().take(65537).read_to_string(&mut raw)?;
            anyhow::ensure!(raw.len() <= 65536, "Publication request exceeds bound");
            return control_client::run(&config, &format!("matrix publication {} {raw}", args[5]))
                .await;
        }
        let command = owner_control_command(&args).expect("validated control command");
        return control_client::run(&config, &command).await;
    }
    if first == Some("--probe-native") {
        if !(args.len() == 4 || (args.len() == 5 && args[4] == "--create-thread-probes")) {
            anyhow::bail!(
                "Usage: telecodex --probe-native CODEX_BINARY CWD [--create-thread-probes]"
            );
        }
        let cwd = std::fs::canonicalize(&args[3])?;
        if !cwd.is_dir() {
            anyhow::bail!("native probe cwd must be a directory");
        }
        let result =
            codex::probe_native(std::path::Path::new(&args[2]), &cwd, args.len() == 5).await?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    init_logging(!gateway);

    let config_path = match (gateway, first) {
        (true, Some(path)) if args.len() == 2 && !path.starts_with('-') => path,
        (true, _) => anyhow::bail!("Usage: daimon-gateway CONFIG"),
        (false, path) => path.unwrap_or("telecodex.toml"),
    };
    let config = load_config(config_path.into())?;
    #[cfg(unix)]
    let inherited_owner = control_client::inherited_owner_socket(
        config
            .session_control
            .as_ref()
            .map(|control| control.socket_path.as_path()),
    )?;
    // Listen before bootstrap can own the journal, including while the
    // optional adapter is identifying its bot.
    let shutdown = app::shutdown_signal();
    tokio::pin!(shutdown);
    let app = tokio::select! {
        biased;
        _ = &mut shutdown => return Ok(()),
        app = app::App::bootstrap(config) => app?,
    };
    app.run(
        shutdown.as_mut(),
        #[cfg(unix)]
        inherited_owner,
    )
    .await
}

fn init_logging(load_dotenv: bool) {
    if load_dotenv {
        let _ = dotenvy::dotenv();
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("telecodex=info,reqwest=warn")),
        )
        .with_target(false)
        .compact()
        .init();
}

fn owner_control_command(args: &[String]) -> Option<String> {
    if args.len() < 5 {
        return None;
    }
    match args[3].as_str() {
        "stop" => Some(args[4..].join(" ")),
        "presentation" | "input" | "requests" | "matrix" | "heartbeat" | "topics"
        | "owner-action" | "coordination" | "arbiter" | "new-core" => Some(args[3..].join(" ")),
        _ => None,
    }
}

#[cfg(test)]
mod control_cli_tests {
    use super::owner_control_command;
    #[test]
    fn the_owner_cli_knows_only_what_the_gateway_answers() {
        let command = |tail: &[&str]| {
            let args = [&["telecodex", "--control", "config.toml"], tail]
                .concat()
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            owner_control_command(&args)
        };
        for tail in [
            vec!["topics", "list", "7"],
            vec!["arbiter", "usage", "20"],
            vec!["input", "submit", r#"{"text":"two words"}"#],
        ] {
            assert_eq!(command(&tail), Some(tail.join(" ")));
        }
        assert_eq!(
            command(&["stop", "status", "id"]).as_deref(),
            Some("status id")
        );
        for gone in ["unknown", "workflow", "creation", "rollout", "general"] {
            assert!(command(&[gone, "status", "id"]).is_none(), "{gone}");
        }
    }
}
