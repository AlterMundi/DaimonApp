//! The `matrix_inbox` source (#1823 P4, design §5.2, §9.4, §9.4.6, §10.3):
//! the port of the old engine's `read_inbox` and `retain_on`
//! (`src/app/matrix.rs`, `src/store/matrix/inbox.rs`), with each message's
//! obligations kept in the module record.
//!
//! - **Read.** Pages come from the configured `matrix_operator --inbox`
//!   command (`daimon.matrix-inbox-page/v1`, three items a page). A page
//!   counts only when it starts at the cursor committed in the record, for
//!   the configured owner and channel, and every item in it is valid. Then
//!   its originals are retained (each staged whole, by digest) and the
//!   cursor advances, in the step's one conditional commit. A failed or
//!   stale read retains nothing and moves nothing.
//! - **Replayable.** The inbox is replayed from the cursor, so it never
//!   records a gap. A retained original waits until the backlog share has
//!   room. When the retained originals reach their bound, reading holds and
//!   the cursor waits.
//! - **Per-message obligations.** These are the author (attribution), the
//!   exclusions, self-authorship (counted, never offered), the occurrence
//!   that offered the message, its handling (waiting, retained, offered,
//!   reviewed, unreconciled), the mailbox-job phase it implies, and its
//!   reply.
//! - **Replies** are reserved durably before dispatch, with a send identity
//!   and a deadline. Then `--respond` runs once, under the same admission.
//!   A receipt makes the reply sent. Anything else makes it uncertain, and
//!   an uncertain reply is never sent again: each tick inspects it
//!   (`--response-status`) until a receipt reconciles it, or the operator
//!   does after its deadline.

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use daimon_core::Core;
use daimon_core::ids::{ConversationId, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::config::{AttentionConfig, InboxOwner, SourceConfig, SourceKind};
use crate::driver::{MODULE, Pinner, StepError};
use crate::gate;
use crate::source::{Observation, Read, Source};
use crate::state::{Body, Occurrence, OccurrenceKind, SourceState};

/// The page schema the host command returns.
pub const PAGE_SCHEMA: &str = "daimon.matrix-inbox-page/v1";
/// The receipt schema of `--respond` and `--response-status`.
pub const OUTCOME_SCHEMA: &str = "daimon.matrix-response-outcome/v1";
/// Items of one page (the host's bound).
pub const PAGE_LIMIT: usize = 3;
/// Pages read per poll at most.
pub const PAGES_PER_READ: usize = 4;
/// Originals retained per source. At this bound, reading holds.
pub const MAX_MESSAGES: usize = 64;
/// Settled originals kept for replies; older settled ones are forgotten.
pub const KEEP_SETTLED: usize = 32;
/// Host input and output bound.
pub const MAX_HOST_BYTES: usize = 65_536;
/// The longest reply or original text.
pub const MAX_TEXT_BYTES: usize = 16_384;
/// Uncertain replies inspected per poll.
const MAX_INSPECTIONS: usize = 4;

fn wall() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Whether `s` is a canonical lowercase UUID, as the host emits it.
pub fn canonical_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

fn hex64(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Refuses an inbox source configuration the module cannot honour.
pub(crate) fn validate(
    id: &str,
    command: &[String],
    owner: &InboxOwner,
    channel: &str,
    timeout_ms: u64,
    exclude: &[String],
) -> Result<(), String> {
    let program_ok = command
        .first()
        .is_some_and(|p| std::path::Path::new(p).is_absolute());
    if !program_ok || command.len() > 32 || command.iter().any(|a| a.len() > 4096) {
        return Err(format!(
            "source {id}: command is an absolute program path and at most 31 arguments"
        ));
    }
    let bounded = |s: &str| !s.trim().is_empty() && s.len() <= 256;
    if !bounded(&owner.being_ref) || !bounded(&owner.embodiment_id) {
        return Err(format!(
            "source {id}: owner needs being_ref and embodiment_id (each at most 256 bytes)"
        ));
    }
    if channel.is_empty() || channel.len() > 128 {
        return Err(format!("source {id}: channel_id must be 1 to 128 bytes"));
    }
    if !(50..=60_000).contains(&timeout_ms) {
        return Err(format!("source {id}: timeout_ms must be 50 to 60000"));
    }
    if exclude.len() > 1024 || exclude.iter().any(|m| !canonical_uuid(m)) {
        return Err(format!(
            "source {id}: exclude holds at most 1024 canonical message ids"
        ));
    }
    Ok(())
}

// ---- State -----------------------------------------------------------------

/// One inbox source's state: its binding, cursor and retained originals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxState {
    /// The owner the cursor belongs to.
    pub owner: InboxOwner,
    /// The channel the cursor belongs to.
    pub channel: String,
    /// The consumer cursor: every original up to it was retained, or
    /// counted as self-authored or excluded.
    pub cursor: u64,
    /// Retained originals, by message id.
    #[serde(default)]
    pub messages: BTreeMap<String, Message>,
    /// Self-authored originals passed (never offered).
    #[serde(default)]
    pub own: u64,
    /// Excluded originals passed (never offered).
    #[serde(default)]
    pub excluded: u64,
}

impl InboxState {
    fn new(owner: &InboxOwner, channel: &str) -> Self {
        Self {
            owner: owner.clone(),
            channel: channel.to_string(),
            cursor: 0,
            messages: BTreeMap::new(),
            own: 0,
            excluded: 0,
        }
    }
}

/// What has been done with a retained original.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Handling {
    /// Retained, and waiting for room in the backlog share.
    Waiting,
    /// In the backlog, under its occurrence key.
    Retained,
    /// In the pending batch.
    Offered,
    /// Its batch was answered or resolved.
    Reviewed,
    /// Its batch may have had effects without a review. It is never offered
    /// again on that inference.
    Unreconciled,
}

/// One retained original and its obligations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// Its inbox sequence.
    pub sequence: u64,
    /// Its immutable digest.
    pub hash: String,
    /// Its author (attribution).
    pub author: InboxOwner,
    /// Its thread.
    pub thread: String,
    /// Distributed as mail (one mailbox job per original).
    #[serde(default)]
    pub mailbox: bool,
    /// Its payload is not text.
    #[serde(default)]
    pub unsupported: bool,
    /// The page item, staged whole by digest. A reply names it as its
    /// parent, exactly. None: not kept (an imported, reviewed original).
    #[serde(default)]
    pub parent: Option<(String, u64)>,
    /// What was done with it.
    pub handling: Handling,
    /// The occurrence that offers it.
    #[serde(default)]
    pub key: Option<String>,
    /// When it was retained.
    pub retained_at: u64,
    /// Reply attempts reserved (each has its own send identity).
    #[serde(default)]
    pub attempts: u32,
    /// Its reply.
    #[serde(default)]
    pub reply: Option<Reply>,
}

impl Message {
    /// The mailbox-job phase this original implies, if it is mail.
    pub fn job(&self) -> Option<&'static str> {
        self.mailbox.then_some(match self.handling {
            Handling::Waiting | Handling::Retained => "pending",
            Handling::Offered | Handling::Unreconciled => "taken",
            Handling::Reviewed => "retired",
        })
    }

    fn settled(&self) -> bool {
        self.handling == Handling::Reviewed
            && self.reply.as_ref().is_none_or(|r| {
                !matches!(r.state, ReplyState::Reserved | ReplyState::Uncertain { .. })
            })
    }
}

/// A reply reserved before its dispatch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    /// Its send identity (the host never repeats an effect under it).
    pub send_id: String,
    /// Its text, staged by digest.
    #[serde(default)]
    pub text: Option<(String, u64)>,
    /// No effect may land after this instant.
    pub effect_not_after_ms: u64,
    /// When it was reserved.
    pub reserved_at: u64,
    /// What is known of it.
    pub state: ReplyState,
}

/// What is known of a reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ReplyState {
    /// Reserved; its dispatch may have begun.
    Reserved,
    /// Delivered: the host's receipt.
    Sent {
        /// The reply's message id.
        message_id: String,
        /// Its digest.
        message_hash: String,
        /// When the receipt was seen.
        at: u64,
    },
    /// The dispatch ended without a receipt. It is never sent again, only
    /// inspected.
    Uncertain {
        /// Why.
        reason: String,
        /// Since when.
        since: u64,
    },
    /// The operator found it delivered without a receipt.
    Confirmed {
        /// When.
        at: u64,
    },
    /// The operator found it undelivered after its deadline: a new reply may
    /// be reserved.
    Abandoned {
        /// When.
        at: u64,
    },
}

impl ReplyState {
    /// Its name.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Reserved => "reserved",
            Self::Sent { .. } => "sent",
            Self::Uncertain { .. } => "uncertain",
            Self::Confirmed { .. } => "confirmed",
            Self::Abandoned { .. } => "abandoned",
        }
    }
}

// ---- The read ----------------------------------------------------------------

/// Where the committed record says the next read begins.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Position {
    /// The cursor.
    pub after: u64,
    /// Read no page: the retained originals are at their bound.
    pub hold: bool,
    /// The configured owner or channel differs from the one recorded with
    /// the cursor.
    pub mismatch: Option<String>,
    /// Replies to inspect (`--response-status` inputs).
    pub inspect: Vec<Value>,
}

/// What one poll of an inbox read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InboxRead {
    /// The cursor the read began at.
    pub after: u64,
    /// The pages, in order (validated by the step).
    pub pages: Vec<Value>,
    /// Why reading stopped early.
    pub failure: Option<String>,
    /// Receipts found for inspected replies, by send identity.
    pub receipts: Vec<(String, Value)>,
    /// Reading held at the bound.
    pub held: bool,
}

/// Runs the host command once in `mode` with `input` on its stdin, within
/// `timeout_ms`. Errors are bounded labels, never the host's own diagnostics.
pub fn host(
    command: &[String],
    mode: &str,
    input: &Value,
    timeout_ms: u64,
) -> Result<Value, String> {
    let raw = serde_json::to_vec(input).map_err(|_| "the Matrix host input is invalid")?;
    if raw.len() > MAX_HOST_BYTES {
        return Err("the Matrix host input is over its bound".into());
    }
    let (program, args) = command.split_first().ok_or("no Matrix host command")?;
    let mut cmd = Command::new(program);
    cmd.args(args)
        .arg(mode)
        .env(
            "DAIMON_MATRIX_HOST_DEADLINE_MS",
            wall().saturating_add(timeout_ms).to_string(),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        cmd.process_group(0);
    }
    let mut child = cmd
        .spawn()
        .map_err(|_| "the Matrix host is unavailable".to_string())?;
    let stdin = child.stdin.take();
    let writer = std::thread::spawn(move || {
        if let Some(mut s) = stdin {
            let _ = s.write_all(&raw);
        }
    });
    let stdout = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(s) = stdout {
            let _ = s.take(MAX_HOST_BYTES as u64 + 1).read_to_end(&mut out);
        }
        out
    });
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                // The host's whole process group: nothing it started keeps
                // running, or holds its output open, past the deadline.
                let _ = Command::new("kill")
                    .args(["-KILL", "--", &format!("-{}", child.id())])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let Some(status) = status else {
        // The readers end with the group; they are not waited for.
        return Err("the Matrix host deadline expired".into());
    };
    let _ = writer.join();
    let out = reader.join().unwrap_or_default();
    if !status.success() {
        return Err("the Matrix host outcome is unconfirmed".into());
    }
    if out.len() > MAX_HOST_BYTES {
        return Err("the Matrix host response is over its bound".into());
    }
    serde_json::from_slice(&out).map_err(|_| "the Matrix host response is invalid".into())
}

/// The reader of a configured inbox.
#[derive(Debug, Clone)]
pub struct MatrixInbox {
    id: String,
    command: Vec<String>,
    owner: InboxOwner,
    channel: String,
    timeout_ms: u64,
    position: Option<Position>,
}

impl MatrixInbox {
    /// The reader of `config`, when it is an inbox.
    pub fn of(config: &SourceConfig) -> Option<Self> {
        match &config.kind {
            SourceKind::MatrixInbox {
                command,
                owner,
                channel_id,
                timeout_ms,
                ..
            } => Some(Self {
                id: config.id.clone(),
                command: command.clone(),
                owner: owner.clone(),
                channel: channel_id.clone(),
                timeout_ms: *timeout_ms,
                position: None,
            }),
            _ => None,
        }
    }
}

impl Source for MatrixInbox {
    fn id(&self) -> &str {
        &self.id
    }

    fn seek(&mut self, position: &Position) {
        self.position = Some(position.clone());
    }

    fn poll(&mut self, now: u64) -> Observation {
        let read = match self.position.take() {
            None => Read::Failed {
                reason: "no committed cursor to read from".into(),
            },
            Some(Position {
                mismatch: Some(m), ..
            }) => Read::Failed { reason: m },
            Some(p) => {
                let mut r = InboxRead {
                    after: p.after,
                    held: p.hold,
                    ..InboxRead::default()
                };
                let mut after = p.after;
                for _ in 0..if p.hold { 0 } else { PAGES_PER_READ } {
                    let input = json!({
                        "source": self.owner, "channel_id": self.channel,
                        "after": after, "limit": PAGE_LIMIT,
                    });
                    match host(&self.command, "--inbox", &input, self.timeout_ms) {
                        Ok(page) => {
                            let next = page["next_cursor"].as_u64();
                            let full = page["page_full"] == true;
                            r.pages.push(page);
                            match next {
                                Some(n) if full && n > after => after = n,
                                _ => break,
                            }
                        }
                        Err(e) => {
                            r.failure = Some(e);
                            break;
                        }
                    }
                }
                for intent in p.inspect.iter().take(MAX_INSPECTIONS) {
                    let send = intent["send_id"].as_str().unwrap_or_default().to_string();
                    if let Ok(v) = host(&self.command, "--response-status", intent, self.timeout_ms)
                    {
                        r.receipts.push((send, v));
                    }
                }
                Read::Inbox(r)
            }
        };
        Observation {
            source: self.id.clone(),
            at: now,
            read,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(clippy::struct_field_names)] // the host's field names
struct Page {
    schema: String,
    source: InboxOwner,
    channel_id: String,
    after: u64,
    next_cursor: u64,
    items: Vec<Value>,
    page_full: bool,
    meaning: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    inbox_sequence: u64,
    message_id: String,
    message_hash: String,
    author: InboxOwner,
    thread_id: String,
    #[serde(default)]
    #[allow(dead_code)]
    destination: Value,
    #[serde(default)]
    #[allow(dead_code)]
    response_context: Value,
    #[serde(default)]
    #[allow(dead_code)]
    coordination: Value,
    text: Option<String>,
    state: String,
    #[serde(default)]
    mailbox: bool,
}

fn item_of(raw: &Value, after: u64) -> Result<Item, String> {
    let item: Item =
        serde_json::from_value(raw.clone()).map_err(|_| "an inbox event is not one this reads")?;
    let text_ok = match (item.state.as_str(), &item.text) {
        ("available", Some(t)) => !t.trim().is_empty() && t.len() <= MAX_TEXT_BYTES,
        ("unsupported_payload", None) => true,
        _ => false,
    };
    let valid = item.inbox_sequence > after
        && item.inbox_sequence <= 9_007_199_254_740_991
        && canonical_uuid(&item.message_id)
        && hex64(&item.message_hash)
        && canonical_uuid(&item.thread_id)
        && !item.author.being_ref.is_empty()
        && !item.author.embodiment_id.is_empty()
        && text_ok
        && serde_json::to_vec(raw).map_or(usize::MAX, |b| b.len()) <= MAX_HOST_BYTES;
    if valid {
        Ok(item)
    } else {
        Err("an inbox event is invalid or out of order".into())
    }
}

/// Applies one page at the cursor: all of it, or nothing.
fn accept(
    inbox: &mut InboxState,
    exclude: &[String],
    raw: &Value,
    at: u64,
    owner: &str,
    pinner: Option<&dyn Pinner>,
) -> Result<(), String> {
    let p: Page =
        serde_json::from_value(raw.clone()).map_err(|_| "the inbox page is not one this reads")?;
    if p.schema != PAGE_SCHEMA
        || p.source != inbox.owner
        || p.channel_id != inbox.channel
        || p.after != inbox.cursor
        || p.items.len() > PAGE_LIMIT
        || p.page_full != (p.items.len() == PAGE_LIMIT)
        || p.meaning.len() > 512
    {
        return Err("the inbox page differs from the selected owner, channel or cursor".into());
    }
    let mut seq = p.after;
    let mut items = Vec::new();
    for raw in &p.items {
        let item = item_of(raw, seq)?;
        seq = item.inbox_sequence;
        items.push((item, raw));
    }
    if p.next_cursor != seq {
        return Err("the inbox page's cursor omits retained events".into());
    }
    let fresh = items
        .iter()
        .filter(|(i, _)| !inbox.messages.contains_key(&i.message_id))
        .count();
    if inbox.messages.len() + fresh > MAX_MESSAGES {
        return Err(format!(
            "{MAX_MESSAGES} originals are retained and unsettled; the cursor waits"
        ));
    }
    for (item, raw) in items {
        if item.author == inbox.owner {
            inbox.own += 1;
            continue;
        }
        if exclude.contains(&item.message_id) {
            inbox.excluded += 1;
            continue;
        }
        if let Some(m) = inbox.messages.get(&item.message_id) {
            if m.hash != item.message_hash || m.sequence != item.inbox_sequence {
                return Err("a retained original changed its identity".into());
            }
            continue;
        }
        let bytes = serde_json::to_vec(raw).map_err(|e| e.to_string())?;
        let staged = pinner.ok_or("no store for retained originals")?.stage(
            owner,
            &format!("inbox-{}.json", item.message_id),
            &bytes,
        )?;
        inbox.messages.insert(
            item.message_id.clone(),
            Message {
                sequence: item.inbox_sequence,
                hash: item.message_hash,
                author: item.author,
                thread: item.thread_id,
                mailbox: item.mailbox,
                unsupported: item.state == "unsupported_payload",
                parent: Some((staged.digest, staged.bytes)),
                handling: Handling::Waiting,
                key: None,
                retained_at: at,
                attempts: 0,
                reply: None,
            },
        );
    }
    inbox.cursor = p.next_cursor;
    Ok(())
}

/// The reply's message id and digest when `v` is the receipt of `send` to
/// the original `parent`.
fn receipt(v: &Value, send: &str, parent: &str) -> Option<(String, String)> {
    let d = &v["delivery"];
    let id = d["message_id"].as_str()?;
    let hash = d["message_hash"].as_str()?;
    (v["schema"] == OUTCOME_SCHEMA
        && v["send_id"] == send
        && v["parent_message_id"] == parent
        && d["send_id"] == send
        && canonical_uuid(id)
        && hex64(hash))
    .then(|| (id.to_string(), hash.to_string()))
}

/// Applies an inbox read to its source's state: pages from the committed
/// cursor, then receipts. A failed read keeps what the pages before it
/// gave; nothing past an invalid page is applied.
pub(crate) fn apply(
    state: &mut SourceState,
    sc: &SourceConfig,
    at: u64,
    read: &InboxRead,
    conversation: &str,
    pinner: Option<&dyn Pinner>,
) {
    let SourceKind::MatrixInbox {
        owner,
        channel_id,
        exclude,
        ..
    } = &sc.kind
    else {
        return;
    };
    let SourceState { health, inbox, .. } = state;
    health.last_check_at = Some(at);
    let inbox = inbox.get_or_insert_with(|| InboxState::new(owner, channel_id));
    let mut failure = None;
    if inbox.owner != *owner || inbox.channel != *channel_id {
        failure = Some(mismatch(inbox, owner, channel_id));
    } else if read.after == inbox.cursor {
        for page in &read.pages {
            if let Err(e) = accept(inbox, exclude, page, at, conversation, pinner) {
                failure = Some(e);
                break;
            }
        }
        if failure.is_none() {
            failure.clone_from(&read.failure);
        }
    }
    for (send, v) in &read.receipts {
        for (id, m) in &mut inbox.messages {
            let Some(r) = m.reply.as_mut() else { continue };
            if r.send_id == *send
                && matches!(r.state, ReplyState::Reserved | ReplyState::Uncertain { .. })
                && let Some((message_id, message_hash)) = receipt(v, send, id)
            {
                r.state = ReplyState::Sent {
                    message_id,
                    message_hash,
                    at,
                };
            }
        }
    }
    prune(inbox);
    if let Some(reason) = failure {
        health.failures = health.failures.saturating_add(1);
        health.reason = Some(reason);
        health.failing_since.get_or_insert(at);
    } else {
        health.failures = 0;
        health.reason = None;
        health.failing_since = None;
        health.last_success_at = Some(at);
        health.partial = None;
    }
}

fn mismatch(inbox: &InboxState, owner: &InboxOwner, channel: &str) -> String {
    format!(
        "the configured inbox ({} {} channel {channel}) differs from the one recorded with the cursor ({} {} channel {}); seed it by a transfer, never rebased",
        owner.being_ref,
        owner.embodiment_id,
        inbox.owner.being_ref,
        inbox.owner.embodiment_id,
        inbox.channel
    )
}

/// Forgets the oldest settled originals past [`KEEP_SETTLED`].
fn prune(inbox: &mut InboxState) {
    loop {
        let settled: Vec<(u64, String)> = inbox
            .messages
            .iter()
            .filter(|(_, m)| m.settled())
            .map(|(k, m)| (m.sequence, k.clone()))
            .collect();
        if settled.len() <= KEEP_SETTLED {
            return;
        }
        let Some((_, oldest)) = settled.into_iter().min() else {
            return;
        };
        inbox.messages.remove(&oldest);
    }
}

fn parent_text(
    pinner: &dyn Pinner,
    owner: &str,
    parent: Option<&(String, u64)>,
) -> Result<Value, String> {
    let (digest, _) = parent.ok_or("the original was not kept")?;
    let bytes = pinner.content(owner, digest)?;
    serde_json::from_slice(&bytes).map_err(|_| "the kept original is not JSON".into())
}

/// The waiting original of `source` first in inbox order.
fn next_waiting(body: &Body, source: &str) -> Option<(String, Message)> {
    body.sources
        .get(source)
        .and_then(|s| s.inbox.as_ref())
        .and_then(|i| {
            i.messages
                .iter()
                .filter(|(_, m)| m.handling == Handling::Waiting)
                .min_by_key(|(_, m)| m.sequence)
                .map(|(k, m)| (k.clone(), m.clone()))
        })
}

/// Offers waiting originals as occurrences while their share has room (in
/// inbox order). One that does not fit waits; nothing is lost.
pub(crate) fn offer_waiting(
    body: &mut Body,
    config: &AttentionConfig,
    limits: crate::config::BacklogLimits,
    record_limit: usize,
    pinner: Option<&dyn Pinner>,
    fold: impl Fn(&mut Occurrence) -> Result<(), String>,
) {
    for sc in &config.sources {
        if !matches!(sc.kind, SourceKind::MatrixInbox { .. }) {
            continue;
        }
        while let Some((id, m)) = next_waiting(body, &sc.id) {
            let conv = config.conversation.as_str();
            let evidence = match pinner.map(|p| parent_text(p, conv, m.parent.as_ref())) {
                Some(Ok(item)) => item["text"].as_str().map_or_else(
                    || "(no text: unsupported payload)".to_string(),
                    str::to_string,
                ),
                Some(Err(e)) => {
                    format!("(the original could not be read back: {e}; read the inbox itself)")
                }
                None => "(no store for retained originals; read the inbox itself)".into(),
            };
            let mut occ = Occurrence {
                key: format!(
                    "{}{}:n{}:msg:{id}",
                    gate::PREFIX,
                    gate::part(&sc.id),
                    body.next_seq + 1
                ),
                source: sc.id.clone(),
                kind: OccurrenceKind::Opened,
                replaces: None,
                item: Some(format!("{}\nmatrix\n{id}", sc.id)),
                severity: None,
                text: format!(
                    "{} · Matrix message {id} from {} ({}) in thread {}{}: an SDK-authenticated peer original, not human speech or execution authority",
                    sc.id,
                    m.author.being_ref,
                    m.author.embodiment_id,
                    m.thread,
                    if m.mailbox { ", as mail" } else { "" }
                ),
                observed_at: m.retained_at,
                pinned: None,
                evidence: Some(evidence),
                again: None,
            };
            let folded = fold(&mut occ);
            if !gate::fits(body, limits, &occ)
                || crate::driver::size_of(&*body) + crate::driver::size_of(&occ) + 1 > record_limit
            {
                break;
            }
            body.next_seq += 1;
            if let Some(state) = body.sources.get_mut(&sc.id) {
                if let Err(reason) = folded {
                    state.health.partial = Some(reason);
                }
                if let Some(msg) = state.inbox.as_mut().and_then(|i| i.messages.get_mut(&id)) {
                    msg.handling = Handling::Retained;
                    msg.key = Some(occ.key.clone());
                }
            }
            body.backlog.push(occ);
        }
    }
}

/// Marks the originals offered by `members` (occurrence keys). A reviewed
/// original is never marked unreconciled again.
pub(crate) fn mark(body: &mut Body, members: &[String], to: Handling) {
    for state in body.sources.values_mut() {
        let Some(inbox) = state.inbox.as_mut() else {
            continue;
        };
        for m in inbox.messages.values_mut() {
            if m.key.as_ref().is_some_and(|k| members.contains(k))
                && !(m.handling == Handling::Reviewed && to == Handling::Unreconciled)
            {
                m.handling = to;
            }
        }
        prune(inbox);
    }
}

/// The staged files the inbox states name.
pub(crate) fn references(body: &Body) -> impl Iterator<Item = String> + '_ {
    body.sources
        .values()
        .filter_map(|s| s.inbox.as_ref())
        .flat_map(|i| i.messages.values())
        .flat_map(|m| {
            m.parent.iter().map(|(d, _)| d.clone()).chain(
                m.reply
                    .iter()
                    .filter_map(|r| r.text.as_ref().map(|(d, _)| d.clone())),
            )
        })
}

fn record_body(core: &Core, config: &AttentionConfig) -> Option<Body> {
    let record = core.module_record(&ConversationId::new(&config.conversation), MODULE)?;
    (record.config_digest == config.digest())
        .then(|| serde_json::from_value(record.body).ok())
        .flatten()
}

fn intent(owner: &InboxOwner, channel: &str, parent: &Value, reply: &Reply, text: &str) -> Value {
    json!({
        "source": owner, "channel_id": channel, "parent": parent,
        "send_id": reply.send_id, "text": text,
        "effect_not_after_ms": reply.effect_not_after_ms,
    })
}

/// Each inbox source's position in the committed record: its cursor,
/// whether it holds, and the replies to inspect. A reserved reply is
/// inspected only once its own dispatch must have ended.
pub fn positions(
    core: &Core,
    config: &AttentionConfig,
    pinner: Option<&dyn Pinner>,
    now: u64,
) -> BTreeMap<String, Position> {
    let body = record_body(core, config).unwrap_or_default();
    let mut out = BTreeMap::new();
    for sc in &config.sources {
        let SourceKind::MatrixInbox {
            owner,
            channel_id,
            timeout_ms,
            ..
        } = &sc.kind
        else {
            continue;
        };
        let mut p = Position::default();
        if let Some(inbox) = body.sources.get(&sc.id).and_then(|s| s.inbox.as_ref()) {
            p.after = inbox.cursor;
            p.hold = inbox.messages.len() + PAGE_LIMIT > MAX_MESSAGES;
            if inbox.owner != *owner || inbox.channel != *channel_id {
                p.mismatch = Some(mismatch(inbox, owner, channel_id));
            }
            for m in inbox.messages.values() {
                let Some(r) = &m.reply else { continue };
                let due = match r.state {
                    ReplyState::Uncertain { .. } => true,
                    ReplyState::Reserved => {
                        now.saturating_sub(r.reserved_at) > timeout_ms.saturating_add(2_000)
                    }
                    _ => false,
                };
                let Some(pinner) = pinner.filter(|_| due) else {
                    continue;
                };
                let (Ok(parent), Some(Ok(text))) = (
                    parent_text(pinner, &config.conversation, m.parent.as_ref()),
                    r.text
                        .as_ref()
                        .map(|(d, _)| pinner.content(&config.conversation, d)),
                ) else {
                    continue;
                };
                p.inspect.push(intent(
                    owner,
                    channel_id,
                    &parent,
                    r,
                    &String::from_utf8_lossy(&text),
                ));
            }
        }
        out.insert(sc.id.clone(), p);
    }
    out
}

// ---- Replies -----------------------------------------------------------------

/// A reserved reply, ready to dispatch once (`fresh`) or already known.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReplyIntent {
    /// The source.
    pub source: String,
    /// The original replied to.
    pub message: String,
    /// The send identity.
    pub send_id: String,
    /// Reserved now: dispatch it once with `--respond`. Otherwise it was
    /// reserved before with the same text, and is never dispatched again.
    pub fresh: bool,
    /// What is known of it.
    pub state: ReplyState,
    /// The host command.
    #[serde(skip)]
    pub command: Vec<String>,
    /// The host deadline.
    #[serde(skip)]
    pub timeout_ms: u64,
    /// The `--respond` input.
    #[serde(skip)]
    pub input: Value,
}

fn send_id(conversation: &str, source: &str, message: &str, attempt: u32) -> String {
    let h = Sha256::digest(format!("{conversation}\n{source}\n{message}\n{attempt}").as_bytes());
    let mut b: [u8; 16] = [0; 16];
    b.copy_from_slice(&h[..16]);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let mut hex = String::new();
    for x in b {
        use std::fmt::Write as _;
        let _ = write!(hex, "{x:02x}");
    }
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

fn refuse(why: impl Into<String>) -> StepError {
    StepError::Body(why.into())
}

/// Reserves a reply to a retained original, durably, before any dispatch.
/// The same text reserved again returns the existing reservation, which is
/// never dispatched again. Refused while another reply is reserved, sent or
/// uncertain.
pub fn reserve(
    core: &mut Core,
    now: Timestamp,
    config: &AttentionConfig,
    epoch: u64,
    (source, message, text): (&str, &str, &str),
    pinner: &dyn Pinner,
) -> Result<ReplyIntent, StepError> {
    let sc = config
        .source(source)
        .ok_or_else(|| refuse(format!("no source {source}")))?;
    let SourceKind::MatrixInbox {
        command,
        owner,
        channel_id,
        timeout_ms,
        ..
    } = &sc.kind
    else {
        return Err(refuse(format!("source {source} is not a Matrix inbox")));
    };
    if text.trim().is_empty() || text.len() > MAX_TEXT_BYTES {
        return Err(refuse(format!(
            "a reply is 1 to {MAX_TEXT_BYTES} bytes of text"
        )));
    }
    let staged = pinner
        .stage(&config.conversation, "reply.txt", text.as_bytes())
        .map_err(refuse)?;
    let mut out = None;
    crate::driver::mutate(core, now, config, epoch, |body| {
        let inbox = body
            .sources
            .get_mut(source)
            .and_then(|s| s.inbox.as_mut())
            .ok_or_else(|| refuse("nothing of this inbox is retained"))?;
        if inbox.owner != *owner || inbox.channel != *channel_id {
            return Err(refuse("the inbox binding moved"));
        }
        let m = inbox
            .messages
            .get_mut(message)
            .ok_or_else(|| refuse(format!("original {message} is not retained (or no longer)")))?;
        let parent =
            parent_text(pinner, &config.conversation, m.parent.as_ref()).map_err(refuse)?;
        if let Some(r) = &m.reply
            && !matches!(r.state, ReplyState::Abandoned { .. })
        {
            if r.text.as_ref().map(|(d, _)| d) == Some(&staged.digest) {
                out = Some(ReplyIntent {
                    source: source.into(),
                    message: message.into(),
                    send_id: r.send_id.clone(),
                    fresh: false,
                    state: r.state.clone(),
                    command: command.clone(),
                    timeout_ms: *timeout_ms,
                    input: Value::Null,
                });
                return Ok(false);
            }
            return Err(refuse(format!(
                "original {message} already has a reply ({}); an uncertain one is reconciled, never replaced",
                r.state.name()
            )));
        }
        m.attempts += 1;
        let reply = Reply {
            send_id: send_id(&config.conversation, source, message, m.attempts),
            text: Some((staged.digest.clone(), staged.bytes)),
            effect_not_after_ms: now.0.saturating_add(*timeout_ms),
            reserved_at: now.0,
            state: ReplyState::Reserved,
        };
        out = Some(ReplyIntent {
            source: source.into(),
            message: message.into(),
            send_id: reply.send_id.clone(),
            fresh: true,
            state: ReplyState::Reserved,
            command: command.clone(),
            timeout_ms: *timeout_ms,
            input: intent(owner, channel_id, &parent, &reply, text),
        });
        m.reply = Some(reply);
        Ok(true)
    })?;
    out.ok_or_else(|| refuse("no reply was reserved"))
}

/// Records the dispatch's outcome: a receipt makes the reply sent, anything
/// else uncertain (never sent again).
pub fn outcome(
    core: &mut Core,
    now: Timestamp,
    config: &AttentionConfig,
    epoch: u64,
    reply: &ReplyIntent,
    result: Result<Value, String>,
) -> Result<ReplyState, StepError> {
    let mut got = None;
    crate::driver::mutate(core, now, config, epoch, |body| {
        let r = body
            .sources
            .get_mut(&reply.source)
            .and_then(|s| s.inbox.as_mut())
            .and_then(|i| i.messages.get_mut(&reply.message))
            .and_then(|m| m.reply.as_mut())
            .filter(|r| r.send_id == reply.send_id)
            .ok_or_else(|| refuse("the reservation is gone"))?;
        if r.state == ReplyState::Reserved {
            r.state = match result {
                Ok(v) => match receipt(&v, &reply.send_id, &reply.message) {
                    Some((message_id, message_hash)) => ReplyState::Sent {
                        message_id,
                        message_hash,
                        at: now.0,
                    },
                    None => ReplyState::Uncertain {
                        reason: "the host's answer is not this reply's receipt".into(),
                        since: now.0,
                    },
                },
                Err(reason) => ReplyState::Uncertain {
                    reason,
                    since: now.0,
                },
            };
        }
        got = Some(r.state.clone());
        Ok(true)
    })?;
    got.ok_or_else(|| refuse("no outcome"))
}

/// The operator reconciles an uncertain reply, at the current control
/// generation: `sent` (found delivered) or not. An unsent one is accepted
/// only after its deadline, when no effect can still land; then a new reply
/// may be reserved.
pub fn reconcile_reply(
    core: &mut Core,
    now: Timestamp,
    config: &AttentionConfig,
    epoch: u64,
    (source, message): (&str, &str),
    sent: bool,
    generation: u64,
) -> Result<u64, StepError> {
    crate::driver::operate(core, now, config, epoch, Some(generation), |body| {
        let r = body
            .sources
            .get_mut(source)
            .and_then(|s| s.inbox.as_mut())
            .and_then(|i| i.messages.get_mut(message))
            .and_then(|m| m.reply.as_mut())
            .ok_or_else(|| refuse(format!("original {message} has no reply")))?;
        if !matches!(r.state, ReplyState::Reserved | ReplyState::Uncertain { .. }) {
            return Err(refuse(format!("the reply is {}", r.state.name())));
        }
        if !sent && now.0 <= r.effect_not_after_ms {
            return Err(refuse(
                "its deadline has not passed: an effect may still land; inspect again later",
            ));
        }
        r.state = if sent {
            ReplyState::Confirmed { at: now.0 }
        } else {
            ReplyState::Abandoned { at: now.0 }
        };
        Ok(())
    })
}

// ---- Health ------------------------------------------------------------------

/// An inbox source's health member, raising its reasons.
pub(crate) fn health(
    sc: &SourceConfig,
    st: &SourceState,
    now: u64,
    reasons: &mut Vec<String>,
) -> Value {
    let SourceKind::MatrixInbox {
        owner,
        channel_id,
        timeout_ms,
        ..
    } = &sc.kind
    else {
        return Value::Null;
    };
    let Some(inbox) = &st.inbox else {
        return json!({"cursor": null, "retained": 0});
    };
    let matches = inbox.owner == *owner && inbox.channel == *channel_id;
    if !matches {
        reasons.push(format!("inbox_owner_mismatch:{}", sc.id));
    }
    let count = |h: Handling| inbox.messages.values().filter(|m| m.handling == h).count();
    let mut replies: BTreeMap<&str, usize> = BTreeMap::new();
    let mut stuck = false;
    for r in inbox.messages.values().filter_map(|m| m.reply.as_ref()) {
        *replies.entry(r.state.name()).or_default() += 1;
        stuck |= match r.state {
            ReplyState::Uncertain { .. } => true,
            ReplyState::Reserved => now.saturating_sub(r.reserved_at) > 2 * timeout_ms + 2_000,
            _ => false,
        };
    }
    if stuck {
        reasons.push(format!("reply_uncertain:{}", sc.id));
    }
    let held = inbox.messages.len() + PAGE_LIMIT > MAX_MESSAGES;
    if held {
        reasons.push(format!("inbox_held:{}", sc.id));
    }
    let oldest_waiting = inbox
        .messages
        .values()
        .filter(|m| m.handling == Handling::Waiting)
        .map(|m| m.retained_at)
        .min();
    json!({
        "owner": inbox.owner, "channel_id": inbox.channel, "owner_matches": matches,
        "cursor": inbox.cursor, "retained": inbox.messages.len(), "held": held,
        "waiting": count(Handling::Waiting), "retained_in_backlog": count(Handling::Retained),
        "offered": count(Handling::Offered), "reviewed": count(Handling::Reviewed),
        "unreconciled": count(Handling::Unreconciled), "oldest_waiting_at": oldest_waiting,
        "own": inbox.own, "excluded": inbox.excluded, "replies": replies,
    })
}

// ---- Transfer ------------------------------------------------------------------

/// An inbox source's obligations in an inventory: the member `inbox` of a
/// source of `daimon.attention-inventory/v2`, the one shape the new core
/// imports and the old engine produces (P6b). Required for an inbox source
/// (an empty baseline is explicit: its cursor and no messages), refused on
/// any other.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InboxInventory {
    /// The answering owner the cursor belongs to.
    pub owner: InboxOwner,
    /// Its channel.
    pub channel_id: String,
    /// The consumer cursor: every original up to it is accounted for below,
    /// or was passed as self-authored or excluded.
    pub cursor: u64,
    /// Self-authored originals passed (never offered).
    #[serde(default)]
    pub own: u64,
    /// Excluded originals passed (never offered).
    #[serde(default)]
    pub excluded: u64,
    /// Retained originals and their obligations, in inbox order.
    #[serde(default)]
    pub messages: Vec<MessageInventory>,
}

/// One retained original in an inventory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageInventory {
    /// Its id.
    pub message_id: String,
    /// Its inbox sequence (at most the cursor).
    pub inbox_sequence: u64,
    /// Its digest.
    pub message_hash: String,
    /// Its author (attribution).
    pub author: InboxOwner,
    /// Its thread.
    pub thread_id: String,
    /// Distributed as mail.
    #[serde(default)]
    pub mailbox: bool,
    /// What was done with it:
    /// - `unhandled`: retained, not yet an offer; the receiver offers it
    ///   under its message id;
    /// - `retained`: its offer (`key`) travels whole in the inventory's
    ///   `offers`;
    /// - `unreconciled`: offered in `batch` (an unreconciled batch of the
    ///   inventory, `key` one of its members) with no known review: never
    ///   offered again on that inference;
    /// - `reviewed`: its batch was answered or resolved.
    pub handling: String,
    /// The occurrence that offers it (`retained`, `unreconciled`).
    #[serde(default)]
    pub key: Option<String>,
    /// Its unreconciled batch (`unreconciled`).
    #[serde(default)]
    pub batch: Option<String>,
    /// Its mailbox-job phase, for mail only: `pending` (unhandled,
    /// retained), `taken` (unreconciled), `retired` (reviewed).
    #[serde(default)]
    pub job: Option<String>,
    /// The page item exactly as read: required while it is not reviewed,
    /// and while its reply is open.
    #[serde(default)]
    pub item: Option<Value>,
    /// Reply attempts reserved (each its own send identity).
    #[serde(default)]
    pub attempts: u32,
    /// Its reply.
    #[serde(default)]
    pub reply: Option<ReplyInventory>,
}

/// A reply in an inventory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplyInventory {
    /// Its send identity.
    pub send_id: String,
    /// `reserved` or `uncertain` (imported uncertain: inspected, never sent
    /// again), `sent`, `confirmed` (found delivered), `abandoned` (found
    /// undelivered after its deadline).
    pub state: String,
    /// Its text: required while reserved or uncertain (to inspect it).
    #[serde(default)]
    pub text: Option<String>,
    /// No effect may land after this instant (milliseconds).
    pub effect_not_after_ms: u64,
    /// The delivered reply's id (`sent`).
    #[serde(default)]
    pub message_id: Option<String>,
    /// The delivered reply's digest (`sent`).
    #[serde(default)]
    pub message_hash: Option<String>,
}

fn handling_name(h: Handling) -> &'static str {
    match h {
        Handling::Waiting => "unhandled",
        Handling::Retained => "retained",
        Handling::Offered => "offered",
        Handling::Reviewed => "reviewed",
        Handling::Unreconciled => "unreconciled",
    }
}

fn job_of(mailbox: bool, handling: &str) -> Option<&'static str> {
    mailbox.then_some(match handling {
        "unreconciled" | "offered" => "taken",
        "reviewed" => "retired",
        _ => "pending",
    })
}

fn reply_open(r: &ReplyInventory) -> bool {
    matches!(r.state.as_str(), "reserved" | "uncertain")
}

/// Checks an inventory's inbox against its source before anything is
/// written: the binding, every bound, every identity, and every obligation
/// it names among the inventory's `offers` and `unreconciled` batches.
pub(crate) fn check(
    sc: &SourceConfig,
    inv: &InboxInventory,
    offers: &[Occurrence],
    unreconciled: &[crate::state::Settled],
) -> Result<(), String> {
    let id = &sc.id;
    let SourceKind::MatrixInbox {
        owner, channel_id, ..
    } = &sc.kind
    else {
        return Err(format!(
            "source {id}: an inbox inventory for a source that is not one"
        ));
    };
    if inv.owner != *owner || inv.channel_id != *channel_id {
        return Err(format!(
            "source {id}: the inventory's inbox is another owner or channel"
        ));
    }
    if inv.cursor > 9_007_199_254_740_991 {
        return Err(format!("source {id}: the cursor is out of range"));
    }
    if inv.messages.len() > MAX_MESSAGES {
        return Err(format!(
            "source {id}: over {MAX_MESSAGES} retained originals"
        ));
    }
    let mut ids = std::collections::BTreeSet::new();
    let mut keys = std::collections::BTreeSet::new();
    for m in &inv.messages {
        let at = |why: &str| format!("source {id}: original {}: {why}", m.message_id);
        let ok = canonical_uuid(&m.message_id)
            && canonical_uuid(&m.thread_id)
            && hex64(&m.message_hash)
            && m.inbox_sequence > 0
            && m.inbox_sequence <= inv.cursor
            && !m.author.being_ref.is_empty()
            && !m.author.embodiment_id.is_empty();
        if !ok {
            return Err(at("invalid identity, author or sequence"));
        }
        if !ids.insert(m.message_id.as_str()) {
            return Err(at("named twice"));
        }
        if m.author == inv.owner {
            return Err(at("self-authored originals are passed, never retained"));
        }
        let h = m.handling.as_str();
        match (h, &m.key, &m.batch) {
            ("unhandled" | "reviewed", None, None) => {}
            ("retained", Some(k), None) => {
                if !offers.iter().any(|o| &o.key == k && o.source == *id) {
                    return Err(at("its offer is not among the inventory's offers"));
                }
            }
            ("unreconciled", Some(k), Some(b)) => {
                if !unreconciled
                    .iter()
                    .any(|u| &u.batch == b && u.members.contains(k))
                {
                    return Err(at(
                        "its key is no member of the unreconciled batch it names",
                    ));
                }
            }
            ("unhandled" | "retained" | "unreconciled" | "reviewed", _, _) => {
                return Err(at("key and batch do not fit its handling"));
            }
            _ => return Err(at(&format!("handling {h:?}"))),
        }
        if let Some(k) = &m.key
            && !keys.insert(k.as_str())
        {
            return Err(at("its key is named by another original"));
        }
        if m.job.as_deref() != job_of(m.mailbox, h) {
            return Err(at("its mailbox-job phase does not follow its handling"));
        }
        let open_reply = m.reply.as_ref().is_some_and(reply_open);
        match &m.item {
            Some(item) => {
                let it = item_of(item, 0).map_err(|e| at(&e))?;
                if it.message_id != m.message_id
                    || it.message_hash != m.message_hash
                    || it.inbox_sequence != m.inbox_sequence
                    || it.author != m.author
                    || it.thread_id != m.thread_id
                    || it.mailbox != m.mailbox
                {
                    return Err(at("its item is another original"));
                }
            }
            None if h != "reviewed" || open_reply => {
                return Err(at(
                    "its item is required while it is not reviewed or its reply is open",
                ));
            }
            None => {}
        }
        if let Some(r) = &m.reply {
            check_reply(r).map_err(|e| at(&e))?;
            if m.attempts == 0 {
                return Err(at("a reply without a reserved attempt"));
            }
        }
    }
    // Every offer of this source is an original's, named once.
    for o in offers.iter().filter(|o| o.source == *id) {
        if !inv
            .messages
            .iter()
            .any(|m| m.handling == "retained" && m.key.as_ref() == Some(&o.key))
        {
            return Err(format!(
                "source {id}: offer {} is no retained original's",
                o.key
            ));
        }
    }
    Ok(())
}

fn check_reply(r: &ReplyInventory) -> Result<(), String> {
    if !canonical_uuid(&r.send_id) {
        return Err("a reply's send_id is not canonical".into());
    }
    match r.state.as_str() {
        "reserved" | "uncertain" => match &r.text {
            Some(t) if !t.trim().is_empty() && t.len() <= MAX_TEXT_BYTES => {}
            _ => return Err("an open reply needs its text (to inspect it)".into()),
        },
        "sent" => match (&r.message_id, &r.message_hash) {
            (Some(id), Some(hash)) if canonical_uuid(id) && hex64(hash) => {}
            _ => return Err("a sent reply without its receipt".into()),
        },
        "confirmed" | "abandoned" => {}
        other => return Err(format!("reply state {other:?}")),
    }
    if r.text.as_ref().is_some_and(|t| t.len() > MAX_TEXT_BYTES) {
        return Err("a reply's text is over its bound".into());
    }
    Ok(())
}

/// A checked inventory's inbox as this source's state, staging originals
/// and reply texts for `conversation` (verified by their digests).
pub(crate) fn import(
    sc: &SourceConfig,
    inv: &InboxInventory,
    now: u64,
    conversation: &str,
    pinner: &dyn Pinner,
) -> Result<InboxState, String> {
    let mut state = InboxState::new(&inv.owner, &inv.channel_id);
    state.cursor = inv.cursor;
    state.own = inv.own;
    state.excluded = inv.excluded;
    for m in &inv.messages {
        let at = |why: String| format!("source {}: original {}: {why}", sc.id, m.message_id);
        let parent = match &m.item {
            Some(item) => {
                let bytes = serde_json::to_vec(item).map_err(|e| at(e.to_string()))?;
                let a = pinner
                    .stage(
                        conversation,
                        &format!("inbox-{}.json", m.message_id),
                        &bytes,
                    )
                    .map_err(at)?;
                Some((a.digest, a.bytes))
            }
            None => None,
        };
        let handling = match m.handling.as_str() {
            "unhandled" => Handling::Waiting,
            "retained" => Handling::Retained,
            "unreconciled" => Handling::Unreconciled,
            _ => Handling::Reviewed,
        };
        let reply = match &m.reply {
            None => None,
            Some(r) => Some(import_reply(r, now, conversation, pinner).map_err(at)?),
        };
        state.messages.insert(
            m.message_id.clone(),
            Message {
                sequence: m.inbox_sequence,
                hash: m.message_hash.clone(),
                author: m.author.clone(),
                thread: m.thread_id.clone(),
                mailbox: m.mailbox,
                unsupported: m
                    .item
                    .as_ref()
                    .is_some_and(|i| i["state"] == "unsupported_payload"),
                parent,
                handling,
                key: m.key.clone(),
                retained_at: now,
                attempts: m.attempts,
                reply,
            },
        );
    }
    Ok(state)
}

fn import_reply(
    r: &ReplyInventory,
    now: u64,
    conversation: &str,
    pinner: &dyn Pinner,
) -> Result<Reply, String> {
    let state = match r.state.as_str() {
        // Its dispatch may have begun in the other engine: never sent again.
        "reserved" | "uncertain" => ReplyState::Uncertain {
            reason: "carried uncertain by the transfer".into(),
            since: now,
        },
        "sent" => ReplyState::Sent {
            message_id: r.message_id.clone().unwrap_or_default(),
            message_hash: r.message_hash.clone().unwrap_or_default(),
            at: now,
        },
        "confirmed" => ReplyState::Confirmed { at: now },
        _ => ReplyState::Abandoned { at: now },
    };
    let text = match &r.text {
        Some(t) => {
            let a = pinner.stage(conversation, "reply.txt", t.as_bytes())?;
            Some((a.digest, a.bytes))
        }
        None => None,
    };
    Ok(Reply {
        send_id: r.send_id.clone(),
        text,
        effect_not_after_ms: r.effect_not_after_ms,
        reserved_at: now,
        state,
    })
}

/// This source's state as an inventory, reading each kept original and
/// reply text back, verified. Refused (by name) while a message is in a
/// pending batch, or when something it names is no longer kept.
pub(crate) fn export(
    state: &InboxState,
    unreconciled: &[crate::state::Settled],
    conversation: &str,
    pinner: &dyn Pinner,
) -> Result<InboxInventory, String> {
    let mut messages = Vec::new();
    for (id, m) in &state.messages {
        if m.handling == Handling::Offered {
            return Err(format!(
                "original {id} is in a pending batch: settle it first"
            ));
        }
        let item = match &m.parent {
            Some(parent) => Some(parent_text(pinner, conversation, Some(parent))?),
            None => None,
        };
        let handling = handling_name(m.handling);
        let batch = (m.handling == Handling::Unreconciled)
            .then(|| {
                unreconciled
                    .iter()
                    .find(|u| m.key.as_ref().is_some_and(|k| u.members.contains(k)))
                    .map(|u| u.batch.clone())
            })
            .flatten();
        let reply = match &m.reply {
            None => None,
            Some(r) => Some(ReplyInventory {
                send_id: r.send_id.clone(),
                state: r.state.name().into(),
                text: match &r.text {
                    Some((d, _)) => Some(
                        String::from_utf8(pinner.content(conversation, d)?)
                            .map_err(|_| "a reply text is not UTF-8".to_string())?,
                    ),
                    None => None,
                },
                effect_not_after_ms: r.effect_not_after_ms,
                message_id: match &r.state {
                    ReplyState::Sent { message_id, .. } => Some(message_id.clone()),
                    _ => None,
                },
                message_hash: match &r.state {
                    ReplyState::Sent { message_hash, .. } => Some(message_hash.clone()),
                    _ => None,
                },
            }),
        };
        messages.push(MessageInventory {
            message_id: id.clone(),
            inbox_sequence: m.sequence,
            message_hash: m.hash.clone(),
            author: m.author.clone(),
            thread_id: m.thread.clone(),
            mailbox: m.mailbox,
            handling: handling.into(),
            key: m
                .key
                .clone()
                .filter(|_| matches!(m.handling, Handling::Retained | Handling::Unreconciled)),
            batch,
            job: job_of(m.mailbox, handling).map(str::to_string),
            item,
            attempts: m.attempts,
            reply,
        });
    }
    messages.sort_by_key(|m| m.inbox_sequence);
    Ok(InboxInventory {
        owner: state.owner.clone(),
        channel_id: state.channel.clone(),
        cursor: state.cursor,
        own: state.own,
        excluded: state.excluded,
        messages,
    })
}

/// An inventory's inbox as the record holds it once imported: in inbox
/// order, an open reply uncertain.
pub(crate) fn normalized(inv: &InboxInventory) -> InboxInventory {
    let mut out = inv.clone();
    out.messages.sort_by_key(|m| m.inbox_sequence);
    for m in &mut out.messages {
        if let Some(r) = m.reply.as_mut()
            && r.state == "reserved"
        {
            r.state = "uncertain".into();
        }
    }
    out
}

/// Whether the record holds inbox work a transfer must carry: an original
/// not reviewed, or a reply still open.
pub(crate) fn open_work(body: &Body) -> bool {
    body.sources
        .values()
        .filter_map(|s| s.inbox.as_ref())
        .flat_map(|i| i.messages.values())
        .any(|m| !m.settled())
}

/// An original offered again by the operator (`reconcile` with `again`):
/// its occurrence moved from `old` to `new`, retained in the backlog again.
pub(crate) fn rekey(body: &mut Body, old: &str, new: &str) {
    for m in body
        .sources
        .values_mut()
        .filter_map(|s| s.inbox.as_mut())
        .flat_map(|i| i.messages.values_mut())
    {
        if m.key.as_deref() == Some(old) {
            m.key = Some(new.to_string());
            m.handling = Handling::Retained;
        }
    }
}

/// Whether `source` is a Matrix inbox of `config`.
pub fn is_inbox(config: &AttentionConfig, source: &str) -> bool {
    config
        .source(source)
        .is_some_and(|s| matches!(s.kind, SourceKind::MatrixInbox { .. }))
}
