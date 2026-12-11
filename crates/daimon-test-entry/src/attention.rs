//! The attention module in the test entry: its tick on a timer, and
//! producers offering alerts, inbox and mailbox items over the web API.

use std::time::Duration;

use daimon_attention::{Config, Offer};
use daimon_core::host::HostHandle;

/// Runs the module's tick until the host is gone.
pub fn run(handle: &HostHandle, config: &Config) {
    loop {
        std::thread::sleep(Duration::from_millis(200));
        let config = config.clone();
        let ticked = handle.call(move |host: &mut daimon_core::host::Host| {
            let now = host.now();
            let r = daimon_attention::tick(&mut host.core, now, &config);
            host.apply();
            r
        });
        if ticked.is_none() {
            return;
        }
    }
}

/// Offers one return; the original's id, or an error.
pub fn offer(handle: &HostHandle, offer: Offer) -> Result<String, String> {
    handle
        .call(move |host: &mut daimon_core::host::Host| {
            let now = host.now();
            let r = daimon_attention::offer(&mut host.core, now, &offer);
            host.apply();
            r
        })
        .ok_or("host gone")?
        .map(|id| id.0)
        .map_err(|e| e.to_string())
}
