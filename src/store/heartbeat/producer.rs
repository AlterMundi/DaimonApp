//! Finite metadata observation feeding the existing native-return journal.
//! One bounded source parent per entry; no additional scheduler or input queue.
use super::*;
use crate::store::workflows::{ReturnDispatch, WorkflowReturn};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeartbeatProducerContract {
    #[serde(default)]
    pub purpose: Option<HeartbeatPurpose>,
    pub interval_seconds: u32,
    pub max_checks: u32,
    pub expires_at_unix_ms: i64,
    pub matrix_replies: bool,
    #[serde(default)]
    pub matrix_inbox: Option<HeartbeatInboxSource>,
    pub workflows: bool,
    #[serde(default)]
    pub session_progress: bool,
    #[serde(default)]
    pub reports: Vec<super::HeartbeatReportSource>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeartbeatPurpose {
    pub input_ref: crate::interaction::InputReference,
    pub channel: String,
}
/// Strict: the original must belong to the current admission epoch. Used to
/// select a purpose, so a new selection never adopts an older original.
pub(super) fn purpose_source(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    native: &str,
    purpose: &HeartbeatPurpose,
) -> Result<(crate::interaction::SourceInput, String)> {
    purpose_source_carried(conn, human, entry, native, purpose, &[])
}
/// Revalidates a purpose this parent already selected. Besides the current
/// epoch it accepts only the exact epochs this parent was carried across by
/// its own guarded re-arm after a released Stop (`carried_on`). The caller
/// still compares the pinned revision, so a changed, newer or unrelated
/// original is never adopted as the purpose.
pub(super) fn purpose_selected(
    conn: &Connection,
    p: &Parent,
    purpose: &HeartbeatPurpose,
) -> Result<(crate::interaction::SourceInput, String)> {
    let carried = carried_on(conn, p)?;
    purpose_source_carried(conn, p.human, p.entry, &p.native, purpose, &carried)
}
/// Epochs a selected purpose may still carry: only while this parent is armed
/// in the current admission epoch, never while a Stop holds or a newer epoch
/// has not been re-armed. A parent re-armed by a release that predates this
/// record keeps its last `from_epoch` audit as the single carried epoch.
fn carried_on(conn: &Connection, p: &Parent) -> Result<Vec<String>> {
    if super::super::stopping::admission_epoch_on(conn, p.entry)? != p.epoch {
        return Ok(vec![]);
    }
    let mut carried = p.carried_epochs.clone();
    if let Some(last) = p.rearmed_after_stop.as_ref()
        && last["to_epoch"].as_str() == Some(p.epoch.as_str())
        && let Some(from) = last["from_epoch"].as_str()
        && !carried.iter().any(|e| e == from)
    {
        carried.push(from.to_owned());
    }
    Ok(carried)
}
fn purpose_source_carried(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    native: &str,
    purpose: &HeartbeatPurpose,
    carried: &[String],
) -> Result<(crate::interaction::SourceInput, String)> {
    use crate::interaction::InputReference;
    anyhow::ensure!(
        match &purpose.input_ref {
            InputReference::Conversation(_) => purpose.channel == "conversation",
            InputReference::Telegram(_) => purpose
                .channel
                .strip_prefix("telegram:")
                .is_some_and(|v| v.parse::<u64>().is_ok_and(|n| n > 0)),
        },
        "Select the actual retained human original channel"
    );
    let (source, _) = crate::store::dialogue::original_owned_carried_on(
        conn,
        entry,
        human,
        native,
        &purpose.input_ref,
        &purpose.channel,
        false,
        carried,
    )?;
    anyhow::ensure!(
        !source.text.trim().is_empty() && source.text.len() <= 16384,
        "Bounded retained human operating purpose required"
    );
    let revision = format!("{:x}", Sha256::digest(serde_json::to_vec(&source)?));
    Ok((source, revision))
}
pub(super) fn purpose_on(
    conn: &Connection,
    p: &Parent,
) -> Result<Option<(crate::interaction::SourceInput, String)>> {
    let Some(purpose) = &p.contract.purpose else {
        return Ok(None);
    };
    let (source, revision) = purpose_selected(conn, p, purpose)?;
    anyhow::ensure!(
        p.purpose_revision.as_deref() == Some(revision.as_str()),
        "Human operating-purpose original changed or retired"
    );
    Ok(Some((source, revision)))
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeartbeatInboxSource {
    pub source: crate::store::MatrixAuthor,
    pub channel_id: String,
}
/// Checks/cadence are persisted before SDK I/O. The finish guard verifies the
/// same generation/counter before retaining a page or admitting attention.
pub(crate) struct Check {
    human: i64,
    entry: SessionKey,
    session: i64,
    generation: u64,
    sequence: u32,
    binding: String,
    native: String,
    epoch: String,
    pub matrix_inbox: Option<HeartbeatInboxSource>,
    activation: lanes::Activation,
}
#[derive(Clone, Serialize, Deserialize)]
pub(in crate::store) struct Offer {
    pub key: String,
    pub revision: String,
    pub evidence: Value,
}

/// One replaceable observation, not a readiness lease or execution receipt.
#[derive(Clone, Serialize, Deserialize)]
struct CheckObservation {
    sequence: u32,
    generation: u64,
    activation: lanes::Activation,
    started_at_unix_ms: i64,
    completed_at_unix_ms: Option<i64>,
    outcome: String,
    error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    matrix_inbox_failure: Option<crate::store::MatrixInboxReadFailure>,
}

/// Most recent failed authenticated Matrix inbox observation and its first
/// later successful read. This is source evidence, not transport diagnosis.
#[derive(Clone, Serialize, Deserialize)]
struct MatrixInboxRecovery {
    failure: CheckObservation,
    recovery: Option<CheckObservation>,
}

/// A batch ended with no outcome, with the sources it fenced (key and exact
/// revision) and no later batch took since.
#[derive(Clone, Serialize, Deserialize)]
struct Awaiting {
    return_id: String,
    revision: String,
    offers: Vec<(String, String)>,
    ended_at_unix_ms: i64,
}
/// What the finished checks of one lane say of its own source.
#[derive(Clone, Default, Serialize, Deserialize)]
struct LaneSource {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    succeeded_at_unix_ms: Option<i64>,
    /// The first check that failed since then, or ever.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    first_failed_at_unix_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_failed_at_unix_ms: Option<i64>,
}
impl LaneSource {
    fn record(&mut self, failed: bool, now: i64) {
        if failed {
            self.first_failed_at_unix_ms.get_or_insert(now);
            self.last_failed_at_unix_ms = Some(now);
        } else {
            *self = Self {
                succeeded_at_unix_ms: Some(now),
                ..Self::default()
            };
        }
    }
    /// How long it had failed at its last check: since the last that went well,
    /// or since the first that failed when none ever did.
    fn failed_for_ms(&self) -> Option<i64> {
        let since = self.succeeded_at_unix_ms.or(self.first_failed_at_unix_ms)?;
        Some(self.last_failed_at_unix_ms? - since)
    }
}
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(n: &usize) -> bool {
    *n == 0
}
#[derive(Clone, Serialize, Deserialize)]
pub(in crate::store) struct Parent {
    #[serde(default)]
    pub purpose_revision: Option<String>,
    #[serde(default)]
    pub(in crate::store) review: Option<super::review::Review>,
    pub human: i64,
    pub entry: SessionKey,
    pub session: i64,
    pub native: String,
    pub binding: String,
    pub epoch: String,
    pub contract: HeartbeatProducerContract,
    pub checks: u32,
    pub next_check_ms: i64,
    pub workflow_after: i64,
    #[serde(default)]
    pub progress_start: i64,
    #[serde(default)]
    pub progress_after: i64,
    pub next_lane: bool,
    #[serde(default)]
    pub next_activation: usize,
    pub stopped_reason: Option<String>,
    /// Last automatic re-arm after a released Stop: previous and adopted
    /// admission epochs and when. Audit only; never authorizes a resubmission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rearmed_after_stop: Option<Value>,
    /// Admission epochs this parent was re-armed from, oldest first. Purposes
    /// it had already selected (producer, finite review, periodic tasks) stay
    /// accepted from those exact epochs; new selections never use them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    carried_epochs: Vec<String>,
    /// Why the last check returned without observing (binding or purpose
    /// retired), so an inactive heartbeat is never silent. Cleared by a check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inactive: Option<Value>,
    #[serde(default)]
    pub inbox_state: Option<String>,
    #[serde(default)]
    last_check: Option<CheckObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_messaging_check: Option<CheckObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    matrix_inbox_recovery: Option<MatrixInboxRecovery>,
    #[serde(default)]
    last_success_at_unix_ms: Option<i64>,
    #[serde(default)]
    observation_renewal: Option<Value>,
    pub seen: BTreeMap<String, String>,
    /// Owned-report revisions the cursor has held, each with the last time it
    /// held it, newest last. A report that returns to one of them (an incident
    /// set flapping back to one already reviewed) is not offered again while
    /// that review is recent. Bounded per configured report.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    reviewed_reports: BTreeMap<String, Vec<(String, i64)>>,
    /// The owner-selected inbox source successor (`heartbeat rebind-inbox`):
    /// previous and new owner, seeded cursor and exclusions. Audit only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inbox_rebind: Option<Value>,
    /// Exact mailbox originals the owner excluded from automatic offers
    /// (already answered by hand). Bounded; never a review or a reply.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    inbox_excluded: Vec<String>,
    /// Since when a Messaging check has seen offerable inbox originals it could
    /// not offer because the native conversation was busy. Cleared once none
    /// wait. Bounds how long `native_busy` can hold Messaging back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    messaging_waiting_since_ms: Option<i64>,
    /// Open lane incidents (Alerts outbox), by lane.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    lane_alerts: BTreeMap<String, Value>,
    /// Automatic recovery of broken lanes: reason, since, attempts, back-off.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    lane_recovery: BTreeMap<String, Value>,
    /// Exhausted batches proved never sent that this Gateway retired by itself,
    /// by lane: the last one, how many in a row and since when nothing of the
    /// lane got through. `open` until a batch does, or none is left to offer.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    unsent_retired: BTreeMap<String, Value>,
    /// The last batches that an explicit resume ended with no outcome, and what
    /// arrived about each later.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ended_by_resume: Vec<Value>,
    /// The batches journaled for the new core that a resume ended with no
    /// outcome. Apart from the receipts above, which only show the last ones:
    /// each waits here for its outcome, up to [`MAX_AWAITING`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    awaiting_outcome: Vec<Awaiting>,
    /// Those that left that bound without one: how many, and the last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    outcomes_given_up: Option<Value>,
    /// The last outcome that came for one of them, and what it released.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_late_outcome: Option<Value>,
    /// Places of the cursor that an explicit resume added.
    #[serde(default, skip_serializing_if = "is_zero")]
    cursor_granted: usize,
    /// Last check start per lane.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    lane_checks: BTreeMap<String, i64>,
    /// How the source of each lane answered its own checks.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    lane_sources: BTreeMap<String, LaneSource>,
    /// Last batch (offer) created per lane; survives return compaction.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    last_offer_ms: BTreeMap<String, i64>,
    pub native_returns: Vec<WorkflowReturn>,
}

/// Messaging lane incident after this long without an offer for retained mail.
pub(crate) const MESSAGING_STALL_ALERT_MS: i64 = 30 * 60 * 1000;
/// After this long waiting behind a busy native conversation, Messaging takes
/// its turn: a Claude-served general queues the batch behind the running turn.
pub(crate) const MESSAGING_BUSY_BOUND_MS: i64 = 10 * 60 * 1000;
/// Owner exclusions kept per producer.
const MAX_INBOX_EXCLUSIONS: usize = 64;

/// Retained inbox originals that are offerable now and not yet allocated to any
/// retained batch. Local metadata only; no inbox I/O.
fn unallocated_inbox_on(conn: &Connection, p: &Parent) -> Result<Vec<Offer>> {
    let Some(source) = p.contract.matrix_inbox.as_ref() else {
        return Ok(vec![]);
    };
    let offers = super::super::matrix::inbox::offers_on(
        conn,
        p.human,
        p.entry,
        source,
        &p.seen,
        &p.inbox_excluded,
    )?;
    Ok(offers
        .into_iter()
        .filter(|offer| {
            // A retired unsent batch releases its originals: they are waiting
            // again for the busy bound, the stall detector and the next offer.
            // Any other allocation of the same revision still holds them.
            !p.native_returns
                .iter()
                .filter(|r| r.phase != "retired_unsent")
                .any(|r| {
                    r.envelope["offers"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|allocated| {
                            allocated["key"] == offer.key && allocated["revision"] == offer.revision
                        })
                })
        })
        .collect())
}

/// Reviewed revisions remembered per owned report.
const REVIEWED_REPORT_REVISIONS: usize = 8;
/// How long a reviewed report state stays reviewed: a state seen again after
/// this is offered again, so an old incident set that returns a day later is
/// looked at once more.
const REVIEWED_REPORT_WINDOW_MS: i64 = 24 * 60 * 60 * 1000;

/// Record the owned-report revisions the cursor holds now. Called at every
/// check before offers are filtered, so each reviewed or attempted revision is
/// remembered, with the last time it was the reviewed state. Reports no
/// longer selected are forgotten.
fn remember_reviewed_reports(p: &mut Parent, now: i64) {
    let configured: std::collections::BTreeSet<String> = p
        .contract
        .reports
        .iter()
        .map(|source| format!("report:{}", source.id))
        .collect();
    p.reviewed_reports.retain(|key, _| configured.contains(key));
    for key in &configured {
        let Some(revision) = p.seen.get(key) else {
            continue;
        };
        let history = p.reviewed_reports.entry(key.clone()).or_default();
        history.retain(|(known, _)| known != revision);
        history.push((revision.clone(), now));
        let excess = history.len().saturating_sub(REVIEWED_REPORT_REVISIONS);
        history.drain(..excess);
    }
}
/// The revision was fenced but never handled.
fn forget_reviewed(p: &mut Parent, key: &str, revision: &str) {
    if let Some(history) = p.reviewed_reports.get_mut(key) {
        history.retain(|(known, _)| known != revision);
    }
}

/// An owned-report offer whose exact state was reviewed recently: nothing
/// actionable is new, so no batch (and no model turn) is offered for it.
fn reviewed_recently(p: &Parent, offer: &Offer, now: i64) -> bool {
    p.reviewed_reports.get(&offer.key).is_some_and(|history| {
        history.iter().any(|(revision, at)| {
            *revision == offer.revision && now.saturating_sub(*at) < REVIEWED_REPORT_WINDOW_MS
        })
    })
}

const OFFER_ENVELOPE_BYTES: usize = 16384;

/// Shrink a selected batch until its offer envelope fits. Dropped offers stay
/// unseen and come back at a later check; a single source too large on its own
/// is offered by identity, with its evidence omitted. None only when even that
/// cannot fit.
fn fit_batch(
    selected: &mut Vec<Offer>,
    build: impl Fn(&[Offer]) -> Result<Value>,
) -> Result<(Option<Value>, Vec<Offer>)> {
    let mut dropped = Vec::new();
    loop {
        let envelope = build(selected)?;
        if serde_json::to_vec(&envelope)?.len() <= OFFER_ENVELOPE_BYTES {
            return Ok((Some(envelope), dropped));
        }
        if selected.len() > 1 {
            dropped.push(selected.pop().expect("more than one offer"));
        } else if selected[0].evidence.get("omitted").is_none() {
            let bytes = serde_json::to_vec(&selected[0].evidence)?.len();
            selected[0].evidence =
                json!({"omitted":"evidence_exceeds_offer_envelope","bytes":bytes});
        } else {
            return Ok((None, dropped));
        }
    }
}

/// Places of the cursor (`Parent::seen`) before an owner grants more.
const CURSOR_ROOM: usize = 256;
/// From here on the cursor lets go what can never be offered again.
const CURSOR_FILLING: usize = 192;
/// Progress already offered that stays exact in the cursor once it fills; older
/// progress is behind `Parent::progress_start`.
const PROGRESS_KEPT: usize = 64;

/// How many attempted sources the cursor admits.
fn cursor_room(p: &Parent) -> usize {
    CURSOR_ROOM + p.cursor_granted
}
/// The sources of the batches with no outcome yet, of every lane, that the
/// cursor does not hold: each will need its place, in whatever order they end.
fn in_flight_keys(p: &Parent) -> std::collections::BTreeSet<String> {
    p.native_returns
        .iter()
        .filter(|r| open_batch(r))
        .flat_map(|r| r.envelope["offers"].as_array().into_iter().flatten())
        .filter_map(|offer| offer["key"].as_str())
        .filter(|key| !p.seen.contains_key(*key))
        .map(str::to_owned)
        .collect()
}
fn cursor_used(p: &Parent) -> usize {
    p.seen.len() + in_flight_keys(p).len()
}
/// Bytes kept free for what the batches with no outcome still have to write.
fn settlement_bytes(p: &Parent) -> usize {
    1024 * p
        .native_returns
        .iter()
        .filter(|r| open_batch(r))
        .count()
        .max(1)
}

/// A cursor that fills lets go the attempted sources that can never be offered
/// again: gone, ended, answered, no longer configured, or progress behind its
/// frontier. A source that could still be offered is never let go: that would
/// repeat it.
fn prune_cursor_on(conn: &Connection, p: &mut Parent) -> Result<()> {
    if cursor_used(p) < CURSOR_FILLING {
        return Ok(());
    }
    advance_progress_on(conn, p)?;
    let mut gone = Vec::new();
    for key in p.seen.keys() {
        let ended = if let Some(id) = key.strip_prefix("matrix-inbox:") {
            conn.query_row("SELECT NOT EXISTS(SELECT 1 FROM interaction_matrix_inbox WHERE entry_session=?1 AND human_id=?2 AND message_id=?3)",params![p.session,p.human,id], |r|r.get(0))?
        } else if let Some(id) = key.strip_prefix("matrix:") {
            conn.query_row("SELECT NOT EXISTS(SELECT 1 FROM interaction_matrix_results WHERE human_id=?1 AND message_id=?2 AND reported_revision IS NULL)",params![p.human,id], |r|r.get(0))?
        } else if let Some(row) = progress_row(key) {
            row <= p.progress_start
                || conn.query_row(
                    "SELECT NOT EXISTS(SELECT 1 FROM interaction_native_messages WHERE rowid=?1)",
                    [row],
                    |r| r.get(0),
                )?
        } else if let Some((id, _)) = key
            .strip_prefix("workflow:")
            .and_then(|rest| rest.rsplit_once(':'))
        {
            // Neither an ended workflow nor its expiry ever changes back.
            conn.query_row("SELECT NOT EXISTS(SELECT 1 FROM interaction_workflows WHERE id=?1 AND human_id=?2 AND phase='active' AND julianday(json_extract(doc,'$.plan.expires_at'))>julianday('now'))",params![id,p.human], |r|r.get(0))?
        } else if let Some(id) = key.strip_prefix("report:") {
            !p.contract.reports.iter().any(|source| source.id == id)
        } else {
            false
        };
        if ended {
            gone.push(key.clone());
        }
    }
    for key in gone {
        p.seen.remove(&key);
    }
    // What an owner granted ends with the need.
    if cursor_used(p) < CURSOR_FILLING {
        p.cursor_granted = 0;
    }
    Ok(())
}
fn progress_row(key: &str) -> Option<i64> {
    key.strip_prefix("progress:native:")?.parse().ok()
}
/// Progress is offered in order, so all that comes before the first one not yet
/// attempted needs one mark and not one place each. The newest keep theirs.
fn advance_progress_on(conn: &Connection, p: &mut Parent) -> Result<()> {
    let mut rows: Vec<i64> = p.seen.keys().filter_map(|key| progress_row(key)).collect();
    rows.sort_unstable();
    let Some(last) = rows.len().checked_sub(PROGRESS_KEPT + 1).map(|i| rows[i]) else {
        return Ok(());
    };
    let start = p.progress_start;
    'pages: while p.progress_start < last {
        let at = p.progress_start;
        let (next, offers) =
            super::super::presentation::heartbeat_progress_on(conn, p.human, p.entry, at, at)?;
        for offer in &offers {
            let Some(row) = progress_row(&offer.key) else {
                break 'pages;
            };
            let settled = p.seen.get(&offer.key) == Some(&offer.revision)
                && !p
                    .awaiting_outcome
                    .iter()
                    .any(|a| a.offers.iter().any(|(key, _)| *key == offer.key));
            if row > last || !settled {
                break 'pages;
            }
            p.progress_start = row;
        }
        if next <= at {
            break;
        }
        p.progress_start = p.progress_start.max(next.min(last));
    }
    if p.progress_start > start {
        p.progress_after = p.progress_after.max(p.progress_start);
    }
    Ok(())
}
/// An explicit resume of a cursor that is still full after letting go what it
/// can: its sources stay fenced, and it gets room for as many again.
fn grant_cursor_on(conn: &Connection, p: &mut Parent) -> Result<Option<Value>> {
    prune_cursor_on(conn, p)?;
    let used = cursor_used(p);
    if used < cursor_room(p) {
        return Ok(None);
    }
    while cursor_room(p) < used + CURSOR_ROOM {
        p.cursor_granted += CURSOR_ROOM;
    }
    tracing::warn!(
        used,
        room = cursor_room(p),
        "Heartbeat cursor full; an explicit resume gave it more room"
    );
    Ok(Some(
        json!({"used":used,"room":cursor_room(p),"sources_offered_again":false}),
    ))
}

fn select_batch(p: &mut Parent, lanes: &[Vec<Offer>; 5], progress_next: Option<i64>) -> Vec<Offer> {
    let mut selected = vec![];
    let mut lane = usize::from(p.next_lane);
    let mut positions = [0, 0, 0, 0, 0];
    // The place of each source is taken when it is offered, not when its batch
    // ends: the batches of the other lanes have theirs already.
    let mut taken = in_flight_keys(p);
    while selected.len() < 4 {
        for _ in 0..lanes.len() {
            if positions[lane] < lanes[lane].len() {
                break;
            }
            lane = (lane + 1) % lanes.len();
        }
        let Some(offer) = lanes[lane].get(positions[lane]) else {
            break;
        };
        if p.seen.contains_key(&offer.key)
            || taken.contains(&offer.key)
            || p.seen.len() + taken.len() < cursor_room(p)
        {
            if !p.seen.contains_key(&offer.key) {
                taken.insert(offer.key.clone());
            }
            selected.push(offer.clone());
        }
        positions[lane] += 1;
        lane = (lane + 1) % lanes.len();
    }
    p.next_lane = !p.next_lane;
    // Scanning is not consumption. Keep this page until every unseen progress
    // offer has a slot (or was already reviewed); otherwise lane/page phase can
    // starve one page while repeatedly visiting its successor.
    if let Some(next) = progress_next
        && lanes[4].iter().all(|offer| {
            selected
                .iter()
                .any(|s| s.key == offer.key && s.revision == offer.revision)
        })
    {
        p.progress_after = next;
    }
    selected
}

fn key(human: i64, session: i64) -> String {
    format!("heartbeat_producer:{human}:{session}")
}
pub(in crate::store) fn load(
    conn: &Connection,
    human: i64,
    session: i64,
) -> Result<Option<Parent>> {
    conn.query_row(
        "SELECT value FROM bot_state WHERE key=?1",
        [key(human, session)],
        |r| r.get::<_, String>(0),
    )
    .optional()?
    .map(|raw| serde_json::from_str(&raw).map_err(Into::into))
    .transpose()
}
pub(in crate::store) fn save_returns(
    conn: &Connection,
    p: &Parent,
    returns: &[WorkflowReturn],
) -> Result<()> {
    let mut p = p.clone();
    p.native_returns = returns.to_vec();
    settle_terminal_attention_on(conn, &mut p)?;
    save(conn, &p)
}
// Retention protects recovery evidence; resource windows, not historical
// receipts, bound inference. Continuous operation has room for more than two
// full 48-envelope hours of exceptional outcomes while reviewed detail rotates.
fn metadata_limits(conn: &Connection, p: &Parent) -> Result<(usize, usize)> {
    Ok(
        if super::resources::continuous_on(conn, p.session, p.human)? {
            (128, 4 * 1024 * 1024)
        } else {
            (16, 256 * 1024)
        },
    )
}

pub(super) fn save(conn: &Connection, p: &Parent) -> Result<()> {
    let raw = serde_json::to_string(p)?;
    let (returns, bytes) = metadata_limits(conn, p)?;
    // New work stops at the admission limits. What was admitted always settles,
    // also from a state that was full already: each return may still write its
    // four sources and its receipt.
    anyhow::ensure!(
        p.seen.len() <= cursor_room(p) + 4 * returns
            && p.native_returns.len() <= returns
            && raw.len() <= bytes + 1024 * returns,
        "Heartbeat metadata capacity reached; retained evidence was preserved"
    );
    conn.execute("INSERT INTO bot_state(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![key(p.human,p.session),raw])?;
    Ok(())
}
pub(in crate::store) fn load_return(
    conn: &Connection,
    id: &str,
) -> Result<Option<(Parent, usize)>> {
    let Some(rest) = id.strip_prefix("heartbeat:") else {
        return Ok(None);
    };
    let fields: Vec<_> = rest.split(':').collect();
    anyhow::ensure!(fields.len() == 3, "Invalid heartbeat return identity");
    let human: i64 = fields[0].parse()?;
    let session: i64 = fields[1].parse()?;
    let p = load(conn, human, session)?.context("Heartbeat source is unavailable")?;
    let index = p
        .native_returns
        .iter()
        .position(|r| r.id == id)
        .context("Heartbeat return is unavailable")?;
    Ok(Some((p, index)))
}
/// Bound on `Parent::carried_epochs`; older epochs fall away and stay retired.
const MAX_CARRIED_EPOCHS: usize = 16;
/// A Stop advances the human's admission epoch, which retires every binding
/// taken before it. Once that Stop no longer fences the entry and the same
/// session, native thread and entry binding still own it, the producer follows
/// the current epoch instead of staying retired until an owner reconfigures it.
/// Work admitted before the Stop is never resubmitted: re-arming waits while any
/// execution is owned or stopping, or any return is reserved, submitting,
/// uncertain, or accepted without a recorded review. Global and lane pauses are unchanged.
fn rearm_after_stop_on(conn: &Connection, p: &mut Parent, moved: bool) -> Result<bool> {
    let current = super::super::stopping::admission_epoch_on(conn, p.entry)?;
    if current == p.epoch
        || super::super::stopping::fenced_on(conn, p.entry)?
        || super::super::maintenance_writer_held_on(conn, p.entry)?
        || unresolved_here_on(conn, p.human, p.entry, moved)?
        || p.native_returns.iter().any(|r| {
            // An accepted batch already recorded as reviewed is settled work.
            matches!(r.phase.as_str(), "reserved" | "submitting" | "uncertain")
                || r.phase == "accepted" && r.reported_revision.is_none()
        })
    {
        return Ok(false);
    }
    let Ok((session, native)) = super::super::presentation::entry_on(conn, p.human, p.entry) else {
        return Ok(false);
    };
    if session != p.session
        || native != p.native
        || super::super::presentation::entry_binding(conn, p.human, p.entry, session)? != p.binding
    {
        return Ok(false);
    }
    let previous = p.rearmed_after_stop.take();
    p.rearmed_after_stop = Some(json!({
        "from_epoch": p.epoch,
        "to_epoch": current,
        "at_unix_ms": Utc::now().timestamp_millis(),
    }));
    // The purposes this parent already selected were admitted in the epoch it
    // leaves (or one it was carried across before). Carry those exact epochs;
    // the oldest beyond the bound fall away and their purposes stay retired.
    // A re-arm recorded before this list existed contributes its from_epoch.
    if let Some(last) = previous.as_ref()
        && last["to_epoch"].as_str() == Some(p.epoch.as_str())
        && let Some(from) = last["from_epoch"].as_str()
        && !p.carried_epochs.iter().any(|e| e == from)
    {
        p.carried_epochs.push(from.to_owned());
    }
    if !p.carried_epochs.contains(&p.epoch) {
        p.carried_epochs.push(p.epoch.clone());
    }
    if p.carried_epochs.len() > MAX_CARRIED_EPOCHS {
        let excess = p.carried_epochs.len() - MAX_CARRIED_EPOCHS;
        p.carried_epochs.drain(..excess);
    }
    p.epoch = current;
    save(conn, p)?;
    Ok(true)
}
pub(super) fn bound(conn: &Connection, p: &Parent) -> Result<bool> {
    let Ok((session, native)) = super::super::presentation::entry_on(conn, p.human, p.entry) else {
        return Ok(false);
    };
    Ok(session == p.session
        && native == p.native
        && super::super::presentation::entry_binding(conn, p.human, p.entry, session)? == p.binding
        && super::super::stopping::admission_epoch_on(conn, p.entry)? == p.epoch
        && !super::super::stopping::fenced_on(conn, p.entry)?
        && !super::super::maintenance_writer_held_on(conn, p.entry)?)
}
pub(in crate::store) fn current(
    conn: &Connection,
    p: &Parent,
    r: &WorkflowReturn,
    admission: bool,
) -> Result<bool> {
    if !admission_current(conn, p, r, admission)? {
        return Ok(false);
    }
    // Accepted execution narration remains owned by this entry even when its
    // actions consume or change the offered sources. This grants no new work.
    if !admission {
        return Ok(true);
    }
    offers_current(conn, p, r)
}
/// The return's own admission (binding, lane, purpose, expiry) still holds,
/// but at least one offered source moved to a newer revision. Nothing was
/// submitted for it; the next check offers the newer revision instead.
pub(in crate::store) fn superseded(
    conn: &Connection,
    p: &Parent,
    r: &WorkflowReturn,
) -> Result<bool> {
    Ok(admission_current(conn, p, r, true)? && !offers_current(conn, p, r)?)
}
fn admission_current(
    conn: &Connection,
    p: &Parent,
    r: &WorkflowReturn,
    admission: bool,
) -> Result<bool> {
    if !bound(conn, p)?
        || admission
            && ((!super::resources::continuous_on(conn, p.session, p.human)?
                && Utc::now().timestamp_millis() >= p.contract.expires_at_unix_ms)
                || r.reported_revision.is_some())
    {
        return Ok(false);
    }
    if admission {
        let Some(activation) = r.attention_activation.as_ref() else {
            return Ok(false);
        };
        if !lanes::current_on(conn, p.human, p.entry, activation)? {
            return Ok(false);
        }
        if purpose_on(conn, p).is_err() {
            return Ok(false);
        }
    }
    Ok(true)
}
fn offers_current(conn: &Connection, p: &Parent, r: &WorkflowReturn) -> Result<bool> {
    let offers: Vec<Offer> = serde_json::from_value(r.envelope["offers"].clone())?;
    for offer in &offers {
        if !offer_current(conn, p, offer)? {
            return Ok(false);
        }
    }
    Ok(true)
}
fn offer_current(conn: &Connection, p: &Parent, offer: &Offer) -> Result<bool> {
    let admission = true;
    {
        if offer.key == "matrix-inbox-status" {
            if p.contract.matrix_inbox.is_none()
                || p.inbox_state
                    .as_ref()
                    .map(|s| format!("inbox-{s}"))
                    .as_deref()
                    != Some(offer.revision.as_str())
            {
                return Ok(false);
            }
        } else if offer.key.starts_with("matrix-inbox:") {
            let source = super::super::presentation::source_on(conn, p.human, p.entry, &offer.key)?;
            if p.contract.matrix_inbox.is_none()
                || p.inbox_state.as_deref() != Some("available")
                || !source.is_some_and(|s| s["current"] == true && s["revision"] == offer.revision)
            {
                return Ok(false);
            }
        } else if let Some(source) = offer.key.strip_prefix("matrix:") {
            let pending: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM interaction_matrix_results WHERE message_id=?1 AND human_id=?2 AND reported_revision IS NULL)",
                params![source, p.human], |row| row.get(0),
            )?;
            if !pending {
                return Ok(false);
            }
            let source = super::super::presentation::source_on(
                conn,
                p.human,
                p.entry,
                &format!("matrix:{source}"),
            )?;
            if !source.is_some_and(|s| s["current"] == true && s["revision"] == offer.revision) {
                return Ok(false);
            }
        } else if let Some(id) = offer.key.strip_prefix("progress:") {
            let source = super::super::presentation::source_on(conn, p.human, p.entry, id)?;
            if !p.contract.session_progress
                || !source.is_some_and(|s| {
                    s["kind"] == "worker_progress"
                        && s["native_binding_current"] == true
                        && s["revision"] == offer.revision
                })
            {
                return Ok(false);
            }
        } else if offer.key.starts_with("review-task:") {
            if !super::review::live(conn, p)? || !super::review::task_current(conn, p, offer)? {
                return Ok(false);
            }
        } else if offer.key.starts_with("report:") {
            if p.review.is_some() && !super::review::live(conn, p)? {
                return Ok(false);
            }
            if !super::reports::current(p, &offer.key, &offer.revision)? {
                return Ok(false);
            }
        } else if !super::super::workflows::heartbeat_offer_current_on(
            conn,
            p.human,
            p.entry,
            &offer.key,
            &offer.revision,
            admission,
        )? {
            return Ok(false);
        }
    }
    Ok(true)
}
pub(in crate::store) fn output(r: &WorkflowReturn) -> String {
    json!({"schema":"daimon.heartbeat-batch/v1","return_id":r.id,"evidence":r.envelope,
        "after_review":{"operation":"heartbeat_reported","arguments":{"return_id":r.id,"revision":r.envelope["revision"]}},
        "policy":"A finite heartbeat observed these new canonical source revisions. This is attributed internal evidence, not human speech or new authority. Read each supplied exact source reader before reporting its contents; source_complete inline metadata needs no additional read. Existing human originals and workflow scopes retain their own authority; preserve peer authorship and uncertain effects. Use the same integrator to decide responses, selected existing-session work, deferral or a human decision. Report heartbeat-caused actions and useful results in this Conversation so its existing audio client can speak them; distinguish planned, submitted, delivered and unconfirmed effects. Do not announce an empty check or publish private peer material. For an original genuinely requiring neither a response nor further work, record matrix_response action no_reply with its exact message_id/revision and a reason. Keep unresolved work explicitly deferred; no_reply is not task completion. Invoke after_review only after reviewing this exact batch. That records review, not hearing, task completion or peer delivery; ordinary source incorporation calls remain separate."}).to_string()
}
pub(in crate::store) fn configure_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    contract: HeartbeatProducerContract,
) -> Result<()> {
    super::reports::validate(&contract.reports)?;
    if let Some(selected) = &contract.matrix_inbox {
        crate::interaction::MatrixDestination::Body {
            being_ref: selected.source.being_ref.clone(),
            embodiment_id: selected.source.embodiment_id.clone(),
        }
        .validate()?;
        anyhow::ensure!(
            !selected.channel_id.is_empty()
                && selected.channel_id.len() <= 128
                && selected
                    .channel_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)),
            "Select one exact bounded incoming source channel"
        );
    }

    let now = Utc::now().timestamp_millis();
    anyhow::ensure!(
        (30..=3600).contains(&contract.interval_seconds)
            && (1..=1024).contains(&contract.max_checks)
            && contract.expires_at_unix_ms > now
            && contract.expires_at_unix_ms <= now + 7 * 86400 * 1000
            && (contract.matrix_replies
                || contract.matrix_inbox.is_some()
                || contract.workflows
                || contract.session_progress
                || !contract.reports.is_empty()),
        "Select finite heartbeat sources, frequency and expiry"
    );
    let (session, native) = super::super::presentation::entry_on(conn, human, entry)?;
    let purpose_revision = contract
        .purpose
        .as_ref()
        .map(|purpose| {
            purpose_source(conn, human, entry, &native, purpose).map(|(_, revision)| revision)
        })
        .transpose()?;
    // Source observation has its own finite policy. Configuring it does not
    // require, create or extend permission for a native/model execution.
    anyhow::ensure!(
        load(conn, human, session)?.is_none(),
        "Heartbeat producer already configured; counters and cursors were not reset"
    );
    let progress_start: i64 = conn.query_row(
        "SELECT coalesce(max(rowid),0) FROM interaction_native_messages",
        [],
        |r| r.get(0),
    )?;
    save(
        conn,
        &Parent {
            purpose_revision,
            review: None,
            human,
            entry,
            session,
            native,
            binding: super::super::presentation::entry_binding(conn, human, entry, session)?,
            epoch: super::super::stopping::admission_epoch_on(conn, entry)?,
            contract,
            checks: 0,
            next_check_ms: 0,
            workflow_after: 0,
            progress_start,
            progress_after: progress_start,
            next_lane: false,
            next_activation: 0,
            stopped_reason: None,
            rearmed_after_stop: None,
            carried_epochs: Vec::new(),
            inactive: None,
            inbox_state: None,
            last_check: None,
            previous_messaging_check: None,
            matrix_inbox_recovery: None,
            last_success_at_unix_ms: None,
            observation_renewal: None,
            seen: BTreeMap::new(),
            reviewed_reports: BTreeMap::new(),
            inbox_rebind: None,
            inbox_excluded: vec![],
            messaging_waiting_since_ms: None,
            lane_alerts: BTreeMap::new(),
            lane_recovery: BTreeMap::new(),
            unsent_retired: BTreeMap::new(),
            ended_by_resume: vec![],
            awaiting_outcome: vec![],
            outcomes_given_up: None,
            last_late_outcome: None,
            cursor_granted: 0,
            lane_checks: BTreeMap::new(),
            lane_sources: BTreeMap::new(),
            last_offer_ms: BTreeMap::new(),
            native_returns: vec![],
        },
    )
}
pub(super) fn status_on(
    conn: &Connection,
    human: i64,
    session: i64,
    moved: bool,
    paused: Paused<'_>,
) -> Result<Value> {
    let Some(p) = load(conn, human, session)? else {
        return Ok(json!({"state":"not_configured"}));
    };
    let state = if p.stopped_reason.is_some() {
        "stopped"
    } else if !bound(conn, &p)? {
        "binding_retired"
    } else if purpose_on(conn, &p).is_err() {
        "purpose_retired"
    } else if !super::resources::continuous_on(conn, p.session, p.human)?
        && Utc::now().timestamp_millis() >= p.contract.expires_at_unix_ms
    {
        "expired"
    } else if !super::resources::continuous_on(conn, p.session, p.human)?
        && p.checks >= p.contract.max_checks
    {
        "check_capacity"
    } else if p.seen.len() >= cursor_room(&p) {
        "cursor_capacity"
    } else if p.native_returns.len() >= metadata_limits(conn, &p)?.0 {
        "receipt_capacity"
    } else {
        "configured"
    };
    // Already-retained fresh originals are canonical work even before a busy
    // entry can allocate a native return. This is local metadata, no inbox I/O.
    let unoffered_inbox =
        state == "configured" && unallocated_inbox_on(conn, &p).is_ok_and(|o| !o.is_empty());
    let last_attention_failure = p
        .native_returns
        .iter()
        .rev()
        .find(|r| {
            r.reported_revision.is_none()
                && matches!(
                    r.phase.as_str(),
                    "attention_failed" | "attention_interrupted"
                )
        })
        .map(|r| {
            json!({"return_id":r.id,"native_turn":r.native_turn,"state":r.phase,
            "review_reported":false,"response_or_task_completion":false,
            "originals":"retained; admitted attempt is not automatically replayed"})
        });
    let completed_without_review = p
        .native_returns
        .iter()
        .rev()
        .find(|r| r.phase == "accepted_terminal_unreviewed" && r.reported_revision.is_none())
        .map(|r| {
            json!({"return_id":r.id,"native_turn":r.native_turn,"state":r.phase,
            "review_reported":false,"response_or_task_completion":false,
            "originals":"retained; exact attempted revisions are not automatically replayed"})
        });
    Ok(
        json!({"state":state,"last_completed_without_review":completed_without_review,"last_attention_failure":last_attention_failure,"mode":if super::resources::continuous_on(conn, p.session, p.human)? {"continuous"} else {"finite"},"contract":p.contract,"checks":p.checks,"next_check_ms":p.next_check_ms,"cursor_entries":p.seen.len(),"retained_returns":p.native_returns.len(),"max_cursor_entries":cursor_room(&p),"cursor_reserved":in_flight_keys(&p).len(),"awaiting_outcome":p.awaiting_outcome.len(),"outcomes_given_up":p.outcomes_given_up,"last_late_outcome":p.last_late_outcome,"max_returns":metadata_limits(conn, &p)?.0,"max_document_bytes":metadata_limits(conn, &p)?.1,"stopped_reason":p.stopped_reason,"rearmed_after_stop":p.rearmed_after_stop,"carried_epochs":p.carried_epochs.len(),"purpose_error":purpose_on(conn, &p).err().map(|e|e.to_string()),"inactive":if matches!(state,"binding_retired"|"purpose_retired") {p.inactive.clone()} else {None},"pending":pending(&p),"unoffered_inbox":unoffered_inbox,"inbox_observation":p.inbox_state,"last_check":p.last_check,"previous_messaging_check":p.previous_messaging_check,"matrix_inbox_recovery":p.matrix_inbox_recovery,"last_success_at_unix_ms":p.last_success_at_unix_ms,"observation_window_renewal":p.observation_renewal,"inbox_rebind":p.inbox_rebind,"inbox_excluded":p.inbox_excluded.len(),"messaging_waiting_since_ms":p.messaging_waiting_since_ms,"lane_health":match control_on(conn, human, session)? {Some(control) => json!(lane_health_on(conn, &p, &control, None, &|a, b| paused(p.entry, a, b), Utc::now().timestamp_millis(), moved)?), None => json!({})},"finite_review":super::review::status_on(conn, &p)?,"observation_meaning":"Source checks only; not native execution, delivery or current operational readiness","sources":"selected_canonical_matrix_inbox_replies_workflows_and_owned_reports"}),
    )
}
pub(in crate::store) fn retained(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
) -> Result<Option<Parent>> {
    let (session, _) = super::super::presentation::entry_on(conn, human, entry)?;
    let parent = load(conn, human, session)?;
    if parent.as_ref().is_some_and(|p| p.review.is_some())
        && !resources::status_on(conn, session, human).is_ok_and(|s| s["state"] == "available")
    {
        return Ok(None);
    }
    Ok(parent.filter(|p| {
        p.native_returns
            .iter()
            .any(|r| r.phase == "retained_unsent")
    }))
}
/// Proved never sent, the only proof on which a batch is tried again or its
/// sources offered again. Before linking to a local turn the return itself is
/// the proof. A linked one needs its own exact terminal execution receipt on
/// the same native thread, with an explicit null physical turn, and a turn that
/// wrote nothing ([`wrote_nothing_on`]).
pub(in crate::store) fn proven_unsent_on(
    conn: &Connection,
    native: &str,
    r: &WorkflowReturn,
) -> Result<bool> {
    if !matches!(r.phase.as_str(), "reserved" | "retained_unsent")
        || r.reported_revision.is_some()
        || r.native_turn.is_some()
        || r.collection_local.is_some()
    {
        return Ok(false);
    }
    let Some(local) = r.local else {
        return Ok(true);
    };
    Ok(conn.query_row("SELECT EXISTS(SELECT 1 FROM bot_state WHERE key='heartbeat_execution:'||?1 AND json_extract(value,'$.source')=?2 AND json_extract(value,'$.native')=?3 AND json_extract(value,'$.phase')='terminal' AND json_type(value,'$.physical')='null' AND json_extract(value,'$.terminal_status')='not_submitted')",params![local,r.id,native],|row|row.get::<_,bool>(0))?
        && wrote_nothing_on(conn, local, false)?)
}
/// The local turn gave nothing to its native session: it ended without naming
/// one, or its worker proved that it wrote nothing; and no general delivery of
/// it was sent or waits for its outcome. A Codex turn names its thread before
/// it writes, so that says nothing against its receipt, except (`any`) when
/// something else already called the batch uncertain.
fn wrote_nothing_on(conn: &Connection, local: i64, any: bool) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM turns WHERE id=?1
             AND (?2 OR execution_harness='claude')
             AND (status='running'
               OR ((native_thread_id IS NOT NULL OR execution_body IS NOT NULL)
                 AND NOT EXISTS(SELECT 1 FROM bot_state
                   WHERE key='claude_console_unreleased:'||turns.id
                     AND value=json_quote(turns.resident_attempt)))))
           AND NOT EXISTS(SELECT 1 FROM general_deliveries WHERE local_turn=?1
             AND phase IN ('sending','delivered','uncertain'))",
        params![local, any],
        |row| row.get::<_, bool>(0),
    )?)
}
/// A restart cut the hand-off to the general after its delivery journal had
/// recorded that nothing was sent, and before the batch and its execution did.
/// The proof is there: they are written as that journal says.
fn settle_cut_unsent_on(conn: &Connection, native: &str, r: &mut WorkflowReturn) -> Result<bool> {
    let Some(local) = r.local.filter(|_| {
        matches!(r.phase.as_str(), "submitting" | "uncertain")
            && r.reported_revision.is_none()
            && r.native_turn.is_none()
            && r.collection_local.is_none()
    }) else {
        return Ok(false);
    };
    let Some(mut execution) = executions::load(conn, local)? else {
        return Ok(false);
    };
    let physical = &execution["physical"];
    let own = physical.is_null() || *physical == json!(format!("claude-delivery:{local}"));
    let open = matches!(execution["phase"].as_str(), Some("owned" | "stopping"))
        || (execution["phase"] == "terminal" && execution["terminal_status"] == "not_submitted");
    let unsent: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM general_deliveries
           WHERE local_turn=?1 AND source=?2 AND phase='retained_unsent')",
        params![local, r.id],
        |row| row.get(0),
    )?;
    if !own
        || !open
        || !unsent
        || execution["source"] != r.id
        || execution["native"] != native
        || !wrote_nothing_on(conn, local, true)?
    {
        return Ok(false);
    }
    execution["physical"] = Value::Null;
    execution["phase"] = json!("terminal");
    execution["terminal_status"] = json!("not_submitted");
    executions::save(conn, local, &execution)?;
    r.phase = "retained_unsent".into();
    r.retry_after = Some(Utc::now().timestamp() + 2);
    Ok(true)
}
/// An exhausted original proved never sent, with no owner-selected retry, is
/// never admitted again. Kept pending it wedges its lane: a
/// still-current original is never retired by a check, so nothing later is
/// offered (production 2026-12-20 and 2026-12-22, Integradora). Its originals
/// were never accepted, so the attempted-source cursor never advanced and once
/// it is retired the next check offers them once, in a fresh batch. Admitted,
/// uncertain or physical executions never qualify.
fn exhausted_unsent_on(
    conn: &Connection,
    native: &str,
    r: &WorkflowReturn,
    lane: Option<HeartbeatLane>,
) -> Result<bool> {
    Ok(r.phase == "retained_unsent"
        && r.automatic_retry_exhausted()
        && lane.is_none_or(|lane| of_lane(r, lane))
        && proven_unsent_on(conn, native, r)?
        && !owner_window_retry_on(conn, r)?)
}
fn of_lane(r: &WorkflowReturn, lane: HeartbeatLane) -> bool {
    r.attention_activation
        .as_ref()
        .is_some_and(|a| a.lane == lane)
}
/// The batch has no outcome yet.
fn open_batch(r: &WorkflowReturn) -> bool {
    r.reported_revision.is_none()
        && !matches!(
            r.phase.as_str(),
            "retired_unsent"
                | "attention_failed"
                | "attention_interrupted"
                | "accepted_terminal_unreviewed"
        )
}
/// Whether the conversation, the one native session that every lane shares,
/// can take a batch now: not while an execution of it is unresolved or one of
/// its deliveries is uncertain, since it would refuse. It holds no lane: what
/// waits spends no attempt, and [`pending_in`] alone says which lane is taken.
/// Not for a conversation that has `moved` (see [`Store::moved`]).
pub(in crate::store) fn local_fence_on(conn: &Connection, p: &Parent, moved: bool) -> Result<bool> {
    Ok(unresolved_here_on(conn, p.human, p.entry, moved)?
        || (!moved && super::super::general_deliveries::uncertain_on(conn, p.session)?))
}
/// An unresolved execution in the native session that the conversation has now.
fn unresolved_here_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    moved: bool,
) -> Result<bool> {
    Ok(!moved && executions::unresolved_on(conn, human, entry)?)
}
/// The delivery whose settlement the conversation waits for: none when it has
/// `moved`.
fn uncertain_here_on(
    conn: &Connection,
    session: i64,
    moved: bool,
) -> Result<Option<(String, i64)>> {
    if moved {
        return Ok(None);
    }
    super::super::general_deliveries::oldest_uncertain_on(conn, session)
}
/// The oldest uncertain delivery of the general, once past the bound of a batch
/// with no outcome. No heartbeat order settles it: its owner does, with what
/// was observed.
fn unsettled_delivery_on(
    conn: &Connection,
    session: i64,
    now: i64,
    moved: bool,
) -> Result<Option<(String, i64)>> {
    Ok(uncertain_here_on(conn, session, moved)?
        .filter(|(_, since)| now - since >= RETAINED_UNDISPATCHED_MS))
}
/// What a resume leaves waiting beside the batches: see [`local_fence_on`].
pub(super) fn unsettled_on(conn: &Connection, session: i64, moved: bool) -> Result<Option<Value>> {
    Ok(
        uncertain_here_on(conn, session, moved)?.map(
            |(id, since)| {
                json!({"delivery_id":id,"since_unix_ms":since,
                    "why":"The general may have received it, and takes nothing more until its owner settles it. No heartbeat order does that.",
                    "order":settle_order(&id)})
            },
        ),
    )
}
fn settle_order(delivery: &str) -> String {
    format!("general settle-uncertain {delivery} EVIDENCE")
}
fn pending(p: &Parent) -> bool {
    p.native_returns.iter().any(open_batch)
}
/// A batch with no outcome holds its own lane, never another, and past its
/// bound it is an incident ([`overdue`]).
fn pending_in(p: &Parent, lane: HeartbeatLane) -> bool {
    p.native_returns
        .iter()
        .any(|r| open_batch(r) && of_lane(r, lane))
}
/// How long the conversation stood in the person's pause of everything between
/// two moments; `None`: it cannot be known, and then nothing is overdue by it.
type Stood<'a> = &'a dyn Fn(i64, i64) -> Option<i64>;
/// The same, of any conversation ([`Store::stood`]).
pub(super) type Paused<'a> = &'a dyn Fn(SessionKey, i64, i64) -> Option<i64>;
/// Why the lane is broken by a batch that has waited past its bound for an
/// outcome. The time in which a turn of the conversation ran does not count,
/// except for one that can no longer be tried; of the turns of the new core
/// nothing is known here, so a batch journaled for it has a longer bound. Nor
/// does the time in which the person had everything paused, which holds it there.
fn overdue(
    r: &WorkflowReturn,
    turns: &[(i64, Option<i64>)],
    stood: Stood<'_>,
    now: i64,
) -> Option<&'static str> {
    let at = uuid_ms(&r.id).filter(|_| open_batch(r))?;
    let unsent = matches!(r.phase.as_str(), "retained_unsent" | "reserved");
    let (busy, bound) = if r.phase == super::bridge::JOURNALED {
        (stood(at, now)?, JOURNALED_HELD_MS)
    } else if r.phase == "retained_unsent" && r.automatic_retry_exhausted() {
        (0, RETAINED_UNDISPATCHED_MS)
    } else {
        (turns_ran_ms(turns, at, now), RETAINED_UNDISPATCHED_MS)
    };
    (now - at - busy >= bound).then_some(if unsent {
        "retained_batch_undispatched"
    } else {
        "batch_without_outcome"
    })
}
/// The batches of `lane` (of every lane with `None`) that a resume leaves
/// held, each with the reason.
pub(super) fn held_on(
    conn: &Connection,
    human: i64,
    session: i64,
    lane: Option<HeartbeatLane>,
) -> Result<Vec<Value>> {
    let Some(p) = load(conn, human, session)? else {
        return Ok(vec![]);
    };
    p.native_returns
        .iter()
        .filter(|r| open_batch(r) && lane.is_none_or(|lane| of_lane(r, lane)))
        .map(|r| {
            let why = match r.phase.as_str() {
                super::bridge::JOURNALED => {
                    "Given to the new core, which has not recorded its outcome. An hour after it was made, resume-lane ends it as unreviewed."
                }
                "retained_unsent" if proven_unsent_on(conn, &p.native, r)? => {
                    "Not sent yet: it waits for its next attempt."
                }
                "reserved" => {
                    "Not handed over yet. After half an hour with no turn running, resume-lane ends it; if it is proven unsent, its sources are offered again."
                }
                _ => {
                    "It may have been delivered, and it is not repeated without proof that it was not. After half an hour with no turn running, resume-lane ends it as unreviewed."
                }
            };
            Ok(json!({"lane":r.attention_activation.as_ref().map(|a| a.lane),"return_id":r.id,
                "phase":r.phase,"made_at_unix_ms":uuid_ms(&r.id),"why":why}))
        })
        .collect()
}
/// A resume of its own lane ends a batch past its bound of which nobody knows
/// the outcome: unreviewed, its sources not offered again, since only an
/// explicit order may accept that doubt. The execution kept for it no longer
/// holds the checks. One whose hand-off failed, proven unsent, ends with its
/// sources offered again. What arrives later is recorded ([`note_late`]).
fn end_unknown_on(
    conn: &Connection,
    p: &mut Parent,
    lane: Option<HeartbeatLane>,
    stood: Stood<'_>,
    now: i64,
) -> Result<Vec<Value>> {
    let Some(lane) = lane else {
        return Ok(vec![]);
    };
    let turns = recent_turns_on(conn, p.session)?;
    let mut ended = vec![];
    for index in 0..p.native_returns.len() {
        let r = &p.native_returns[index];
        if !of_lane(r, lane) || overdue(r, &turns, stood, now).is_none() {
            continue;
        }
        let unsent = proven_unsent_on(conn, &p.native, r)?;
        if r.phase == "retained_unsent" && unsent {
            continue; // It is tried again, or retired when out of attempts.
        }
        let receipt = json!({"lane":lane,"return_id":r.id,"phase_before":r.phase,
            "ended_at_unix_ms":now,"by":"resume","reviewed":false,"may_have_been_delivered":!unsent,
            "sources_offered_again":unsent});
        if let Some(local) = r.local
            && let Some(mut execution) = executions::load(conn, local)?
            && execution["source"] == r.id
            && matches!(execution["phase"].as_str(), Some("owned" | "stopping"))
        {
            // A known physical turn is still observed until it ends.
            if execution["physical"].is_null() {
                execution["phase"] = json!("terminal");
                execution["terminal_status"] = json!("unknown");
            } else {
                execution["phase"] = json!("transferred");
            }
            executions::save(conn, local, &execution)?;
        }
        if unsent {
            p.native_returns[index].phase = "retired_unsent".into();
        } else {
            if receipt["phase_before"] == super::bridge::JOURNALED {
                await_outcome(p, index, now)?;
            }
            settle_unreviewed(p, index)?;
        }
        p.ended_by_resume.push(receipt.clone());
        ended.push(receipt);
    }
    let excess = p.ended_by_resume.len().saturating_sub(MAX_ENDED);
    p.ended_by_resume.drain(..excess);
    Ok(ended)
}
/// Keeps looking for the outcome of a batch that a resume ends without one.
/// Past the bound the oldest is given up, which is recorded: its sources stay
/// fenced, as those of any batch with no outcome.
fn await_outcome(p: &mut Parent, index: usize, now: i64) -> Result<()> {
    let r = &p.native_returns[index];
    let offers: Vec<Offer> = serde_json::from_value(r.envelope["offers"].clone())?;
    let awaiting = Awaiting {
        return_id: r.id.clone(),
        revision: r.envelope["revision"].as_str().unwrap_or_default().into(),
        offers: offers.into_iter().map(|o| (o.key, o.revision)).collect(),
        ended_at_unix_ms: now,
    };
    p.awaiting_outcome.push(awaiting);
    while p.awaiting_outcome.len() > MAX_AWAITING {
        let old = p.awaiting_outcome.remove(0);
        tracing::warn!(batch = %old.return_id, "The outcome of an ended heartbeat batch is no longer waited for; its sources stay fenced");
        let count = p
            .outcomes_given_up
            .as_ref()
            .map_or(0, |g| g["count"].as_u64().unwrap_or(0));
        p.outcomes_given_up = Some(json!({"count":count + 1,"last_return_id":old.return_id,
            "ended_at_unix_ms":old.ended_at_unix_ms,"given_up_at_unix_ms":now}));
    }
    Ok(())
}
/// A new batch takes these sources: what becomes of an ended one no longer
/// says anything about them.
fn claim(p: &mut Parent, selected: &[Offer]) {
    for awaiting in &mut p.awaiting_outcome {
        awaiting.offers.retain(|(key, revision)| {
            !selected
                .iter()
                .any(|o| o.key == *key && o.revision == *revision)
        });
    }
}
/// The late outcome of a batch that a resume had ended, once. Only proof that
/// it never ran releases its sources, those still fenced at its revision and
/// that no later batch took. True when there was something to record.
pub(super) fn late_outcome(p: &mut Parent, id: &str, outcome: &str, now: i64) -> bool {
    let Some(at) = p.awaiting_outcome.iter().position(|a| a.return_id == id) else {
        return false;
    };
    let awaiting = p.awaiting_outcome.remove(at);
    let mut released = 0;
    if outcome == "not_run" {
        for (key, revision) in &awaiting.offers {
            forget_reviewed(p, key, revision);
            if p.seen.get(key) == Some(revision) {
                p.seen.remove(key);
                released += 1;
            }
        }
    }
    note_late(p, id, "new_core", json!(outcome));
    if let Some(receipt) = p.ended_by_resume.iter_mut().find(|r| r["return_id"] == id) {
        receipt["sources_offered_again"] = json!(released > 0);
        receipt["sources_released"] = json!(released);
    }
    if let Some(r) = p.native_returns.iter_mut().find(|r| r.id == id)
        && r.reported_revision.is_none()
    {
        if outcome == "reviewed" {
            r.reported_revision = Some(awaiting.revision);
            r.phase = "accepted_terminal_reviewed".into();
        } else if outcome == "not_run" {
            r.phase = "attention_interrupted".into();
        }
    }
    p.last_late_outcome = Some(json!({"return_id":id,"outcome":outcome,
        "sources_released":released,"at_unix_ms":now}));
    true
}
/// Records what arrived about a batch after a resume ended it. By itself it
/// changes neither its end nor its sources.
pub(super) fn note_late(p: &mut Parent, id: &str, what: &str, value: Value) -> bool {
    let Some(receipt) = p.ended_by_resume.iter_mut().find(|r| r["return_id"] == id) else {
        return false;
    };
    if receipt["arrived_later"][what] == value {
        return false;
    }
    receipt["arrived_later"][what] = value;
    true
}
/// A startup callback of a batch that a resume ended meanwhile.
pub(in crate::store) fn late_callback_on(
    conn: &Connection,
    id: &str,
    phase: &str,
    native_turn: Option<&str>,
) -> Result<()> {
    let Some((mut p, _)) = load_return(conn, id)? else {
        return Ok(());
    };
    if note_late(
        &mut p,
        id,
        "delivery",
        json!({"state":phase,"native_turn":native_turn}),
    ) {
        save(conn, &p)?;
    }
    Ok(())
}
/// The batches ended with no outcome of the new core that a late one may name.
pub(super) fn ended_journaled(p: &Parent) -> Vec<(String, String)> {
    p.awaiting_outcome
        .iter()
        .map(|a| (a.return_id.clone(), a.revision.clone()))
        .collect()
}
/// The batch ends with no review: its sources are fenced, never offered again,
/// and no review is invented.
pub(super) fn settle_unreviewed(p: &mut Parent, index: usize) -> Result<()> {
    let offers: Vec<Offer> =
        serde_json::from_value(p.native_returns[index].envelope["offers"].clone())?;
    for offer in offers {
        p.seen.insert(offer.key, offer.revision);
    }
    p.native_returns[index].phase = "accepted_terminal_unreviewed".into();
    Ok(())
}

/// A proved terminal physical execution is not proof of semantic review.
/// Keep its actual outcome and every original, but do not deadlock new work or
/// replay the already admitted batch. `seen` fences attempted source revisions; it is
/// not review, response delivery or task completion.
fn settle_terminal_attention_on(conn: &Connection, p: &mut Parent) -> Result<()> {
    for r in &mut p.native_returns {
        let reviewed = r.reported_revision.is_some()
            && r.reported_revision.as_deref() == r.envelope["revision"].as_str();
        if reviewed && r.phase == "accepted_terminal_unreviewed" {
            // The exact terminal outcome was already observed before review.
            r.phase = "accepted_terminal_reviewed".into();
            continue;
        }
        let awaiting_ack = matches!(r.phase.as_str(), "submitting" | "uncertain");
        if (r.phase != "accepted" && !awaiting_ack) || (r.reported_revision.is_some() && !reviewed)
        {
            continue;
        }
        let Some(local) = r.local else { continue };
        let Some(execution) = executions::load(conn, local)? else {
            continue;
        };
        let Some(physical) = execution["physical"].as_str().filter(|id| !id.is_empty()) else {
            continue;
        };
        if r.native_turn.as_deref().is_some_and(|id| id != physical)
            || (!awaiting_ack && r.native_turn.is_none())
        {
            continue;
        }
        // A lost startup acknowledgment cannot hide an already observed exact
        // physical terminal. Unknown or conflicting attempts remain untouched.
        if awaiting_ack
            && (execution["local"].as_i64() != Some(local)
                || r.attention_generation.is_none()
                || r.attention_activation.is_none()
                || execution["activation"] != serde_json::to_value(&r.attention_activation)?)
        {
            continue;
        }
        if !matches!(
            execution["phase"].as_str(),
            Some("terminal" | "transferred")
        ) || execution["native"] != p.native
            || execution["source"] != r.id
            || execution["generation"].as_u64() != r.attention_generation
        {
            continue;
        }
        // External input transfers cancellation ownership, not the original
        // physical turn's lifetime. Its exact terminal receipt can settle this
        // old attention without reviewing it or touching the human successor.
        let phase = match execution["terminal_status"].as_str() {
            Some("failed") => "attention_failed",
            Some("interrupted") => "attention_interrupted",
            Some("completed") if reviewed => "accepted_terminal_reviewed",
            Some("completed") => "accepted_terminal_unreviewed",
            _ => continue,
        };
        r.native_turn = Some(physical.to_owned());
        if reviewed {
            r.phase = phase.into();
            continue;
        }
        let offers: Vec<Offer> = serde_json::from_value(r.envelope["offers"].clone())?;
        for offer in offers {
            p.seen.insert(offer.key, offer.revision);
        }
        r.phase = phase.into();
        // No reported_revision, retry, refund, response or completion is invented.
    }
    Ok(())
}
/// Retain exact terminal proof before the separate execution cache retires it.
/// This is metadata settlement only; it cannot review or replay an original.
pub(super) fn settle_observed_return_on(conn: &Connection, local: i64, source: &str) -> Result<()> {
    let Some(rest) = source.strip_prefix("heartbeat:") else {
        return Ok(());
    };
    let parts: Vec<_> = rest.split(':').collect();
    if parts.len() != 3 || parts[0].parse::<i64>().is_err() || parts[1].parse::<i64>().is_err() {
        return Ok(());
    }
    let Some(mut parent) = load(conn, parts[0].parse()?, parts[1].parse()?)? else {
        return Ok(());
    };
    let status = executions::load(conn, local)?
        .map(|e| e["terminal_status"].clone())
        .unwrap_or_default();
    if note_late(&mut parent, source, "turn", status) {
        save(conn, &parent)?;
    }
    let Some(index) = parent.native_returns.iter().position(|r| r.id == source) else {
        return Ok(());
    };
    if parent.native_returns[index].local != Some(local) {
        return Ok(());
    }
    let before: Vec<_> = parent
        .native_returns
        .iter()
        .map(|r| r.phase.clone())
        .collect();
    settle_terminal_attention_on(conn, &mut parent)?;
    if parent
        .native_returns
        .iter()
        .map(|r| &r.phase)
        .ne(before.iter())
    {
        save(conn, &parent)?;
    }
    Ok(())
}

/// `lane` is the resumed lane for a lane command, `None` for global resume.
/// The receipts of the batches it ended with no outcome, and the room it gave a
/// full cursor.
pub(super) fn resume_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    generation: u64,
    lane: Option<HeartbeatLane>,
    paused: Paused<'_>,
) -> Result<(Vec<Value>, Option<Value>)> {
    let (session, _) = super::super::presentation::entry_on(conn, human, entry)?;
    let Some(mut p) = load(conn, human, session)? else {
        return Ok((vec![], None));
    };
    let now = clock_ms();
    if bound(conn, &p)? {
        let native = p.native.clone();
        // The owner says to try again: the next offer waits no more.
        for (name, record) in &mut p.unsent_retired {
            if lane.is_none_or(|lane| lane_name(lane) == *name) {
                record["next_offer_at_unix_ms"] = json!(now);
            }
        }
        for r in &mut p.native_returns {
            // Explicit owner resume may recover a refusal before native input,
            // or a return only labeled uncertain although its own execution
            // proves it never reached the native boundary. Keep the same
            // source, attempts and reservation; a physical or uncertain
            // execution is never eligible for this transition.
            if matches!(r.phase.as_str(), "rejected" | "uncertain")
                && r.reported_revision.is_none()
                && r.native_turn.is_none()
                && r.collection_local.is_none()
            {
                if let Some(local) = r.local {
                    if super::executions::load(conn, local)?.is_some_and(|e| {
                        e["source"] == r.id
                            && e["native"] == p.native
                            && e["phase"] == "terminal"
                            && e["physical"].is_null()
                            && e["terminal_status"] == "not_submitted"
                    }) && (r.phase == "rejected" || wrote_nothing_on(conn, local, true)?)
                    {
                        r.phase = "retained_unsent".into();
                    }
                }
            }
            if proven_unsent_on(conn, &native, r)? {
                // Explicit owner resume retires an exhausted original (see
                // `exhausted_unsent_on`). Only global resume or a resume of
                // the batch's own lane does.
                if exhausted_unsent_on(conn, &native, r, lane)? {
                    r.phase = "retired_unsent".into();
                    r.retry_after = None;
                    continue;
                }
                if r.phase == "retained_unsent"
                    && r.retry_after.is_none()
                    && !r.automatic_retry_exhausted()
                {
                    r.retry_after = Some(Utc::now().timestamp());
                }
                r.attention_generation = Some(generation);
                if let Some(activation) = &mut r.attention_activation {
                    let raw: String = conn.query_row(
                        "SELECT value FROM bot_state WHERE key=?1",
                        [format!("heartbeat_control:{human}:{session}")],
                        |row| row.get(0),
                    )?;
                    let control: Control = serde_json::from_str(&raw)?;
                    if let Some(selected) = lanes::selected(&control, activation.lane) {
                        activation.generation = selected.generation;
                    }
                }
            }
        }
    }
    // Also with the binding retired by a Stop, which such a batch keeps retired.
    let ended = end_unknown_on(conn, &mut p, lane, &|a, b| paused(entry, a, b), now)?;
    let granted = grant_cursor_on(conn, &mut p)?;
    save(conn, &p)?;
    Ok((ended, granted))
}

pub(super) fn renew_window_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    expected_expiry: i64,
    expiry: i64,
) -> Result<Option<Value>> {
    let (session, _) = super::super::presentation::entry_on(conn, human, entry)?;
    let mut p = load(conn, human, session)?.context("Heartbeat producer not configured")?;
    let continuous = super::resources::continuous_on(conn, p.session, p.human)?;
    anyhow::ensure!(
        continuous
            || p.contract.expires_at_unix_ms == expected_expiry
            || p.contract.expires_at_unix_ms >= expiry,
        "Producer window changed; select a sufficient independent observation window before renewal"
    );
    anyhow::ensure!(
        bound(conn, &p)? && purpose_on(conn, &p).is_ok(),
        "Heartbeat source binding changed"
    );
    anyhow::ensure!(
        p.stopped_reason.is_none()
            && (continuous || p.checks < p.contract.max_checks)
            && p.seen.len() < cursor_room(&p)
            && p.native_returns.len() < metadata_limits(conn, &p)?.0,
        "Producer capacity exhausted; renewal cannot reset counters or evidence"
    );
    let mut retry = None;
    for r in p
        .native_returns
        .iter()
        .filter(|r| r.reported_revision.is_none() && r.phase != "retired_unsent")
    {
        anyhow::ensure!(
            proven_unsent_on(conn, &p.native, r)?,
            "Pending native return is not proven unsent; renewal refused"
        );
        if r.automatic_retry_exhausted() {
            anyhow::ensure!(
                retry.is_none(),
                "Multiple exhausted pending returns require selected recovery"
            );
            let attempt = r
                .attempts
                .checked_add(1)
                .context("Native attempt counter exhausted")?;
            retry = Some(json!({"source":r.id,"attempt":attempt}));
        }
    }
    // Preserve every cursor, pending identity, retry count and next-check time.
    // Explicit resume separately reconciles only proven-unsent generations.
    if p.contract.expires_at_unix_ms == expected_expiry {
        p.contract.expires_at_unix_ms = expiry;
    }
    save(conn, &p)?;
    Ok(retry)
}

pub(super) fn renew_observation_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    generation: u64,
    expected_expiry: i64,
    expiry: i64,
    max_checks: Option<u32>,
) -> Result<()> {
    let (session, _) = super::super::presentation::entry_on(conn, human, entry)?;
    let mut p = load(conn, human, session)?.context("Heartbeat producer not configured")?;
    anyhow::ensure!(
        bound(conn, &p)? && purpose_on(conn, &p).is_ok(),
        "Heartbeat source binding changed"
    );
    let mut receipt = json!({"generation":generation,"previous_expires_at_unix_ms":expected_expiry,
        "expires_at_unix_ms":expiry,"execution_permission_changed":false,"activated":false});
    if p.observation_renewal.as_ref().is_some_and(|prior| {
        prior["generation"] == generation
            && prior["previous_expires_at_unix_ms"] == expected_expiry
            && prior["expires_at_unix_ms"] == expiry
            && prior["execution_permission_changed"] == false
            && prior["activated"] == false
            && p.contract.expires_at_unix_ms == expiry
            && match max_checks {
                Some(max) => prior["max_checks"] == max && p.contract.max_checks == max,
                None => prior.get("max_checks").is_none(),
            }
    }) {
        return Ok(());
    }
    let now = Utc::now().timestamp_millis();
    anyhow::ensure!(
        p.contract.expires_at_unix_ms == expected_expiry
            && (expected_expiry <= now || p.checks == p.contract.max_checks)
            && expiry > now
            && expiry <= now + 7 * 86400 * 1000,
        "Select an expired or check-exhausted observation predecessor and a finite window within seven days"
    );
    let ceiling = max_checks.unwrap_or(p.contract.max_checks);
    anyhow::ensure!(
        p.stopped_reason.is_none()
            && p.contract.max_checks > 0
            && p.checks <= p.contract.max_checks
            && ceiling >= p.contract.max_checks
            && ceiling > p.checks
            && ceiling
                .checked_sub(p.checks)
                .is_some_and(|remaining| remaining <= 1024)
            && p.seen.len() < cursor_room(&p)
            && p.native_returns.len() < metadata_limits(conn, &p)?.0,
        "Select a nondecreasing cumulative observation ceiling with1–1024 remaining checks; evidence capacity and counters cannot reset"
    );
    if max_checks.is_some() {
        receipt["previous_max_checks"] = json!(p.contract.max_checks);
        receipt["max_checks"] = json!(ceiling);
    }
    p.contract.expires_at_unix_ms = expiry;
    p.contract.max_checks = ceiling;
    p.observation_renewal = Some(receipt);
    save(conn, &p)
}

/// Owner-selected successor of the Messaging inbox owner. The being's mailbox
/// moved to another embodiment: the producer must read that body, from an
/// exact native sequence, without replaying what the owner already handled.
/// Counters, cursors of the previous owner, returns and resources are kept.
pub(super) fn rebind_inbox_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    generation: u64,
    source: HeartbeatInboxSource,
    after: u64,
    mut excluded: Vec<String>,
) -> Result<()> {
    let (session, _) = super::super::presentation::entry_on(conn, human, entry)?;
    let mut p = load(conn, human, session)?.context("Heartbeat producer not configured")?;
    anyhow::ensure!(
        bound(conn, &p)? && purpose_on(conn, &p).is_ok(),
        "Heartbeat source binding changed"
    );
    excluded.sort();
    excluded.dedup();
    anyhow::ensure!(
        excluded.len() <= MAX_INBOX_EXCLUSIONS
            && excluded
                .iter()
                .all(|id| Uuid::parse_str(id).is_ok_and(|u| u.to_string() == *id)),
        "Exclude at most 64 exact canonical message ids"
    );
    anyhow::ensure!(
        !source.channel_id.is_empty() && source.channel_id.len() <= 128,
        "Select one bounded inbox channel"
    );
    if p.contract.matrix_inbox.as_ref() == Some(&source)
        && p.inbox_rebind.as_ref().is_some_and(|prior| {
            prior["generation"] == generation
                && prior["source"] == serde_json::to_value(&source).unwrap_or_default()
                && prior["after"] == after
                && prior["excluded"] == json!(excluded)
        })
    {
        // Exact repeat after a lost acknowledgment: observe, change nothing.
        return Ok(());
    }
    let previous = p
        .contract
        .matrix_inbox
        .clone()
        .context("Heartbeat producer has no Matrix inbox source")?;
    anyhow::ensure!(
        previous != source,
        "The producer already reads this inbox owner"
    );
    anyhow::ensure!(
        p.stopped_reason.is_none() && !pending_in(&p, HeartbeatLane::Messaging),
        "Resolve pending heartbeat work before changing its inbox owner"
    );
    super::super::matrix::inbox::seed_cursor_on(
        conn,
        human,
        entry,
        &source.source,
        &source.channel_id,
        after,
    )?;
    p.inbox_rebind = Some(
        json!({"generation":generation,"previous":previous,"source":source,
        "after":after,"excluded":excluded,"at_unix_ms":Utc::now().timestamp_millis(),
        "activated":false,"offers_replayed":false}),
    );
    p.contract.matrix_inbox = Some(source);
    p.inbox_excluded = excluded;
    p.inbox_state = None;
    p.messaging_waiting_since_ms = None;
    save(conn, &p)
}

/// Oldest retention time (ms) of mail that is offerable and still unallocated.
fn oldest_unallocated_ms(conn: &Connection, p: &Parent) -> Result<Option<i64>> {
    let mut oldest: Option<i64> = None;
    for offer in unallocated_inbox_on(conn, p)? {
        let Some(id) = offer.key.strip_prefix("matrix-inbox:") else {
            continue;
        };
        let created: Option<String> = conn
            .query_row(
                "SELECT created_at FROM interaction_matrix_inbox
                 WHERE entry_session=?1 AND human_id=?2 AND message_id=?3",
                params![p.session, p.human, id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(at) = created
            .as_deref()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        {
            let at = at.timestamp_millis();
            oldest = Some(oldest.map_or(at, |o| o.min(at)));
        }
    }
    Ok(oldest)
}

/// What a lane may take beyond its own pace ([`late_after_ms`]).
pub(crate) const LANE_CHECK_STALE_MS: i64 = 10 * 60 * 1000;
/// How long a lane may go without a check: the pace at which it really is
/// checked, and ten minutes more. The `lanes` take turns, one at each interval
/// of the producer, and Reports with a selected review waits for the interval
/// of that review first (`review::due`), unless a task of it looks each time.
fn late_after_ms(p: &Parent, lane: HeartbeatLane, lanes: usize) -> i64 {
    let turn = i64::from(p.contract.interval_seconds) * 1000 * lanes as i64;
    let own = p
        .review
        .as_ref()
        .filter(|r| {
            lane == HeartbeatLane::Reports && r.tasks.iter().all(|t| t.change_source.is_none())
        })
        .map_or(0, |r| i64::from(r.contract.interval_seconds) * 1000);
    own + turn + LANE_CHECK_STALE_MS
}
/// A batch retained for the idle recovery longer than this was never dispatched.
const RETAINED_UNDISPATCHED_MS: i64 = 30 * 60 * 1000;
/// A batch journaled for the new core has no outcome after this long.
const JOURNALED_HELD_MS: i64 = 60 * 60 * 1000;
/// A finite observation contract renews itself this long before it expires.
pub(crate) const AUTO_RENEW_BEFORE_MS: i64 = 24 * 60 * 60 * 1000;
/// Automatic recovery back-off: first retry after this, doubling up to an hour.
const RECOVERY_BACKOFF_MS: i64 = 60 * 1000;
const RECOVERY_BACKOFF_MAX_MS: i64 = 60 * 60 * 1000;
/// Receipts kept of batches that a resume ended; their batches stay with them.
const MAX_ENDED: usize = 8;
/// Batches ended with no outcome whose late one is still looked for.
const MAX_AWAITING: usize = 32;
/// Sources kept of one stall of a lane (`unsent_retired`).
const MAX_UNSENT_SOURCES: usize = 64;

fn control_on(conn: &Connection, human: i64, session: i64) -> Result<Option<Control>> {
    conn.query_row(
        "SELECT value FROM bot_state WHERE key=?1",
        [format!("heartbeat_control:{human}:{session}")],
        |r| r.get::<_, String>(0),
    )
    .optional()?
    .map(|raw| serde_json::from_str(&raw))
    .transpose()
    .map_err(Into::into)
}

fn lane_name(lane: HeartbeatLane) -> String {
    serde_json::to_value(lane)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Producer state as status reports it.
fn producer_state_on(conn: &Connection, p: &Parent) -> Result<&'static str> {
    let continuous = super::resources::continuous_on(conn, p.session, p.human)?;
    Ok(if p.stopped_reason.is_some() {
        "stopped"
    } else if !bound(conn, p)? {
        "binding_retired"
    } else if purpose_on(conn, p).is_err() {
        "purpose_retired"
    } else if !continuous && Utc::now().timestamp_millis() >= p.contract.expires_at_unix_ms {
        "expired"
    } else if !continuous && p.checks >= p.contract.max_checks {
        "check_capacity"
    } else if p.seen.len() >= cursor_room(p) {
        "cursor_capacity"
    } else if p.native_returns.len() >= metadata_limits(conn, p)?.0 {
        "receipt_capacity"
    } else {
        "configured"
    })
}

/// The lanes this producer is configured and selected to run.
fn active_lanes(p: &Parent, control: &Control) -> Vec<HeartbeatLane> {
    if control.paused {
        return vec![];
    }
    [
        (
            HeartbeatLane::Messaging,
            p.contract.matrix_replies || p.contract.matrix_inbox.is_some(),
        ),
        (HeartbeatLane::WorkflowReturns, p.contract.workflows),
        (HeartbeatLane::Reports, !p.contract.reports.is_empty()),
        (HeartbeatLane::SessionProgress, p.contract.session_progress),
    ]
    .into_iter()
    .filter(|(lane, configured)| *configured && lanes::selected(control, *lane).is_some())
    .map(|(lane, _)| lane)
    .collect()
}

/// The time of the producer's checks and offers; the tests move it.
fn clock_ms() -> i64 {
    #[cfg(test)]
    if let Some(at) = tests_clock::now() {
        return at;
    }
    Utc::now().timestamp_millis()
}
fn batch_uuid() -> Uuid {
    #[cfg(test)]
    if let Some(at) = tests_clock::now() {
        let (secs, ms) = (at.div_euclid(1000), at.rem_euclid(1000));
        return Uuid::new_v7(uuid::Timestamp::from_unix(
            uuid::NoContext,
            secs as u64,
            ms as u32 * 1_000_000,
        ));
    }
    Uuid::now_v7()
}
#[cfg(test)]
mod tests_clock {
    std::thread_local!(static AT: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) });
    pub(super) fn now() -> Option<i64> {
        AT.get()
    }
    pub(super) fn set(at: i64) {
        AT.set(Some(at));
    }
}

fn uuid_ms(id: &str) -> Option<i64> {
    let uuid = Uuid::parse_str(id.rsplit(':').next()?).ok()?;
    let (secs, nanos) = uuid.get_timestamp()?.to_unix();
    Some(secs as i64 * 1000 + i64::from(nanos / 1_000_000))
}

/// When the conversation's latest turns ran, newest first (`None`: still).
fn recent_turns_on(conn: &Connection, session: i64) -> Result<Vec<(i64, Option<i64>)>> {
    let ms = |at: String| {
        chrono::DateTime::parse_from_rfc3339(&at)
            .ok()
            .map(|at| at.timestamp_millis())
    };
    let mut q = conn.prepare(
        "SELECT started_at,completed_at,status FROM turns WHERE session_id=?1 ORDER BY id DESC LIMIT 64",
    )?;
    let rows = q
        .query_map([session], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .filter_map(|(started, completed, status)| {
            let started = ms(started)?;
            match completed.and_then(ms) {
                Some(completed) => Some((started, Some(completed))),
                None if status == "running" => Some((started, None)),
                None => None,
            }
        })
        .collect())
}
/// How long, between the two instants, one of these turns was running.
fn turns_ran_ms(turns: &[(i64, Option<i64>)], from: i64, to: i64) -> i64 {
    let (mut ran, mut until) = (0, to);
    for (started, completed) in turns {
        let end = completed.unwrap_or(to).min(until);
        let start = (*started).max(from);
        if end > start {
            ran += end - start;
            until = start;
        }
    }
    ran
}

/// Whether the source of a lane has failed for its limit, by its own checks
/// alone. An incident told for it ends only when one goes well: also one that
/// a version without these records had opened.
fn source_failing(p: &Parent, lane: &str, late_after: i64) -> bool {
    let source = p.lane_sources.get(lane).cloned().unwrap_or_default();
    let told = p
        .lane_alerts
        .get(lane)
        .filter(|alert| alert["reason"] == "source_failing")
        .and_then(|alert| alert["opened_at_unix_ms"].as_i64());
    told.is_some_and(|at| source.succeeded_at_unix_ms.is_none_or(|well| well < at))
        || source.failed_for_ms().is_some_and(|ms| ms >= late_after)
}

/// Per-lane health: last check, last offer, contract windows and the lane's
/// liveness invariant. `configured` is the inbox owner the Gateway is
/// configured to read (None when unknown). Model-free, local metadata only.
fn lane_health_on(
    conn: &Connection,
    p: &Parent,
    control: &Control,
    configured: Option<&HeartbeatInboxSource>,
    stood: Stood<'_>,
    now: i64,
    moved: bool,
) -> Result<BTreeMap<String, Value>> {
    let state = producer_state_on(conn, p)?;
    let continuous = super::resources::continuous_on(conn, p.session, p.human)?;
    let resources = resources::status_on(conn, p.session, p.human).unwrap_or(Value::Null);
    let turns = recent_turns_on(conn, p.session)?;
    let unsettled = unsettled_delivery_on(conn, p.session, now, moved)?;
    let mut health = BTreeMap::new();
    let lanes = active_lanes(p, control);
    for &lane in &lanes {
        let name = lane_name(lane);
        let late_after = late_after_ms(p, lane, lanes.len());
        let input_after = MESSAGING_STALL_ALERT_MS.max(late_after);
        let last_check = p.lane_checks.get(&name).copied().or_else(|| {
            [p.last_check.as_ref(), p.previous_messaging_check.as_ref()]
                .into_iter()
                .flatten()
                .filter(|c| c.activation.lane == lane)
                .map(|c| c.started_at_unix_ms)
                .max()
        });
        let returned_offer = p
            .native_returns
            .iter()
            .filter(|r| {
                r.attention_activation
                    .as_ref()
                    .is_some_and(|a| a.lane == lane)
            })
            .filter_map(|r| uuid_ms(&r.id))
            .max();
        let last_offer = p.last_offer_ms.get(&name).copied().max(returned_offer);
        let lane_check = [p.last_check.as_ref(), p.previous_messaging_check.as_ref()]
            .into_iter()
            .flatten()
            .filter(|c| c.activation.lane == lane)
            .max_by_key(|c| c.sequence);
        let retired = p.unsent_retired.get(&name);
        let overdue = p
            .native_returns
            .iter()
            .filter(|r| of_lane(r, lane))
            .find_map(|r| overdue(r, &turns, stood, now).map(|reason| (r, reason)));
        let overdue = match overdue {
            // Nothing tries it again, so it is not one that waits to be sent.
            Some((r, "retained_batch_undispatched")) if !proven_unsent_on(conn, &p.native, r)? => {
                Some("batch_without_outcome")
            }
            other => other.map(|(_, reason)| reason),
        }
        .or_else(|| {
            // Retired and offered again without one getting through: the
            // same stall.
            retired
                .filter(|r| r["open"] == true)
                .and_then(|r| r["since_unix_ms"].as_i64())
                .filter(|since| now - since >= RETAINED_UNDISPATCHED_MS)
                .map(|_| "retained_batch_undispatched")
        });
        let mut reason: Option<&str> = None;
        if state != "configured" {
            reason = Some(state);
        } else if !continuous && p.contract.expires_at_unix_ms - now < AUTO_RENEW_BEFORE_MS / 24 {
            // Automatic renewal runs a day ahead; an hour left means it failed.
            reason = Some("contract_expiring");
        } else if !matches!(
            resources["state"].as_str(),
            Some("available" | "rate_limited")
        ) {
            reason = Some("inference_resources_unavailable");
        } else if lane == HeartbeatLane::Messaging
            && let (Some(configured), Some(current)) =
                (configured, p.contract.matrix_inbox.as_ref())
            && configured != current
        {
            reason = Some("inbox_source_mismatch");
        } else if lane == HeartbeatLane::Messaging
            && oldest_unallocated_ms(conn, p)?
                .filter(|oldest| now - oldest >= input_after)
                .and_then(|oldest| Some(now - oldest - stood(oldest, now)?))
                .is_some_and(|waited| waited >= input_after)
        {
            // Liveness invariant: input taken => an offer within the bound.
            reason = Some("input_taken_without_offer");
        } else if source_failing(p, &name, late_after) {
            reason = Some("source_failing");
        } else if overdue.is_some() {
            reason = overdue;
        } else if last_check.is_some_and(|at| now - at >= late_after) {
            // No evidence yet (a fresh producer) is not a stall.
            reason = Some("checks_stalled");
        } else if unsettled.is_some() {
            reason = Some("general_delivery_uncertain");
        }
        health.insert(
            name.clone(),
            json!({"invariant":if reason.is_some() {"broken"} else {"ok"},"reason":reason,
                "late_after_ms":late_after,"input_late_after_ms":input_after,
                "last_check_at_unix_ms":last_check,"last_offer_at_unix_ms":last_offer,
                "last_check_outcome":lane_check.map(|c|c.outcome.clone()),
                "waiting_since_unix_ms":if lane == HeartbeatLane::Messaging {p.messaging_waiting_since_ms} else {None},
                "observation_expires_at_unix_ms":if continuous {None} else {Some(p.contract.expires_at_unix_ms)},
                "resources_state":resources["state"],
                "resources_expires_at_unix_ms":resources["contract"]["expires_at_unix_ms"],
                "mode":if continuous {"continuous"} else {"finite"},
                "recovery":p.lane_recovery.get(&name),
                "unsent_retired":retired,
                "unsettled_delivery":unsettled.as_ref().map(|(id, _)| id),
                "ended_by_resume":p.ended_by_resume.iter().rfind(|e| e["lane"] == name),
                "alert":p.lane_alerts.get(&name)}),
        );
    }
    Ok(health)
}

/// Renew a finite observation contract a day before it expires (or once it has
/// expired): a new seven-day window and, when needed, up to 1024 more checks.
/// Model-free; inference resources are never renewed here (that is spending
/// authority) and an expiring account is reported as a broken lane instead.
fn auto_renew_observation_on(conn: &Connection, p: &mut Parent, now: i64) -> Result<bool> {
    if super::resources::continuous_on(conn, p.session, p.human)?
        || p.stopped_reason.is_some()
        || !bound(conn, p)?
    {
        return Ok(false);
    }
    let expiring = p.contract.expires_at_unix_ms - now < AUTO_RENEW_BEFORE_MS;
    let remaining = p.contract.max_checks.saturating_sub(p.checks);
    let exhausting = remaining < 64;
    if !expiring && !exhausting {
        return Ok(false);
    }
    let previous = (p.contract.expires_at_unix_ms, p.contract.max_checks);
    if expiring {
        p.contract.expires_at_unix_ms = now + 7 * 86400 * 1000 - 60_000;
    }
    if exhausting {
        p.contract.max_checks = p.checks.saturating_add(1024);
    }
    tracing::info!(
        previous_expiry = previous.0,
        expiry = p.contract.expires_at_unix_ms,
        "Heartbeat observation contract renewed itself"
    );
    p.observation_renewal = Some(json!({"automatic":true,"at_unix_ms":now,
        "previous_expires_at_unix_ms":previous.0,"expires_at_unix_ms":p.contract.expires_at_unix_ms,
        "previous_max_checks":previous.1,"max_checks":p.contract.max_checks,
        "execution_permission_changed":false,"activated":false}));
    Ok(true)
}

/// The lane's stall is over: a batch of it got through, or a check that could
/// offer found nothing left. A check that could not offer (the conversation is
/// busy, the lane's next offer waits, no resources) says nothing of it.
fn end_unsent_stall(p: &mut Parent, lane: HeartbeatLane, ended: &str, now: i64) {
    if let Some(record) = p.unsent_retired.get_mut(&lane_name(lane))
        && record["open"] == true
    {
        record["open"] = json!(false);
        record["ended"] = json!(ended);
        record["ended_at_unix_ms"] = json!(now);
    }
}
/// The sources named by the batches retired in this stall, the newest revision
/// of each.
fn unsent_sources(p: &Parent, lane: &str, r: &WorkflowReturn) -> BTreeMap<String, Value> {
    let mut sources: BTreeMap<String, Value> = p
        .unsent_retired
        .get(lane)
        .filter(|record| record["open"] == true)
        .and_then(|record| serde_json::from_value(record["sources"].clone()).ok())
        .unwrap_or_default();
    for offer in r.envelope["offers"].as_array().into_iter().flatten() {
        if let Some(key) = offer["key"].as_str()
            && (sources.len() < MAX_UNSENT_SOURCES || sources.contains_key(key))
        {
            sources.insert(key.to_owned(), offer["revision"].clone());
        }
    }
    sources
}
/// Whether a source of this stall still waits, although a check of the lane
/// found nothing to offer: workflows and progress are read by pages, so an
/// empty page is not the end of them.
fn unsent_still_waiting_on(conn: &Connection, p: &Parent, lane: HeartbeatLane) -> Result<bool> {
    let Some(record) = p
        .unsent_retired
        .get(&lane_name(lane))
        .filter(|record| record["open"] == true)
    else {
        return Ok(false);
    };
    if !matches!(
        lane,
        HeartbeatLane::WorkflowReturns | HeartbeatLane::SessionProgress
    ) {
        return Ok(false);
    }
    let sources: BTreeMap<String, String> =
        serde_json::from_value(record["sources"].clone()).unwrap_or_default();
    for (key, revision) in sources {
        let offer = Offer {
            key,
            revision,
            evidence: Value::Null,
        };
        if p.seen.get(&offer.key) != Some(&offer.revision) && offer_current(conn, p, &offer)? {
            return Ok(true);
        }
    }
    Ok(false)
}
/// A batch retired unsent never keeps a place that a new one needs: at the
/// producer's bound the oldest go first. Every other outcome stays.
fn release_retired_on(conn: &Connection, p: &mut Parent) -> Result<()> {
    let (returns, bytes) = metadata_limits(conn, p)?;
    while p.native_returns.len() >= returns
        || serde_json::to_vec(p)?.len() > bytes - settlement_bytes(p)
    {
        let Some(index) = p
            .native_returns
            .iter()
            .position(|r| r.phase == "retired_unsent")
        else {
            break;
        };
        p.native_returns.remove(index);
    }
    Ok(())
}

/// The Gateway's own recovery of a lane whose batch is exhausted and proved
/// never sent: what an explicit owner resume does, ten minutes after the batch
/// was made. Each batch is retired once and recorded; while they keep failing
/// the lane's next offer waits longer each time, up to an hour from the last.
/// Whatever keeps the batches from getting through is still told: the lane's
/// incident counts from the first of them, not from the newest.
fn retire_exhausted_on(
    conn: &Connection,
    p: &mut Parent,
    lane: HeartbeatLane,
    now: i64,
) -> Result<()> {
    let name = lane_name(lane);
    if let Some(record) = p.unsent_retired.get(&name)
        && record["open"] == true
    {
        let at = record["at_unix_ms"].as_i64().unwrap_or(0);
        let through = p.native_returns.iter().any(|r| {
            of_lane(r, lane)
                && uuid_ms(&r.id).is_some_and(|made| made >= at)
                && !matches!(
                    r.phase.as_str(),
                    "retired_unsent"
                        | "reserved"
                        | "retained_unsent"
                        | "submitting"
                        | "rejected"
                        | "uncertain"
                )
        });
        if through {
            end_unsent_stall(p, lane, "a_batch_got_through", now);
        }
    }
    let record = p.unsent_retired.get(&name).filter(|r| r["open"] == true);
    let (count, since) = record.map_or((0, None), |r| {
        (
            r["count"].as_u64().unwrap_or(0),
            r["since_unix_ms"].as_i64(),
        )
    });
    let between = LANE_CHECK_STALE_MS
        .saturating_mul(1 << count.min(8))
        .min(RECOVERY_BACKOFF_MAX_MS);
    for index in 0..p.native_returns.len() {
        let r = &p.native_returns[index];
        let Some(made) = uuid_ms(&r.id).filter(|made| now - made >= LANE_CHECK_STALE_MS) else {
            continue;
        };
        if !exhausted_unsent_on(conn, &p.native, r, Some(lane))? {
            continue;
        }
        let sources = unsent_sources(p, &name, &p.native_returns[index]);
        let r = &mut p.native_returns[index];
        r.phase = "retired_unsent".into();
        r.retry_after = None;
        tracing::warn!(lane = %name, batch = %r.id, attempts = r.attempts, in_a_row = count + 1,
            "Heartbeat batch never sent and out of attempts: retired, its sources are offered again");
        let record = json!({"open":true,"since_unix_ms":since.unwrap_or(made),"at_unix_ms":now,
            "count":count + 1,"next_offer_at_unix_ms":now.max(made + between),"return_id":r.id,"attempts":r.attempts,"sources":sources,
            "proof":"never_submitted","next":"its sources are offered once in a fresh batch"});
        p.unsent_retired.insert(name, record);
        p.next_check_ms = 0;
        break;
    }
    Ok(())
}
/// One automatic recovery attempt for a broken lane, with exponential back-off.
/// Only model-free, authority-free repairs run here; the rest stay alerts.
fn recover_lane_on(
    conn: &Connection,
    p: &mut Parent,
    lane: &str,
    reason: &str,
    configured: Option<&HeartbeatInboxSource>,
    now: i64,
    moved: bool,
) -> Result<()> {
    let record = p.lane_recovery.get(lane).cloned().unwrap_or(Value::Null);
    if record["reason"] != reason {
        // Broken since now: recovery starts only after the lane's bound, so an
        // owner's own repair (pause, rebind with exclusions) goes first.
        let grace = if reason == "inbox_source_mismatch" {
            MESSAGING_STALL_ALERT_MS
        } else {
            LANE_CHECK_STALE_MS
        };
        p.lane_recovery.insert(
            lane.to_owned(),
            json!({"reason":reason,"since_unix_ms":now,"attempts":0,
                "next_attempt_at_unix_ms":now + grace,"result":null,"error":null}),
        );
        return Ok(());
    }
    if record["next_attempt_at_unix_ms"]
        .as_i64()
        .is_some_and(|at| now < at)
    {
        return Ok(());
    }
    let attempts = record["attempts"].as_u64().unwrap_or(0) + 1;
    let outcome: Result<&str> = match reason {
        "inbox_source_mismatch" => match configured {
            // The mailbox moved: read the configured owner from its own start.
            Some(source) if !pending_in(p, HeartbeatLane::Messaging) => {
                let session = p.session;
                let human = p.human;
                let entry = p.entry;
                save(conn, p)?;
                let recovery = p.lane_recovery.clone();
                let result = if unresolved_here_on(conn, human, entry, moved)? {
                    Err(anyhow::anyhow!("Heartbeat execution unresolved"))
                } else {
                    rebind_inbox_on(conn, human, entry, 0, source.clone(), 0, vec![])
                };
                if result.is_ok()
                    && let Some(fresh) = load(conn, human, session)?
                {
                    *p = fresh;
                    p.lane_recovery = recovery;
                    if let Some(receipt) = p.inbox_rebind.as_mut() {
                        receipt["automatic"] = json!(true);
                    }
                }
                result.map(|()| "rebound_to_configured_inbox")
            }
            _ => Err(anyhow::anyhow!("pending heartbeat work blocks the rebind")),
        },
        "retained_batch_undispatched" => {
            // The retries arm themselves (`recover_contexts_on`) and one out of
            // attempts was retired just before this.
            p.next_check_ms = 0;
            if local_fence_on(conn, p, moved)? {
                Err(anyhow::anyhow!(
                    "the conversation takes nothing: unresolved execution or uncertain delivery"
                ))
            } else {
                Ok("check_made_due")
            }
        }
        // Make the lane's next check due now; a live loop serves it at once.
        "checks_stalled"
        | "source_failing"
        | "input_taken_without_offer"
        | "expired"
        | "check_capacity" => {
            p.next_check_ms = 0;
            if reason == "input_taken_without_offer" {
                p.next_activation = 0;
            }
            if matches!(reason, "expired" | "check_capacity") {
                auto_renew_observation_on(conn, p, now)?;
            }
            Ok("check_made_due")
        }
        _ => Err(anyhow::anyhow!("requires owner action")),
    };
    let backoff = RECOVERY_BACKOFF_MS
        .saturating_mul(1 << (attempts.min(16) - 1))
        .min(RECOVERY_BACKOFF_MAX_MS);
    let (result, error) = match outcome {
        Ok(result) => (Some(result), None),
        Err(e) => (None, Some(e.to_string())),
    };
    if let Some(error) = &error {
        tracing::warn!(
            lane,
            reason,
            attempts,
            error,
            "Heartbeat lane recovery failed"
        );
    } else {
        tracing::warn!(lane, reason, attempts, "Heartbeat lane recovery attempted");
    }
    p.lane_recovery.insert(
        lane.to_owned(),
        json!({"reason":reason,"since_unix_ms":record["since_unix_ms"],"attempts":attempts,"last_attempt_at_unix_ms":now,
            "next_attempt_at_unix_ms":now + backoff,"result":result,"error":error}),
    );
    Ok(())
}

/// One extra admission of a proven-unsent original, explicitly selected by the
/// owner renewal. The lifetime attempt counter advances; no automatic reset.
// One retained permission per explicit production selection. It never resets a
// return counter and cannot grant retries of an admitted or uncertain execution.
pub(super) fn production_recovery_on(
    conn: &Connection,
    session: i64,
    human: i64,
    source: &str,
) -> Result<()> {
    let key = format!("heartbeat_production_recovery:{human}:{session}");
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_state WHERE key=?1)",
        [&key],
        |r| r.get(0),
    )?;
    if exists {
        return Ok(());
    }
    let mut retry = None;
    if let Some(p) = load(conn, human, session)? {
        for r in p
            .native_returns
            .iter()
            .filter(|r| r.reported_revision.is_none() && r.automatic_retry_exhausted())
        {
            if proven_unsent_on(conn, &p.native, r)? {
                anyhow::ensure!(
                    retry.is_none(),
                    "Select exact recovery when multiple exhausted originals exist"
                );
                retry = Some(
                    json!({"source":r.id,"attempt":r.attempts.checked_add(1).context("Native attempt counter exhausted")?}),
                );
            }
        }
    }
    let receipt =
        json!({"source":source,"retry":retry,"counters_reset":false,"expires_changed":false});
    conn.execute(
        "INSERT INTO bot_state(key,value) VALUES(?1,?2)",
        params![key, receipt.to_string()],
    )?;
    Ok(())
}

pub(in crate::store) fn owner_window_retry_on(
    conn: &Connection,
    r: &WorkflowReturn,
) -> Result<bool> {
    let Some((p, _)) = load_return(conn, &r.id)? else {
        return Ok(false);
    };
    if !proven_unsent_on(conn, &p.native, r)? {
        return Ok(false);
    }
    for key in [
        format!("heartbeat_window_renewal:{}:{}", p.human, p.session),
        format!("heartbeat_production_recovery:{}:{}", p.human, p.session),
    ] {
        let raw: Option<String> = conn
            .query_row("SELECT value FROM bot_state WHERE key=?1", [key], |row| {
                row.get(0)
            })
            .optional()?;
        if let Some(raw) = raw {
            let receipt: Value = serde_json::from_str(&raw)?;
            if receipt["retry"]["source"] == r.id
                && r.attempts
                    .checked_add(1)
                    .is_some_and(|a| receipt["retry"]["attempt"] == a)
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Retire only resolved cache detail during continuous operation. Signed
/// originals, authoring/delivery receipts and native turns stay in their owning
/// journals. The persistent inbox frontier prevents replay after retirement.
fn compact_resolved_on(conn: &Connection, p: &mut Parent, moved: bool) -> Result<()> {
    // Pending entries normally hold retirement. At capacity they cannot: a
    // pending retry needs a check, and a full queue refuses every check. Then
    // retire only resolved entries and keep the pending ones. Nor when the
    // cursor fills: one lane may be held long while the others go on.
    let at_capacity = p.native_returns.len() + 1 >= metadata_limits(conn, p)?.0;
    if !super::resources::continuous_on(conn, p.session, p.human)?
        || unresolved_here_on(conn, p.human, p.entry, moved)?
        || (pending(p) && !at_capacity && cursor_used(p) < CURSOR_FILLING)
    {
        return Ok(());
    }
    let mut completed = Vec::new();
    for (i, r) in p.native_returns.iter().enumerate() {
        // What arrives late about it still needs it.
        if p.ended_by_resume.iter().any(|e| e["return_id"] == r.id) {
            continue;
        }
        // At capacity, terminal outcomes that were never reported retire too
        // (oldest first, the newest are kept below); otherwise they fill the
        // queue for good. The error log records that this happened.
        let terminal_unreported = matches!(
            r.phase.as_str(),
            "accepted_terminal_unreviewed"
                | "attention_failed"
                | "attention_interrupted"
                | "retired_unsent"
        );
        if r.reported_revision.as_deref() != r.envelope["revision"].as_str()
            && !(at_capacity && terminal_unreported)
        {
            continue;
        }
        if matches!(
            r.phase.as_str(),
            "accepted_terminal_reviewed"
                | "accepted_terminal_unreviewed"
                | "attention_failed"
                | "attention_interrupted"
                | "retired_unsent"
        ) {
            completed.push(i);
            continue;
        }
        if let Some(local) = r.local {
            if super::executions::load(conn, local)?
                .is_some_and(|e| matches!(e["phase"].as_str(), Some("terminal" | "transferred")))
            {
                completed.push(i);
            }
        }
    }
    // Reviewed cache detail never consumes the final admission slot. Protected
    // outcomes remain intact; normal reviewed work rotates indefinitely.
    let pinned = p.native_returns.len() - completed.len();
    let reviewed_to_keep = 8.min((metadata_limits(conn, p)?.0 - 1).saturating_sub(pinned));
    if at_capacity {
        tracing::error!(
            returns = p.native_returns.len(),
            retiring = completed.len().saturating_sub(reviewed_to_keep),
            "Heartbeat queue at capacity; retiring oldest terminal entries"
        );
    }
    for i in completed.into_iter().rev().skip(reviewed_to_keep) {
        p.native_returns.remove(i);
    }
    // Preserve pending/deferred/submitted/uncertain originals. Only a proved
    // recipient copy resolves a reply; transport acceptance alone never does.
    conn.execute(
        "DELETE FROM interaction_matrix_inbox WHERE rowid IN (
        SELECT rowid FROM interaction_matrix_inbox WHERE entry_session=?1 AND human_id=?2
        AND json_extract(handling,'$.phase') IN ('recipient_copy_proved','no_reply')
        ORDER BY rowid DESC LIMIT -1 OFFSET 8)",
        params![p.session, p.human],
    )?;
    conn.execute(
        "DELETE FROM interaction_matrix_inbox WHERE rowid IN (
        SELECT rowid FROM interaction_matrix_inbox WHERE entry_session=?1 AND human_id=?2
        AND json_extract(doc,'$.author.being_ref')=json_extract(owner,'$.being_ref')
        AND json_extract(doc,'$.author.embodiment_id')=json_extract(owner,'$.embodiment_id')
        AND handling IS NULL ORDER BY rowid DESC LIMIT -1 OFFSET 64)",
        params![p.session, p.human],
    )?;
    // Also below its filling: the rows just retired.
    let mut remove = Vec::new();
    for key in p.seen.keys() {
        if let Some(id) = key.strip_prefix("matrix-inbox:") {
            let exists: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM interaction_matrix_inbox WHERE entry_session=?1 AND human_id=?2 AND message_id=?3)",params![p.session,p.human,id], |r|r.get(0))?;
            if !exists {
                remove.push(key.clone());
            }
        }
    }
    for key in remove {
        p.seen.remove(&key);
    }
    Ok(())
}

fn check_on(conn: &Connection, c: &Check, moved: bool) -> Result<Option<Parent>> {
    let Some(p) = load(conn, c.human, c.session)? else {
        return Ok(None);
    };
    if p.stopped_reason.is_some()
        || unresolved_here_on(conn, c.human, c.entry, moved)?
        || p.seen.len() >= cursor_room(&p)
        || p.native_returns.len() >= metadata_limits(conn, &p)?.0
        || p.checks != c.sequence
        || p.binding != c.binding
        || p.native != c.native
        || p.epoch != c.epoch
        || !bound(conn, &p)?
        || purpose_on(conn, &p).is_err()
        || !generation_current_on(conn, c.human, c.entry, c.generation)?
        || !lanes::current_on(conn, c.human, c.entry, &c.activation)?
        || (!super::resources::continuous_on(conn, p.session, p.human)?
            && Utc::now().timestamp_millis() >= p.contract.expires_at_unix_ms)
    {
        return Ok(None);
    }
    Ok(Some(p))
}
impl Store {
    /// Called by existing owned maintenance, never a new background loop.
    #[cfg(test)]
    pub(crate) fn heartbeat_produce(
        &self,
        human: i64,
        entry: SessionKey,
    ) -> Result<Option<ReturnDispatch>> {
        let Some(check) = self.heartbeat_begin_check(human, entry)? else {
            return Ok(None);
        };
        self.heartbeat_finish_check(&check, None)
    }
    pub(crate) fn heartbeat_begin_check(
        &self,
        human: i64,
        entry: SessionKey,
    ) -> Result<Option<Check>> {
        let moved = self.moved(entry);
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let (session, _) = super::super::presentation::entry_on(&tx, human, entry)?;
        let Some(mut p) = load(&tx, human, session)? else {
            return Ok(None);
        };
        let control: Control = tx
            .query_row(
                "SELECT value FROM bot_state WHERE key=?1",
                [format!("heartbeat_control:{human}:{session}")],
                |r| r.get::<_, String>(0),
            )
            .map(|raw| serde_json::from_str(&raw))??;
        if rearm_after_stop_on(&tx, &mut p, moved)? {
            tx.commit()?;
            // The adopted epoch is durable before any later check or admission.
            return Ok(None);
        }
        if control.paused {
            return Ok(None);
        }
        let inactive = if !bound(&tx, &p)? {
            Some(json!({"reason": "binding_retired", "error": null}))
        } else if let Err(error) = purpose_on(&tx, &p) {
            Some(json!({"reason": "purpose_retired", "error": error.to_string()}))
        } else {
            None
        };
        if let Some(mut inactive) = inactive {
            // Never skip checks silently: record and log each new reason once.
            let same = p.inactive.as_ref().is_some_and(|v| {
                v["reason"] == inactive["reason"] && v["error"] == inactive["error"]
            });
            if !same {
                tracing::warn!(
                    human,
                    session,
                    reason = inactive["reason"].as_str().unwrap_or_default(),
                    error = inactive["error"].as_str().unwrap_or_default(),
                    "Heartbeat checks are skipped until the producer is active again"
                );
                inactive["since_unix_ms"] = json!(Utc::now().timestamp_millis());
                p.inactive = Some(inactive);
                save(&tx, &p)?;
                tx.commit()?;
            }
            return Ok(None);
        }
        // Cleared with the next persisted check; status shows it only while
        // the producer is actually retired.
        if p.inactive.take().is_some() {
            save(&tx, &p)?;
        }
        settle_terminal_attention_on(&tx, &mut p)?;
        release_retired_on(&tx, &mut p)?;
        compact_resolved_on(&tx, &mut p, moved)?;
        prune_cursor_on(&tx, &mut p)?;
        let available = [
            (
                HeartbeatLane::Messaging,
                p.contract.matrix_replies || p.contract.matrix_inbox.is_some(),
            ),
            (HeartbeatLane::WorkflowReturns, p.contract.workflows),
            (
                HeartbeatLane::Reports,
                !p.contract.reports.is_empty()
                    && (p.review.is_none() || super::review::due(&tx, &p)?),
            ),
            (HeartbeatLane::SessionProgress, p.contract.session_progress),
        ];
        let activation = (0..available.len()).find_map(|offset| {
            let index = (p.next_activation % available.len() + offset) % available.len();
            let (lane, configured) = available[index];
            configured
                .then(|| lanes::selected(&control, lane))
                .flatten()
                .map(|a| (index, a))
        });
        let Some((index, activation)) = activation else {
            return Ok(None);
        };
        // Restart keeps original uncertainty and the same bounded retry journal.
        let native = p.native.clone();
        for r in &mut p.native_returns {
            if r.instance != self.instance_id && !settle_cut_unsent_on(&tx, &native, r)? {
                if r.phase == "reserved" {
                    r.phase = "retained_unsent".into();
                    r.retry_after = Some(Utc::now().timestamp() + 2)
                } else if r.phase == "submitting" {
                    r.phase = "uncertain".into()
                }
            }
        }
        // A batch larger than one offer envelope used to stop attention for
        // good. Batches now shrink to fit, so that stop resumes by itself.
        if p.stopped_reason.as_deref() == Some("batch_metadata_capacity") {
            tracing::warn!("Heartbeat resumed after a batch size stop; batches now fit");
            p.stopped_reason = None;
        }
        // Nor does a full document once its retired detail made room again.
        if p.stopped_reason.as_deref() == Some("document_capacity")
            && serde_json::to_vec(&p)?.len() + 16 * 1024 < metadata_limits(&tx, &p)?.1
        {
            tracing::warn!("Heartbeat resumed after a document size stop; it has room again");
            p.stopped_reason = None;
        }
        let now = clock_ms();
        // A finite observation contract renews itself before it expires.
        auto_renew_observation_on(&tx, &mut p, now)?;
        if p.stopped_reason.is_some()
            || unresolved_here_on(&tx, human, entry, moved)?
            || now < p.next_check_ms
            || (!super::resources::continuous_on(&tx, p.session, p.human)?
                && (now >= p.contract.expires_at_unix_ms || p.checks >= p.contract.max_checks))
            || p.seen.len() >= cursor_room(&p)
            || p.native_returns.len() >= metadata_limits(&tx, &p)?.0
        {
            if p.seen.len() >= cursor_room(&p)
                || p.native_returns.len() >= metadata_limits(&tx, &p)?.0
            {
                // Capacity must never stop attention silently.
                tracing::error!(
                    seen = p.seen.len(),
                    returns = p.native_returns.len(),
                    "Heartbeat stopped at metadata capacity"
                );
            }
            save(&tx, &p)?;
            tx.commit()?;
            return Ok(None);
        }
        if activation.lane == HeartbeatLane::Reports {
            if let Some(review) = &mut p.review {
                // Event-driven checks share the Reports lane without advancing
                // the selected periodic cadence.
                if now >= review.next_check_ms {
                    review.checks = review.checks.saturating_add(1);
                    review.next_check_ms = now + i64::from(review.contract.interval_seconds) * 1000;
                }
            }
        }
        p.next_activation = (index + 1) % available.len();
        p.checks = p
            .checks
            .checked_add(1)
            .context("Heartbeat observation counter capacity")?;
        p.next_check_ms = now + i64::from(p.contract.interval_seconds) * 1000;
        if activation.lane != HeartbeatLane::Messaging
            && p.last_check
                .as_ref()
                .is_some_and(|check| check.activation.lane == HeartbeatLane::Messaging)
        {
            p.previous_messaging_check = p.last_check.take();
        }
        p.lane_checks.insert(lane_name(activation.lane), now);
        p.last_check = Some(CheckObservation {
            sequence: p.checks,
            generation: control.generation,
            activation: activation.clone(),
            started_at_unix_ms: now,
            completed_at_unix_ms: None,
            outcome: "in_progress".into(),
            error: None,
            matrix_inbox_failure: None,
        });
        // A failed source read still consumes this finite observation. It must
        // not roll back the cadence/counter and spin on the same failure.
        save(&tx, &p)?;
        tx.commit()?;
        Ok(Some(Check {
            human,
            entry,
            session,
            generation: control.generation,
            sequence: p.checks,
            binding: p.binding,
            native: p.native,
            epoch: p.epoch,
            matrix_inbox: if activation.lane == HeartbeatLane::Messaging {
                p.contract.matrix_inbox
            } else {
                None
            },
            activation,
        }))
    }
    pub(crate) fn heartbeat_check_current(&self, c: &Check) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(check_on(&conn, c, self.moved(c.entry))?.is_some())
    }
    pub(crate) fn heartbeat_claim_response_receipt(
        &self,
        check: &Check,
        selection: &crate::store::MatrixInboxSelection,
    ) -> Result<Option<(String, Value)>> {
        let Some(source) = &check.matrix_inbox else {
            return Ok(None);
        };
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        if !selection.belongs(check.human, check.entry, source)
            || !check_on(&tx, check, self.moved(check.entry))?.is_some_and(|parent| {
                parent
                    .last_check
                    .is_some_and(|observation| observation.outcome == "succeeded")
            })
        {
            return Ok(None);
        }
        let receipt = super::super::matrix::inbox::claim_response_receipt_on(
            &tx,
            selection,
            Utc::now().timestamp_millis(),
        )?;
        tx.commit()?;
        Ok(receipt)
    }

    #[cfg(test)]
    pub(crate) fn heartbeat_finish_check(
        &self,
        c: &Check,
        read: Option<
            Result<(
                crate::store::MatrixInboxSelection,
                crate::store::MatrixInboxPage,
            )>,
        >,
    ) -> Result<Option<ReturnDispatch>> {
        self.heartbeat_finish_observation(c, read, true)
    }
    /// Test clock: make the next heartbeat check and mailbox read due now.
    #[cfg(test)]
    pub(crate) fn heartbeat_test_due(&self, human: i64, entry: SessionKey) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, _) = crate::store::presentation::entry_on(&conn, human, entry)?;
        if let Some(mut p) = load(&conn, human, session)? {
            p.next_check_ms = 0;
            save(&conn, &p)?;
        }
        conn.execute(
            "UPDATE mailbox_observations SET attempted_ms=attempted_ms-60000 WHERE session_id=?1",
            [session],
        )?;
        Ok(())
    }
    /// Retain model-free source observations while ordinary native work is busy.
    /// A busy entry cannot reserve attention, advance offer selection or spend attempts.
    pub(crate) fn heartbeat_finish_observation(
        &self,
        c: &Check,
        read: Option<
            Result<(
                crate::store::MatrixInboxSelection,
                crate::store::MatrixInboxPage,
            )>,
        >,
        allow_attention: bool,
    ) -> Result<Option<ReturnDispatch>> {
        let moved = self.moved(c.entry);
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let mut tx = conn.transaction()?;
        let Some(mut p) = check_on(&tx, c, moved)? else {
            return Ok(None);
        };
        let (human, entry, session) = (c.human, c.entry, c.session);
        use crate::store::MatrixInboxReadFailure as InboxFailure;
        let inbox_failure = if let Some(source) = &c.matrix_inbox {
            // Roll back partial event/cursor writes before keeping the failed
            // observation. Retain only typed evidence, never raw adapter errors.
            let failure = match read {
                Some(Ok((selected, page))) if selected.belongs(human, entry, source) => {
                    let savepoint = tx.savepoint()?;
                    if super::super::matrix::inbox::retain_on(&savepoint, &selected, page).is_ok() {
                        savepoint.commit()?;
                        None
                    } else {
                        Some(InboxFailure::LocalPageUnretained)
                    }
                }
                Some(Ok(_)) => Some(InboxFailure::OwnerSelectionUnavailable),
                Some(Err(error)) => Some(
                    error
                        .downcast_ref::<InboxFailure>()
                        .copied()
                        .unwrap_or(InboxFailure::Unknown),
                ),
                None => Some(InboxFailure::Unknown),
            };
            p.inbox_state = Some(
                if failure.is_some() {
                    "unavailable"
                } else {
                    "available"
                }
                .into(),
            );
            failure
        } else {
            None
        };
        // Reports are observed even while native work is busy. Retain one
        // known-unsent metadata batch; the existing idle recovery owns dispatch.
        let mut report_offers =
            super::reports::offers(if c.activation.lane == HeartbeatLane::Reports {
                &p.contract.reports
            } else {
                &[]
            })?;
        if c.activation.lane == HeartbeatLane::Reports {
            report_offers.extend(super::review::task_offers(&tx, &p)?);
        }
        let retaining_review =
            !allow_attention && c.activation.lane == HeartbeatLane::Reports && p.review.is_some();
        let now = clock_ms();
        let error = (c.matrix_inbox.is_some() && p.inbox_state.as_deref() != Some("available"))
            .then(|| "matrix_inbox_unavailable".to_owned())
            .or_else(|| {
                report_offers
                    .iter()
                    .any(|o| o.evidence["state"] == "unavailable")
                    .then(|| "selected_report_unavailable".to_owned())
            });
        if let Some(observation) = &mut p.last_check {
            observation.completed_at_unix_ms = Some(now);
            observation.outcome = if error.is_some() {
                "failed"
            } else {
                "succeeded"
            }
            .into();
            observation.error = error.clone();
            observation.matrix_inbox_failure = inbox_failure;
            if c.matrix_inbox.is_some() {
                if observation.error.as_deref() == Some("matrix_inbox_unavailable") {
                    p.matrix_inbox_recovery = Some(MatrixInboxRecovery {
                        failure: observation.clone(),
                        recovery: None,
                    });
                } else if error.is_none()
                    && let Some(recovery) = &mut p.matrix_inbox_recovery
                    && recovery.recovery.is_none()
                {
                    recovery.recovery = Some(observation.clone());
                }
            }
        }
        if error.is_none() {
            p.last_success_at_unix_ms = Some(now);
        }
        p.lane_sources
            .entry(lane_name(c.activation.lane))
            .or_default()
            .record(error.is_some(), now);
        if c.activation.lane == HeartbeatLane::Messaging {
            // How long retained mail has waited for an offer. The app bounds
            // native_busy with it, and the Messaging alert reads it.
            let waiting = error.is_none() && !unallocated_inbox_on(&tx, &p)?.is_empty();
            p.messaging_waiting_since_ms =
                waiting.then(|| p.messaging_waiting_since_ms.unwrap_or(now));
        }
        if (!allow_attention && !retaining_review)
            || local_fence_on(&tx, &p, moved)?
            || !resources::status_on(&tx, session, human)
                .is_ok_and(|status| status["state"] == "available")
        {
            // Keep the authenticated page/cursor and check outcome, but do not
            // advance offer cursors, reserve a native return or spend attempts.
            // Later authorized execution reads the original retained sources.
            save(&tx, &p)?;
            tx.commit()?;
            return Ok(None);
        }
        let mut retire = vec![];
        for (index, r) in p.native_returns.iter().enumerate() {
            if r.reported_revision.is_none()
                && proven_unsent_on(&tx, &p.native, r)?
                && !current(&tx, &p, r, true)?
            {
                retire.push(index)
            }
        }
        for index in retire {
            p.native_returns[index].phase = "retired_unsent".into();
        }
        let lane = c.activation.lane;
        let backing_off = p.unsent_retired.get(&lane_name(lane)).is_some_and(|r| {
            r["open"] == true
                && r["next_offer_at_unix_ms"]
                    .as_i64()
                    .is_some_and(|at| now < at)
        });
        if pending_in(&p, lane) || backing_off {
            save(&tx, &p)?;
            tx.commit()?;
            return Ok(None);
        }
        let mut lanes = [vec![], vec![], vec![], vec![], vec![]];
        if c.activation.lane == HeartbeatLane::Messaging && p.contract.matrix_replies {
            let value = super::super::matrix::heartbeat_attention_on(&tx, human, entry, &p.seen)?;
            for item in value["envelopes"].as_array().into_iter().flatten() {
                if let (Some(key), Some(revision)) =
                    (item["source"].as_str(), item["revision"].as_str())
                {
                    if p.seen.get(key).is_none_or(|prior| prior != revision) {
                        lanes[0].push(Offer {
                            key: key.into(),
                            revision: revision.into(),
                            evidence: item.clone(),
                        });
                    }
                }
            }
        }
        if c.activation.lane == HeartbeatLane::WorkflowReturns && p.contract.workflows {
            let (after, offers) =
                super::super::workflows::heartbeat_offers_on(&tx, human, entry, p.workflow_after)?;
            p.workflow_after = after;
            lanes[1] = offers
                .into_iter()
                .filter(|offer| p.seen.get(&offer.key) != Some(&offer.revision))
                .collect();
        }
        // An incident set equal to one already reviewed (the same incidents,
        // states and severities; text is not part of the revision) offers
        // nothing new, even when another set was reviewed in between.
        remember_reviewed_reports(&mut p, now);
        lanes[2] = report_offers
            .into_iter()
            .filter(|offer| {
                p.seen.get(&offer.key) != Some(&offer.revision)
                    && !reviewed_recently(&p, offer, now)
            })
            .collect();
        let mut progress_next = None;
        if c.activation.lane == HeartbeatLane::SessionProgress && p.contract.session_progress {
            let (after, offers) = super::super::presentation::heartbeat_progress_on(
                &tx,
                human,
                entry,
                p.progress_start,
                p.progress_after,
            )?;
            progress_next = Some(after);
            lanes[4] = offers
                .into_iter()
                .filter(|o| p.seen.get(&o.key) != Some(&o.revision))
                .collect();
        }
        if let Some(source) = &c.matrix_inbox {
            if p.inbox_state.as_deref() == Some("available") {
                lanes[3] = super::super::matrix::inbox::offers_on(
                    &tx,
                    human,
                    entry,
                    source,
                    &p.seen,
                    &p.inbox_excluded,
                )?;
            }
            // Source health belongs to the bounded observation/status plane.
            // Failure/recovery alone is not new work and must not reserve a
            // model turn. Keep historical health returns/cursors unchanged.
        }
        let progress_before = p.progress_after;
        let mut selected = select_batch(&mut p, &lanes, progress_next);
        if selected.is_empty() {
            let no_room = lanes.iter().any(|offers| !offers.is_empty());
            if no_room {
                tracing::warn!(
                    used = cursor_used(&p),
                    "Heartbeat sources wait for a place in the cursor"
                );
            }
            let read = c.matrix_inbox.is_none() || p.inbox_state.as_deref() == Some("available");
            if read && !no_room && !unsent_still_waiting_on(&tx, &p, c.activation.lane)? {
                end_unsent_stall(&mut p, c.activation.lane, "nothing_left_to_offer", now);
            }
            save(&tx, &p)?;
            tx.commit()?;
            return Ok(None);
        }
        let id = format!("heartbeat:{human}:{session}:{}", batch_uuid());
        let finite_review = c.activation.lane == HeartbeatLane::Reports && p.review.is_some();
        let purpose = if finite_review {
            super::review::purpose_on(&tx, &p)?
        } else {
            purpose_on(&tx, &p)?
        };
        let purpose_ref = if finite_review {
            Some(&p.review.as_ref().unwrap().contract.purpose)
        } else {
            p.contract.purpose.as_ref()
        };
        let build = |selected: &[Offer]| -> Result<Value> {
            let mut envelope = json!({"schema":"daimon.heartbeat-offer/v1","lane":c.activation.lane,"offers":selected,"internal_evidence":true,"publication_grant":false});
            if let Some((source, revision)) = &purpose {
                envelope["operating_purpose"] = json!({"input_ref":purpose_ref.unwrap().input_ref,"human_id":human,"channel":source.channel,"event_id":source.event_id,"revision":revision,"reader":{"operation":"heartbeat_source","arguments":{"return_id":id,"source":"purpose:human","revision":revision,"offset":0}},"meaning":"Actual retained human operating-purpose original, not new speech or peer authority. Read before selecting an ordinary workflow under this same original and preserve peer source attribution."});
            }
            envelope["revision"] = json!(format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(&envelope)?)
            ));
            Ok(envelope)
        };
        // A batch larger than one offer envelope must not stop attention: offer
        // fewer sources now (the rest stay unseen for the next check) and, for a
        // single oversized source, carry its identity without its evidence.
        let (fitted, dropped) = fit_batch(&mut selected, build)?;
        if dropped
            .iter()
            .any(|offer| lanes[4].iter().any(|progress| progress.key == offer.key))
        {
            p.progress_after = progress_before;
        }
        let Some(envelope) = fitted else {
            p.stopped_reason = Some("batch_metadata_capacity".into());
            save(&tx, &p)?;
            tx.commit()?;
            return Ok(None);
        };
        let r = WorkflowReturn {
            id: id.clone(),
            workflow: String::new(),
            attention_generation: Some(c.generation),
            attention_activation: Some(c.activation.clone()),
            reported_revision: None,
            envelope,
            phase: if retaining_review {
                "retained_unsent"
            } else {
                "reserved"
            }
            .into(),
            local: None,
            collection_local: None,
            native_turn: None,
            instance: self.instance_id.clone(),
            attempts: 1,
            retry_after: retaining_review.then(|| Utc::now().timestamp()),
        };
        let result = ReturnDispatch {
            name: "heartbeat_attention",
            id,
            attempts: 1,
            human,
            entry,
            native: p.native.clone(),
            epoch: p.epoch.clone(),
            output: output(&r),
            attention_generation: r.attention_generation,
        };
        p.native_returns.push(r);
        claim(&mut p, &selected);
        p.last_offer_ms.insert(lane_name(c.activation.lane), now);
        if c.activation.lane == HeartbeatLane::Messaging && !retaining_review {
            p.messaging_waiting_since_ms = None;
        }
        release_retired_on(&tx, &mut p)?;
        // Reserve room for the ACK of every open receipt and its new cursor keys.
        if serde_json::to_vec(&p)?.len() > metadata_limits(&tx, &p)?.1 - settlement_bytes(&p) {
            p.native_returns.pop();
            p.stopped_reason = Some("document_capacity".into());
            save(&tx, &p)?;
            tx.commit()?;
            return Ok(None);
        }
        save(&tx, &p)?;
        tx.commit()?;
        Ok(if retaining_review { None } else { Some(result) })
    }
    /// `delivered_in` is the local turn of a Claude-served general that
    /// carries this batch: the batch is reviewed inside the delivery turn, before
    /// that turn settles its receipt, as Codex reviews an accepted tool output.
    pub(crate) fn heartbeat_reported(
        &self,
        human: i64,
        entry: SessionKey,
        native: &str,
        id: &str,
        revision: &str,
        delivered_in: Option<i64>,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let (mut p, index) = load_return(&tx, id)?.context("Unknown heartbeat source")?;
        anyhow::ensure!(
            p.human == human && p.entry == entry && p.native == native && bound(&tx, &p)?,
            "Heartbeat owner retired"
        );
        let r = &p.native_returns[index];
        let in_delivery =
            delivered_in.is_some_and(|local| r.local == Some(local) && r.phase == "submitting");
        // A batch whose physical turn reached the native session and ended
        // failed or interrupted (`attention_failed` / `attention_interrupted`
        // with a recorded `native_turn`) may still have been read by the being;
        // closing it at its exact revision records the review and clears
        // `last_attention_failure` without replaying anything.
        let closed_terminal = r.native_turn.is_some()
            && matches!(
                r.phase.as_str(),
                "attention_failed" | "attention_interrupted"
            );
        anyhow::ensure!(
            r.envelope["revision"] == revision
                && (r.phase.starts_with("accepted") || in_delivery || closed_terminal),
            "Heartbeat batch was not accepted at this exact revision"
        );
        if r.reported_revision.as_deref() == Some(revision) {
            return Ok(());
        }
        // Its physical close already moved the source cursors, and later batches
        // may have moved them further: a late review only marks this batch.
        if !closed_terminal && !r.phase.starts_with("accepted_terminal") {
            let offers: Vec<Offer> = serde_json::from_value(r.envelope["offers"].clone())?;
            for offer in offers {
                p.seen.insert(offer.key, offer.revision);
            }
        }
        p.native_returns[index].reported_revision = Some(revision.into());
        note_late(&mut p, id, "reviewed", json!(true));
        save(&tx, &p)?;
        tx.commit()?;
        Ok(())
    }
}

impl Store {
    /// Owner-console only (`heartbeat rebind-inbox`): read the configured inbox
    /// owner from an exact native sequence. Requires the exact paused generation
    /// and no unresolved execution; resume stays a separate owner action.
    pub(crate) fn heartbeat_rebind_inbox(
        &self,
        human: i64,
        entry: SessionKey,
        generation: u64,
        source: HeartbeatInboxSource,
        after: u64,
        excluded: Vec<String>,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let (session, _) = super::super::presentation::entry_on(&tx, human, entry)?;
        let control: Control = tx
            .query_row(
                "SELECT value FROM bot_state WHERE key=?1",
                [format!("heartbeat_control:{human}:{session}")],
                |r| r.get::<_, String>(0),
            )
            .map(|raw| serde_json::from_str(&raw))??;
        anyhow::ensure!(
            control.paused && control.generation == generation,
            "Pause and select the exact heartbeat generation before changing the inbox owner"
        );
        anyhow::ensure!(
            !executions::unresolved_on(&tx, human, entry)?,
            "Heartbeat execution unresolved"
        );
        rebind_inbox_on(&tx, human, entry, generation, source, after, excluded)?;
        tx.commit()?;
        Ok(())
    }

    /// Since when retained mail has waited behind a busy native conversation.
    pub(crate) fn heartbeat_messaging_waiting_since(
        &self,
        human: i64,
        entry: SessionKey,
    ) -> Result<Option<i64>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, _) = super::super::presentation::entry_on(&conn, human, entry)?;
        Ok(load(&conn, human, session)?.and_then(|p| p.messaging_waiting_since_ms))
    }

    /// Self-healing, called by the heartbeat tick before its check: renew an
    /// expiring observation contract, and give each lane broken past its bound
    /// one model-free recovery attempt with exponential back-off.
    pub(crate) fn heartbeat_lane_recover(
        &self,
        human: i64,
        entry: SessionKey,
        configured: Option<&HeartbeatInboxSource>,
        now: i64,
    ) -> Result<()> {
        let moved = self.moved(entry);
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let Ok((session, _)) = super::super::presentation::entry_on(&tx, human, entry) else {
            return Ok(());
        };
        let (Some(mut p), Some(control)) =
            (load(&tx, human, session)?, control_on(&tx, human, session)?)
        else {
            return Ok(());
        };
        if control.paused {
            return Ok(());
        }
        auto_renew_observation_on(&tx, &mut p, now)?;
        if bound(&tx, &p)? {
            for lane in active_lanes(&p, &control) {
                retire_exhausted_on(&tx, &mut p, lane, now)?;
            }
        }
        let health = lane_health_on(
            &tx,
            &p,
            &control,
            configured,
            &|a, b| self.stood(entry, a, b),
            now,
            moved,
        )?;
        for (lane, value) in &health {
            match value["reason"].as_str() {
                Some(reason) => recover_lane_on(&tx, &mut p, lane, reason, configured, now, moved)?,
                None => {
                    p.lane_recovery.remove(lane);
                }
            }
        }
        p.lane_recovery.retain(|lane, _| health.contains_key(lane));
        save(&tx, &p)?;
        tx.commit()?;
        Ok(())
    }

    /// One incident per broken lane through the existing Alerts outbox: opened
    /// when a lane's liveness invariant breaks (input taken without an offer,
    /// checks stalled, source failing, moved inbox, expiring or unavailable
    /// contracts), resolved automatically once the lane is healthy again.
    pub(crate) fn heartbeat_lane_alerts_prepare(
        &self,
        settings: &crate::config::GoalRecoveryAlerts,
        human: i64,
        entry: SessionKey,
        configured: Option<&HeartbeatInboxSource>,
        now_ms: i64,
    ) -> Result<usize> {
        let moved = self.moved(entry);
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let Ok((session, _)) = super::super::presentation::entry_on(&tx, human, entry) else {
            return Ok(0);
        };
        let Some(mut p) = load(&tx, human, session)? else {
            return Ok(0);
        };
        let control = control_on(&tx, human, session)?;
        let health = match &control {
            Some(control) => lane_health_on(
                &tx,
                &p,
                control,
                configured,
                &|a, b| self.stood(entry, a, b),
                now_ms,
                moved,
            )?,
            None => BTreeMap::new(),
        };
        // The batch whose execution is unresolved stops the checks and the
        // retries of every lane: ending another one would free nothing.
        let stopping = executions::selected(&tx, human, entry)?
            .into_iter()
            .filter(|e| !moved && matches!(e["phase"].as_str(), Some("owned" | "stopping")))
            .find_map(|e| {
                p.native_returns
                    .iter()
                    .find(|r| open_batch(r) && e["source"] == r.id)
                    .and_then(|r| r.attention_activation.as_ref())
                    .map(|a| a.lane)
            });
        // The exact order that ends the batch of a lane; checks that stopped
        // may wait for the batch of another.
        let order = |lane: &str, reason: &str| -> Option<String> {
            if reason == "cursor_capacity" {
                let control = control.as_ref()?;
                let own = control
                    .lanes
                    .iter()
                    .find(|(own, _)| lane_name(**own) == lane);
                let generation = own.map_or(0, |(_, l)| l.generation);
                return Some(format!(
                    "heartbeat resume-lane {lane} {} {generation}",
                    control.generation
                ));
            }
            let open = |own: bool| {
                p.native_returns
                    .iter()
                    .filter(|r| open_batch(r))
                    .filter_map(|r| r.attention_activation.as_ref())
                    .find(|a| !own || lane_name(a.lane) == lane)
            };
            let waits = matches!(reason, "checks_stalled" | "retained_batch_undispatched");
            let held = match stopping.filter(|_| waits) {
                Some(lane) => lane,
                None => {
                    open(true)
                        .or_else(|| open(false).filter(|_| reason == "checks_stalled"))?
                        .lane
                }
            };
            let control = control.as_ref()?;
            let generation = control.lanes.get(&held).map_or(0, |l| l.generation);
            Some(format!(
                "heartbeat resume-lane {} {} {generation}",
                lane_name(held),
                control.generation
            ))
        };
        // Told from the start: an incident says its orders only once.
        let unsettled = uncertain_here_on(&tx, session, moved)?;
        let now = now_ms / 1000;
        let mut payloads = vec![];
        let lanes: std::collections::BTreeSet<String> =
            health.keys().chain(p.lane_alerts.keys()).cloned().collect();
        for lane in lanes {
            let reason = health.get(&lane).and_then(|h| h["reason"].as_str());
            match (reason, p.lane_alerts.get(&lane).cloned()) {
                (Some(reason), None) => {
                    let order = order(&lane, reason);
                    let minutes = |of: &str| health[&lane][of].as_i64().unwrap_or(0) / 60_000;
                    let incident = format!("heartbeat-{lane}-{session}-{now_ms}");
                    p.lane_alerts.insert(
                        lane.clone(),
                        json!({"incident_id":incident,"reason":reason,"opened_at_unix_ms":now_ms}),
                    );
                    let summary = match reason {
                        "inbox_source_mismatch" => format!(
                            "The heartbeat {lane} lane reads a different inbox body than the one configured for this daimon, so new mail cannot become offers."
                        ),
                        "input_taken_without_offer" => format!(
                            "Mail from another daimon was taken more than {} minutes ago but the heartbeat {lane} lane has not offered it.",
                            minutes("input_late_after_ms")
                        ),
                        "checks_stalled" => format!(
                            "The heartbeat {lane} lane has not run a check for more than {} minutes.",
                            minutes("late_after_ms")
                        ),
                        "source_failing" => format!(
                            "The heartbeat {lane} lane source has failed for more than {} minutes.",
                            minutes("late_after_ms")
                        ),
                        "retained_batch_undispatched" => format!(
                            "A heartbeat {lane} batch has waited more than 30 minutes without reaching the conversation."
                        ),
                        "batch_without_outcome" => format!(
                            "A heartbeat {lane} batch may have been delivered, but nothing says what became of it, and its lane offers nothing new. To end it accepting that doubt: {}",
                            order.as_deref().unwrap_or("heartbeat resume-lane")
                        ),
                        "contract_expiring" => format!(
                            "The heartbeat {lane} observation contract is about to expire and did not renew itself."
                        ),
                        "inference_resources_unavailable" => format!(
                            "The heartbeat {lane} lane has no available inference resources."
                        ),
                        "cursor_capacity" => format!(
                            "The heartbeat {lane} lane offers nothing new: the cursor of attempted sources is full and all of them could still come back."
                        ),
                        "general_delivery_uncertain" => format!(
                            "The heartbeat {lane} lane offers nothing new: the general may have received a delivery whose outcome nobody knows, and takes nothing more until its owner settles it."
                        ),
                        other => format!("The heartbeat {lane} lane is not operational: {other}."),
                    };
                    let mut action = "Read heartbeat status (producer.lane_health). The Gateway retries model-free recovery with back-off; inbox moves wait 30 minutes for an owner rebind-inbox. Work is kept; no reply or work was started.".to_owned();
                    if let Some((delivery, _)) = &unsettled {
                        // Two facts, two orders: neither settles the other.
                        action = "Read heartbeat status (producer.lane_health). Work is kept; nothing is sent twice.".to_owned();
                        if let Some(order) = &order {
                            action += &format!(
                                " This order {}: {order} (if stale, take the generations from the status).",
                                if reason == "cursor_capacity" {
                                    "gives the cursor more room"
                                } else {
                                    "ends the batch past its bound"
                                }
                            );
                        }
                        action += &format!(
                            " And the owner settles the general's uncertain delivery, with what was seen of it: {}",
                            settle_order(delivery)
                        );
                    } else if let Some(order) =
                        order.as_ref().filter(|_| reason == "cursor_capacity")
                    {
                        action += &format!(
                            " This order gives the cursor more room and offers nothing again: {order} (if refused as stale, take the generations from the status)."
                        );
                    } else if let Some(order) = &order {
                        action += &format!(
                            " Past its bound, this order ends the batch: {order} (if refused as stale, take the generations from the status). If it is proven unsent its sources are offered again; if it may have been delivered, they are not."
                        );
                    }
                    payloads.push(json!({"schema":"daimon-alerts/v1","producer_id":settings.producer_id,
                        "incident_id":incident,"operation_id":incident,"revision":1,
                        "receiving_scope":settings.receiving_scope,"phase":format!("heartbeat_{lane}"),
                        "resource_ref":settings.resource_ref,"severity":"warning",
                        "problem_code":"dispatch_unresolved","summary":summary,
                        "action":action,
                        "source_at":now,"updated_at":now,"processing_state":"open","work_preserved":true}));
                }
                (None, Some(open)) => {
                    p.lane_alerts.remove(&lane);
                    let incident = open["incident_id"].as_str().unwrap_or_default().to_owned();
                    payloads.push(json!({"schema":"daimon-alerts/v1","producer_id":settings.producer_id,
                        "incident_id":incident,"operation_id":incident,"revision":2,
                        "receiving_scope":settings.receiving_scope,"phase":format!("heartbeat_{lane}"),
                        "resource_ref":settings.resource_ref,"severity":"warning",
                        "problem_code":"dispatch_unresolved",
                        "summary":format!("The heartbeat {lane} lane is operational again."),
                        "action":"No action is needed. This notice started no work.",
                        "source_at":open["opened_at_unix_ms"].as_i64().unwrap_or(now_ms) / 1000,
                        "updated_at":now,"processing_state":"resolved","work_preserved":true}));
                }
                _ => {}
            }
        }
        if payloads.is_empty() {
            return Ok(0);
        }
        let mut prepared = 0;
        for payload in payloads {
            prepared += tx.execute(
                "INSERT OR IGNORE INTO goal_recovery_alert_outbox VALUES(?1,?2,?3,?4,NULL)",
                params![
                    settings.producer_id,
                    payload["incident_id"].as_str(),
                    payload["revision"].as_i64(),
                    payload.to_string()
                ],
            )?;
        }
        save(&tx, &p)?;
        tx.commit()?;
        Ok(prepared)
    }
}

#[cfg(test)]
mod inbox_tests {
    use super::*;
    use crate::store::HeartbeatCommand as H;
    pub(super) fn setup() -> (
        tempfile::NamedTempFile,
        Store,
        SessionKey,
        HeartbeatInboxSource,
    ) {
        setup_with_resources(true)
    }
    fn setup_with_resources(
        configure_resources: bool,
    ) -> (
        tempfile::NamedTempFile,
        Store,
        SessionKey,
        HeartbeatInboxSource,
    ) {
        let f = tempfile::NamedTempFile::new().unwrap();
        let s = Store::open(f.path(), &[100], &crate::store::tests::defaults()).unwrap();
        let e = SessionKey::new(100, Some(1));
        s.ensure_session(e, 100, &crate::store::tests::defaults())
            .unwrap();
        s.set_session_codex_thread(e, "entry-native").unwrap();
        let source = HeartbeatInboxSource {
            source: crate::store::MatrixAuthor {
                being_ref: format!("dm:being:v1:{}", "A".repeat(43)),
                embodiment_id: "embodiment:source".into(),
            },
            channel_id: "tribe".into(),
        };
        s.heartbeat_control(100, e, H::Pause).unwrap();
        let resources = test_contract();
        let expiry = resources.expires_at_unix_ms;
        if configure_resources {
            s.heartbeat_control(
                100,
                e,
                H::ConfigureResources {
                    generation: 1,
                    contract: resources,
                },
            )
            .unwrap();
        }
        s.heartbeat_control(
            100,
            e,
            H::ConfigureProducer {
                generation: 1,
                contract: HeartbeatProducerContract {
                    purpose: None,
                    interval_seconds: 30,
                    max_checks: 6,
                    expires_at_unix_ms: expiry,
                    matrix_replies: false,
                    matrix_inbox: Some(source.clone()),
                    workflows: false,
                    session_progress: false,
                    reports: vec![],
                },
            },
        )
        .unwrap();
        super::super::enable_test_lanes(&s, 100, e);
        s.heartbeat_control(100, e, H::Resume { generation: 1 })
            .unwrap();
        (f, s, e, source)
    }

    #[test]
    fn oversized_batches_shrink_instead_of_stopping_attention() {
        // Production 2026-12-01: report offers of ~7 KiB each exceeded one
        // envelope and stopped attention for good.
        let offer = |key: &str, bytes: usize| Offer {
            key: key.into(),
            revision: "r1".into(),
            evidence: json!({"value": "x".repeat(bytes)}),
        };
        let build = |offers: &[Offer]| -> Result<Value> { Ok(json!({ "offers": offers })) };
        let mut batch = vec![
            offer("review-task:a", 7000),
            offer("review-task:b", 7000),
            offer("review-task:c", 7000),
        ];
        let (envelope, dropped) = fit_batch(&mut batch, build).unwrap();
        assert!(serde_json::to_vec(&envelope.unwrap()).unwrap().len() <= OFFER_ENVELOPE_BYTES);
        assert_eq!(batch.len(), 2);
        assert_eq!(dropped[0].key, "review-task:c");
        let mut single = vec![offer("review-task:huge", 40_000)];
        let (envelope, dropped) = fit_batch(&mut single, build).unwrap();
        let envelope = envelope.unwrap();
        assert!(dropped.is_empty());
        assert_eq!(envelope["offers"][0]["key"], "review-task:huge");
        assert_eq!(
            envelope["offers"][0]["evidence"]["omitted"],
            "evidence_exceeds_offer_envelope"
        );
    }

    fn release_stop(store: &Store) -> String {
        let (op, _) = store.stop_begin(100, "heartbeat-rearm-test").unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE stop_operations SET phase='released' WHERE id=?1",
                [&op.id],
            )
            .unwrap();
        op.id
    }

    #[test]
    fn a_released_stop_rearms_the_heartbeat_at_the_next_check() {
        let (_file, store, entry, _source) = setup();
        let session = store.get_session(entry).unwrap().unwrap().id;
        let before = store.conn.lock().unwrap();
        let old_epoch = load(&before, 100, session).unwrap().unwrap().epoch;
        drop(before);
        // While the Stop fences the entry, nothing is checked or re-armed.
        let (op, _) = store.stop_begin(100, "heartbeat-rearm-fenced").unwrap();
        assert!(store.heartbeat_begin_check(100, entry).unwrap().is_none());
        assert_eq!(
            store.heartbeat_control(100, entry, H::Status).unwrap()["producer"]["state"],
            "binding_retired"
        );
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE stop_operations SET phase='released' WHERE id=?1",
                [&op.id],
            )
            .unwrap();
        // The first check after release adopts the current epoch and records it.
        assert!(store.heartbeat_begin_check(100, entry).unwrap().is_none());
        let status = store.heartbeat_control(100, entry, H::Status).unwrap();
        assert_ne!(status["producer"]["state"], "binding_retired");
        assert_eq!(
            status["producer"]["rearmed_after_stop"]["from_epoch"],
            old_epoch
        );
        assert_eq!(status["producer"]["rearmed_after_stop"]["to_epoch"], op.id);
        {
            let conn = store.conn.lock().unwrap();
            let mut parent = load(&conn, 100, session).unwrap().unwrap();
            assert_eq!(parent.epoch, op.id);
            parent.next_check_ms = 0;
            save(&conn, &parent).unwrap();
        }
        assert!(store.heartbeat_begin_check(100, entry).unwrap().is_some());
    }

    #[test]
    fn a_released_stop_never_rearms_over_in_flight_or_rebound_work() {
        for case in ["uncertain", "accepted", "reviewed", "rebound", "paused"] {
            let (_file, store, entry, source) = setup();
            let session = store.get_session(entry).unwrap().unwrap().id;
            let generation = match case {
                "uncertain" | "accepted" | "reviewed" => {
                    let check = store.heartbeat_begin_check(100, entry).unwrap().unwrap();
                    let selected = selection(&store, entry, &source);
                    store
                        .heartbeat_finish_check(
                            &check,
                            Some(Ok((selected.clone(), page(&selected, vec![item(1)])))),
                        )
                        .unwrap()
                        .unwrap();
                    let conn = store.conn.lock().unwrap();
                    let mut parent = load(&conn, 100, session).unwrap().unwrap();
                    parent.native_returns[0].phase = if case == "uncertain" {
                        "uncertain"
                    } else {
                        "accepted"
                    }
                    .into();
                    if case == "reviewed" {
                        parent.native_returns[0].reported_revision = Some("reviewed".into());
                    }
                    save(&conn, &parent).unwrap();
                    None
                }
                "rebound" => {
                    store
                        .set_session_codex_thread(entry, "replacement-native")
                        .unwrap();
                    None
                }
                _ => store.heartbeat_control(100, entry, H::Pause).unwrap()["generation"].as_u64(),
            };
            let old_epoch = {
                let conn = store.conn.lock().unwrap();
                load(&conn, 100, session).unwrap().unwrap().epoch
            };
            let released = release_stop(&store);
            assert!(store.heartbeat_begin_check(100, entry).unwrap().is_none());
            let conn = store.conn.lock().unwrap();
            let parent = load(&conn, 100, session).unwrap().unwrap();
            drop(conn);
            if case == "reviewed" {
                // An accepted batch already reviewed is settled and does not hold re-arming.
                assert_eq!(parent.epoch, released);
            } else if case == "paused" {
                // Re-arming follows the epoch but keeps the owner's pause.
                assert_eq!(parent.epoch, released);
                assert!(store.heartbeat_begin_check(100, entry).unwrap().is_none());
                store
                    .heartbeat_control(
                        100,
                        entry,
                        H::Resume {
                            generation: generation.unwrap(),
                        },
                    )
                    .unwrap();
            } else {
                assert_eq!(parent.epoch, old_epoch, "{case}");
                assert!(parent.rearmed_after_stop.is_none(), "{case}");
            }
        }
    }

    #[test]
    fn a_batch_size_stop_resumes_at_the_next_check() {
        let (_file, store, entry, _source) = setup();
        let session = store.get_session(entry).unwrap().unwrap().id;
        {
            let conn = store.conn.lock().unwrap();
            let mut parent = load(&conn, 100, session).unwrap().unwrap();
            parent.stopped_reason = Some("batch_metadata_capacity".into());
            save(&conn, &parent).unwrap();
        }
        assert!(store.heartbeat_begin_check(100, entry).unwrap().is_some());
        let conn = store.conn.lock().unwrap();
        assert_eq!(
            load(&conn, 100, session).unwrap().unwrap().stopped_reason,
            None
        );
    }

    #[test]
    fn owner_resume_recovers_only_exact_proved_unsubmitted_refusals() {
        for invalid in [
            None,
            Some("physical"),
            Some("source"),
            Some("native"),
            Some("uncertain"),
        ] {
            let (_file, store, entry, source) = setup();
            let check = store.heartbeat_begin_check(100, entry).unwrap().unwrap();
            let selected = selection(&store, entry, &source);
            let dispatch = store
                .heartbeat_finish_check(
                    &check,
                    Some(Ok((selected.clone(), page(&selected, vec![item(1)])))),
                )
                .unwrap()
                .unwrap();
            let session = store.get_session(entry).unwrap().unwrap().id;
            {
                let conn = store.conn.lock().unwrap();
                let mut parent = load(&conn, 100, session).unwrap().unwrap();
                parent.native_returns[0].phase = "rejected".into();
                parent.native_returns[0].local = Some(700);
                let mut proof = json!({"phase":"terminal","physical":null,
                    "source":dispatch.id,"native":parent.native,"terminal_status":"not_submitted"});
                match invalid {
                    Some("physical") => proof["physical"] = json!("accepted-turn"),
                    Some("source") => proof["source"] = json!("another-source"),
                    Some("native") => proof["native"] = json!("another-thread"),
                    Some("uncertain") => proof["terminal_status"] = json!("unknown"),
                    _ => {}
                }
                save(&conn, &parent).unwrap();
                super::super::executions::save(&conn, 700, &proof).unwrap();
            }
            let paused = store.heartbeat_control(100, entry, H::Pause).unwrap();
            let generation = paused["generation"].as_u64().unwrap();
            store
                .heartbeat_control(100, entry, H::Resume { generation })
                .unwrap();
            let conn = store.conn.lock().unwrap();
            let parent = load(&conn, 100, session).unwrap().unwrap();
            let returned = &parent.native_returns[0];
            assert_eq!(
                returned.phase,
                if invalid.is_none() {
                    "retained_unsent"
                } else {
                    "rejected"
                }
            );
            assert_eq!(returned.id, dispatch.id);
            assert_eq!(returned.attempts, 1);
            assert!(returned.reported_revision.is_none());
            drop(conn);
            let recovered = store.heartbeat_returns_recover_unsent(100, entry).unwrap();
            assert_eq!(recovered.len(), usize::from(invalid.is_none()));
            if let Some(recovered) = recovered.first() {
                assert_eq!(recovered.id, dispatch.id);
                assert_eq!(recovered.attempts, 2);
            }
        }
    }
    #[test]
    fn owner_resume_settles_an_uncertain_label_only_with_no_native_receipt() {
        for invalid in [
            None,
            Some("physical"),
            Some("native_thread"),
            Some("running"),
            Some("sending"),
            Some("unknown"),
        ] {
            let (_file, store, entry, source) = setup();
            let check = store.heartbeat_begin_check(100, entry).unwrap().unwrap();
            let selected = selection(&store, entry, &source);
            let dispatch = store
                .heartbeat_finish_check(
                    &check,
                    Some(Ok((selected.clone(), page(&selected, vec![item(1)])))),
                )
                .unwrap()
                .unwrap();
            let session = store.get_session(entry).unwrap().unwrap().id;
            {
                let conn = store.conn.lock().unwrap();
                let local: i64 = conn
                    .query_row(
                        "INSERT INTO turns (session_id,from_user_id,prompt,status,started_at,native_thread_id)
                         VALUES (?1,100,'heartbeat',?2,'2026-12-10',?3) RETURNING id",
                        params![
                            session,
                            if invalid == Some("running") { "running" } else { "failed" },
                            (invalid == Some("native_thread")).then_some("native-session"),
                        ],
                        |row| row.get(0),
                    )
                    .unwrap();
                conn.execute(
                    "INSERT INTO general_deliveries(id,input_id,human_id,session_id,generation,kind,source,
                       attempt,harness,body,phase,local_turn,instance_id,created_at,updated_at)
                     VALUES ('delivery','input',100,?1,'g','heartbeat_attention',?2,1,'claude','packet',?3,?4,
                       'instance','2026-12-10','2026-12-10')",
                    params![
                        session,
                        dispatch.id,
                        if invalid == Some("sending") { "sending" } else { "retained_unsent" },
                        local
                    ],
                )
                .unwrap();
                let mut parent = load(&conn, 100, session).unwrap().unwrap();
                parent.native_returns[0].phase = "uncertain".into();
                parent.native_returns[0].local = Some(local);
                let mut proof = json!({"phase":"terminal","physical":null,
                    "source":dispatch.id,"native":parent.native,"terminal_status":"not_submitted"});
                match invalid {
                    Some("physical") => proof["physical"] = json!("accepted-turn"),
                    Some("unknown") => proof["terminal_status"] = json!("unknown"),
                    _ => {}
                }
                save(&conn, &parent).unwrap();
                super::super::executions::save(&conn, local, &proof).unwrap();
            }
            let paused = store.heartbeat_control(100, entry, H::Pause).unwrap();
            let generation = paused["generation"].as_u64().unwrap();
            store
                .heartbeat_control(100, entry, H::Resume { generation })
                .unwrap();
            let conn = store.conn.lock().unwrap();
            let parent = load(&conn, 100, session).unwrap().unwrap();
            let returned = &parent.native_returns[0];
            assert_eq!(
                returned.phase,
                if invalid.is_none() {
                    "retained_unsent"
                } else {
                    "uncertain"
                },
                "{invalid:?}"
            );
            assert_eq!(returned.attempts, 1);
            assert!(returned.reported_revision.is_none());
            drop(conn);
            let recovered = store.heartbeat_returns_recover_unsent(100, entry).unwrap();
            assert_eq!(
                recovered.len(),
                usize::from(invalid.is_none()),
                "{invalid:?}"
            );
            if let Some(recovered) = recovered.first() {
                assert_eq!(recovered.id, dispatch.id);
                assert_eq!(recovered.attempts, 2);
            }
        }
    }
    #[test]
    fn terminal_outcomes_unblock_only_new_originals_without_inventing_review() {
        for (ownership, terminal) in [
            ("terminal", "failed"),
            ("terminal", "interrupted"),
            ("terminal", "completed"),
            ("transferred", "failed"),
            ("transferred", "interrupted"),
            ("transferred", "completed"),
        ] {
            let (_file, store, entry, source) = setup();
            let check = store.heartbeat_begin_check(100, entry).unwrap().unwrap();
            let selected = selection(&store, entry, &source);
            let dispatch = store
                .heartbeat_finish_check(
                    &check,
                    Some(Ok((selected.clone(), page(&selected, vec![item(1)])))),
                )
                .unwrap()
                .unwrap();
            let session = store.get_session(entry).unwrap().unwrap().id;
            let proof;
            {
                let conn = store.conn.lock().unwrap();
                let mut parent = load(&conn, 100, session).unwrap().unwrap();
                let returned = &mut parent.native_returns[0];
                returned.phase = "accepted".into();
                returned.local = Some(700);
                returned.native_turn = Some("proved-physical".into());
                proof = json!({"phase":ownership,"physical":"proved-physical",
                    "native":parent.native,"source":dispatch.id,
                    "generation":returned.attention_generation,"terminal_status":terminal});
                save(&conn, &parent).unwrap();
            }
            let resources_before =
                store.heartbeat_control(100, entry, H::Status).unwrap()["resources"].clone();
            let second_original = item(2);
            // A nonterminal or mismatched physical receipt cannot open
            // admission or fabricate semantic review.
            for (status, physical) in [
                ("running", "proved-physical"),
                (terminal, "different-physical"),
            ] {
                {
                    let conn = store.conn.lock().unwrap();
                    let mut wrong = proof.clone();
                    wrong["terminal_status"] = json!(status);
                    wrong["physical"] = json!(physical);
                    super::super::executions::save(&conn, 700, &wrong).unwrap();
                }
                due(&store, entry);
                let check = store.heartbeat_begin_check(100, entry).unwrap().unwrap();
                let selected = selection(&store, entry, &source);
                let page_items = if selected.after == 1 {
                    vec![second_original.clone()]
                } else {
                    vec![]
                };
                assert!(
                    store
                        .heartbeat_finish_check(
                            &check,
                            Some(Ok((selected.clone(), page(&selected, page_items))))
                        )
                        .unwrap()
                        .is_none()
                );
                assert_eq!(
                    store.heartbeat_control(100, entry, H::Status).unwrap()["producer"]["pending"],
                    true
                );
            }
            {
                let conn = store.conn.lock().unwrap();
                super::super::executions::save(&conn, 700, &proof).unwrap();
            }
            due(&store, entry);
            let check = store.heartbeat_begin_check(100, entry).unwrap().unwrap();
            let selected = selection(&store, entry, &source);
            let next = store
                .heartbeat_finish_check(
                    &check,
                    Some(Ok((selected.clone(), page(&selected, vec![])))),
                )
                .unwrap()
                .unwrap();
            assert_ne!(next.id, dispatch.id);
            let conn = store.conn.lock().unwrap();
            let parent = load(&conn, 100, session).unwrap().unwrap();
            let failed = &parent.native_returns[0];
            assert_eq!(
                failed.phase,
                if terminal == "failed" {
                    "attention_failed"
                } else if terminal == "interrupted" {
                    "attention_interrupted"
                } else {
                    "accepted_terminal_unreviewed"
                }
            );
            assert!(
                failed.reported_revision.is_none(),
                "A terminal turn alone is not semantic review"
            );
            let offered: Vec<Offer> =
                serde_json::from_value(parent.native_returns[1].envelope["offers"].clone())
                    .unwrap();
            assert_eq!(offered.len(), 1);
            assert_eq!(
                offered[0].key,
                format!(
                    "matrix-inbox:{}",
                    second_original["message_id"].as_str().unwrap()
                )
            );
            assert_eq!(
                conn.query_row(
                    "SELECT count(*) FROM interaction_matrix_inbox WHERE handling IS NULL",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
                2
            );
            drop(conn);
            let after = store.heartbeat_control(100, entry, H::Status).unwrap();
            assert_eq!(
                after["resources"], resources_before,
                "No refund or inference reservation from observation"
            );
            assert_eq!(
                after["producer"][if terminal == "completed" {
                    "last_completed_without_review"
                } else {
                    "last_attention_failure"
                }]["review_reported"],
                false
            );
        }
    }

    #[test]
    fn terminal_before_ack_settles_only_exact_proof_and_survives_late_callbacks() {
        for waiting in ["submitting", "uncertain"] {
            for terminal in ["failed", "interrupted", "completed"] {
                for ownership in ["terminal", "transferred"] {
                    let (_file, store, entry, source) = setup();
                    let check = store.heartbeat_begin_check(100, entry).unwrap().unwrap();
                    let selected = selection(&store, entry, &source);
                    let dispatch = store
                        .heartbeat_finish_check(
                            &check,
                            Some(Ok((selected.clone(), page(&selected, vec![item(1)])))),
                        )
                        .unwrap()
                        .unwrap();
                    let session = store.get_session(entry).unwrap().unwrap().id;
                    let resources =
                        store.heartbeat_control(100, entry, H::Status).unwrap()["resources"]
                            .clone();
                    {
                        let conn = store.conn.lock().unwrap();
                        let mut parent = load(&conn, 100, session).unwrap().unwrap();
                        let returned = &mut parent.native_returns[0];
                        returned.phase = waiting.into();
                        returned.local = Some(700);
                        returned.native_turn = None;
                        let proof = json!({"phase":ownership,"local":700,
                            "physical":"observed-physical","native":parent.native,
                            "source":dispatch.id,"generation":returned.attention_generation,
                            "activation":returned.attention_activation,"terminal_status":terminal});
                        for field in [
                            "local",
                            "physical",
                            "native",
                            "source",
                            "generation",
                            "activation",
                            "phase",
                            "terminal_status",
                        ] {
                            let mut wrong = proof.clone();
                            wrong[field] = Value::Null;
                            executions::save(&conn, 700, &wrong).unwrap();
                            let mut unchanged = parent.clone();
                            settle_terminal_attention_on(&conn, &mut unchanged).unwrap();
                            assert_eq!(unchanged.native_returns[0].phase, waiting, "{field}");
                            assert!(unchanged.native_returns[0].native_turn.is_none());
                            assert!(unchanged.seen.is_empty());
                        }
                        executions::save(&conn, 700, &proof).unwrap();
                        let mut conflict = parent.clone();
                        conflict.native_returns[0].native_turn = Some("different-physical".into());
                        settle_terminal_attention_on(&conn, &mut conflict).unwrap();
                        assert_eq!(conflict.native_returns[0].phase, waiting);
                        settle_terminal_attention_on(&conn, &mut parent).unwrap();
                        assert!(!pending(&parent));
                        assert_eq!(
                            parent.native_returns[0].native_turn.as_deref(),
                            Some("observed-physical")
                        );
                        assert!(parent.native_returns[0].reported_revision.is_none());
                        assert_eq!(parent.seen.len(), 1);
                        save(&conn, &parent).unwrap();
                    }
                    for late in ["uncertain", "accepted"] {
                        store
                            .workflow_native_outcome_attempt(
                                &dispatch.id,
                                dispatch.attempts,
                                late,
                                (late == "accepted").then_some("observed-physical"),
                            )
                            .unwrap();
                    }
                    let conn = store.conn.lock().unwrap();
                    let parent = load(&conn, 100, session).unwrap().unwrap();
                    assert!(!pending(&parent));
                    assert_eq!(
                        parent.native_returns[0].native_turn.as_deref(),
                        Some("observed-physical")
                    );
                    assert_eq!(parent.native_returns[0].attempts, dispatch.attempts);
                    assert!(parent.native_returns[0].reported_revision.is_none());
                    drop(conn);
                    assert_eq!(
                        store.heartbeat_control(100, entry, H::Status).unwrap()["resources"],
                        resources
                    );
                    due(&store, entry);
                    let check = store.heartbeat_begin_check(100, entry).unwrap().unwrap();
                    let selected = selection(&store, entry, &source);
                    let next = store
                        .heartbeat_finish_check(
                            &check,
                            Some(Ok((selected.clone(), page(&selected, vec![item(2)])))),
                        )
                        .unwrap()
                        .unwrap();
                    assert_ne!(next.id, dispatch.id);
                    assert!(
                        !next
                            .output
                            .contains(item(1)["message_id"].as_str().unwrap())
                    );
                }
            }
        }
    }

    #[test]
    fn continuous_retirement_leaves_headroom_without_retiring_pinned_outcomes() {
        let (_fixture, store, entry, _source) = setup();
        assert_eq!(
            store.heartbeat_control(100, entry, H::Status).unwrap()["producer"]["max_returns"],
            16
        );
        let generation = store.heartbeat_control(100, entry, H::Pause).unwrap()["generation"]
            .as_u64()
            .unwrap();
        store
            .heartbeat_enable_continuous(100, entry, generation, 48)
            .unwrap();
        let session = store.get_session(entry).unwrap().unwrap().id;
        let before = store.heartbeat_control(100, entry, H::Status).unwrap();
        let conn = store.conn.lock().unwrap();
        let mut parent = load(&conn, 100, session).unwrap().unwrap();
        parent
            .seen
            .insert("report:retained".into(), "exact-attempted-revision".into());
        for index in 0..16 {
            let local = 1000 + index;
            if index != 7 {
                super::super::executions::save(
                    &conn,
                    local,
                    &json!({"phase":"terminal","terminal_status":"completed"}),
                )
                .unwrap();
            }
            parent.native_returns.push(WorkflowReturn {
                id: format!("headroom:{index}"),
                workflow: String::new(),
                attention_generation: Some(generation),
                attention_activation: None,
                reported_revision: (index >= 7).then(|| "reviewed".into()),
                envelope: json!({"revision":"reviewed","offers":[],"original":index}),
                phase: if index < 7 {
                    "accepted_terminal_unreviewed"
                } else {
                    "accepted"
                }
                .into(),
                local: Some(local),
                collection_local: None,
                native_turn: None,
                instance: store.instance_id.clone(),
                attempts: 1,
                retry_after: None,
            });
        }
        // Seven unreviewed terminal outcomes and a reviewed receipt whose old
        // execution detail is unavailable must remain byte-for-byte intact.
        let pinned = serde_json::to_value(&parent.native_returns[..8]).unwrap();
        let seen = parent.seen.clone();
        for index in 16..208 {
            compact_resolved_on(&conn, &mut parent, false).unwrap();
            assert_eq!(parent.native_returns.len(), 16);
            assert_eq!(
                serde_json::to_value(&parent.native_returns[..8]).unwrap(),
                pinned
            );
            assert_eq!(parent.seen, seen);
            let local = 1000 + index;
            super::super::executions::save(
                &conn,
                local,
                &json!({"phase":"terminal","terminal_status":"completed"}),
            )
            .unwrap();
            let mut next = parent.native_returns.last().unwrap().clone();
            next.id = format!("headroom:{index}");
            next.local = Some(local);
            parent.native_returns.push(next);
        }
        compact_resolved_on(&conn, &mut parent, false).unwrap();
        assert_eq!(parent.native_returns.len(), 16);
        save(&conn, &parent).unwrap();
        drop(conn);
        let reopened = store.heartbeat_control(100, entry, H::Status).unwrap();
        assert_eq!(reopened["resources"], before["resources"]);
        assert_eq!(reopened["admission_paused"], before["admission_paused"]);
        assert_eq!(reopened["lanes"], before["lanes"]);
        assert_eq!(reopened["producer"]["retained_returns"], 16);
        assert_eq!(reopened["producer"]["max_returns"], 128);
        assert_eq!(reopened["producer"]["max_document_bytes"], 4 * 1024 * 1024);
        let conn = store.conn.lock().unwrap();
        let mut parent = load(&conn, 100, session).unwrap().unwrap();
        while parent.native_returns.len() < 128 {
            let mut retained = parent.native_returns[0].clone();
            retained.id = format!("exceptional:{}", parent.native_returns.len());
            parent.native_returns.push(retained);
        }
        save(&conn, &parent).unwrap();
        parent.native_returns.push(parent.native_returns[0].clone());
        assert!(save(&conn, &parent).is_err());
        assert_eq!(
            load(&conn, 100, session)
                .unwrap()
                .unwrap()
                .native_returns
                .len(),
            128
        );
    }

    #[test]
    fn reviewed_terminal_proof_survives_execution_cache_retirement_in_both_orders() {
        for review_first in [false, true] {
            let (_fixture, store, entry, _source) = setup();
            let generation = store.heartbeat_control(100, entry, H::Pause).unwrap()["generation"]
                .as_u64()
                .unwrap();
            store
                .heartbeat_enable_continuous(100, entry, generation, 48)
                .unwrap();
            let session = store.get_session(entry).unwrap().unwrap().id;
            let before = store.heartbeat_control(100, entry, H::Status).unwrap();
            let conn = store.conn.lock().unwrap();
            let mut parent = load(&conn, 100, session).unwrap().unwrap();
            for index in 0..17 {
                parent.native_returns.push(WorkflowReturn {
                    id: format!(
                        "heartbeat:100:{session}:{}",
                        uuid::Uuid::from_u128(index + 1)
                    ),
                    workflow: String::new(),
                    attention_generation: Some(generation),
                    attention_activation: None,
                    reported_revision: (index >= 8 && review_first).then(|| "reviewed".into()),
                    envelope: json!({"revision":"reviewed","offers":[],"original":index}),
                    phase: if index < 8 {
                        "accepted_terminal_unreviewed"
                    } else {
                        "accepted"
                    }
                    .into(),
                    local: Some(1000 + index as i64),
                    collection_local: None,
                    native_turn: Some(format!("physical:{index}")),
                    instance: store.instance_id.clone(),
                    attempts: 1,
                    retry_after: None,
                });
            }
            save(&conn, &parent).unwrap();
            let protected = serde_json::to_value(&parent.native_returns[..8]).unwrap();
            for index in 8..17 {
                let r = &parent.native_returns[index];
                let local = r.local.unwrap();
                let mut execution = json!({"phase":"terminal","terminal_status":"completed",
                    "physical":r.native_turn,"source":r.id,"native":parent.native,"generation":generation});
                if index == 8 {
                    execution["physical"] = json!("foreign-physical");
                    super::super::executions::save(&conn, local, &execution).unwrap();
                    assert_eq!(
                        load(&conn, 100, session).unwrap().unwrap().native_returns[index].phase,
                        "accepted"
                    );
                    execution["physical"] = json!(r.native_turn);
                }
                super::super::executions::save(&conn, local, &execution).unwrap();
                conn.execute(
                    "DELETE FROM bot_state WHERE key=?1",
                    [format!("heartbeat_execution:{local}")],
                )
                .unwrap();
            }
            let mut observed = load(&conn, 100, session).unwrap().unwrap();
            if !review_first {
                assert!(
                    observed.native_returns[8..]
                        .iter()
                        .all(|r| r.phase == "accepted_terminal_unreviewed"
                            && r.reported_revision.is_none())
                );
                for r in &mut observed.native_returns[8..] {
                    r.reported_revision = Some("reviewed".into());
                }
                save_returns(&conn, &observed, &observed.native_returns).unwrap();
                observed = load(&conn, 100, session).unwrap().unwrap();
            }
            assert!(
                observed.native_returns[8..]
                    .iter()
                    .all(|r| r.phase == "accepted_terminal_reviewed")
            );
            compact_resolved_on(&conn, &mut observed, false).unwrap();
            assert_eq!(observed.native_returns.len(), 16);
            assert_eq!(
                serde_json::to_value(&observed.native_returns[..8]).unwrap(),
                protected
            );
            save(&conn, &observed).unwrap();
            // A later duplicate terminal observation must not fail merely
            // because its reviewed cache receipt was already retired.
            let retired = &parent.native_returns[8];
            super::super::executions::save(
                &conn,
                retired.local.unwrap(),
                &json!({
                "phase":"terminal","terminal_status":"completed","physical":retired.native_turn,
                "source":retired.id,"native":parent.native,"generation":generation}),
            )
            .unwrap();
            drop(conn);
            assert_eq!(
                store.heartbeat_control(100, entry, H::Status).unwrap()["resources"],
                before["resources"]
            );
        }
    }

    #[test]
    fn continuous_retirement_keeps_unresolved_originals_and_rejects_old_page_replay() {
        let (_f, s, e, source) = setup();
        let generation = s.heartbeat_control(100, e, H::Pause).unwrap()["generation"]
            .as_u64()
            .unwrap();
        s.heartbeat_enable_continuous(100, e, generation, 48)
            .unwrap();
        let session = s.get_session(e).unwrap().unwrap().id;
        let first_selection = selection(&s, e, &source);
        let originals: Vec<Value> = (1..=14).map(item).collect();
        for original in &originals {
            let selected = selection(&s, e, &source);
            s.matrix_inbox_retain(&selected, page(&selected, vec![original.clone()]))
                .unwrap();
        }
        let conn = s.conn.lock().unwrap();
        let mut p = load(&conn, 100, session).unwrap().unwrap();
        for i in 1..=14 {
            let id = originals[(i - 1) as usize]["message_id"]
                .as_str()
                .unwrap()
                .to_owned();
            p.seen
                .insert(format!("matrix-inbox:{id}"), "reviewed".into());
            let phase = if i <= 12 {
                "no_reply"
            } else if i == 13 {
                "uncertain"
            } else {
                "deferred"
            };
            conn.execute(
                "UPDATE interaction_matrix_inbox SET handling=?1 WHERE message_id=?2",
                params![json!({"phase":phase}).to_string(), id],
            )
            .unwrap();
        }
        for i in 0..16 {
            let local = 1000 + i;
            super::super::executions::save(&conn, local, &json!({"phase":"terminal"})).unwrap();
            p.native_returns.push(WorkflowReturn {
                id: format!("completed:{i}"),
                workflow: String::new(),
                attention_generation: Some(generation),
                attention_activation: None,
                reported_revision: Some("reviewed".into()),
                envelope: json!({"revision":"reviewed","offers":[]}),
                phase: "accepted".into(),
                local: Some(local),
                collection_local: None,
                native_turn: None,
                instance: s.instance_id.clone(),
                attempts: 1,
                retry_after: None,
            });
        }
        p.native_returns[15].reported_revision = None;
        compact_resolved_on(&conn, &mut p, false).unwrap();
        assert_eq!(
            p.native_returns.len(),
            16,
            "Unreported work must block retirement"
        );
        assert_eq!(
            conn.query_row("SELECT count(*) FROM interaction_matrix_inbox", [], |r| r
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            14
        );
        p.native_returns[15].reported_revision = Some("reviewed".into());
        compact_resolved_on(&conn, &mut p, false).unwrap();
        assert_eq!(p.native_returns.len(), 8);
        assert_eq!(p.native_returns[0].id, "completed:8");
        assert_eq!(
            conn.query_row("SELECT count(*) FROM interaction_matrix_inbox", [], |r| r
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            10
        );
        for i in [13, 14] {
            assert!(p.seen.contains_key(&format!(
                "matrix-inbox:{}",
                originals[(i - 1) as usize]["message_id"].as_str().unwrap()
            )));
        }
        for i in 1..=4 {
            assert!(!p.seen.contains_key(&format!(
                "matrix-inbox:{}",
                originals[(i - 1) as usize]["message_id"].as_str().unwrap()
            )));
        }
        // At capacity a pending retry cannot run, so it must not hold the
        // resolved entries that fill the queue.
        let template = p.native_returns[0].clone();
        p.native_returns.clear();
        for i in 0..127 {
            let local = 2000 + i;
            super::super::executions::save(&conn, local, &json!({"phase":"terminal"})).unwrap();
            let mut r = template.clone();
            r.id = format!("full:{i}");
            r.local = Some(local);
            p.native_returns.push(r);
        }
        for r in p.native_returns.iter_mut().skip(60) {
            r.reported_revision = None;
            r.phase = "accepted_terminal_unreviewed".into();
            r.local = None;
        }
        p.native_returns[0].reported_revision = None;
        p.native_returns[0].phase = "retained_unsent".into();
        p.native_returns[0].local = None;
        compact_resolved_on(&conn, &mut p, false).unwrap();
        assert_eq!(p.native_returns.len(), 9);
        assert_eq!(p.native_returns[0].id, "full:0");
        p.native_returns.truncate(1);
        save(&conn, &p).unwrap();
        drop(conn);
        assert_eq!(selection(&s, e, &source).after, 14);
        assert!(
            s.matrix_inbox_retain(
                &first_selection,
                page(&first_selection, vec![originals[0].clone()])
            )
            .is_err()
        );
        assert_eq!(selection(&s, e, &source).after, 14);
        assert_eq!(
            s.heartbeat_control(100, e, H::Status).unwrap()["resources"]["reserved_provider_attempts"],
            0
        );
    }
    #[test]
    fn continuous_observation_survives_old_pilot_limits_without_restarting_counters() {
        let (_f, s, e, source) = setup();
        let paused = s.heartbeat_control(100, e, H::Pause).unwrap();
        let generation = paused["generation"].as_u64().unwrap();
        let session = s.get_session(e).unwrap().unwrap().id;
        {
            let conn = s.conn.lock().unwrap();
            let mut p = load(&conn, 100, session).unwrap().unwrap();
            p.checks = p.contract.max_checks;
            p.contract.expires_at_unix_ms = Utc::now().timestamp_millis() - 1;
            save(&conn, &p).unwrap();
            conn.execute("UPDATE bot_state SET value=json_set(value,'$.contract.expires_at_unix_ms',?2) WHERE key=?1",
                params![format!("heartbeat_resources:100:{session}"),p.contract.expires_at_unix_ms]).unwrap();
        }
        assert!(
            s.heartbeat_enable_continuous(100, e, generation - 1, 6)
                .is_err()
        );
        s.heartbeat_enable_continuous(100, e, generation, 6)
            .unwrap();
        assert!(s.heartbeat_begin_check(100, e).unwrap().is_none());
        let before = s.heartbeat_control(100, e, H::Status).unwrap();
        s.heartbeat_control(100, e, H::Resume { generation })
            .unwrap();
        for _ in 0..8 {
            due(&s, e);
            let check = s.heartbeat_begin_check(100, e).unwrap().unwrap();
            let selected = selection(&s, e, &source);
            assert!(
                s.heartbeat_finish_check(
                    &check,
                    Some(Ok((selected.clone(), page(&selected, vec![]))))
                )
                .unwrap()
                .is_none()
            );
        }
        let after = s.heartbeat_control(100, e, H::Status).unwrap();
        assert_eq!(after["producer"]["mode"], "continuous");
        assert_eq!(after["producer"]["state"], "configured");
        assert_eq!(
            after["producer"]["checks"].as_u64().unwrap(),
            before["producer"]["checks"].as_u64().unwrap() + 8
        );
        assert_eq!(after["resources"], before["resources"]);
        assert_eq!(
            after["producer"]["contract"],
            before["producer"]["contract"]
        );
        assert_eq!(after["producer"]["retained_returns"], 0);
        assert_eq!(
            after["resources"]["continuous"]["reserved_provider_attempts"],
            0
        );
        assert!(
            serde_json::from_value::<H>(
                json!({"action":"continuous","generation":generation,"attempts_per_hour":6})
            )
            .is_err()
        );
    }
    #[test]
    fn observation_without_execution_permission_retains_the_original_for_later_admission() {
        let (f, s, e, source) = setup_with_resources(false);
        let selected = selection(&s, e, &source);
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        assert!(
            s.heartbeat_finish_check(
                &c,
                Some(Ok((selected.clone(), page(&selected, vec![item(1)]))))
            )
            .unwrap()
            .is_none()
        );
        let observed = s.heartbeat_control(100, e, H::Status).unwrap();
        drop(s);
        let s = Store::open(f.path(), &[100], &crate::store::tests::defaults()).unwrap();
        let restarted = s.heartbeat_control(100, e, H::Status).unwrap();
        assert_eq!(restarted["producer"], observed["producer"]);
        let before = s.heartbeat_control(100, e, H::Pause).unwrap();
        assert_eq!(before["resources"]["state"], "not_configured");
        assert_eq!(before["producer"]["last_check"]["outcome"], "succeeded");
        assert_eq!(before["producer"]["retained_returns"], 0);
        assert_eq!(selection(&s, e, &source).after, 1);
        let generation = before["generation"].as_u64().unwrap();
        s.heartbeat_control(
            100,
            e,
            H::ConfigureResources {
                generation,
                contract: test_contract(),
            },
        )
        .unwrap();
        s.heartbeat_control(100, e, H::Resume { generation })
            .unwrap();
        due(&s, e);
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let selected = selection(&s, e, &source);
        let r = s
            .heartbeat_finish_check(&c, Some(Ok((selected.clone(), page(&selected, vec![])))))
            .unwrap()
            .unwrap();
        assert!(r.output.contains("matrix_original_available"));
        assert_eq!(selection(&s, e, &source).after, 1);
        assert_eq!(
            s.heartbeat_control(100, e, H::Status).unwrap()["resources"]["reserved_provider_attempts"],
            0
        );
    }
    #[test]
    fn unavailable_execution_resources_do_not_erase_a_successful_source_observation() {
        for state in ["expired", "exhausted", "unavailable"] {
            let (_f, s, e, source) = setup();
            let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
            {
                let conn = s.conn.lock().unwrap();
                let account = format!("heartbeat_resources:100:{}", c.session);
                match state {
                    "expired" => {
                        conn.execute("UPDATE bot_state SET value=json_set(value,'$.contract.expires_at_unix_ms',?2) WHERE key=?1",params![account,Utc::now().timestamp_millis()-1]).unwrap();
                    }
                    "exhausted" => {
                        conn.execute("UPDATE bot_state SET value=json_set(value,'$.reserved_provider_attempts',json_extract(value,'$.contract.max_provider_attempts')) WHERE key=?1",[account]).unwrap();
                    }
                    _ => {
                        conn.execute(
                            "UPDATE bot_state SET value='invalid' WHERE key=?1",
                            [account],
                        )
                        .unwrap();
                    }
                }
            }
            let before = s.heartbeat_control(100, e, H::Status).unwrap()["resources"].clone();
            assert_eq!(before["state"], state);
            assert!(s.heartbeat_check_current(&c).unwrap());
            let selected = selection(&s, e, &source);
            assert!(
                s.heartbeat_finish_check(
                    &c,
                    Some(Ok((selected.clone(), page(&selected, vec![item(1)]))))
                )
                .unwrap()
                .is_none()
            );
            let after = s.heartbeat_control(100, e, H::Status).unwrap();
            assert_eq!(after["resources"], before);
            assert_eq!(after["producer"]["last_check"]["outcome"], "succeeded");
            assert_eq!(after["producer"]["retained_returns"], 0);
            assert_eq!(selection(&s, e, &source).after, 1);
            due(&s, e);
            assert!(s.heartbeat_begin_check(100, e).unwrap().is_some());
            if state == "expired" {
                let paused = s.heartbeat_control(100, e, H::Pause).unwrap();
                let generation = paused["generation"].as_u64().unwrap();
                let previous = before["contract"]["expires_at_unix_ms"].as_i64().unwrap();
                s.heartbeat_renew_window(
                    100,
                    e,
                    generation,
                    previous,
                    Utc::now().timestamp_millis() + 60_000,
                )
                .unwrap();
                let renewed = s.heartbeat_control(100, e, H::Status).unwrap();
                assert_eq!(
                    renewed["producer"]["contract"],
                    after["producer"]["contract"]
                );
                assert_eq!(
                    renewed["resources"]["reserved_provider_attempts"],
                    before["reserved_provider_attempts"]
                );
                s.heartbeat_control(100, e, H::Resume { generation })
                    .unwrap();
                due(&s, e);
                let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
                let selected = selection(&s, e, &source);
                let r = s
                    .heartbeat_finish_check(
                        &c,
                        Some(Ok((selected.clone(), page(&selected, vec![])))),
                    )
                    .unwrap()
                    .unwrap();
                assert!(r.output.contains("matrix_original_available"));
                assert_eq!(selection(&s, e, &source).after, 1);
            }
        }
    }
    #[test]
    fn observation_successor_conserves_pending_uncertainty_and_never_renews_execution() {
        let (_f, s, e, source) = setup();
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let selected = selection(&s, e, &source);
        s.heartbeat_finish_check(
            &c,
            Some(Ok((selected.clone(), page(&selected, vec![item(1)])))),
        )
        .unwrap()
        .unwrap();
        let paused = s.heartbeat_control(100, e, H::Pause).unwrap();
        let generation = paused["generation"].as_u64().unwrap();
        let expired = Utc::now().timestamp_millis() - 1000;
        let expiry = Utc::now().timestamp_millis() + 3_600_000;
        let before = {
            let conn = s.conn.lock().unwrap();
            let mut p = load(&conn, 100, c.session).unwrap().unwrap();
            p.contract.expires_at_unix_ms = expired;
            // Explicit owner renewal replaces any earlier automatic receipt.
            p.observation_renewal = None;
            p.native_returns[0].phase = "uncertain".into();
            save(&conn, &p).unwrap();
            serde_json::to_value(p).unwrap()
        };
        assert!(
            s.heartbeat_renew_observation(100, e, generation + 1, expired, expiry)
                .is_err()
        );
        s.heartbeat_renew_observation(100, e, generation, expired, expiry)
            .unwrap();
        s.heartbeat_renew_observation(100, e, generation, expired, expiry)
            .unwrap();
        let after = s.heartbeat_control(100, e, H::Status).unwrap();
        assert_eq!(after["admission_paused"], true);
        assert_eq!(after["generation"], generation);
        assert_eq!(after["resources"], paused["resources"]);
        let conn = s.conn.lock().unwrap();
        let mut actual =
            serde_json::to_value(load(&conn, 100, c.session).unwrap().unwrap()).unwrap();
        actual["contract"]["expires_at_unix_ms"] = json!(expired);
        actual["observation_renewal"] = Value::Null;
        assert_eq!(actual, before);
        drop(conn);
        assert!(
            serde_json::from_value::<H>(
                json!({"action":"renew_observation","generation":generation})
            )
            .is_err()
        );
        {
            let conn = s.conn.lock().unwrap();
            let mut p = load(&conn, 100, c.session).unwrap().unwrap();
            p.contract.expires_at_unix_ms = expired;
            p.checks = p.contract.max_checks;
            save(&conn, &p).unwrap();
        }
        assert!(
            s.heartbeat_renew_observation(100, e, generation, expired, expiry + 1)
                .is_err()
        );
    }
    #[test]
    fn observation_period_capacity_is_explicit_cumulative_and_does_not_refill_inference() {
        let (f, s, e, source) = setup();
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let selected = selection(&s, e, &source);
        s.heartbeat_finish_check(
            &c,
            Some(Ok((selected.clone(), page(&selected, vec![item(1)])))),
        )
        .unwrap()
        .unwrap();
        let paused = s.heartbeat_control(100, e, H::Pause).unwrap();
        let generation = paused["generation"].as_u64().unwrap();
        let before = {
            let conn = s.conn.lock().unwrap();
            let mut p = load(&conn, 100, c.session).unwrap().unwrap();
            p.checks = p.contract.max_checks;
            p.native_returns[0].phase = "uncertain".into();
            // Explicit owner renewal replaces any earlier automatic receipt.
            p.observation_renewal = None;
            save(&conn, &p).unwrap();
            serde_json::to_value(p).unwrap()
        };
        let old_expiry = before["contract"]["expires_at_unix_ms"].as_i64().unwrap();
        let expiry = old_expiry + 60_000;
        let checks = before["checks"].as_u64().unwrap() as u32;
        let ceiling = checks + 120;
        // A check-exhausted period can be succeeded even before its wall-clock
        // deadline, but a deadline-only renewal cannot mint another check.
        assert!(
            s.heartbeat_renew_observation(100, e, generation, old_expiry, expiry)
                .is_err()
        );
        for (g, max) in [
            (generation + 1, ceiling),
            (generation, checks),
            (generation, checks + 1025),
        ] {
            assert!(
                s.heartbeat_renew_observation_capacity(100, e, g, old_expiry, expiry, max)
                    .is_err()
            );
            let conn = s.conn.lock().unwrap();
            assert_eq!(
                serde_json::to_value(load(&conn, 100, c.session).unwrap().unwrap()).unwrap(),
                before
            );
        }
        s.heartbeat_renew_observation_capacity(100, e, generation, old_expiry, expiry, ceiling)
            .unwrap();
        let after = s.heartbeat_control(100, e, H::Status).unwrap();
        s.heartbeat_renew_observation_capacity(100, e, generation, old_expiry, expiry, ceiling)
            .unwrap();
        assert_eq!(s.heartbeat_control(100, e, H::Status).unwrap(), after);
        assert!(
            s.heartbeat_renew_observation_capacity(
                100,
                e,
                generation,
                old_expiry,
                expiry,
                ceiling + 1
            )
            .is_err()
        );
        assert_eq!(after["resources"], paused["resources"]);
        assert_eq!(after["admission_paused"], true);
        assert_eq!(after["generation"], generation);
        assert_eq!(after["producer"]["checks"], checks);
        assert_eq!(after["producer"]["contract"]["max_checks"], ceiling);
        assert_eq!(
            after["producer"]["observation_window_renewal"]["previous_max_checks"],
            checks
        );
        {
            let conn = s.conn.lock().unwrap();
            let mut actual =
                serde_json::to_value(load(&conn, 100, c.session).unwrap().unwrap()).unwrap();
            actual["contract"]["expires_at_unix_ms"] = json!(old_expiry);
            actual["contract"]["max_checks"] = before["contract"]["max_checks"].clone();
            actual["observation_renewal"] = Value::Null;
            assert_eq!(actual, before);
        }
        drop(s);
        let restarted = Store::open(f.path(), &[100], &crate::store::tests::defaults()).unwrap();
        assert_eq!(
            restarted.heartbeat_control(100, e, H::Status).unwrap(),
            after
        );
        assert!(serde_json::from_value::<H>(json!({"action":"renew_observation_capacity","generation":generation,"max_checks":ceiling})).is_err());
    }

    #[test]
    fn owner_window_renewal_preserves_pending_source_and_all_counters() {
        let (_f, s, e, source) = setup();
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let selected = selection(&s, e, &source);
        let original = s
            .heartbeat_finish_check(
                &c,
                Some(Ok((selected.clone(), page(&selected, vec![item(1)])))),
            )
            .unwrap()
            .unwrap();
        let status = s.heartbeat_control(100, e, H::Pause).unwrap();
        let generation = status["generation"].as_u64().unwrap();
        let expired = Utc::now().timestamp_millis() - 1000;
        let renewed = Utc::now().timestamp_millis() + 3_600_000;
        let before = {
            let mut conn = s.conn.lock().unwrap();
            let (session, _) = super::super::super::presentation::entry_on(&conn, 100, e).unwrap();
            let tx = conn.transaction().unwrap();
            resources::reserve_on(&tx, session, 100).unwrap();
            let mut p = load(&tx, 100, session).unwrap().unwrap();
            p.contract.expires_at_unix_ms = expired;
            // Explicit owner renewal replaces any earlier automatic receipt.
            p.observation_renewal = None;
            p.native_returns[0].phase = "retained_unsent".into();
            p.native_returns[0].attempts = 3;
            p.native_returns[0].retry_after = None;
            save(&tx, &p).unwrap();
            tx.execute("UPDATE bot_state SET value=json_set(value,'$.contract.expires_at_unix_ms',?2) WHERE key=?1",
                params![format!("heartbeat_resources:100:{session}"),expired]).unwrap();
            tx.commit().unwrap();
            serde_json::to_value(p).unwrap()
        };
        assert!(
            s.heartbeat_renew_window(100, e, generation + 1, expired, renewed)
                .is_err()
        );
        s.heartbeat_renew_window(100, e, generation, expired, renewed)
            .unwrap();
        // An exact lost-ACK observation cannot renew a second time or refill.
        s.heartbeat_renew_window(100, e, generation, expired, renewed)
            .unwrap();
        let after = s.heartbeat_control(100, e, H::Status).unwrap();
        assert_eq!(after["admission_paused"], true);
        assert_eq!(after["generation"], generation);
        assert_eq!(after["resources"]["reserved_provider_attempts"], 3);
        assert_eq!(after["producer"]["checks"], 1);
        let conn = s.conn.lock().unwrap();
        let (session, _) = super::super::super::presentation::entry_on(&conn, 100, e).unwrap();
        let mut expected = before;
        expected["contract"]["expires_at_unix_ms"] = json!(renewed);
        let actual = serde_json::to_value(load(&conn, 100, session).unwrap().unwrap()).unwrap();
        assert_eq!(actual, expected);
        assert_eq!(actual["native_returns"][0]["id"], original.id);
        drop(conn);
        s.heartbeat_control(100, e, H::Resume { generation })
            .unwrap();
        let retry = s.heartbeat_returns_recover_unsent(100, e).unwrap();
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0].id, original.id);
        assert_eq!(retry[0].attempts, 4);
        assert!(
            s.heartbeat_returns_recover_unsent(100, e)
                .unwrap()
                .is_empty()
        );
        s.workflow_native_outcome_attempt(&original.id, 4, "retained_unsent", None)
            .unwrap();
        // A failed fourth admission cannot consume the same owner permit again.
        assert!(
            s.heartbeat_returns_recover_unsent(100, e)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn production_recovery_is_single_use_for_proved_unsent_original() {
        let (_f, s, e, source) = setup();
        let check = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let selected = selection(&s, e, &source);
        let original = s
            .heartbeat_finish_check(
                &check,
                Some(Ok((selected.clone(), page(&selected, vec![item(1)])))),
            )
            .unwrap()
            .unwrap();
        let status = s.heartbeat_control(100, e, H::Pause).unwrap();
        let generation = status["generation"].as_u64().unwrap();
        {
            let conn = s.conn.lock().unwrap();
            let (session, _) = super::super::super::presentation::entry_on(&conn, 100, e).unwrap();
            let mut p = load(&conn, 100, session).unwrap().unwrap();
            p.native_returns[0].phase = "retained_unsent".into();
            p.native_returns[0].attempts = 3;
            p.native_returns[0].retry_after = None;
            save(&conn, &p).unwrap();
            production_recovery_on(&conn, session, 100, "Explicit normal production direction")
                .unwrap();
            production_recovery_on(&conn, session, 100, "Explicit normal production direction")
                .unwrap();
        }
        s.heartbeat_control(100, e, H::Resume { generation })
            .unwrap();
        let selected = s.heartbeat_returns_recover_unsent(100, e).unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].id, original.id);
        assert_eq!(selected[0].attempts, 4);
        s.workflow_native_outcome_attempt(&original.id, 4, "retained_unsent", None)
            .unwrap();
        assert!(
            s.heartbeat_returns_recover_unsent(100, e)
                .unwrap()
                .is_empty()
        );
        let conn = s.conn.lock().unwrap();
        let (session, _) = super::super::super::presentation::entry_on(&conn, 100, e).unwrap();
        production_recovery_on(&conn, session, 100, "Explicit normal production direction")
            .unwrap();
        let p = load(&conn, 100, session).unwrap().unwrap();
        assert_eq!(p.native_returns[0].attempts, 4);
        assert!(!owner_window_retry_on(&conn, &p.native_returns[0]).unwrap());
    }

    /// One Messaging batch whose three attempts ended proved `not_submitted`.
    pub(super) fn exhausted_messaging_batch(
        s: &Store,
        e: SessionKey,
        source: &HeartbeatInboxSource,
    ) -> ReturnDispatch {
        let check = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let selected = selection(s, e, source);
        let original = s
            .heartbeat_finish_check(
                &check,
                Some(Ok((selected.clone(), page(&selected, vec![item(1)])))),
            )
            .unwrap()
            .unwrap();
        exhaust(s, e, &original, 700);
        original
    }
    /// The three attempts of this batch ended proved `not_submitted`.
    fn exhaust(s: &Store, e: SessionKey, original: &ReturnDispatch, local: i64) {
        let conn = s.conn.lock().unwrap();
        let (session, _) = super::super::super::presentation::entry_on(&conn, 100, e).unwrap();
        let mut p = load(&conn, 100, session).unwrap().unwrap();
        let r = p.native_returns.iter_mut().find(|r| r.id == original.id);
        let r = r.unwrap();
        r.phase = "retained_unsent".into();
        r.attempts = 3;
        r.retry_after = None;
        r.local = Some(local);
        super::super::executions::save(
            &conn,
            local,
            &json!({"phase":"terminal","physical":null,"source":original.id,
                "native":p.native,"terminal_status":"not_submitted"}),
        )
        .unwrap();
        save(&conn, &p).unwrap();
    }
    fn return_phases(s: &Store, e: SessionKey) -> Vec<(String, String)> {
        let conn = s.conn.lock().unwrap();
        let (session, _) = super::super::super::presentation::entry_on(&conn, 100, e).unwrap();
        load(&conn, 100, session)
            .unwrap()
            .unwrap()
            .native_returns
            .iter()
            .map(|r| (r.id.clone(), r.phase.clone()))
            .collect()
    }
    fn lane_generation(s: &Store, e: SessionKey, lane: &str) -> u64 {
        let status = s.heartbeat_control(100, e, H::Status).unwrap();
        status["lanes"][lane]["generation"].as_u64().unwrap()
    }
    fn resume_lane(s: &Store, e: SessionKey, lane: HeartbeatLane, name: &str) {
        let generation = lane_generation(s, e, name);
        s.heartbeat_control(100, e, H::ResumeLane { lane, generation })
            .unwrap();
    }

    /// The Gateway's ticks, one a minute, with the producer's own checks. Every
    /// batch it offers ends out of attempts and proved never sent.
    pub(super) struct Stall {
        pub(super) _files: (tempfile::NamedTempFile, tempfile::NamedTempFile),
        pub(super) s: Store,
        pub(super) e: SessionKey,
        pub(super) source: HeartbeatInboxSource,
        pub(super) settings: crate::config::GoalRecoveryAlerts,
        pub(super) start: i64,
        pub(super) minute: i64,
        pub(super) next_turn: i64,
        pub(super) batches: Vec<ReturnDispatch>,
        /// The batches go through from this minute on.
        pub(super) repaired: i64,
        /// In how many of each four checks the conversation is busy.
        pub(super) busy: i64,
        /// Only this lane's batches fail; the others go through.
        pub(super) only: Option<HeartbeatLane>,
        /// Every so many minutes the other lanes have something new.
        pub(super) news: i64,
        /// The inbox answers no read.
        pub(super) inbox_down: bool,
    }
    impl Stall {
        /// Mail waits from the first minute, and `reports` also has an incident.
        pub(super) fn new(reports: bool) -> Self {
            let (f, s, e, source) = setup();
            let report = tempfile::NamedTempFile::new().unwrap();
            std::fs::write(report.path(), r#"{"offers":[{"incident_id":"i-1"}]}"#).unwrap();
            let settings = crate::config::GoalRecoveryAlerts {
                command: vec!["fixture".into()],
                human_id: 100,
                producer_id: "fixture".into(),
                receiving_scope: "fixture".into(),
                resource_ref: "service-fixture".into(),
                after_seconds: 600,
            };
            let mut this = Self {
                _files: (f, report),
                s,
                e,
                source,
                settings,
                start: Utc::now().timestamp_millis(),
                minute: 0,
                next_turn: 700,
                batches: vec![],
                repaired: i64::MAX,
                busy: 0,
                only: None,
                news: i64::MAX,
                inbox_down: false,
            };
            let path = this._files.1.path().to_path_buf();
            this.edit(|p| {
                p.contract.max_checks = 1024;
                if reports {
                    p.contract.reports = vec![HeartbeatReportSource {
                        id: "disks".into(),
                        path,
                        pointers: vec!["/offers".into()],
                    }];
                }
            });
            this
        }
        pub(super) fn parent(&self) -> Parent {
            let conn = self.s.conn.lock().unwrap();
            let (session, _) =
                super::super::super::presentation::entry_on(&conn, 100, self.e).unwrap();
            load(&conn, 100, session).unwrap().unwrap()
        }
        pub(super) fn edit(&mut self, change: impl FnOnce(&mut Parent)) {
            let mut p = self.parent();
            change(&mut p);
            save(&self.s.conn.lock().unwrap(), &p).unwrap();
        }
        pub(super) fn run(&mut self, minutes: i64) {
            for _ in 0..minutes {
                self.minute += 1;
                let now = self.start + self.minute * 60_000;
                tests_clock::set(now);
                let (s, e, source) = (&self.s, self.e, Some(&self.source));
                s.heartbeat_lane_recover(100, e, source, now).unwrap();
                s.heartbeat_lane_alerts_prepare(&self.settings, 100, e, source, now)
                    .unwrap();
                // Mail is as old as the simulated time in which it came.
                let selected = selection(s, e, &self.source);
                let last = 1 + (self.minute / self.news) as u64;
                if selected.after < last && !self.inbox_down {
                    let mail = (selected.after + 1..=last).map(item).collect();
                    s.matrix_inbox_retain(&selected, page(&selected, mail))
                        .unwrap();
                    let at = chrono::DateTime::from_timestamp_millis(now).unwrap();
                    let conn = s.conn.lock().unwrap();
                    conn.execute(
                        "UPDATE interaction_matrix_inbox SET created_at=?1
                         WHERE rowid=(SELECT max(rowid) FROM interaction_matrix_inbox)",
                        [at.to_rfc3339()],
                    )
                    .unwrap();
                }
                let Some(c) = s.heartbeat_begin_check(100, e).unwrap() else {
                    continue;
                };
                let read = c.matrix_inbox.as_ref().map(|_| {
                    anyhow::ensure!(!self.inbox_down, "fixture");
                    let selected = selection(s, e, &self.source);
                    Ok((selected.clone(), page(&selected, vec![])))
                });
                let free = self.minute % 4 >= self.busy;
                let batch = s.heartbeat_finish_observation(&c, read, free).unwrap();
                let Some(batch) = batch else {
                    continue;
                };
                let fails = self.only.is_none_or(|lane| lane == c.activation.lane);
                if self.minute >= self.repaired || !fails {
                    let offers = batch_offers(&batch);
                    self.edit(|p| {
                        let r = p.native_returns.iter_mut().find(|r| r.id == batch.id);
                        let r = r.unwrap();
                        r.phase = "accepted_terminal_reviewed".into();
                        r.reported_revision = r.envelope["revision"].as_str().map(str::to_owned);
                        p.seen.extend(offers);
                    });
                } else {
                    exhaust(s, e, &batch, self.next_turn);
                }
                self.next_turn += 1;
                self.batches.push(batch);
            }
        }
        /// The incidents of a lane: `(minute, revision)` of each notice.
        pub(super) fn told(&self, lane: &str) -> Vec<(i64, i64)> {
            let conn = self.s.conn.lock().unwrap();
            let mut q = conn
                .prepare("SELECT payload FROM goal_recovery_alert_outbox ORDER BY rowid")
                .unwrap();
            q.query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .map(|raw| serde_json::from_str::<Value>(&raw.unwrap()).unwrap())
                .filter(|v| v["phase"] == format!("heartbeat_{lane}"))
                .map(|v| {
                    let at = v["updated_at"].as_i64().unwrap();
                    let minute = (at * 1000 - self.start + 30_000).div_euclid(60_000);
                    (minute, v["revision"].as_i64().unwrap())
                })
                .collect()
        }
        pub(super) fn count(&self, lane: &str) -> u64 {
            let record = &self.parent().unsent_retired[lane];
            assert_eq!(record["open"], true, "{lane}: {record}");
            record["count"].as_u64().unwrap()
        }
    }
    fn batch_offers(batch: &ReturnDispatch) -> Vec<(String, String)> {
        let output: Value = serde_json::from_str(&batch.output).unwrap();
        let offers: Vec<Offer> =
            serde_json::from_value(output["evidence"]["offers"].clone()).unwrap();
        offers.into_iter().map(|o| (o.key, o.revision)).collect()
    }

    #[test]
    fn the_gateway_itself_retires_a_batch_proved_never_sent_once_and_tells_a_lasting_stall() {
        let mut x = Stall::new(false);
        x.run(1);
        let first = x.batches[0].id.clone();
        x.run(9);
        assert_eq!(x.parent().native_returns[0].phase, "retained_unsent");
        x.run(1);
        let p = x.parent();
        assert_eq!(p.native_returns[0].phase, "retired_unsent");
        assert_eq!(p.unsent_retired["messaging"]["return_id"], first);
        assert_eq!(x.batches.len(), 2, "its sources are offered once more");
        assert_eq!(batch_offers(&x.batches[0]), batch_offers(&x.batches[1]));
        x.run(169);
        // Ten minutes, twenty, forty and then an hour between them; each is
        // retired ten minutes after it was made.
        assert_eq!((x.count("messaging"), x.batches.len()), (5, 5));
        let made: Vec<_> = x
            .batches
            .iter()
            .map(|b| (uuid_ms(&b.id).unwrap() - x.start) / 60_000)
            .collect();
        assert_eq!(made, [1, 11, 31, 71, 131]);
        let told = x.told("messaging");
        assert_eq!(told.len(), 1, "{told:?}");
        assert!((30..=32).contains(&told[0].0), "{told:?}");
    }

    #[test]
    fn two_lanes_stuck_at_once_are_one_incident_each_until_each_really_ends() {
        let mut x = Stall::new(true);
        x.run(180);
        for lane in ["messaging", "reports"] {
            let told = x.told(lane);
            assert_eq!(told.len(), 1, "{lane}: {told:?}");
            assert_eq!(told[0].1, 1);
            assert!(x.count(lane) >= 2, "{lane}: the back-off grows");
        }
        assert!(x.batches.len() <= 10, "{}", x.batches.len());
        // Repaired: each lane's batch gets through, and only then it ends.
        x.repaired = x.minute;
        x.run(90);
        for lane in ["messaging", "reports"] {
            let told = x.told(lane);
            assert_eq!(told.len(), 2, "{lane}: {told:?}");
            assert_eq!(told[1].1, 2, "resolved");
            let record = x.parent().unsent_retired[lane].clone();
            assert_eq!(record["ended"], "a_batch_got_through", "{lane}: {record}");
        }
    }

    #[test]
    fn one_stuck_lane_neither_delays_nor_breaks_the_other() {
        for (stuck, name, healthy) in [
            (HeartbeatLane::Reports, "reports", "messaging"),
            (HeartbeatLane::Messaging, "messaging", "reports"),
        ] {
            let mut x = Stall::new(true);
            (x.only, x.news) = (Some(stuck), 25);
            let mut waited = vec![];
            for round in 0..12 {
                if round > 0 && stuck == HeartbeatLane::Messaging {
                    let report = json!({"offers":[{"incident_id":format!("new-{round}")}]});
                    std::fs::write(x._files.1.path(), report.to_string()).unwrap();
                }
                let from = if round == 0 { 0 } else { x.minute };
                let offered = |x: &Stall| {
                    let p = x.parent();
                    p.native_returns
                        .iter()
                        .filter(|r| r.phase == "accepted_terminal_reviewed")
                        .filter_map(|r| uuid_ms(&r.id))
                        .max()
                        .map_or(0, |at| (at - x.start) / 60_000)
                };
                x.edit(|p| p.native_returns.retain(|r| r.reported_revision.is_none()));
                x.run(if round == 0 { 24 } else { 25 });
                let at = offered(&x);
                assert!(at > 0, "{healthy}: nothing got through in round {round}");
                waited.push(at - from);
            }
            assert!(waited.iter().all(|w| *w <= 3), "{healthy}: {waited:?}");
            assert!(x.told(healthy).is_empty(), "{:?}", x.told(healthy));
            assert_eq!(x.told(name).len(), 1, "{name}: {:?}", x.told(name));
            assert!(x.count(name) >= 5, "{name}: the back-off grows");
        }
    }

    #[test]
    fn only_one_of_two_unsent_batches_is_tried_at_a_time() {
        let mut x = Stall::new(true);
        x.run(2);
        assert_eq!(x.batches.len(), 2, "one of each lane");
        x.edit(|p| {
            for r in &mut p.native_returns {
                (r.attempts, r.retry_after, r.local) = (1, Some(0), None);
            }
        });
        for _ in 0..2 {
            let tried = x.s.heartbeat_returns_recover_unsent(100, x.e).unwrap();
            assert_eq!(tried.len(), 1);
        }
    }

    #[test]
    fn a_batch_journaled_without_an_outcome_is_an_incident_that_a_resume_can_end() {
        let mut x = Stall::new(true);
        (x.only, x.news) = (Some(HeartbeatLane::Reports), 25);
        x.run(2);
        x.edit(|p| {
            for r in &mut p.native_returns {
                if of_lane(r, HeartbeatLane::Reports) {
                    r.phase = super::super::bridge::JOURNALED.into();
                    r.native_turn = Some("flag-journal".into());
                    r.local = None;
                }
            }
        });
        x.run(50);
        assert!(x.told("reports").is_empty(), "it may still be at work");
        let resume = |x: &Stall| {
            let generation = lane_generation(&x.s, x.e, "reports");
            let lane = HeartbeatLane::Reports;
            x.s.heartbeat_control(100, x.e, H::ResumeLane { lane, generation })
                .unwrap()["resume"]["still_held"]
                .clone()
        };
        let held = resume(&x);
        assert_eq!(held[0]["phase"], "journaled", "{held}");
        assert!(held[0]["why"].as_str().unwrap().contains("new core"));
        x.run(58);
        let told = x.told("reports");
        assert_eq!(told.len(), 1, "{told:?}");
        assert!((61..=63).contains(&told[0].0), "{told:?}");
        assert_eq!(
            x.parent().lane_alerts["reports"]["reason"],
            "batch_without_outcome"
        );
        assert!(x.told("messaging").is_empty(), "its lane only");
        let mail = |x: &Stall| {
            let lane = |b: &&ReturnDispatch| b.output.contains("matrix-inbox:");
            x.batches.iter().filter(lane).count()
        };
        assert!(mail(&x) >= 4, "{}", mail(&x));
        assert_eq!(resume(&x), json!([]), "ended by the resume");
        std::fs::write(x._files.1.path(), r#"{"offers":[{"incident_id":"i-2"}]}"#).unwrap();
        let before = x.batches.len();
        x.run(3);
        assert_eq!(x.told("reports").last().unwrap().1, 2, "resolved");
        let fresh = &x.batches[before..];
        assert!(
            fresh.iter().any(|b| b.output.contains("report:disks")),
            "{fresh:?}"
        );
    }

    /// The Reports batch may have been sent and its acknowledgment was lost: its
    /// execution stays owned, with no physical turn known.
    fn uncertain_reports() -> (Stall, ReturnDispatch, i64) {
        let mut x = Stall::new(true);
        (x.only, x.news) = (Some(HeartbeatLane::Reports), 25);
        x.run(2);
        let batch = x.batches.iter().find(|b| b.output.contains("report:disks"));
        let batch = batch.unwrap().clone();
        let p = x.parent();
        let local: i64 = {
            let conn = x.s.conn.lock().unwrap();
            conn.query_row(
                "INSERT INTO turns(session_id,from_user_id,prompt,status,assistant_text,started_at)
                 VALUES(?1,100,'','failed','','2026-12-10') RETURNING id",
                [p.session],
                |r| r.get(0),
            )
            .unwrap()
        };
        let r = p.native_returns.iter().find(|r| r.id == batch.id).unwrap();
        let execution = json!({"local":local,"generation":r.attention_generation,
            "activation":r.attention_activation,"source":batch.id,"native":p.native,
            "physical":null,"phase":"owned","terminal_status":null});
        executions::save(&x.s.conn.lock().unwrap(), local, &execution).unwrap();
        x.edit(|p| {
            let r = p.native_returns.iter_mut().find(|r| r.id == batch.id);
            let r = r.unwrap();
            (r.phase, r.attempts, r.local) = ("uncertain".into(), 1, Some(local));
        });
        (x, batch, local)
    }
    fn receipts(p: &Parent) -> Value {
        serde_json::to_value(p).unwrap()["ended_by_resume"].clone()
    }
    pub(super) fn resume_reports(x: &Stall) -> Value {
        let status = x.s.heartbeat_control(100, x.e, H::Status).unwrap();
        x.s.heartbeat_control(
            100,
            x.e,
            H::SetLanePaused {
                lane: HeartbeatLane::Reports,
                paused: false,
                generation: status["lanes"]["reports"]["generation"].as_u64().unwrap(),
                global_generation: status["generation"].as_u64().unwrap(),
            },
        )
        .unwrap()["resume"]
            .clone()
    }

    /// Attempted sources that could all still come back, so none is let go.
    fn fill(x: &mut Stall, places: usize) {
        x.edit(|p| {
            for n in 0..places {
                p.seen.insert(format!("review-task:kept-{n}"), "r".into());
            }
        });
    }
    /// Every batch with no outcome is journaled for the new core: `(id, revision)`.
    fn journal(x: &mut Stall) -> Vec<(String, String)> {
        let mut held = vec![];
        x.edit(|p| {
            for r in p.native_returns.iter_mut().filter(|r| open_batch(r)) {
                r.phase = super::super::bridge::JOURNALED.into();
                r.native_turn = Some("flag-journal".into());
                r.local = None;
                let revision = r.envelope["revision"].as_str().unwrap();
                held.push((r.id.clone(), revision.to_owned()));
            }
        });
        held
    }
    fn restart(x: &mut Stall) {
        let other = tempfile::NamedTempFile::new().unwrap();
        x.s = Store::open(other.path(), &[100], &crate::store::tests::defaults()).unwrap();
        x.s = Store::open(x._files.0.path(), &[100], &crate::store::tests::defaults()).unwrap();
    }
    pub(super) fn new_incident(x: &Stall, id: &str) {
        let report = json!({"offers":[{"incident_id":id}]});
        std::fs::write(x._files.1.path(), report.to_string()).unwrap();
    }

    #[test]
    fn the_lanes_share_the_places_of_the_cursor_and_each_batch_can_settle() {
        for (kept, admitted) in [(254, 2), (255, 1)] {
            for reversed in [false, true] {
                let mut x = Stall::new(true);
                fill(&mut x, kept);
                x.run(4);
                let mut held = journal(&mut x);
                assert_eq!(held.len(), admitted, "{kept} kept: one place each");
                if reversed {
                    held.reverse();
                }
                restart(&mut x);
                for (n, (id, revision)) in held.iter().enumerate() {
                    if (n == 0) == reversed {
                        x.s.heartbeat_journal_reported(id, revision).unwrap();
                    } else {
                        x.s.heartbeat_journal_unreviewed(id, revision).unwrap();
                    }
                }
                assert_eq!(x.parent().seen.len(), 256);
                // Full of sources that may come back: told with the order that
                // gives room, and nothing is offered twice.
                let before = x.batches.len();
                x.run(3);
                assert_eq!(x.batches.len(), before);
                let status = x.s.heartbeat_control(100, x.e, H::Status).unwrap();
                assert_eq!(status["producer"]["state"], "cursor_capacity");
                let told: Vec<String> = {
                    let conn = x.s.conn.lock().unwrap();
                    let mut q = conn
                        .prepare("SELECT payload FROM goal_recovery_alert_outbox")
                        .unwrap();
                    q.query_map([], |r| r.get(0))
                        .unwrap()
                        .map(Result::unwrap)
                        .collect()
                };
                assert!(
                    told.iter()
                        .any(|t| t.contains("heartbeat resume-lane reports"))
                );
                for raw in &told {
                    let incident: Value = serde_json::from_str(raw).unwrap();
                    assert!(incident["action"].as_str().unwrap().len() <= 500, "{raw}");
                    assert!(incident["summary"].as_str().unwrap().len() <= 280, "{raw}");
                }
                let resumed = resume_reports(&x);
                assert_eq!(resumed["cursor_enlarged"]["used"], 256, "{resumed}");
                assert_eq!(resume_reports(&x)["cursor_enlarged"], Value::Null, "once");
                new_incident(&x, "i-2");
                x.run(4);
                let fresh: Vec<_> = x.batches[before..].iter().flat_map(batch_offers).collect();
                assert!(fresh.iter().any(|(k, _)| k == "report:disks"), "{fresh:?}");
                assert!(!fresh.iter().any(|(k, _)| k.starts_with("review-task:")));
                // The one that found no place was not lost.
                let mail = |b: &ReturnDispatch| b.output.contains("matrix-inbox:");
                assert!(x.batches.iter().any(mail));
            }
        }
    }

    /// A store of before: both lanes were admitted for one last place.
    #[test]
    fn a_cursor_already_over_its_places_settles_and_an_explicit_resume_frees_it() {
        for reversed in [false, true] {
            for by_resume in [false, true] {
                let mut x = Stall::new(true);
                fill(&mut x, 254);
                x.run(4);
                let mut held = journal(&mut x);
                assert_eq!(held.len(), 2);
                x.edit(|p| {
                    p.seen.insert("review-task:one-more".into(), "r".into());
                });
                if reversed {
                    held.reverse();
                }
                if by_resume {
                    x.run(61);
                    let ended = resume_reports(&x);
                    assert_eq!(ended["ended"].as_array().unwrap().len(), 1, "{ended}");
                    resume_lane(&x.s, x.e, HeartbeatLane::Messaging, "messaging");
                } else {
                    for (id, revision) in &held {
                        x.s.heartbeat_journal_reported(id, revision).unwrap();
                    }
                    assert_eq!(x.parent().seen.len(), 257);
                    restart(&mut x);
                    x.run(2);
                    assert_eq!(resume_reports(&x)["cursor_enlarged"]["used"], 257);
                }
                let p = x.parent();
                assert_eq!((pending(&p), p.seen.len()), (false, 257));
                assert!(cursor_room(&p) >= 512);
                new_incident(&x, "i-2");
                let before = x.batches.len();
                x.run(4);
                assert!(x.batches.len() > before, "the checks go on");
            }
        }
    }

    #[test]
    fn a_filled_cursor_lets_go_only_what_can_never_be_offered_again() {
        let mut x = Stall::new(true);
        x.edit(|p| p.contract.session_progress = true);
        let (session, first) = {
            let conn = x.s.conn.lock().unwrap();
            let (session, _) =
                super::super::super::presentation::entry_on(&conn, 100, x.e).unwrap();
            drop(conn);
            let other = SessionKey::new(100, Some(2));
            x.s.ensure_session(other, 100, &crate::store::tests::defaults())
                .unwrap();
            x.s.set_session_codex_thread(other, "worker-native")
                .unwrap();
            let conn = x.s.conn.lock().unwrap();
            conn.execute_batch(&format!(
                "INSERT INTO conversation_inputs(id,human_id,session_id,native_thread,phase,doc,instance_id,created_at)
                   VALUES('asked',100,{session},'entry-native','accepted','{{}}','i','2026-12-10');
                 INSERT INTO turns(session_id,from_user_id,prompt,status,assistant_text,started_at,execution_harness,native_thread_id)
                   SELECT id,100,'','completed','','2026-12-10','codex','worker-native' FROM sessions WHERE thread_id=2;"
            ))
            .unwrap();
            let turn = conn.last_insert_rowid();
            for n in 0..200 {
                conn.execute(
                    "INSERT INTO interaction_native_messages(local_turn,native_thread,native_turn,item_id,phase,text,observed_at,presentation_input)
                     VALUES(?1,'worker-native','t',?2,'commentary','step','2026-12-10','asked')",
                    params![turn, format!("i{n}")],
                )
                .unwrap();
            }
            (session, conn.last_insert_rowid() - 199)
        };
        assert!(session > 0);
        let mut offers = vec![];
        {
            let conn = x.s.conn.lock().unwrap();
            let mut after = first - 1;
            while offers.len() < 200 {
                let (next, page) = super::super::super::presentation::heartbeat_progress_on(
                    &conn,
                    100,
                    x.e,
                    first - 1,
                    after,
                )
                .unwrap();
                assert!(next > after, "{} of 200", offers.len());
                (after, _) = (next, offers.extend(page));
            }
        }
        let revision = |row: i64| {
            let key = format!("progress:native:{row}");
            let offer = offers.iter().find(|o| o.key == key).unwrap();
            (key, offer.revision.clone())
        };
        let open = first + 100;
        x.edit(|p| {
            p.progress_start = first - 1;
            p.progress_after = first + 199;
            p.seen
                .extend((first..first + 200).filter(|r| *r != open).map(revision));
            for n in 0..20 {
                p.seen.insert(format!("workflow:ended-{n}:0"), "r".into());
            }
            p.seen.insert("report:retired".into(), "r".into());
            p.seen.insert("matrix:answered".into(), "r".into());
        });
        let conn = x.s.conn.lock().unwrap();
        let mut p = load(&conn, 100, session).unwrap().unwrap();
        prune_cursor_on(&conn, &mut p).unwrap();
        // The frontier stops before the one never attempted.
        assert_eq!(p.progress_start, open - 1);
        assert_eq!(p.seen.len(), 99, "{:?}", p.seen.keys());
        assert!(p.seen.keys().all(|k| k.starts_with("progress:")));
        // Attempted at last: only the newest keep a place each.
        p.seen.extend([revision(open)]);
        p.seen
            .extend((0..150).map(|n| (format!("review-task:{n}"), "r".into())));
        prune_cursor_on(&conn, &mut p).unwrap();
        let progress = p.seen.keys().filter(|k| k.starts_with("progress:"));
        assert_eq!(progress.count(), PROGRESS_KEPT);
        // Nothing of it is offered again.
        let (_, again) = super::super::super::presentation::heartbeat_progress_on(
            &conn,
            100,
            x.e,
            p.progress_start,
            p.progress_start,
        )
        .unwrap();
        assert!(!again.is_empty());
        assert!(
            again
                .iter()
                .all(|o| p.seen.get(&o.key) == Some(&o.revision))
        );
    }

    /// Nine batches journaled for the new core, each ended by a resume: one of
    /// mail, then eight of reports.
    fn nine_ends() -> (Stall, Vec<(String, String)>) {
        let mut x = Stall::new(true);
        let mut ended = vec![];
        for n in 0..9 {
            new_incident(&x, &format!("i-{n}"));
            x.run(4);
            let source = ["matrix-inbox:", "report:disks"][usize::from(n > 0)];
            for (id, revision) in journal(&mut x) {
                let of = |b: &&ReturnDispatch| b.id == id && b.output.contains(source);
                if x.batches.iter().any(|b| of(&b)) {
                    ended.push((id, revision));
                } else {
                    x.s.heartbeat_journal_reported(&id, &revision).unwrap();
                }
            }
            x.run(61);
            if n == 0 {
                resume_lane(&x.s, x.e, HeartbeatLane::Messaging, "messaging");
            } else {
                resume_reports(&x);
            }
            assert_eq!(x.parent().awaiting_outcome.len(), n + 1);
        }
        (x, ended)
    }

    #[test]
    fn the_late_outcome_of_the_first_of_nine_ended_batches_is_not_lost() {
        for (outcome, released) in [("not_run", 1), ("dropped", 0)] {
            let (mut x, ended) = nine_ends();
            assert_eq!(receipts(&x.parent()).as_array().unwrap().len(), MAX_ENDED);
            assert_eq!(x.s.heartbeat_ended_journaled(100, x.e).unwrap(), ended);
            let before = x.batches.len();
            x.run(5);
            assert_eq!(x.batches.len(), before, "fenced");
            restart(&mut x);
            let (first, _) = &ended[0];
            for _ in 0..2 {
                x.s.heartbeat_journal_late(100, x.e, first, outcome)
                    .unwrap();
            }
            let left = x.s.heartbeat_ended_journaled(100, x.e).unwrap();
            assert_eq!(left, ended[1..]);
            let late = x.parent().last_late_outcome.unwrap();
            assert_eq!(late["return_id"], json!(first));
            assert_eq!(late["sources_released"], released, "{late}");
            x.run(5);
            assert_eq!(x.batches.len() - before, released, "{outcome}: once");
            if released > 0 {
                let again = batch_offers(&x.batches[before]);
                assert_eq!(
                    again,
                    batch_offers(x.batches.iter().find(|b| b.id == *first).unwrap())
                );
            }
        }
    }

    #[test]
    fn only_a_batch_that_never_ran_and_nobody_took_since_releases_its_sources() {
        // An older review of the same state does not hold it: it came back
        // after the time in which a review counts as recent.
        for (outcome, newer) in [("not_run", false), ("dropped", false), ("not_run", true)] {
            let mut x = Stall::new(true);
            x.run(2);
            for state in ["i-1", "i-2", "i-1"] {
                new_incident(&x, state);
                x.run(4);
                for (id, revision) in journal(&mut x) {
                    if state == "i-1" && x.minute > 1500 {
                        continue;
                    }
                    x.s.heartbeat_journal_reported(&id, &revision).unwrap();
                }
                if state == "i-2" {
                    x.minute += 25 * 60;
                }
            }
            let held = x.parent();
            let held = held.native_returns.iter().find(|r| open_batch(r));
            let id = held.expect("the state that came back").id.clone();
            x.run(61);
            assert_eq!(resume_reports(&x)["ended"][0]["return_id"], json!(id));
            if newer {
                // Another state, and 25 hours later the same one, reviewed.
                for state in ["i-2", "i-1"] {
                    new_incident(&x, state);
                    x.minute += 25 * 60;
                    x.run(4);
                    for (id, revision) in journal(&mut x) {
                        x.s.heartbeat_journal_reported(&id, &revision).unwrap();
                    }
                }
            }
            let fenced = x.parent().seen["report:disks"].clone();
            let before = x.batches.len();
            x.s.heartbeat_journal_late(100, x.e, &id, outcome).unwrap();
            let p = x.parent();
            let receipt = &receipts(&p)[0];
            let released = outcome == "not_run" && !newer;
            assert_eq!(receipt["arrived_later"]["new_core"], outcome);
            assert_eq!(receipt["sources_offered_again"], released, "{receipt}");
            assert_eq!(p.seen.get("report:disks") != Some(&fenced), released);
            x.run(5);
            assert_eq!(x.batches.len() - before, usize::from(released), "{outcome}");
        }
    }

    #[test]
    fn an_outcome_that_never_comes_is_given_up_in_the_open() {
        let mut x = Stall::new(true);
        x.run(2);
        x.edit(|p| {
            for n in 0..=MAX_AWAITING {
                await_outcome(p, 0, n as i64).unwrap();
            }
        });
        let p = x.parent();
        assert_eq!(p.awaiting_outcome.len(), MAX_AWAITING);
        let status = x.s.heartbeat_control(100, x.e, H::Status).unwrap();
        assert_eq!(status["producer"]["outcomes_given_up"]["count"], 1);
    }

    #[test]
    fn only_a_resume_of_its_lane_ends_a_batch_that_may_have_been_delivered() {
        let (mut x, batch, _) = uncertain_reports();
        x.run(20);
        let early = resume_reports(&x);
        assert_eq!(early["ended"], json!([]), "not past its bound: {early}");
        assert_eq!(early["still_held"][0]["return_id"], batch.id);
        x.run(300);
        assert!(
            x.parent()
                .native_returns
                .iter()
                .any(|r| r.phase == "uncertain")
        );
        // Told, with the exact order.
        let status = x.s.heartbeat_control(100, x.e, H::Status).unwrap();
        let order = format!(
            "heartbeat resume-lane reports {} {}",
            status["generation"], status["lanes"]["reports"]["generation"]
        );
        {
            let conn = x.s.conn.lock().unwrap();
            let mut q = conn
                .prepare("SELECT payload FROM goal_recovery_alert_outbox")
                .unwrap();
            let told: Vec<Value> = q
                .query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .map(|raw| serde_json::from_str(&raw.unwrap()).unwrap())
                .collect();
            assert!(!told.is_empty());
            for incident in told {
                let (action, summary) = (&incident["action"], &incident["summary"]);
                assert!(action.as_str().unwrap().contains(&order), "{incident}");
                assert!(action.as_str().unwrap().len() <= 500, "{incident}");
                assert!(summary.as_str().unwrap().len() <= 280, "{incident}");
            }
        }
        // A global resume does not accept the doubt.
        let generation = x.s.heartbeat_control(100, x.e, H::Pause).unwrap()["generation"]
            .as_u64()
            .unwrap();
        let global = x.s.heartbeat_control(100, x.e, H::Resume { generation });
        let global = global.unwrap()["resume"].clone();
        assert_eq!(global["ended"], json!([]), "{global}");
        assert_eq!(global["still_held"][0]["return_id"], batch.id);
        // The order of its lane does, and says so.
        let done = resume_reports(&x);
        assert_eq!(done["still_held"], json!([]), "{done}");
        let ended = &done["ended"][0];
        assert_eq!(ended["return_id"], batch.id, "{done}");
        assert_eq!(ended["may_have_been_delivered"], true);
        assert_eq!(ended["sources_offered_again"], false);
        assert_eq!(resume_reports(&x)["ended"], json!([]), "once");
        // The checks go on in every lane; its sources do not come back.
        let before = x.batches.len();
        x.run(10);
        assert!(
            x.batches[before..]
                .iter()
                .all(|b| b.output.contains("matrix-inbox:"))
        );
        assert!(x.batches.len() > before);
        std::fs::write(x._files.1.path(), r#"{"offers":[{"incident_id":"i-2"}]}"#).unwrap();
        x.run(3);
        assert!(x.batches.last().unwrap().output.contains("report:disks"));
        assert_eq!(x.told("reports").last().unwrap().1, 2, "resolved");
    }

    #[test]
    fn what_arrives_after_a_batch_was_ended_is_recorded_once_and_breaks_nothing() {
        let (mut x, batch, local) = uncertain_reports();
        x.run(60);
        assert_eq!(resume_reports(&x)["ended"][0]["return_id"], batch.id);
        let before = x.parent();
        let find = |p: &Parent| {
            let r = p.native_returns.iter().find(|r| r.id == batch.id);
            r.unwrap().clone()
        };
        let revision = find(&before).envelope["revision"]
            .as_str()
            .unwrap()
            .to_owned();
        for _ in 0..2 {
            // The lost acknowledgment, the end of its turn, then its review.
            x.s.heartbeat_native_started(local, "late-turn").unwrap();
            x.s.workflow_native_outcome_attempt(&batch.id, 1, "accepted", Some("late-turn"))
                .unwrap();
            x.s.heartbeat_native_terminal(local, "late-turn", "completed")
                .unwrap();
            x.s.heartbeat_reported(100, x.e, &batch.native, &batch.id, &revision, None)
                .unwrap();
        }
        let p = x.parent();
        let late = &receipts(&p)[0]["arrived_later"];
        assert_eq!(late["delivery"]["native_turn"], "late-turn", "{late}");
        assert_eq!(
            (&late["turn"], &late["reviewed"]),
            (&json!("completed"), &json!(true))
        );
        assert_eq!(receipts(&p).as_array().unwrap().len(), 1);
        assert_eq!(p.seen, before.seen, "its sources stay as they were");
        assert_eq!(p.native_returns.len(), before.native_returns.len());
        assert_eq!(find(&p).attempts, 1);
        assert_eq!(
            find(&p).reported_revision.as_deref(),
            Some(revision.as_str())
        );
        assert!(!pending_in(&p, HeartbeatLane::Reports));
        assert!(
            x.s.heartbeat_returns_recover_unsent(100, x.e)
                .unwrap()
                .is_empty()
        );
        let offered = x.batches.len();
        x.run(10);
        let again = |b: &ReturnDispatch| b.output.contains("report:disks");
        assert!(!x.batches[offered..].iter().any(again), "not offered again");
        assert_eq!(find(&x.parent()).phase, "accepted_terminal_reviewed");
        // A late proof that it was not sent is recorded too.
        let (mut x, batch, local) = uncertain_reports();
        x.run(60);
        resume_reports(&x);
        x.s.heartbeat_native_not_submitted(local).unwrap();
        x.s.workflow_native_outcome_attempt(&batch.id, 1, "retained_unsent", None)
            .unwrap();
        let p = x.parent();
        let late = &receipts(&p)[0]["arrived_later"];
        assert_eq!(late["delivery"]["state"], "retained_unsent");
        assert!(!pending_in(&p, HeartbeatLane::Reports));
    }

    #[test]
    fn the_order_ends_a_batch_whose_hand_off_failed_and_its_sources_come_back() {
        let (mut x, batch, _) = uncertain_reports();
        x.edit(|p| {
            // Never linked to a turn, and the correction was not written.
            let r = p.native_returns.iter_mut().find(|r| r.id == batch.id);
            let r = r.unwrap();
            (r.phase, r.local) = ("reserved".into(), None);
        });
        x.s.conn
            .lock()
            .unwrap()
            .execute(
                "DELETE FROM bot_state WHERE key LIKE 'heartbeat_execution:%'",
                [],
            )
            .unwrap();
        x.only = None;
        x.repaired = 0;
        x.run(20);
        assert_eq!(resume_reports(&x)["still_held"][0]["return_id"], batch.id);
        x.run(40);
        let offered = x.batches.len();
        let done = resume_reports(&x);
        assert_eq!(done["still_held"], json!([]), "{done}");
        assert_eq!(done["ended"][0]["return_id"], batch.id, "{done}");
        assert_eq!(done["ended"][0]["may_have_been_delivered"], false);
        // A worker that still had it cannot send it.
        assert!(x.s.workflow_native_submitting(&batch.id).is_err());
        x.run(4);
        let again = |b: &&ReturnDispatch| b.output.contains("report:disks");
        assert_eq!(x.batches[offered..].iter().filter(again).count(), 1);
        assert_eq!(x.told("reports").last().unwrap().1, 2, "resolved");
    }

    #[test]
    fn a_batch_that_a_stop_left_uncertain_can_be_ended_and_the_producer_returns() {
        let (mut x, batch, _) = uncertain_reports();
        x.edit(|p| p.epoch = "before-the-stop".into());
        x.run(60);
        let offered = x.batches.len();
        assert_eq!(resume_reports(&x)["ended"][0]["return_id"], batch.id);
        x.run(4);
        assert_eq!(x.parent().epoch, batch.epoch, "re-armed");
        assert!(x.batches.len() > offered);
    }

    #[test]
    fn a_stall_of_a_conversation_often_busy_is_one_incident_and_backs_off() {
        for reports in [false, true] {
            let mut x = Stall::new(reports);
            x.busy = 3;
            x.run(240);
            let told = x.told("messaging");
            assert_eq!(told.len(), 1, "{reports}: {told:?}");
            assert!(x.count("messaging") >= if reports { 2 } else { 4 });
            let most = if reports { 12 } else { 6 };
            assert!(x.batches.len() <= most, "{}", x.batches.len());
        }
    }

    #[test]
    fn a_stall_whose_sources_went_away_ends_with_the_check_that_finds_none() {
        let mut x = Stall::new(true);
        x.run(100);
        let report = x._files.1.path().to_path_buf();
        // Reviewed by hand meanwhile: neither source is new any more.
        let seen: Vec<_> = x.batches.iter().flat_map(batch_offers).collect();
        x.edit(|p| p.seen.extend(seen));
        x.run(80);
        assert!(report.exists());
        for lane in ["messaging", "reports"] {
            let record = x.parent().unsent_retired[lane].clone();
            assert_eq!(record["ended"], "nothing_left_to_offer", "{lane}: {record}");
            assert_eq!(x.told(lane).last().unwrap().1, 2, "{lane} resolved");
        }
    }

    #[test]
    fn a_retired_batch_takes_no_place_of_a_finite_heartbeat() {
        let mut x = Stall::new(false);
        x.run(1);
        x.edit(|p| {
            // Fourteen more retired before it: every place of a finite one.
            for n in 0..14 {
                let mut old = p.native_returns[0].clone();
                old.id = format!("heartbeat:100:1:{}", Uuid::now_v7());
                old.phase = "retired_unsent".into();
                p.native_returns.insert(n, old);
            }
        });
        x.run(240);
        let p = x.parent();
        assert!(x.batches.len() >= 5, "still offered: {}", x.batches.len());
        assert!(p.native_returns.len() < 16);
        assert_eq!(p.stopped_reason, None);
        let told = x.told("messaging");
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(
            p.lane_alerts["messaging"]["reason"], "input_taken_without_offer",
            "never the capacity"
        );
        // A place that something else took is not given.
        x.edit(|p| {
            while p.native_returns.len() < 16 {
                let mut kept = p.native_returns[0].clone();
                kept.id = format!("heartbeat:100:1:{}", Uuid::now_v7());
                kept.phase = "accepted_terminal_unreviewed".into();
                p.native_returns.push(kept);
            }
            for r in &mut p.native_returns {
                r.phase = "accepted_terminal_unreviewed".into();
            }
        });
        let conn = x.s.conn.lock().unwrap();
        let mut p = {
            let (session, _) =
                super::super::super::presentation::entry_on(&conn, 100, x.e).unwrap();
            load(&conn, 100, session).unwrap().unwrap()
        };
        release_retired_on(&conn, &mut p).unwrap();
        assert_eq!(p.native_returns.len(), 16);
    }

    #[test]
    fn a_batch_that_waits_for_a_long_turn_is_no_stall_until_it_could_be_sent() {
        let mut x = Stall::new(true);
        x.run(3);
        let batch = x.batches.iter().find(|b| b.output.contains("disks"));
        let id = batch.map_or_else(|| x.batches[0].id.clone(), |b| b.id.clone());
        let minute = 60_000;
        let made = uuid_ms(&id).unwrap();
        x.edit(|p| {
            // As the finite review keeps one while a turn runs: not tried yet.
            p.native_returns.retain(|r| r.id == id);
            let r = &mut p.native_returns[0];
            r.attempts = 1;
            r.local = None;
            r.attention_activation.as_mut().unwrap().lane = HeartbeatLane::Reports;
        });
        let session = x.parent().session;
        let at = |ms| {
            chrono::DateTime::from_timestamp_millis(ms)
                .unwrap()
                .to_rfc3339()
        };
        x.s.conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO turns(session_id,from_user_id,prompt,status,assistant_text,started_at) VALUES(?1,100,'long','running','',?2)",
                params![session, at(made - minute)],
            )
            .unwrap();
        let with = |x: &Stall, stood: Option<i64>, now| {
            let conn = x.s.conn.lock().unwrap();
            let p = load(&conn, 100, session).unwrap().unwrap();
            let control = control_on(&conn, 100, session).unwrap().unwrap();
            let mut p = p;
            p.lane_checks.insert("reports".into(), now);
            let health =
                lane_health_on(&conn, &p, &control, None, &|_, _| stood, now, false).unwrap();
            health["reports"]["reason"].clone()
        };
        let reason = |x: &Stall, now| with(x, Some(0), now);
        assert_eq!(reason(&x, made + 45 * minute), Value::Null, "only busy");
        x.s.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE turns SET status='completed',completed_at=?1 WHERE prompt='long'",
                [at(made + 45 * minute)],
            )
            .unwrap();
        assert_eq!(reason(&x, made + 74 * minute), Value::Null);
        assert_eq!(
            reason(&x, made + 76 * minute),
            "retained_batch_undispatched"
        );

        // Handed to the conversation of the new core, the person's pause of
        // everything holds it there: that time is none of the lane's.
        x.edit(|p| p.native_returns[0].phase = super::super::bridge::JOURNALED.into());
        let paused = |stood, now| with(&x, stood, made + now * minute);
        assert_eq!(paused(Some(0), 76), "batch_without_outcome");
        assert_eq!(paused(Some(20 * minute), 76), Value::Null);
        assert_eq!(paused(Some(20 * minute), 81), "batch_without_outcome");
        assert_eq!(paused(None, 200), Value::Null, "it cannot be known now");
    }

    #[test]
    fn a_batch_that_may_have_been_sent_is_never_retired_by_the_gateway_itself() {
        let day = 24 * 60 * 60 * 1000;
        for (phase, execution) in [
            ("uncertain", json!({"terminal_status":"not_submitted"})),
            ("retained_unsent", json!({"terminal_status":"uncertain"})),
            ("retained_unsent", json!({"physical":"native-turn"})),
            ("retained_unsent", json!({"phase":"owned"})),
            ("retained_unsent", json!({"native":"another"})),
        ] {
            let (_f, s, e, source) = setup();
            let original = exhausted_messaging_batch(&s, e, &source);
            {
                let conn = s.conn.lock().unwrap();
                let (session, _) =
                    super::super::super::presentation::entry_on(&conn, 100, e).unwrap();
                let mut p = load(&conn, 100, session).unwrap().unwrap();
                p.native_returns[0].phase = phase.into();
                save(&conn, &p).unwrap();
                let mut record = super::super::executions::load(&conn, 700).unwrap().unwrap();
                for (field, value) in execution.as_object().unwrap() {
                    record[field] = value.clone();
                }
                super::super::executions::save(&conn, 700, &record).unwrap();
            }
            let now = uuid_ms(&original.id).unwrap() + day;
            s.heartbeat_lane_recover(100, e, Some(&source), now)
                .unwrap();
            assert_eq!(
                return_phases(&s, e),
                vec![(original.id, phase.to_owned())],
                "{execution}"
            );
        }
    }

    #[test]
    fn only_global_or_the_batch_lane_resume_retires_an_exhausted_batch() {
        let (_f, s, e, source) = setup();
        let original = exhausted_messaging_batch(&s, e, &source);
        // An unrelated lane: pause/resume Reports, and resume it while enabled.
        s.heartbeat_control(
            100,
            e,
            H::PauseLane {
                lane: HeartbeatLane::Reports,
            },
        )
        .unwrap();
        resume_lane(&s, e, HeartbeatLane::Reports, "reports");
        resume_lane(&s, e, HeartbeatLane::Reports, "reports");
        assert_eq!(
            return_phases(&s, e),
            vec![(original.id.clone(), "retained_unsent".to_owned())]
        );
        // The batch's own lane retires it; a repeat changes nothing more.
        resume_lane(&s, e, HeartbeatLane::Messaging, "messaging");
        let retired = vec![(original.id.clone(), "retired_unsent".to_owned())];
        assert_eq!(return_phases(&s, e), retired);
        resume_lane(&s, e, HeartbeatLane::Messaging, "messaging");
        assert_eq!(return_phases(&s, e), retired);
        assert!(
            s.heartbeat_returns_recover_unsent(100, e)
                .unwrap()
                .is_empty()
        );
        // Global resume also qualifies.
        let (_f, s, e, source) = setup();
        let original = exhausted_messaging_batch(&s, e, &source);
        let generation = s.heartbeat_control(100, e, H::Pause).unwrap()["generation"]
            .as_u64()
            .unwrap();
        s.heartbeat_control(100, e, H::Resume { generation })
            .unwrap();
        assert_eq!(
            return_phases(&s, e),
            vec![(original.id, "retired_unsent".to_owned())]
        );
    }

    #[test]
    fn a_retired_batch_releases_its_original_to_busy_scheduling_and_one_fresh_offer() {
        let (_f, s, e, source) = setup();
        let original = exhausted_messaging_batch(&s, e, &source);
        resume_lane(&s, e, HeartbeatLane::Messaging, "messaging");
        assert_eq!(s.heartbeat_messaging_waiting_since(100, e).unwrap(), None);
        let status = s.heartbeat_control(100, e, H::Status).unwrap();
        assert_eq!(status["producer"]["unoffered_inbox"], true);
        // A busy Messaging check with an empty page keeps the mail waiting.
        let mut busy = None;
        for _ in 0..8 {
            due(&s, e);
            let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
            let read = c.matrix_inbox.as_ref().map(|_| {
                let selected = selection(&s, e, &source);
                Ok((selected.clone(), page(&selected, vec![])))
            });
            let messaging = c.activation.lane == HeartbeatLane::Messaging;
            assert!(
                s.heartbeat_finish_observation(&c, read, false)
                    .unwrap()
                    .is_none()
            );
            if messaging {
                busy = s.heartbeat_messaging_waiting_since(100, e).unwrap();
                break;
            }
        }
        assert!(busy.is_some(), "retired mail must count as waiting");
        // The bounded offer: one fresh batch with the original once.
        due(&s, e);
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let read = c.matrix_inbox.as_ref().map(|_| {
            let selected = selection(&s, e, &source);
            Ok((selected.clone(), page(&selected, vec![])))
        });
        let fresh = s
            .heartbeat_finish_check(&c, read)
            .unwrap()
            .expect("fresh batch");
        assert_ne!(fresh.id, original.id);
        assert_eq!(fresh.attempts, 1);
        // Another check offers nothing more while the fresh batch is pending.
        due(&s, e);
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let read = c.matrix_inbox.as_ref().map(|_| {
            let selected = selection(&s, e, &source);
            Ok((selected.clone(), page(&selected, vec![])))
        });
        assert!(s.heartbeat_finish_check(&c, read).unwrap().is_none());
        let status = s.heartbeat_control(100, e, H::Status).unwrap();
        assert_eq!(status["producer"]["unoffered_inbox"], false);
        let conn = s.conn.lock().unwrap();
        let (session, _) = super::super::super::presentation::entry_on(&conn, 100, e).unwrap();
        let p = load(&conn, 100, session).unwrap().unwrap();
        assert_eq!(p.native_returns.len(), 2);
        let mut keys = std::collections::BTreeMap::<String, usize>::new();
        for r in p
            .native_returns
            .iter()
            .filter(|r| r.phase != "retired_unsent")
        {
            for offer in r.envelope["offers"].as_array().unwrap() {
                *keys
                    .entry(offer["key"].as_str().unwrap().to_owned())
                    .or_default() += 1;
            }
        }
        let retired = &p.native_returns[0];
        assert_eq!(retired.id, original.id);
        for offer in retired.envelope["offers"].as_array().unwrap() {
            assert_eq!(keys.get(offer["key"].as_str().unwrap()), Some(&1));
        }
        assert!(keys.values().all(|n| *n == 1));
    }

    #[test]
    fn unsent_proof_requires_the_exact_terminal_receipt_on_the_same_native_thread() {
        let (_f, s, e, source) = setup();
        let original = exhausted_messaging_batch(&s, e, &source);
        let conn = s.conn.lock().unwrap();
        let (session, _) = super::super::super::presentation::entry_on(&conn, 100, e).unwrap();
        let p = load(&conn, 100, session).unwrap().unwrap();
        let r = p.native_returns[0].clone();
        let exact = json!({"phase":"terminal","physical":null,"source":original.id,
            "native":p.native,"terminal_status":"not_submitted"});
        let proves = |receipt: &Value, r: &WorkflowReturn| {
            super::super::executions::save(&conn, 700, receipt).unwrap();
            proven_unsent_on(&conn, &p.native, r).unwrap()
        };
        assert!(proves(&exact, &r));
        let mut wrong_native = exact.clone();
        wrong_native["native"] = json!("another-thread");
        assert!(!proves(&wrong_native, &r));
        let mut nonterminal = exact.clone();
        nonterminal["phase"] = json!("running");
        assert!(!proves(&nonterminal, &r));
        let mut absent = exact.clone();
        absent.as_object_mut().unwrap().remove("physical");
        assert!(!proves(&absent, &r));
        let mut physical = exact.clone();
        physical["physical"] = json!("claude-delivery:700");
        assert!(!proves(&physical, &r));
        let mut source_mismatch = exact.clone();
        source_mismatch["source"] = json!("another-source");
        assert!(!proves(&source_mismatch, &r));
        let mut reviewed = r.clone();
        reviewed.reported_revision = Some("reviewed".into());
        assert!(!proves(&exact, &reviewed));
        // Before linking to a local turn the return itself is the proof.
        let mut unlinked = r.clone();
        unlinked.local = None;
        assert!(proves(&wrong_native, &unlinked));
    }

    #[test]
    fn owner_resume_retires_an_exhausted_unsent_batch_and_reoffers_its_original_once() {
        // Production 2026-12-20: three not_submitted attempts exhausted one
        // Messaging batch; its original stayed current, so the lane held it
        // pending and offered no later mail for nineteen hours.
        for proof in ["not_submitted", "unknown"] {
            let (_f, s, e, source) = setup();
            let check = s.heartbeat_begin_check(100, e).unwrap().unwrap();
            let selected = selection(&s, e, &source);
            let original = s
                .heartbeat_finish_check(
                    &check,
                    Some(Ok((selected.clone(), page(&selected, vec![item(1)])))),
                )
                .unwrap()
                .unwrap();
            let status = s.heartbeat_control(100, e, H::Pause).unwrap();
            let generation = status["generation"].as_u64().unwrap();
            {
                let conn = s.conn.lock().unwrap();
                let (session, _) =
                    super::super::super::presentation::entry_on(&conn, 100, e).unwrap();
                let mut p = load(&conn, 100, session).unwrap().unwrap();
                p.native_returns[0].phase = "retained_unsent".into();
                p.native_returns[0].attempts = 3;
                p.native_returns[0].retry_after = None;
                p.native_returns[0].local = Some(700);
                super::super::executions::save(
                    &conn,
                    700,
                    &json!({"phase":"terminal","physical":null,"source":original.id,
                        "native":p.native,"terminal_status":proof}),
                )
                .unwrap();
                save(&conn, &p).unwrap();
            }
            s.heartbeat_control(100, e, H::Resume { generation })
                .unwrap();
            {
                let conn = s.conn.lock().unwrap();
                let (session, _) =
                    super::super::super::presentation::entry_on(&conn, 100, e).unwrap();
                let p = load(&conn, 100, session).unwrap().unwrap();
                let returned = &p.native_returns[0];
                assert_eq!(returned.id, original.id);
                assert_eq!(returned.attempts, 3);
                // Without proof that nothing was submitted the batch stays held.
                assert_eq!(
                    returned.phase,
                    if proof == "not_submitted" {
                        "retired_unsent"
                    } else {
                        "retained_unsent"
                    }
                );
                assert!(p.seen.is_empty());
            }
            // The exhausted batch itself is never readmitted.
            assert!(
                s.heartbeat_returns_recover_unsent(100, e)
                    .unwrap()
                    .is_empty()
            );
            due(&s, e);
            let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
            let selected = selection(&s, e, &source);
            let reoffered = s
                .heartbeat_finish_check(&c, Some(Ok((selected.clone(), page(&selected, vec![])))))
                .unwrap();
            if proof == "not_submitted" {
                let reoffered = reoffered.expect("the original is offered again");
                assert_ne!(reoffered.id, original.id);
                assert_eq!(reoffered.attempts, 1);
                assert!(reoffered.output.contains("matrix_original_available"));
            } else {
                assert!(reoffered.is_none());
            }
        }
    }

    #[test]
    fn owner_window_renewal_rolls_back_when_producer_is_exhausted_or_uncertain() {
        let (_f, s, e, source) = setup();
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let selected = selection(&s, e, &source);
        s.heartbeat_finish_check(
            &c,
            Some(Ok((selected.clone(), page(&selected, vec![item(1)])))),
        )
        .unwrap()
        .unwrap();
        let status = s.heartbeat_control(100, e, H::Pause).unwrap();
        let generation = status["generation"].as_u64().unwrap();
        let expired = Utc::now().timestamp_millis() - 1000;
        let renewed = Utc::now().timestamp_millis() + 3_600_000;
        let session = {
            let conn = s.conn.lock().unwrap();
            let (session, _) = super::super::super::presentation::entry_on(&conn, 100, e).unwrap();
            let mut p = load(&conn, 100, session).unwrap().unwrap();
            p.contract.expires_at_unix_ms = expired;
            p.native_returns[0].phase = "uncertain".into();
            save(&conn, &p).unwrap();
            conn.execute("UPDATE bot_state SET value=json_set(value,'$.contract.expires_at_unix_ms',?2) WHERE key=?1",
                params![format!("heartbeat_resources:100:{session}"),expired]).unwrap();
            session
        };
        let before = s.heartbeat_control(100, e, H::Status).unwrap();
        assert!(
            s.heartbeat_renew_window(100, e, generation, expired, renewed)
                .is_err()
        );
        assert_eq!(s.heartbeat_control(100, e, H::Status).unwrap(), before);
        {
            let conn = s.conn.lock().unwrap();
            let mut p = load(&conn, 100, session).unwrap().unwrap();
            p.native_returns[0].phase = "retained_unsent".into();
            p.checks = p.contract.max_checks;
            save(&conn, &p).unwrap();
        }
        assert!(
            s.heartbeat_renew_window(100, e, generation, expired, renewed)
                .is_err()
        );
        assert_eq!(
            s.heartbeat_control(100, e, H::Status).unwrap()["resources"],
            before["resources"]
        );
        // Renewal is deliberately absent from the model-accessible command enum.
        assert!(
            serde_json::from_value::<H>(json!({"action":"renew_window","generation":generation}))
                .is_err()
        );
    }

    #[test]
    fn heartbeat_lane_pause_fences_a_late_sdk_page_without_affecting_other_lane_changes() {
        let (_f, s, e, source) = setup();
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let selected = selection(&s, e, &source);
        let before = selected.after;
        s.heartbeat_control(
            100,
            e,
            H::PauseLane {
                lane: HeartbeatLane::Reports,
            },
        )
        .unwrap();
        assert!(s.heartbeat_check_current(&c).unwrap());
        s.heartbeat_control(
            100,
            e,
            H::PauseLane {
                lane: HeartbeatLane::Messaging,
            },
        )
        .unwrap();
        assert!(!s.heartbeat_check_current(&c).unwrap());
        assert!(
            s.heartbeat_finish_check(
                &c,
                Some(Ok((selected.clone(), page(&selected, vec![item(1)]))))
            )
            .unwrap()
            .is_none()
        );
        assert_eq!(selection(&s, e, &source).after, before);
        assert!(s.heartbeat_begin_check(100, e).unwrap().is_none());
        let state = s.heartbeat_control(100, e, H::Status).unwrap();
        assert_eq!(state["producer"]["checks"], 1);
        s.heartbeat_control(
            100,
            e,
            H::ResumeLane {
                lane: HeartbeatLane::Messaging,
                generation: 2,
            },
        )
        .unwrap();
        due(&s, e);
        let next = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        assert_eq!(next.activation.generation, 3);
        assert_eq!(next.activation.lane, HeartbeatLane::Messaging);
    }

    #[test]
    fn progress_pages_do_not_advance_past_unselected_rows_under_five_lane_contention() {
        let (_f, s, e, _) = setup();
        let conn = s.conn.lock().unwrap();
        let (session, _) = super::super::super::presentation::entry_on(&conn, 100, e).unwrap();
        let mut p = load(&conn, 100, session).unwrap().unwrap();
        let offer = |key: String| Offer {
            key,
            revision: "r1".into(),
            evidence: json!({}),
        };
        let mut observed = std::collections::BTreeSet::new();
        for check in 0..16 {
            let mut lanes: [Vec<Offer>; 5] = std::array::from_fn(|lane| {
                if lane == 4 {
                    vec![]
                } else {
                    vec![offer(format!("other:{lane}:{check}"))]
                }
            });
            let start = p.progress_after;
            let page_start = if start >= 8 { 0 } else { start };
            let page_end = (page_start + 4).min(8);
            lanes[4] = ((page_start + 1)..=page_end)
                .map(|row| offer(format!("progress:{row}")))
                .filter(|o| p.seen.get(&o.key) != Some(&o.revision))
                .collect();
            let batch = select_batch(&mut p, &lanes, Some(page_end));
            assert!(batch.len() <= 4);
            if check == 0 {
                assert_eq!(p.progress_after, 0, "Unselected first page was skipped");
            }
            for selected in batch {
                if selected.key.starts_with("progress:") {
                    observed.insert(selected.key.clone());
                }
                p.seen.insert(selected.key, selected.revision);
            }
        }
        assert_eq!(observed, (1..=8).map(|n| format!("progress:{n}")).collect());
    }

    pub(super) fn selection(
        s: &Store,
        e: SessionKey,
        source: &HeartbeatInboxSource,
    ) -> crate::store::MatrixInboxSelection {
        s.matrix_inbox_selection(100, e, source.source.clone(), &source.channel_id)
            .unwrap()
    }
    pub(super) fn item(sequence: u64) -> Value {
        json!({"inbox_sequence":sequence,"message_id":Uuid::now_v7().to_string(),"message_hash":"b".repeat(64),"author":{"being_ref":format!("dm:being:v1:{}","B".repeat(43)),"embodiment_id":"embodiment:peer"},"thread_id":Uuid::now_v7().to_string(),"destination":null,"response_context":null,"coordination":null,"text":"Fresh native peer source; not a human instruction","state":"available"})
    }
    pub(super) fn page(
        selected: &crate::store::MatrixInboxSelection,
        items: Vec<Value>,
    ) -> crate::store::MatrixInboxPage {
        serde_json::from_value(json!({"schema":"daimon.matrix-inbox-page/v1","source":selected.owner,"channel_id":selected.channel,"after":selected.after,"next_cursor":items.last().map(|i|i["inbox_sequence"].clone()).unwrap_or(json!(selected.after)),"items":items,"page_full":items.len()==3,"meaning":"Authenticated synthetic source; no model or execution grant"})).unwrap()
    }
    fn due(s: &Store, e: SessionKey) {
        let conn = s.conn.lock().unwrap();
        let (session, _) = crate::store::presentation::entry_on(&conn, 100, e).unwrap();
        let mut p = load(&conn, 100, session).unwrap().unwrap();
        p.next_check_ms = 0;
        save(&conn, &p).unwrap();
    }
    #[test]
    fn reports_keep_the_exact_previous_messaging_check_across_restart() {
        let (file, store, entry, source) = setup();
        let report = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(report.path(), br#"{"selected": true}"#).unwrap();
        {
            let conn = store.conn.lock().unwrap();
            let (session, _) = crate::store::presentation::entry_on(&conn, 100, entry).unwrap();
            let mut producer = load(&conn, 100, session).unwrap().unwrap();
            producer
                .contract
                .reports
                .push(super::super::HeartbeatReportSource {
                    id: "test-source".into(),
                    path: report.path().to_owned(),
                    pointers: vec!["/selected".into()],
                });
            save(&conn, &producer).unwrap();
        }
        let status = |store: &Store| {
            store.heartbeat_control(100, entry, H::Status).unwrap()["producer"].clone()
        };
        let messaging = store.heartbeat_begin_check(100, entry).unwrap().unwrap();
        let selected = selection(&store, entry, &source);
        store
            .heartbeat_finish_observation(
                &messaging,
                Some(Ok((selected.clone(), page(&selected, vec![])))),
                false,
            )
            .unwrap();
        let observed = status(&store)["last_check"].clone();
        assert_eq!(observed["outcome"], "succeeded");

        due(&store, entry);
        let reports = store.heartbeat_begin_check(100, entry).unwrap().unwrap();
        assert_eq!(reports.activation.lane, HeartbeatLane::Reports);
        assert_eq!(status(&store)["previous_messaging_check"], observed);
        store
            .heartbeat_finish_observation(&reports, None, false)
            .unwrap();
        drop(store);

        let store =
            Store::open(file.path(), &[100, 101], &crate::store::tests::defaults()).unwrap();
        let retained = status(&store);
        assert_eq!(retained["last_check"]["activation"]["lane"], "reports");
        assert_eq!(retained["previous_messaging_check"], observed);
    }

    #[test]
    fn inbox_check_pause_and_resume_fence_a_late_page_without_refilling() {
        let (_f, s, e, source) = setup();
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        assert!(s.heartbeat_begin_check(100, e).unwrap().is_none());
        let selected = selection(&s, e, &source);
        let paused = s.heartbeat_control(100, e, H::Pause).unwrap();
        assert_eq!(paused["producer"]["last_check"]["outcome"], "in_progress");
        assert!(!s.heartbeat_check_current(&c).unwrap());
        assert!(
            s.heartbeat_finish_check(
                &c,
                Some(Ok((selected.clone(), page(&selected, vec![item(1)]))))
            )
            .unwrap()
            .is_none()
        );
        s.heartbeat_control(
            100,
            e,
            H::Resume {
                generation: paused["generation"].as_u64().unwrap(),
            },
        )
        .unwrap();
        assert!(
            s.heartbeat_finish_check(
                &c,
                Some(Ok((selected.clone(), page(&selected, vec![item(1)]))))
            )
            .unwrap()
            .is_none()
        );
        assert_eq!(selection(&s, e, &source).after, 0);
        let fenced = s.heartbeat_control(100, e, H::Status).unwrap();
        assert!(fenced["producer"]["last_check"]["completed_at_unix_ms"].is_null());
        assert!(fenced["producer"]["last_success_at_unix_ms"].is_null());
        due(&s, e);
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let r = s
            .heartbeat_finish_check(
                &c,
                Some(Ok((selected.clone(), page(&selected, vec![item(1)])))),
            )
            .unwrap()
            .unwrap();
        let packet: Value = serde_json::from_str(&r.output).unwrap();
        let offered = &packet["evidence"]["offers"][0];
        assert_eq!(offered["evidence"]["reason"], "matrix_original_available");
        let args = &offered["evidence"]["reader"]["arguments"];
        let part = s
            .interaction_presentation_part(
                100,
                e,
                args["source"].as_str().unwrap(),
                args["revision"].as_str().unwrap(),
                0,
            )
            .unwrap();
        assert_eq!(
            part["text"],
            "Fresh native peer source; not a human instruction"
        );
        let status = s.heartbeat_control(100, e, H::Status).unwrap();
        assert_eq!(status["producer"]["checks"], 2);
        assert_eq!(status["producer"]["last_check"]["sequence"], 2);
        assert_eq!(
            status["producer"]["last_check"]["generation"],
            status["generation"]
        );
        assert_eq!(
            status["producer"]["last_check"]["activation"]["lane"],
            "messaging"
        );
        assert_eq!(status["producer"]["last_check"]["outcome"], "succeeded");
        assert_eq!(status["resources"]["reserved_provider_attempts"], 0);
        assert_eq!(selection(&s, e, &source).after, 1);
    }
    #[test]
    fn busy_observation_keeps_original_visible_without_attention_reservation_or_source_loss() {
        let (_f, s, e, source) = setup();
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let selected = selection(&s, e, &source);
        let original = item(1);
        let id = original["message_id"].as_str().unwrap().to_owned();
        assert!(
            s.heartbeat_finish_observation(
                &c,
                Some(Ok((selected.clone(), page(&selected, vec![original])))),
                false
            )
            .unwrap()
            .is_none()
        );
        let status = s.heartbeat_control(100, e, H::Status).unwrap();
        assert_eq!(status["producer"]["checks"], 1);
        assert_eq!(status["producer"]["last_check"]["outcome"], "succeeded");
        assert_eq!(status["resources"]["reserved_provider_attempts"], 0);
        assert_eq!(status["producer"]["retained_returns"], 0);
        assert_eq!(
            status["producer"]["unoffered_inbox"], true,
            "A completed goal collector must see unallocated real work"
        );
        let visible = s
            .interaction_presentation_page_messages(100, e, 0, 0, None, Some(0), None, false)
            .unwrap();
        assert_eq!(visible["items"][0]["id"], format!("matrix-inbox:{id}"));
        let selected = selection(&s, e, &source);
        assert_eq!(selected.after, 1);
        due(&s, e);
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let attention = s
            .heartbeat_finish_observation(
                &c,
                Some(Ok((selected.clone(), page(&selected, vec![])))),
                true,
            )
            .unwrap()
            .unwrap();
        assert!(
            attention.output.contains(&id),
            "Observation must leave the original eligible for actual later attention"
        );
        let status = s.heartbeat_control(100, e, H::Status).unwrap();
        assert_eq!(
            status["producer"]["unoffered_inbox"], false,
            "Already attempted revisions must not trigger a second handoff"
        );
    }
    #[test]
    fn inbox_failure_and_recovery_are_model_free_until_a_genuine_original_arrives() {
        let (_f, s, e, source) = setup();
        let initial = s.heartbeat_control(100, e, H::Status).unwrap();
        assert!(initial["producer"]["last_check"].is_null());
        assert!(initial["producer"]["last_success_at_unix_ms"].is_null());
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let selected = selection(&s, e, &source);
        assert!(
            s.heartbeat_finish_check(&c, Some(Ok((selected.clone(), page(&selected, vec![])))))
                .unwrap()
                .is_none()
        );
        let success = s.heartbeat_control(100, e, H::Status).unwrap();
        let last_success = &success["producer"]["last_success_at_unix_ms"];
        assert!(last_success.as_i64().is_some());
        assert_eq!(
            last_success,
            &success["producer"]["last_check"]["completed_at_unix_ms"]
        );
        due(&s, e);
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        assert!(
            s.heartbeat_finish_check(
                &c,
                Some(Err(anyhow::anyhow!("synthetic source unavailable")
                    .context(
                        crate::store::MatrixInboxReadFailure::AdapterDeadline
                    ))),
            )
            .unwrap()
            .is_none()
        );
        let failed = s.heartbeat_control(100, e, H::Status).unwrap();
        assert_eq!(failed["producer"]["last_check"]["outcome"], "failed");
        assert_eq!(
            failed["producer"]["last_check"]["error"],
            "matrix_inbox_unavailable"
        );
        assert_eq!(&failed["producer"]["last_success_at_unix_ms"], last_success);
        assert_eq!(
            failed["producer"]["last_check"]["matrix_inbox_failure"],
            "adapter_deadline"
        );
        assert!(!failed.to_string().contains("synthetic source unavailable"));
        assert_eq!(
            failed["producer"]["matrix_inbox_recovery"]["failure"],
            failed["producer"]["last_check"]
        );
        assert!(failed["producer"]["matrix_inbox_recovery"]["recovery"].is_null());
        due(&s, e);
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        assert!(
            s.heartbeat_finish_check(&c, Some(Err(anyhow::anyhow!("same unavailable source"))))
                .unwrap()
                .is_none()
        );
        due(&s, e);
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        assert!(
            s.heartbeat_finish_check(&c, Some(Ok((selected.clone(), page(&selected, vec![])))))
                .unwrap()
                .is_none()
        );
        due(&s, e);
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        assert!(
            s.heartbeat_finish_check(&c, Some(Ok((selected.clone(), page(&selected, vec![])))))
                .unwrap()
                .is_none()
        );
        let status = s.heartbeat_control(100, e, H::Status).unwrap();
        assert_eq!(status["producer"]["checks"], 5);
        let recovery = &status["producer"]["matrix_inbox_recovery"];
        assert_eq!(recovery["failure"]["sequence"], 3);
        assert_eq!(recovery["failure"]["error"], "matrix_inbox_unavailable");
        assert_eq!(recovery["failure"]["matrix_inbox_failure"], "unknown");
        assert_eq!(recovery["recovery"]["sequence"], 4);
        assert_eq!(recovery["recovery"]["outcome"], "succeeded");
        assert!(recovery["recovery"]["error"].is_null());
        assert!(recovery["recovery"].get("matrix_inbox_failure").is_none());
        assert_eq!(status["producer"]["last_check"]["outcome"], "succeeded");
        assert!(status["producer"]["last_check"]["error"].is_null());
        assert!(
            status["producer"]["last_success_at_unix_ms"]
                .as_i64()
                .unwrap()
                >= last_success.as_i64().unwrap()
        );
        assert_eq!(status["resources"]["reserved_provider_attempts"], 0);
        assert_eq!(status["producer"]["retained_returns"], 0);
        due(&s, e);
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let original = item(1);
        let key = format!("matrix-inbox:{}", original["message_id"].as_str().unwrap());
        let real = s
            .heartbeat_finish_check(
                &c,
                Some(Ok((selected.clone(), page(&selected, vec![original])))),
            )
            .unwrap()
            .unwrap();
        assert!(real.output.contains(&key));
        assert!(!real.output.contains("matrix-inbox-status"));
    }
    #[test]
    fn inbox_failed_page_rolls_back_its_savepoint_but_retains_finite_observation() {
        let (_f, s, e, source) = setup();
        for n in 0..85 {
            let selected = selection(&s, e, &source);
            s.matrix_inbox_retain(
                &selected,
                page(&selected, (1..=3).map(|i| item(n * 3 + i)).collect()),
            )
            .unwrap();
        }
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let selected = selection(&s, e, &source);
        assert_eq!(selected.after, 255);
        let r = s
            .heartbeat_finish_check(
                &c,
                Some(Ok((
                    selected.clone(),
                    page(&selected, vec![item(256), item(257)]),
                ))),
            )
            .unwrap();
        assert!(r.is_none());
        let status = s.heartbeat_control(100, e, H::Status).unwrap();
        assert_eq!(status["producer"]["last_check"]["outcome"], "failed");
        assert_eq!(status["resources"]["reserved_provider_attempts"], 0);
        assert_eq!(selection(&s, e, &source).after, 255);
        assert_eq!(
            s.conn
                .lock()
                .unwrap()
                .query_row("SELECT count(*) FROM interaction_matrix_inbox", [], |r| r
                    .get::<_, i64>(
                    0
                ))
                .unwrap(),
            255
        );
        assert_eq!(
            s.heartbeat_control(100, e, H::Status).unwrap()["producer"]["checks"],
            1
        );
    }

    #[test]
    fn mailbox_observation_feeds_the_existing_attention_without_reading_twice_or_empty_turns() {
        let (_f, s, e, source) = setup();
        let observe = |at: i64, items: Vec<Value>| {
            let scan = s.mailbox_observation_begin(100, e, at).unwrap().unwrap();
            let selected = selection(&s, e, &source);
            let page = page(&selected, items);
            s.mailbox_observation_finish(scan, Ok((selected, page)), at + 1)
                .unwrap();
        };
        let check = || {
            due(&s, e);
            let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
            let read = s.mailbox_retained_read(100, e, &source);
            s.heartbeat_finish_observation(&c, Some(read), true)
                .unwrap()
        };
        let reserved = || {
            s.heartbeat_control(100, e, H::Status).unwrap()["resources"]
                ["reserved_provider_attempts"]
                .clone()
        };

        // Before the first observation the heartbeat reports the source as
        // unconfirmed and spends nothing.
        assert!(check().is_none());
        let status = s.heartbeat_control(100, e, H::Status).unwrap();
        assert_eq!(
            status["producer"]["last_check"]["error"],
            "matrix_inbox_unavailable"
        );

        // Empty mailbox reads: no source, no offer, no provider attempt.
        observe(60_000, vec![]);
        assert!(check().is_none());
        assert_eq!(reserved(), 0);
        let status = s.heartbeat_control(100, e, H::Status).unwrap();
        assert_eq!(status["producer"]["last_check"]["outcome"], "succeeded");
        assert_eq!(status["producer"]["retained_returns"], 0);

        // Retained mail waits for admission before it can be offered.
        let mut mail = item(1);
        mail["mailbox"] = json!(true);
        let id = mail["message_id"].as_str().unwrap().to_owned();
        observe(180_000, vec![mail]);
        assert!(check().is_none());
        assert_eq!(reserved(), 0);

        assert_eq!(s.mailbox_admit(100, e, 180_010).unwrap().len(), 1);
        let attention = check().expect("the taken mail is offered once");
        assert!(attention.output.contains(&id));
        assert_eq!(
            s.heartbeat_control(100, e, H::Status).unwrap()["producer"]["unoffered_inbox"],
            false,
            "A taken mail is never offered twice"
        );

        // An unconfirmed mailbox read is reported, never turned into work.
        let scan = s
            .mailbox_observation_begin(100, e, 240_000)
            .unwrap()
            .unwrap();
        s.mailbox_observation_finish(scan, Err(anyhow::anyhow!("host unavailable")), 240_001)
            .unwrap();
        let before =
            s.heartbeat_control(100, e, H::Status).unwrap()["producer"]["retained_returns"].clone();
        assert!(check().is_none());
        let status = s.heartbeat_control(100, e, H::Status).unwrap();
        assert_eq!(
            status["producer"]["last_check"]["error"],
            "matrix_inbox_unavailable"
        );
        assert_eq!(
            status["producer"]["last_check"]["matrix_inbox_failure"],
            "adapter_unavailable"
        );
        assert_eq!(status["producer"]["retained_returns"], before);
    }

    fn moved(source: &HeartbeatInboxSource) -> HeartbeatInboxSource {
        let mut moved = source.clone();
        moved.source.embodiment_id = "embodiment:mailbox-holder".into();
        moved
    }
    fn alert_settings() -> crate::config::GoalRecoveryAlerts {
        crate::config::GoalRecoveryAlerts {
            command: vec!["/bin/true".into()],
            human_id: 100,
            producer_id: "gateway".into(),
            receiving_scope: "receiver".into(),
            resource_ref: "general-conversation".into(),
            after_seconds: 600,
        }
    }
    fn outbox(s: &Store) -> Vec<Value> {
        let conn = s.conn.lock().unwrap();
        let mut q = conn
            .prepare("SELECT payload FROM goal_recovery_alert_outbox ORDER BY rowid")
            .unwrap();
        q.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|raw| serde_json::from_str(&raw.unwrap()).unwrap())
            .collect()
    }

    #[test]
    fn rebind_inbox_reads_the_moved_mailbox_from_an_exact_sequence_without_replaying_exclusions() {
        // Production 2026-12-13: compaii@itaca moved to the Claude body; the
        // producer kept reading the Codex body's empty inbox for a week.
        let (_f, s, e, source) = setup();
        let target = moved(&source);
        let answered = Uuid::now_v7().to_string();
        let running = s.heartbeat_control(100, e, H::Status).unwrap()["generation"]
            .as_u64()
            .unwrap();
        assert!(
            s.heartbeat_rebind_inbox(100, e, running, target.clone(), 5200, vec![])
                .is_err(),
            "An active heartbeat cannot change its inbox owner"
        );
        let generation = s.heartbeat_control(100, e, H::Pause).unwrap()["generation"]
            .as_u64()
            .unwrap();
        assert!(
            s.heartbeat_rebind_inbox(100, e, generation, source.clone(), 0, vec![])
                .is_err(),
            "Rebinding to the same owner is refused"
        );
        assert!(
            s.heartbeat_rebind_inbox(100, e, generation, target.clone(), 5200, vec!["x".into()])
                .is_err(),
            "Exclusions are exact canonical message ids"
        );
        s.heartbeat_rebind_inbox(
            100,
            e,
            generation,
            target.clone(),
            5200,
            vec![answered.clone()],
        )
        .unwrap();
        // A lost acknowledgment repeats exactly; nothing changes.
        s.heartbeat_rebind_inbox(
            100,
            e,
            generation,
            target.clone(),
            5200,
            vec![answered.clone()],
        )
        .unwrap();
        let status = s.heartbeat_control(100, e, H::Status).unwrap();
        assert_eq!(status["admission_paused"], true, "Rebind never resumes");
        assert_eq!(
            status["producer"]["contract"]["matrix_inbox"],
            serde_json::to_value(&target).unwrap()
        );
        assert_eq!(status["producer"]["inbox_rebind"]["after"], 5200);
        assert_eq!(
            status["producer"]["inbox_rebind"]["previous"],
            serde_json::to_value(&source).unwrap()
        );
        assert_eq!(status["producer"]["inbox_excluded"], 1);
        s.heartbeat_control(100, e, H::Resume { generation })
            .unwrap();

        due(&s, e);
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        assert!(c.matrix_inbox.as_ref() == Some(&target));
        let selected = selection(&s, e, &target);
        assert_eq!(
            selected.after, 5200,
            "The new owner starts at the seeded sequence"
        );
        let (mut first, mut second, mut excluded) = (item(5201), item(5202), item(5203));
        for mail in [&mut first, &mut second, &mut excluded] {
            mail["author"]["embodiment_id"] = json!("embodiment:peer");
        }
        excluded["message_id"] = json!(answered);
        let attention = s
            .heartbeat_finish_check(
                &c,
                Some(Ok((
                    selected.clone(),
                    page(&selected, vec![first.clone(), second.clone(), excluded]),
                ))),
            )
            .unwrap()
            .expect("mail at the moved owner becomes one offer batch");
        assert!(
            attention
                .output
                .contains(first["message_id"].as_str().unwrap())
        );
        assert!(
            attention
                .output
                .contains(second["message_id"].as_str().unwrap())
        );
        assert!(
            !attention.output.contains(&answered),
            "An original the owner already answered is never offered"
        );
        assert_eq!(selection(&s, e, &target).after, 5203);

        // The previous owner's cursor is kept, and a seeded cursor is never rebased.
        let generation = s.heartbeat_control(100, e, H::Pause).unwrap()["generation"]
            .as_u64()
            .unwrap();
        let conn = s.conn.lock().unwrap();
        assert!(
            super::super::super::matrix::inbox::seed_cursor_on(
                &conn,
                100,
                e,
                &target.source,
                &target.channel_id,
                1
            )
            .is_err()
        );
        drop(conn);
        let _ = generation;
    }

    #[test]
    fn messaging_wait_behind_a_busy_native_is_recorded_and_cleared_by_an_offer() {
        let (_f, s, e, source) = setup();
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let selected = selection(&s, e, &source);
        let mail = item(1);
        assert!(
            s.heartbeat_finish_observation(
                &c,
                Some(Ok((selected.clone(), page(&selected, vec![mail.clone()])))),
                false
            )
            .unwrap()
            .is_none()
        );
        let since = s.heartbeat_messaging_waiting_since(100, e).unwrap();
        assert!(
            since.is_some(),
            "A busy native leaves retained mail waiting"
        );
        // A second busy check keeps the first waiting time: the bound is absolute.
        due(&s, e);
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let selected = selection(&s, e, &source);
        s.heartbeat_finish_observation(
            &c,
            Some(Ok((selected.clone(), page(&selected, vec![])))),
            false,
        )
        .unwrap();
        assert_eq!(s.heartbeat_messaging_waiting_since(100, e).unwrap(), since);
        assert!(
            Utc::now().timestamp_millis() - since.unwrap() < MESSAGING_BUSY_BOUND_MS,
            "The busy bound is not reached yet"
        );
        // Once allowed (idle or past the bound), the waiting mail is offered.
        due(&s, e);
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let selected = selection(&s, e, &source);
        let attention = s
            .heartbeat_finish_observation(
                &c,
                Some(Ok((selected.clone(), page(&selected, vec![])))),
                true,
            )
            .unwrap()
            .unwrap();
        assert!(
            attention
                .output
                .contains(mail["message_id"].as_str().unwrap())
        );
        assert_eq!(s.heartbeat_messaging_waiting_since(100, e).unwrap(), None);
    }

    #[test]
    fn messaging_lane_alert_opens_for_a_moved_inbox_or_stalled_mail_and_resolves() {
        let (_f, s, e, source) = setup();
        let settings = alert_settings();
        let now = Utc::now().timestamp_millis();
        // The finite test contract ends within the hour: it renews itself.
        s.heartbeat_lane_recover(100, e, Some(&source), now)
            .unwrap();
        // Healthy: configured owner equals the producer's; nothing waits.
        assert_eq!(
            s.heartbeat_lane_alerts_prepare(&settings, 100, e, Some(&source), now)
                .unwrap(),
            0
        );
        // The mailbox moved in configuration but the producer still reads the old body.
        let target = moved(&source);
        assert_eq!(
            s.heartbeat_lane_alerts_prepare(&settings, 100, e, Some(&target), now)
                .unwrap(),
            1
        );
        assert_eq!(
            s.heartbeat_lane_alerts_prepare(&settings, 100, e, Some(&target), now + 60_000)
                .unwrap(),
            0,
            "One open incident, not one per minute"
        );
        let status = s.heartbeat_control(100, e, H::Status).unwrap();
        assert_eq!(
            status["producer"]["lane_health"]["messaging"]["alert"]["reason"],
            "inbox_source_mismatch"
        );
        // A deliberately paused Messaging lane is not an incident.
        let generation = s.heartbeat_control(100, e, H::Pause).unwrap()["generation"]
            .as_u64()
            .unwrap();
        s.heartbeat_rebind_inbox(100, e, generation, target.clone(), 0, vec![])
            .unwrap();
        s.heartbeat_control(100, e, H::Resume { generation })
            .unwrap();
        assert_eq!(
            s.heartbeat_lane_alerts_prepare(&settings, 100, e, Some(&target), now + 120_000)
                .unwrap(),
            1
        );
        let sent = outbox(&s);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0]["processing_state"], "open");
        assert_eq!(sent[0]["problem_code"], "dispatch_unresolved");
        assert_eq!(sent[1]["processing_state"], "resolved");
        assert_eq!(sent[1]["incident_id"], sent[0]["incident_id"]);

        // Retained mail that is never offered (always busy) raises a stall incident
        // only after the bound.
        due(&s, e);
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let selected = selection(&s, e, &target);
        s.heartbeat_finish_observation(
            &c,
            Some(Ok((selected.clone(), page(&selected, vec![item(1)])))),
            false,
        )
        .unwrap();
        let later = Utc::now().timestamp_millis();
        assert_eq!(
            s.heartbeat_lane_alerts_prepare(&settings, 100, e, Some(&target), later)
                .unwrap(),
            0
        );
        assert_eq!(
            s.heartbeat_lane_alerts_prepare(
                &settings,
                100,
                e,
                Some(&target),
                later + MESSAGING_STALL_ALERT_MS + 1000
            )
            .unwrap(),
            1
        );
        let status = s.heartbeat_control(100, e, H::Status).unwrap();
        assert_eq!(
            status["producer"]["lane_health"]["messaging"]["alert"]["reason"],
            "input_taken_without_offer"
        );
        // The offer resolves it.
        due(&s, e);
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let selected = selection(&s, e, &target);
        assert!(
            s.heartbeat_finish_observation(
                &c,
                Some(Ok((selected.clone(), page(&selected, vec![])))),
                true
            )
            .unwrap()
            .is_some()
        );
        assert_eq!(
            s.heartbeat_lane_alerts_prepare(
                &settings,
                100,
                e,
                Some(&target),
                Utc::now().timestamp_millis()
            )
            .unwrap(),
            1
        );
        assert_eq!(outbox(&s).last().unwrap()["processing_state"], "resolved");
    }

    fn health(s: &Store, e: SessionKey) -> Value {
        s.heartbeat_control(100, e, H::Status).unwrap()["producer"]["lane_health"]["messaging"]
            .clone()
    }

    #[test]
    fn lane_health_shows_offers_and_contracts_and_a_stalled_lane_recovers_with_back_off() {
        let (_f, s, e, source) = setup();
        let settings = alert_settings();
        let now = Utc::now().timestamp_millis();
        // The finite observation contract renews itself well before expiry.
        s.heartbeat_lane_recover(100, e, Some(&source), now)
            .unwrap();
        let status = s.heartbeat_control(100, e, H::Status).unwrap();
        assert_eq!(
            status["producer"]["observation_window_renewal"]["automatic"],
            true
        );
        let h = health(&s, e);
        assert_eq!(h["invariant"], "ok", "{h}");
        assert!(h["observation_expires_at_unix_ms"].as_i64().unwrap() > now + 6 * 86_400_000);
        assert!(h["last_offer_at_unix_ms"].is_null());
        // An offer is visible as the lane's last offer.
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let selected = selection(&s, e, &source);
        s.heartbeat_finish_check(
            &c,
            Some(Ok((selected.clone(), page(&selected, vec![item(1)])))),
        )
        .unwrap()
        .unwrap();
        let h = health(&s, e);
        assert!(h["last_offer_at_unix_ms"].as_i64().unwrap() >= now);
        assert!(h["last_check_at_unix_ms"].as_i64().unwrap() >= now);

        // The checks stop: a healthy-looking status must not hide it.
        let later = now + LANE_CHECK_STALE_MS + 31_000;
        let at = |s: &Store, t: i64| {
            s.heartbeat_lane_recover(100, e, Some(&source), t).unwrap();
            let conn = s.conn.lock().unwrap();
            let (session, _) = crate::store::presentation::entry_on(&conn, 100, e).unwrap();
            load(&conn, 100, session).unwrap().unwrap()
        };
        // Settle the offered batch so only the stall remains.
        {
            let conn = s.conn.lock().unwrap();
            let (session, _) = crate::store::presentation::entry_on(&conn, 100, e).unwrap();
            let mut p = load(&conn, 100, session).unwrap().unwrap();
            for r in &mut p.native_returns {
                r.phase = "accepted_terminal_unreviewed".into();
            }
            p.next_check_ms = i64::MAX;
            save(&conn, &p).unwrap();
        }
        assert_eq!(
            s.heartbeat_lane_alerts_prepare(&settings, 100, e, Some(&source), later)
                .unwrap(),
            1,
            "checks_stalled opens an incident"
        );
        let first = at(&s, later);
        assert_eq!(first.lane_recovery["messaging"]["reason"], "checks_stalled");
        assert_eq!(
            first.lane_recovery["messaging"]["attempts"], 0,
            "Bound first"
        );
        let attempt = later + LANE_CHECK_STALE_MS;
        let p = at(&s, attempt);
        assert_eq!(p.lane_recovery["messaging"]["attempts"], 1);
        assert_eq!(p.lane_recovery["messaging"]["result"], "check_made_due");
        assert_eq!(p.next_check_ms, 0, "Recovery makes the next check due now");
        // Back-off: no second attempt before the first delay elapses.
        assert_eq!(
            at(&s, attempt + 1000).lane_recovery["messaging"]["attempts"],
            1
        );
        let p = at(&s, attempt + RECOVERY_BACKOFF_MS);
        assert_eq!(p.lane_recovery["messaging"]["attempts"], 2);
        assert_eq!(
            p.lane_recovery["messaging"]["next_attempt_at_unix_ms"],
            attempt + RECOVERY_BACKOFF_MS + 2 * RECOVERY_BACKOFF_MS
        );
        // A real check restores the invariant; recovery state and the incident clear.
        let c = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let selected = selection(&s, e, &source);
        s.heartbeat_finish_check(&c, Some(Ok((selected.clone(), page(&selected, vec![])))))
            .unwrap();
        let now = Utc::now().timestamp_millis();
        assert!(at(&s, now).lane_recovery.is_empty());
        assert_eq!(
            s.heartbeat_lane_alerts_prepare(&settings, 100, e, Some(&source), now)
                .unwrap(),
            1
        );
        assert_eq!(outbox(&s).last().unwrap()["processing_state"], "resolved");
        assert_eq!(health(&s, e)["invariant"], "ok");
    }

    fn review(p: &mut Parent, seconds: u32) {
        p.review = Some(super::super::review::Review {
            contract: super::super::review::HeartbeatReviewContract {
                purpose: HeartbeatPurpose {
                    input_ref: 1.into(),
                    channel: "conversation".into(),
                },
                reports: p.contract.reports.clone(),
                interval_seconds: seconds,
                max_checks: None,
                expires_at_unix_ms: None,
                production: true,
            },
            purpose_revision: "fixture".into(),
            checks: 1,
            next_check_ms: 0,
            tasks: vec![],
        });
    }
    /// Why `lane` reads as broken at the start of `x`, with this change alone.
    fn reason_with(x: &Stall, lane: &str, change: impl FnOnce(&mut Parent)) -> Value {
        let mut p = x.parent();
        // The one of the fixture ends within the hour, which is told first.
        p.contract.expires_at_unix_ms = x.start + 7 * 86_400_000;
        change(&mut p);
        let conn = x.s.conn.lock().unwrap();
        let control = control_on(&conn, 100, p.session).unwrap().unwrap();
        let stood = |_, _| Some(0);
        lane_health_on(&conn, &p, &control, None, &stood, x.start, false).unwrap()[lane]["reason"]
            .clone()
    }

    /// Production 2026-12-30: a review that is checked every 15 minutes read as
    /// broken for five of them, and its check was made due before its time.
    #[test]
    fn a_lane_is_stalled_ten_minutes_past_the_pace_of_its_checks() {
        let mut x = Stall::new(true);
        let now = x.start;
        let reports = lane_name(HeartbeatLane::Reports);
        let reason = |x: &Stall, lane: &str, minutes: i64| {
            reason_with(x, lane, |p| {
                p.lane_checks.insert(lane.into(), now - minutes * 60_000);
            })
        };
        // Two lanes in turn, one each 30 seconds.
        for lane in ["messaging", "reports"] {
            assert_eq!(reason(&x, lane, 9), Value::Null, "{lane}");
            assert_eq!(reason(&x, lane, 12), "checks_stalled", "{lane}");
        }
        x.edit(|p| review(p, 900));
        for minutes in [12, 24] {
            assert_eq!(reason(&x, "reports", minutes), Value::Null, "{minutes}");
        }
        assert_eq!(reason(&x, "reports", 26), "checks_stalled");
        assert_eq!(reason(&x, "messaging", 12), "checks_stalled");

        // The recovery leaves the healthy one alone and wakes the stalled one.
        let recover = |x: &mut Stall, minutes: i64| {
            x.edit(|p| {
                p.next_check_ms = i64::MAX;
                p.lane_checks.insert("messaging".into(), now + 600_000);
                let at = now - minutes * 60_000;
                p.lane_checks.insert(reports.clone(), at);
            });
            for at in [now, now + LANE_CHECK_STALE_MS] {
                x.s.heartbeat_lane_recover(100, x.e, None, at).unwrap();
            }
            x.parent()
        };
        let p = recover(&mut x, 2);
        assert_eq!(p.next_check_ms, i64::MAX);
        assert!(!p.lane_recovery.contains_key(&reports));
        let p = recover(&mut x, 26);
        assert_eq!(p.next_check_ms, 0);
        assert_eq!(p.lane_recovery[&reports]["result"], "check_made_due");
        x.s.heartbeat_lane_alerts_prepare(&x.settings, 100, x.e, None, now)
            .unwrap();
        let summary = outbox(&x.s).last().unwrap()["summary"].clone();
        assert!(
            summary.as_str().unwrap().contains("more than 26 minutes"),
            "{summary}"
        );

        // The interval of the producer counts once for each lane that takes turns.
        x.edit(|p| {
            p.review = None;
            p.contract.interval_seconds = 900;
        });
        for lane in ["messaging", "reports"] {
            assert_eq!(reason(&x, lane, 39), Value::Null, "{lane}");
            assert_eq!(reason(&x, lane, 40), "checks_stalled", "{lane}");
        }
    }

    /// The Gateway's ticks where every batch goes through, one check each so
    /// many seconds, and no contract near its end.
    fn sources(reports: bool, seconds: u32) -> Stall {
        let mut x = Stall::new(reports);
        x.repaired = 0;
        let expiry = x.start + 7 * 86_400_000;
        x.edit(|p| {
            p.contract.interval_seconds = seconds;
            p.contract.expires_at_unix_ms = expiry;
        });
        x
    }
    /// The state as a version that keeps no record of each source saves it.
    fn forget_sources(x: &mut Stall) {
        let changed =
            x.s.conn
                .lock()
                .unwrap()
                .execute(
                    "UPDATE bot_state SET value=json_remove(value,'$.lane_sources')
                     WHERE key LIKE 'heartbeat_producer:%'",
                    [],
                )
                .unwrap();
        assert_eq!(changed, 1);
        restart(x);
    }
    /// Runs until a check of `lane` goes well: its incident is open until then,
    /// and ends at the next tick.
    fn ends_on_its_own_success(x: &mut Stall, lane: HeartbeatLane) {
        let name = lane_name(lane);
        let open = x.told(&name);
        assert_eq!(open.len(), 1);
        for _ in 0..60 {
            x.run(1);
            assert_eq!(x.told(&name), open, "minute {}", x.minute);
            let check = x.parent().last_check.unwrap();
            if check.activation.lane == lane && check.outcome == "succeeded" {
                x.run(1);
                assert_eq!(x.told(&name), [open[0], (x.minute, 2)]);
                assert!(!x.parent().lane_recovery.contains_key(&name));
                return;
            }
        }
        panic!("{name} was not checked");
    }

    /// Checks of a lane 30 minutes apart, and between them those of another.
    #[test]
    fn a_healthy_lane_neither_hides_nor_ends_the_failure_of_another() {
        let mut x = sources(true, 900);
        x.run(1);
        x.inbox_down = true;
        // Failed at 31, half an hour after the one that went well.
        x.run(44);
        restart(&mut x);
        x.run(16);
        assert_eq!(x.minute, 61);
        assert!(
            x.told("messaging").is_empty(),
            "one failed check says nothing"
        );
        x.run(1);
        assert_eq!(x.told("messaging"), [(62, 1)], "the second, an hour after");
        assert_eq!(
            x.parent().lane_recovery["messaging"]["reason"],
            "source_failing"
        );
        restart(&mut x);
        x.run(60);
        assert_eq!(x.told("messaging"), [(62, 1)]);
        assert!(x.parent().last_success_at_unix_ms.unwrap() > x.start + 62 * 60_000);
        assert_ne!(x.parent().lane_recovery["messaging"]["attempts"], 0);
        x.inbox_down = false;
        ends_on_its_own_success(&mut x, HeartbeatLane::Messaging);
        assert!(x.told("reports").is_empty());

        // The same the other way round, and with checks close together.
        let mut x = sources(true, 30);
        x.run(2);
        let report = x._files.1.path().to_path_buf();
        let content = std::fs::read(&report).unwrap();
        std::fs::remove_file(&report).unwrap();
        x.run(12);
        assert!(x.told("reports").is_empty());
        x.run(1);
        assert_eq!(x.told("reports"), [(15, 1)], "limit of 11 minutes");
        x.run(20);
        std::fs::write(&report, content).unwrap();
        ends_on_its_own_success(&mut x, HeartbeatLane::Reports);
        assert!(x.told("messaging").is_empty());
    }

    #[test]
    fn a_source_that_never_answered_fails_since_its_first_check() {
        let mut x = sources(false, 30);
        x.inbox_down = true;
        // The first at minute 1; the limit is ten and a half.
        x.run(6);
        restart(&mut x);
        x.run(6);
        assert!(x.told("messaging").is_empty());
        x.run(1);
        assert_eq!(x.told("messaging"), [(13, 1)]);
        x.run(10);
        x.inbox_down = false;
        ends_on_its_own_success(&mut x, HeartbeatLane::Messaging);
    }

    /// The first checks after an update from a version without the records.
    #[test]
    fn a_state_without_the_records_of_its_sources_neither_opens_nor_ends_an_incident() {
        let mut x = sources(true, 30);
        x.run(1);
        x.inbox_down = true;
        x.run(9);
        // Not told yet: it counts from the first check that fails now (11).
        forget_sources(&mut x);
        x.run(12);
        assert!(x.told("messaging").is_empty());
        x.run(2);
        assert_eq!(x.told("messaging"), [(24, 1)]);
        // Told: neither the missing record nor one more failure ends it.
        forget_sources(&mut x);
        x.run(8);
        assert_eq!(x.told("messaging"), [(24, 1)]);
        x.inbox_down = false;
        ends_on_its_own_success(&mut x, HeartbeatLane::Messaging);
    }

    /// Mail is taken apart from the checks, and offered by one of its lane.
    #[test]
    fn mail_waits_for_the_turn_of_its_lane_before_it_is_an_incident() {
        let mut x = Stall::new(true);
        let now = x.start;
        let selected = selection(&x.s, x.e, &x.source);
        x.s.matrix_inbox_retain(&selected, page(&selected, vec![item(1)]))
            .unwrap();
        let mut reason = |seconds: u32, minutes: i64| {
            x.edit(|p| {
                p.contract.interval_seconds = seconds;
                p.lane_checks.insert("messaging".into(), now);
            });
            let taken = chrono::DateTime::from_timestamp_millis(now - minutes * 60_000).unwrap();
            x.s.conn
                .lock()
                .unwrap()
                .execute(
                    "UPDATE interaction_matrix_inbox SET created_at=?1",
                    [taken.to_rfc3339()],
                )
                .unwrap();
            reason_with(&x, "messaging", |_| {})
        };
        assert_eq!(reason(30, 29), Value::Null);
        assert_eq!(reason(30, 31), "input_taken_without_offer");
        assert_eq!(reason(1800, 61), Value::Null);
        assert_eq!(reason(1800, 71), "input_taken_without_offer");
    }

    #[test]
    fn a_moved_inbox_is_rebound_automatically_only_after_its_bound() {
        let (_f, s, e, source) = setup();
        let target = moved(&source);
        let now = Utc::now().timestamp_millis();
        s.heartbeat_lane_recover(100, e, Some(&target), now)
            .unwrap();
        let read = |s: &Store| s.heartbeat_control(100, e, H::Status).unwrap()["producer"].clone();
        assert_eq!(
            read(&s)["contract"]["matrix_inbox"],
            serde_json::to_value(&source).unwrap(),
            "The owner gets the bound to rebind with exclusions first"
        );
        s.heartbeat_lane_recover(100, e, Some(&target), now + MESSAGING_STALL_ALERT_MS + 1)
            .unwrap();
        let producer = read(&s);
        assert_eq!(
            producer["contract"]["matrix_inbox"],
            serde_json::to_value(&target).unwrap()
        );
        assert_eq!(producer["inbox_rebind"]["automatic"], true);
        assert_eq!(producer["inbox_rebind"]["after"], 0);
        // A paused heartbeat is never repaired automatically.
        let (_f, s, e, source) = setup();
        s.heartbeat_control(100, e, H::Pause).unwrap();
        for t in [now, now + MESSAGING_STALL_ALERT_MS + 1] {
            s.heartbeat_lane_recover(100, e, Some(&moved(&source)), t)
                .unwrap();
        }
        assert_eq!(
            read(&s)["contract"]["matrix_inbox"],
            serde_json::to_value(&source).unwrap()
        );
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/heartbeat_cut_lane.rs"]
mod heartbeat_cut_lane_tests;
#[cfg(test)]
#[path = "../../../tests/unit/heartbeat_fence_and_retry.rs"]
mod heartbeat_fence_and_retry_tests;
