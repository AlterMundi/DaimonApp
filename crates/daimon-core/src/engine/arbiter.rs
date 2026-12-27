//! What each conversation asks of an arbiter, counted (`c-arbiter`).
//!
//! The count is read from the originals the arbiter keeps, never stored
//! apart. A request over the quota is declined in the commit that receives
//! it, with no turn and no charge, and whoever asked is told when the quota
//! opens. The request is not kept: the arbiter rules on what stands when it
//! is asked, so whoever asked waits and asks again then.

use crate::ids::{ConversationId, OriginalId, Timestamp};
use crate::model::{Author, CommissionState, Original, Phase, Report, ReportState, short_time};

use super::Core;
use super::turns::people_time;

const DAY: u64 = 24 * 60 * 60 * 1000;

/// The most each conversation may ask an arbiter; `None`: no bound.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ArbiterQuota {
    /// In one UTC day.
    pub daily: Option<u32>,
    /// In one week, from Monday 00:00 UTC.
    pub weekly: Option<u32>,
}

/// What one conversation asked an arbiter.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArbiterUse {
    /// Its name.
    pub name: String,
    /// Requests served or waiting today.
    pub day: u32,
    /// The same this week.
    pub week: u32,
}

/// When this day and this week began, UTC.
fn windows(now: Timestamp) -> (u64, u64) {
    let day = now.0 / DAY;
    // Day 0 was a Thursday.
    (day * DAY, (day - ((day + 3) % 7).min(day)) * DAY)
}

fn of(count: u32, limit: Option<u32>) -> String {
    limit.map_or_else(|| count.to_string(), |l| format!("{count} of {l}"))
}

impl ArbiterQuota {
    /// The use in words.
    #[must_use]
    pub fn words(&self, used: &ArbiterUse) -> String {
        format!(
            "{} today, {} this week",
            of(used.day, self.daily),
            of(used.week, self.weekly)
        )
    }
}

/// Declined before any work: it charges nothing.
fn declined(o: &Original) -> bool {
    o.attempts.is_empty()
        && (o.commission.as_ref()).is_some_and(|m| m.state == CommissionState::Declined)
}

impl Core {
    /// What each conversation asked this arbiter today and this week, by its
    /// id; empty where the conversation is none.
    #[must_use]
    pub fn arbiter_usage(&self, conversation: &ConversationId) -> Vec<(String, ArbiterUse)> {
        let arbiter = (self.state.conversations.get(conversation)).is_some_and(|c| c.arbiter);
        let at = self.family(conversation);
        let (day, week) = windows(self.now);
        let mut used = std::collections::BTreeMap::<String, ArbiterUse>::new();
        let asked = (self.state.originals.values())
            .filter(|o| arbiter && at.contains(&o.conversation) && !declined(o))
            .filter(|o| o.receipts.reception.0 >= week);
        for o in asked {
            let Author::Session { id, name, .. } = &o.author else {
                continue;
            };
            let one = used.entry(id.clone()).or_default();
            one.name = name.clone().unwrap_or_else(|| id.clone());
            one.week += 1;
            one.day += u32::from(o.receipts.reception.0 >= day);
        }
        used.into_iter().collect()
    }

    /// Declines a request just received that is over its asker's quota.
    pub(super) fn arbiter_quota(&mut self, request: &OriginalId) {
        let Ok(mut o) = self.original(request) else {
            return;
        };
        let Author::Session { id, .. } = &o.author else {
            return;
        };
        let usage = self.arbiter_usage(&self.address_of(&o.conversation));
        let Some((_, mut used)) = usage.into_iter().find(|(by, _)| by == id) else {
            return;
        };
        let quota = self.config.arbiter_quota;
        let over = |count: u32, limit: Option<u32>| limit.is_some_and(|l| count > l);
        let (day, week) = windows(self.now);
        let opens = if over(used.week, quota.weekly) {
            week + 7 * DAY
        } else if over(used.day, quota.daily) {
            day + DAY
        } else {
            return;
        };
        // This one is not charged.
        used.day -= 1;
        used.week -= 1;
        let conversation = o.conversation.clone();
        let mut m = o.commission.take().unwrap_or_default();
        m.state = CommissionState::Declined;
        m.reports.push(Report {
            state: ReportState::Declined,
            text: format!(
                "Not read, and not charged: your quota with this arbiter is spent ({}). It opens at {} ({}). This request is not kept: wait until then (goal_wait with seconds {}) and ask again, on what stands at that moment.",
                quota.words(&used),
                people_time(Timestamp(opens)),
                short_time(Timestamp(opens)),
                (opens - self.now.0).div_ceil(1000)
            ),
            at: self.now,
            turn: None,
            for_another: false,
            person_paused_at: None,
});
        o.commission = Some(m);
        self.put_original(o);
        self.release_obligation(request);
        self.force_phase(request, Phase::Answered);
        self.notice_topic(
            &conversation,
            format!(
                "Request of #{} declined: its quota here is spent ({}). It opens at {}.",
                used.name,
                quota.words(&used),
                people_time(Timestamp(opens))
            ),
        );
    }
}
