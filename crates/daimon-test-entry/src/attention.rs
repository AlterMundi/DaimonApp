//! The attention module in the test entry: the shared driver of
//! `daimon-attention` on a timer (the same `run` the production entry
//! uses), and producers offering alerts, inbox and mailbox items over the
//! web API.

use std::sync::Arc;
use std::time::Duration;

use daimon_attention::driver::{self, Admitted, CoreCall, CoreStep, Ownership, StepError, Stepped};
use daimon_attention::{AttentionConfig, Config, Offer};
use daimon_core::host::HostHandle;

struct Host<'a>(&'a HostHandle);

impl CoreCall for Host<'_> {
    fn call(&self, f: CoreStep) -> Option<Result<Stepped, StepError>> {
        self.0.call(move |host: &mut daimon_core::host::Host| {
            let now = host.now();
            let r = f(&mut host.core, now);
            host.apply();
            r
        })
    }
}

/// With an engine flag, a step writes a conversation only under a direct
/// admission (it owns it, no handover is in progress, nothing waits in the
/// journal), its owner revision read under it and released after the step:
/// a handover never reaches rest while a step may still write, and nothing
/// is written into a copy that was already exported.
struct Flagged(Arc<crate::flag::Flag>);

struct Release(Arc<crate::flag::Flag>, crate::flag::Admit);

impl Drop for Release {
    fn drop(&mut self) {
        self.0.confirm(&self.1);
    }
}

impl Ownership for Flagged {
    fn admit(&self, conversation: &str) -> Option<Admitted> {
        let admit = self.0.try_direct(conversation);
        if !matches!(admit, crate::flag::Admit::Here(_)) {
            return None;
        }
        let guard = Release(self.0.clone(), admit);
        let epoch = self.0.owner_revision(conversation)?;
        Some(Admitted {
            epoch,
            guard: Box::new(guard),
        })
    }
}

/// Runs the shared driver until the host is gone, for the conversations of
/// the legacy heartbeat configuration that this entry serves.
pub fn run(
    handle: &HostHandle,
    config: &Config,
    flag: Option<Arc<crate::flag::Flag>>,
    conversations: &[String],
    dir: &std::path::Path,
) {
    let configs: Vec<AttentionConfig> = config
        .attention()
        .into_iter()
        .filter(|c| conversations.contains(&c.conversation))
        .collect();
    let host = Host(handle);
    let tick = Duration::from_millis(200);
    // Evidence over the inline limit is staged here and handed to the
    // attachments the harness reads with its batch.
    let pinner = driver::DirPinner {
        staging: dir.join("attention").join("staging"),
        store: dir.join("attachments"),
    };
    match flag {
        Some(f) => driver::run(&host, &configs, &Flagged(f), Some(&pinner), tick),
        None => driver::run(&host, &configs, &driver::Always, Some(&pinner), tick),
    }
}

/// Offers one return; the original's id, or the core's error (a store
/// that could not write is transient: the caller keeps the item).
pub fn offer(handle: &HostHandle, offer: Offer) -> Result<String, daimon_core::CoreError> {
    // Test hook (journeys): the first offer's write fails, as a store
    // write would.
    let fail = std::env::var_os("DAIMON_TEST_FAIL_FIRST_ATTENTION")
        .map(std::path::PathBuf::from)
        .filter(|m| !m.exists());
    handle
        .call(move |host: &mut daimon_core::host::Host| {
            if let Some(marker) = fail {
                let _ = std::fs::write(marker, b"failed once");
                host.core.inject_commit_failures(1);
            }
            let now = host.now();
            let r = daimon_attention::offer(&mut host.core, now, &offer);
            host.apply();
            r
        })
        .unwrap_or_else(|| Err(daimon_core::CoreError::Rejected("host gone".into())))
        .map(|id| id.0)
}
