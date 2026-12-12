//! The attention module in the test entry: its tick on a timer, and
//! producers offering alerts, inbox and mailbox items over the web API.

use std::time::Duration;

use daimon_attention::{Config, Offer};
use daimon_core::host::HostHandle;

/// Runs the module's tick until the host is gone. With an engine flag, a
/// tick writes only to the conversations this engine holds a direct
/// admission for (it owns them, no handover is in progress, nothing waits
/// in the journal), released after the tick: a handover never reaches rest
/// while a tick may still write, and a heartbeat is never written into a
/// copy that was already exported.
pub fn run(
    handle: &HostHandle,
    config: &Config,
    flag: Option<&crate::flag::Flag>,
    conversations: &[String],
) {
    loop {
        std::thread::sleep(Duration::from_millis(200));
        let config = config.clone();
        let admitted: Vec<(String, crate::flag::Admit)> = match flag {
            Some(f) => conversations
                .iter()
                .map(|c| (c.clone(), f.try_direct(c)))
                .collect(),
            None => Vec::new(),
        };
        let allowed: Option<std::collections::BTreeSet<String>> = flag.map(|_| {
            admitted
                .iter()
                .filter(|(_, a)| matches!(a, crate::flag::Admit::Here(_)))
                .map(|(c, _)| c.clone())
                .collect()
        });
        let ticked = handle.call(move |host: &mut daimon_core::host::Host| {
            let now = host.now();
            let r = daimon_attention::tick_where(&mut host.core, now, &config, &|c| {
                allowed.as_ref().is_none_or(|a| a.contains(c))
            });
            host.apply();
            r
        });
        if let Some(f) = flag {
            for (_, a) in &admitted {
                f.confirm(a);
            }
        }
        if ticked.is_none() {
            return;
        }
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
