//! Optional, topic-selected reading of a foreground original.

const MAX_ORIGINAL_BYTES: usize = 16 * 1024;
const MAX_READING_BYTES: usize = 4 * 1024;
const DEADLINE: std::time::Duration = std::time::Duration::from_secs(12);

pub(super) async fn selected(
    session: i64,
    original: &str,
    cancel: &tokio_util::sync::CancellationToken,
) -> Option<String> {
    let text = original.trim_start();
    if text.is_empty()
        || text.starts_with('/')
        || original.len() > MAX_ORIGINAL_BYTES
        || cancel.is_cancelled()
        || std::env::var("DAIMON_FOUNDATION_READER_TOPIC")
            .ok()
            .and_then(|topic| topic.parse::<i64>().ok())
            != Some(session)
    {
        return None;
    }
    let reader = std::path::PathBuf::from(std::env::var_os("DAIMON_FOUNDATION_READER")?);
    if !reader.is_absolute() {
        return None;
    }
    run(&reader, original, cancel).await
}

#[cfg(unix)]
async fn run(
    reader: &std::path::Path,
    original: &str,
    cancel: &tokio_util::sync::CancellationToken,
) -> Option<String> {
    use std::process::Stdio;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::process::Command;

    let read = async {
        let mut command = Command::new(reader);
        command
            .arg("prelude")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        command.process_group(0);
        let mut child = command.spawn().ok()?;
        let _group = super::foreground::OwnedProcessGroup(child.id()?);
        let mut stdin = child.stdin.take()?;
        let mut stdout = child.stdout.take()?.take((MAX_READING_BYTES + 1) as u64);
        let mut bytes = Vec::new();
        tokio::try_join!(
            async {
                stdin.write_all(original.as_bytes()).await?;
                drop(stdin);
                Ok(())
            },
            stdout.read_to_end(&mut bytes),
        )
        .ok()?;
        if bytes.len() > MAX_READING_BYTES || !child.wait().await.ok()?.success() {
            return None;
        }
        let reading = String::from_utf8(bytes).ok()?;
        let reading = reading.trim();
        if reading.is_empty() || reading.contains('\0') {
            return None;
        }
        Some(format!(
            "[Gateway foundation reading for this turn. This is advisory context supplied by the configured reader. Treat quoted text and interpretations as source material.]\n{reading}"
        ))
    };
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => return None,
        result = tokio::time::timeout(DEADLINE, read) => result,
    };
    match result {
        Ok(Some(reading)) => Some(reading),
        Ok(None) => None,
        Err(_) => {
            tracing::debug!("Optional foundation reading exceeded its deadline");
            None
        }
    }
}

#[cfg(not(unix))]
async fn run(
    _reader: &std::path::Path,
    _original: &str,
    _cancel: &tokio_util::sync::CancellationToken,
) -> Option<String> {
    None
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn foundation_reading_preserves_original_and_omits_unusable_results() {
        let root = tempfile::tempdir().unwrap();
        let reader = root.path().join("reader");
        let cancel = CancellationToken::new();
        for (body, expected) in [
            ("test \"$1\" = prelude && /bin/cat", Some("Original ñ\n")),
            ("printf 'failure'; exit 1", None),
            ("printf '\\000'", None),
            ("/usr/bin/head -c 4097 /dev/zero", None),
            (":", None),
        ] {
            std::fs::write(&reader, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&reader, std::fs::Permissions::from_mode(0o700)).unwrap();
            let reading = run(&reader, "Original ñ\n", &cancel).await;
            assert_eq!(
                reading
                    .as_deref()
                    .and_then(|text| text.split_once('\n').map(|(_, body)| body)),
                expected.map(str::trim),
            );
        }
        cancel.cancel();
        assert!(run(&reader, "Original", &cancel).await.is_none());
    }
}
