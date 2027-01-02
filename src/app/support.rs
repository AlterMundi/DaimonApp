use super::*;
use std::path::Path;

pub(super) fn app_version_label() -> String {
    format!(
        "v{}.{}",
        env!("TELECODEX_APP_VERSION"),
        env!("TELECODEX_BUILD_NUMBER")
    )
}

pub(super) fn telegram_retry_after(error: &anyhow::Error) -> Option<u64> {
    error
        .downcast_ref::<TelegramError>()
        .and_then(|telegram| telegram.retry_after)
}

pub(super) fn should_drop_telegram_rate_limited_send(error: &anyhow::Error) -> bool {
    telegram_retry_after(error).is_some()
}

pub(super) fn is_message_thread_not_found(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<TelegramError>()
        .map(|telegram| telegram.description.contains("message thread not found"))
        .unwrap_or(false)
}

/// Whether this installation speaks Spanish to its person.
pub(super) fn spanish(shared: &AppShared) -> bool {
    matches!(
        shared.config.telegram.human_request_language,
        crate::config::HumanRequestLanguage::Es
    )
}

/// Whether a tool call comes from the integrating conversation and its person.
pub(super) fn tool_owner(
    shared: &AppShared,
    key: SessionKey,
    human: i64,
    native: &str,
) -> Result<()> {
    let cfg = super::routing::profile(shared)?;
    if cfg.entry() != key || cfg.human_id != human {
        bail!("Tool is outside the integrating conversation");
    }
    if native.is_empty() && shared.engine_flag.foreign(key)? {
        // The new core serves it and it never had a session of this Gateway.
        anyhow::ensure!(
            shared.store.general_identity(key, human)?.is_empty(),
            "Selected session owner or native binding changed"
        );
        return Ok(());
    }
    shared.store.validate_owned_binding(key, human, native)?;
    Ok(())
}

/// A child started in its own process group, which ends with its owner.
#[cfg(unix)]
pub(super) struct OwnedProcessGroup(pub(super) u32);
#[cfg(unix)]
impl Drop for OwnedProcessGroup {
    fn drop(&mut self) {
        // Only the process group created for this configured child.
        unsafe {
            libc::kill(-(self.0 as i32), libc::SIGKILL);
        }
    }
}

pub(super) fn mime_type_for_path(path: &Path) -> Option<String> {
    match path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => Some("image/png".to_string()),
        "jpg" | "jpeg" => Some("image/jpeg".to_string()),
        "webp" => Some("image/webp".to_string()),
        "gif" => Some("image/gif".to_string()),
        "mp3" => Some("audio/mpeg".to_string()),
        "wav" => Some("audio/wav".to_string()),
        "m4a" => Some("audio/mp4".to_string()),
        "ogg" => Some("audio/ogg".to_string()),
        "mp4" => Some("video/mp4".to_string()),
        "mov" => Some("video/quicktime".to_string()),
        "webm" => Some("video/webm".to_string()),
        "pdf" => Some("application/pdf".to_string()),
        "txt" => Some("text/plain".to_string()),
        "md" => Some("text/markdown".to_string()),
        "json" => Some("application/json".to_string()),
        _ => None,
    }
}
