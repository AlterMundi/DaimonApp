//! What the writer of Telegram (telegram.rs) does beside its messages, for a
//! being that is only in `DaimonApp` (`app_home`): the Topics that a conversation
//! asks for, and its name. Its messages go by the Gateway (gateway.rs), and
//! nothing here asks Telegram for anything.

use std::time::Duration;

use daimon_core::host::HostHandle;
use daimon_core::model::Surface;
use daimon_core::report::PendingReports;

use crate::settings::{Outcome, Settings};
use crate::telegram::{Known, amend, assign_owner, settle_rename};
use crate::{Config, Flag, call, record};

/// The loop, woken by every core change.
pub(crate) fn run(handle: &HostHandle, config: &Config, flag: &Flag, settings: &Settings) {
    let Some(wake) = call(handle, |core, _| core.wake()) else {
        return;
    };
    let mut seen = wake.seen();
    let mut reports = PendingReports::new();
    let mut untold = true;
    loop {
        match record(handle, &mut reports) {
            Some(true) => create(handle, config, flag, &mut reports, &mut untold),
            Some(false) => {}
            None => return,
        }
        rename(handle, config, flag, settings);
        seen = wake.wait(seen, Duration::from_secs(1));
    }
}

/// The Topics that the conversation asked for, each with a number of this host
/// (`FlagStore::local_topic`), and their owner.
fn create(
    handle: &HostHandle,
    config: &Config,
    flag: &Flag,
    reports: &mut PendingReports<Known>,
    untold: &mut bool,
) {
    let chat = config.conversation.telegram().map_or(0, |(chat, _)| chat);
    let asked = call(handle, |core, _| core.pending_topic_creations(Surface::Web));
    for t in asked.unwrap_or_default() {
        // Taken under the creation's name: after a crash it is the same number.
        let wanted = format!("{}/{}", config.conversation.id, t.id.0);
        let thread = match flag.with(|s| s.local_topic(chat, &wanted, None)) {
            Some(Ok(Some(thread))) => thread.to_string(),
            why => {
                if std::mem::take(untold) {
                    eprintln!("daimon-entry: topic {} waits for a number: {why:?}", t.id.0);
                }
                return;
            }
        };
        *untold = true;
        // One write: it is never left half made, as one that Telegram may have.
        let (id, key) = (t.id.clone(), format!("topic:{}", t.id.0));
        let made = call(handle, move |core, now| {
            core.apply_once(now, &key, |core, now| {
                core.topic_creating(now, &id)?;
                core.topic_posted(now, &id, thread)
            })
        });
        if let Some(Err(e)) = made {
            eprintln!("daimon-entry: topic {} not made: {e}", t.id.0);
        }
    }
    let posted = call(handle, |core, _| {
        core.pending_topic_assignments(Surface::Web)
    });
    for t in posted.unwrap_or_default() {
        if !assign_owner(handle, config, flag, &t, reports) {
            return;
        }
    }
}

/// The name that the person asked for is the Topic's at once. An icon is
/// Telegram's.
fn rename(handle: &HostHandle, config: &Config, flag: &Flag, settings: &Settings) {
    let Some(asked) = settings.get().rename else {
        return;
    };
    let r = if asked.outcome.is_some() {
        Some(asked)
    } else if asked.icon.is_some() {
        amend(settings, &asked.key, |x| {
            x.outcome = Some(Outcome::Refused {
                why: "in the app a Topic has no icon".into(),
            });
        })
    } else {
        let kept = settings.update(|c| {
            if let Some(x) = c.rename.as_mut().filter(|x| x.key == asked.key) {
                x.outcome = Some(Outcome::Renamed);
                c.name = Some(x.name.clone());
            }
        });
        kept.ok().and_then(|c| c.rename)
    };
    if let Some(r) = r {
        settle_rename(handle, config, flag, settings, r);
    }
}

#[cfg(test)]
#[path = "../tests/unit/app_home.rs"]
mod tests;
