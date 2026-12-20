//! Replies on the conversation's Telegram home, through the loopback Bot
//! API relay (it holds the token and lets through only this chat and
//! thread), and what the person sees of their own messages meanwhile
//! (#1776): a reaction on each one for each stage the core has evidence of,
//! and "typing" while a turn works on them.
//!
//! The same loop creates the topics this conversation asked for (#1778),
//! after every reply owed: `createForumTopic` in this chat, then the new
//! topic recorded as the new engine's in the flag store before the
//! conversation hears of it, so the old engine never serves it. A creation
//! is marked before it is posted; one posted without an answer is never
//! posted again. One Telegram confirmed keeps its thread even if recording
//! its owner fails: only that record is retried.
//!
//! A long answer arrives here already split: the core writes it as ordered
//! parts within Telegram's 4,096-unit limit, each a delivery with its own
//! receipt (`daimon_core::segment`), so this loop posts one part per write
//! and never a text over the limit. A file of an answer (#1555) is a delivery
//! of its own after the text, with the same receipts; the core keeps its bytes.
//!
//! One loop owns the bot's writes for this chat (F15, J13). Replies go first:
//! a reaction or "typing" is written only in a pass that leaves no reply
//! owed, only on a chat idle for two pacing intervals (every write, reply or
//! not, keeps one interval from the last) and only within a bounded share of
//! the account's writes. A reaction is
//! coalesced: only the latest stage of a message is written. The bot's
//! budget and the hold of a 429 are shared by every entry writing as that
//! bot, through the flag store (`Account`): a 429 on any of them holds every
//! write of the bot until it lifts.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::time::{Duration, Instant};

use daimon_core::host::HostHandle;
use daimon_core::ids::{DeliveryId, OriginalId, Timestamp};
use daimon_core::model::{Delivery, Surface, TopicCreation, TopicCreationState, TurnFile};
use daimon_core::observe::{ReceiptStage, SurfaceReceipt};
use daimon_engine_flag::{BotBudget, ConversationKey, Engine, FlagStore};
use serde_json::{Value, json};

use crate::http::{self, Sent};
use crate::{Config, Flag, call, now};

const TEXT_WAIT: Duration = Duration::from_secs(10);
/// How long an upload may take, through the relay and to Telegram.
const FILE_WAIT: Duration = Duration::from_secs(150);
/// How long a reaction or a chat action may take.
const PROJECTION_WAIT: Duration = Duration::from_secs(5);
/// The largest picture Telegram takes as a photo; a larger one is a document.
const MAX_PHOTO: u64 = 10_000_000;
/// Telegram shows "typing" for five seconds; the old engine renews it every
/// four.
const TYPING_EVERY: Duration = Duration::from_secs(4);

/// The reaction for a stage: the old engine's vocabulary
/// (`src/app/acceptance_reactions.rs`). `None` takes the reaction away.
fn emoji(stage: ReceiptStage) -> Option<&'static str> {
    match stage {
        ReceiptStage::Received => Some("👀"),
        ReceiptStage::Incorporated => Some("✍"),
        ReceiptStage::Answered => Some("👌"),
        ReceiptStage::Failed => Some("😱"),
        ReceiptStage::Held => Some("😴"),
        ReceiptStage::Withdrawn => None,
    }
}

/// A stage after which nothing changes on the message.
fn last(stage: ReceiptStage) -> bool {
    matches!(
        stage,
        ReceiptStage::Answered | ReceiptStage::Failed | ReceiptStage::Withdrawn
    )
}

/// The chat's pacing: one write per `telegram_pacing_ms` at most, whatever
/// it is (review of #1777, item 3: a bucket let two replies out at once). A
/// reply needs one interval since the last write; a projection needs the
/// chat idle for two, so it fills a quiet chat and never a run of replies.
struct Pace {
    every: Duration,
    last: Option<Instant>,
}

impl Pace {
    fn new(every: Duration) -> Self {
        Self { every, last: None }
    }

    fn take(&mut self, idle: Duration) -> bool {
        if self.every.is_zero() {
            return true;
        }
        if self.last.is_some_and(|at| at.elapsed() < idle) {
            return false;
        }
        self.last = Some(Instant::now());
        true
    }

    fn reply(&mut self) -> bool {
        self.take(self.every)
    }

    fn projection(&mut self) -> bool {
        self.take(self.every.saturating_mul(2))
    }
}

/// The bot account's writes, shared with every entry of the same bot
/// through the flag store (review of #1777, item 2): its sliding window of
/// 40 writes a minute, at most 24 of them projections, and the hold of a
/// 429. A store this loop cannot read holds every write (it never writes
/// past a limit it cannot see) and is opened again on the next ask.
struct Account {
    path: std::path::PathBuf,
    bot: String,
    store: Option<FlagStore>,
}

impl Account {
    const BUDGET: BotBudget = BotBudget {
        window_ms: 60_000,
        capacity: 40,
        projection_share: 24,
    };
    /// How long an unreadable store holds the writes.
    const UNREADABLE: Duration = Duration::from_secs(1);

    fn new(config: &Config) -> Self {
        Self {
            path: config.flag_store.clone(),
            bot: config.telegram_bot.clone(),
            store: None,
        }
    }

    fn with<T>(
        &mut self,
        f: impl FnOnce(&mut FlagStore, &str, u64) -> Result<T, daimon_engine_flag::FlagError>,
    ) -> Option<T> {
        if self.store.is_none() {
            match FlagStore::open(&self.path) {
                Ok(s) => self.store = Some(s),
                Err(e) => {
                    eprintln!("daimon-entry: the bot's write budget is unreadable: {e}");
                    return None;
                }
            }
        }
        let store = self.store.as_mut()?;
        match f(store, &self.bot, Timestamp::now().0) {
            Ok(v) => Some(v),
            Err(e) => {
                eprintln!("daimon-entry: the bot's write budget is unreadable: {e}");
                self.store = None;
                None
            }
        }
    }

    /// Until when no write of the bot may go, if any.
    fn held(&mut self) -> Option<Instant> {
        match self.with(|s, bot, now| Ok(s.bot_hold(bot, now)?.map(|t| t - now))) {
            Some(left) => left.map(|ms| Instant::now() + Duration::from_millis(ms)),
            None => Some(Instant::now() + Self::UNREADABLE),
        }
    }

    /// Asks for one write; true when it is recorded and may go now.
    fn write(&mut self, projection: bool) -> bool {
        self.with(|s, bot, now| s.bot_write(bot, now, projection, Self::BUDGET)) == Some(None)
    }

    /// A 429 answered one of this entry's writes: every entry of the bot
    /// holds its writes for `secs`.
    fn rate_limited(&mut self, secs: u64) {
        let _ = self.with(|s, bot, now| s.bot_rate_limited(bot, now + secs * 1_000));
    }
}

/// What the person has been shown of their messages, and what may change.
#[derive(Default)]
struct Shown {
    /// The stage last written on each message still followed.
    stage: BTreeMap<OriginalId, ReceiptStage>,
    /// Messages whose stage may still change.
    follow: BTreeSet<OriginalId>,
    /// The outbox position read up to (a1).
    cursor: u64,
    /// When "typing" was last written.
    typing: Option<Instant>,
}

/// The send loop: woken by every core change.
#[allow(clippy::too_many_lines)]
pub(crate) fn run(handle: &HostHandle, config: &Config, flag: &Flag) {
    let Some((wake, cursor, owed)) = call(handle, |core, _| {
        (
            core.wake(),
            core.store().outbox_bounds().map_or(0, |b| b.1),
            core.surface_receipts_in_progress(Surface::Telegram),
        )
    }) else {
        return;
    };
    let pacing = Duration::from_millis(config.telegram_pacing_ms);
    let mut pace = Pace::new(pacing);
    let mut account = Account::new(config);
    // On a start, the messages still in progress are shown their stage once
    // more (a reaction replaces the bot's earlier one); the history needs none.
    let mut shown = Shown {
        follow: owed.into_iter().map(|r| r.original).collect(),
        cursor,
        ..Shown::default()
    };
    // Pictures refused as photos, owed again as documents.
    let mut as_document: BTreeSet<DeliveryId> = BTreeSet::new();
    let mut seen = wake.seen();
    loop {
        let pending =
            call(handle, |core, _| core.pending_deliveries(Surface::Telegram)).unwrap_or_default();
        let mut held = false;
        let replies_owed = !pending.is_empty();
        for d in pending {
            if account.held().is_some() || !pace.reply() || !account.write(false) {
                held = true;
                break;
            }
            // The POST is made only once `sending` is durable: a write that
            // reached Telegram is never repeated after a restart.
            let id = d.id.clone();
            match call(handle, move |core, now| core.delivery_sending(now, &id)) {
                Some(Ok(())) => {}
                Some(Err(e)) => {
                    eprintln!("daimon-entry: delivery {} not marked sending: {e}", d.id.0);
                    held = true;
                    continue;
                }
                None => return,
            }
            let sent = if let Some(file) = &d.file {
                let document = as_document.contains(&d.id);
                let Some(sent) = send_file(handle, config, &d, file, document) else {
                    // Refused as a photo, which proves it unpublished: owed
                    // again, first, as a document; that POST asks the
                    // pacing and the bot's budget like any other (review of
                    // #1777, round 2).
                    as_document.insert(d.id.clone());
                    let id = d.id.clone();
                    let _ = call(handle, move |core, now| core.delivery_unsent(now, &id));
                    held = true;
                    break;
                };
                sent
            } else {
                let mut body = address(&d);
                body["text"] = json!(d.text);
                post(
                    config,
                    "sendMessage",
                    "application/json",
                    body.to_string().as_bytes(),
                    TEXT_WAIT,
                )
            };
            limit(&mut account, &sent);
            as_document.remove(&d.id);
            let id = d.id.clone();
            // Known not written: no connection, or a refusal for the rate limit.
            let unsent = matches!(sent, Sent::Refused | Sent::Answered { status: 429, .. });
            let _ = call(handle, move |core, now| match sent {
                Sent::Answered { status: 200, body } => {
                    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    let message = v["result"]["message_id"].as_i64().map(|m| m.to_string());
                    core.delivery_published(now, &id, message)
                }
                _ if unsent => core.delivery_unsent(now, &id),
                // It may have reached Telegram (a relay 502 after Telegram
                // took it, a lost answer, another refusal): never sent again
                // by itself; the human resolves it.
                _ => core.delivery_unacknowledged(now, &id),
            });
            if unsent {
                // Owed again, first: no later part goes out before it.
                held = true;
                break;
            }
        }
        // A created topic whose owner is not recorded yet: only the record
        // is retried (nothing is written to Telegram).
        for t in call(handle, |core, _| {
            core.pending_topic_assignments(Surface::Telegram)
        })
        .unwrap_or_default()
        {
            assign_owner(handle, config, flag, &t);
        }
        // Topics the conversation asked for: once no reply is owed, a write
        // of the same send control as a reply (the pacing, the bot's budget
        // and its 429 hold), ahead of any projection.
        if !replies_owed && !held {
            let topics = call(handle, |core, _| {
                core.pending_topic_creations(Surface::Telegram)
            })
            .unwrap_or_default();
            if let Some(t) = topics.into_iter().next() {
                if account.held().is_some() || !pace.reply() || !account.write(false) {
                    held = true;
                } else {
                    held |= create_topic(handle, config, flag, &t, &mut account);
                }
            }
        }
        // What the person sees of their own messages: never while a reply or
        // a topic is owed, never in a rate limit.
        if !replies_owed && !held {
            if account.held().is_some() {
                held = true;
            } else {
                held |= project(handle, config, &mut shown, &mut pace, &mut account);
            }
        }
        let timeout = if held {
            Duration::from_millis(100)
        } else if shown.typing.is_some() {
            TYPING_EVERY
                .saturating_sub(shown.typing.map_or(TYPING_EVERY, |t| t.elapsed()))
                .max(Duration::from_millis(100))
        } else {
            Duration::from_secs(1)
        };
        seen = wake.wait(seen, timeout);
    }
}

/// Creates one topic this conversation asked for. True when it waits for
/// a later pass (a rate limit, no connection).
fn create_topic(
    handle: &HostHandle,
    config: &Config,
    flag: &Flag,
    t: &TopicCreation,
    account: &mut Account,
) -> bool {
    let id = t.id.clone();
    match call(handle, move |core, now| core.topic_creating(now, &id)) {
        Some(Ok(())) => {}
        Some(Err(e)) => {
            eprintln!("daimon-entry: topic {} not marked creating: {e}", t.id.0);
            return false;
        }
        None => return false,
    }
    let chat = config
        .conversation
        .id
        .split_once(':')
        .map_or("0", |(c, _)| c);
    let body = json!({ "chat_id": chat.parse::<i64>().unwrap_or(0), "name": t.name });
    let sent = post(
        config,
        "createForumTopic",
        "application/json",
        body.to_string().as_bytes(),
        TEXT_WAIT,
    );
    limit(account, &sent);
    let id = t.id.clone();
    match sent {
        Sent::Answered { status: 200, body } => {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let Some(thread) = v["result"]["message_thread_id"].as_i64() else {
                let _ = call(handle, move |core, now| core.topic_unacknowledged(now, &id));
                return false;
            };
            // It exists, with this identity, whatever happens next: durable
            // before its owner is recorded, so a failed record is retried
            // alone and the topic is never created again.
            let thread = thread.to_string();
            let posted = thread.clone();
            match call(handle, move |core, now| core.topic_posted(now, &id, posted)) {
                Some(Ok(())) => {}
                Some(Err(e)) => {
                    eprintln!("daimon-entry: topic {} not marked posted: {e}", t.id.0);
                    return false;
                }
                None => return false,
            }
            let mut posted = t.clone();
            posted.state = TopicCreationState::Posted {
                thread,
                at: Timestamp(now()),
                assign_error: None,
            };
            assign_owner(handle, config, flag, &posted);
            false
        }
        // The 429 holds every write of the bot (`limit` above).
        Sent::Answered { status: 429, .. } => {
            let _ = call(handle, move |core, now| core.topic_unsent(now, &id));
            true
        }
        Sent::Refused => {
            let _ = call(handle, move |core, now| core.topic_unsent(now, &id));
            true
        }
        // Refused by Telegram or the relay: nothing was created.
        Sent::Answered { status, body } if (400..500).contains(&status) => {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let reason = v["description"]
                .as_str()
                .map_or_else(|| format!("status {status}"), str::to_string);
            let _ = call(handle, move |core, now| core.topic_failed(now, &id, reason));
            false
        }
        // It may exist: never posted again.
        _ => {
            let _ = call(handle, move |core, now| core.topic_unacknowledged(now, &id));
            false
        }
    }
}

/// Records a created topic as the new engine's before anyone hears of it.
/// A failure keeps it created and is retried on a later pass; a repeated
/// failure for the same reason is not recorded again.
fn assign_owner(handle: &HostHandle, config: &Config, flag: &Flag, t: &TopicCreation) {
    let TopicCreationState::Posted {
        thread,
        assign_error,
        ..
    } = &t.state
    else {
        return;
    };
    let chat = config
        .conversation
        .id
        .split_once(':')
        .map_or("0", |(c, _)| c);
    let key = ConversationKey::new(format!("{chat}:{thread}"));
    let error = match flag.with(|s| s.assign(&key, Engine::New, now())) {
        Some(Ok(_)) => {
            let (id, thread) = (t.id.clone(), thread.clone());
            let _ = call(handle, move |core, now| {
                core.topic_created(now, &id, thread)
            });
            return;
        }
        Some(Err(e)) => format!("{e}; the old engine may serve it meanwhile"),
        None => "the flag store could not be read".to_string(),
    };
    if assign_error.as_ref() == Some(&error) {
        return;
    }
    eprintln!(
        "daimon-entry: topic {} created, owner not recorded: {error}",
        t.id.0
    );
    let id = t.id.clone();
    let _ = call(handle, move |core, now| {
        core.topic_assign_failed(now, &id, error)
    });
}

/// A 429 holds every write of the bot, in every entry, until it lifts (F15).
fn limit(account: &mut Account, sent: &Sent) {
    if let Sent::Answered { status: 429, body } = sent {
        let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
        let secs = v["parameters"]["retry_after"].as_u64().unwrap_or(1).max(1);
        account.rate_limited(secs);
    }
}

/// Asks for one projection write: an idle chat and the bot's share.
fn may_project(pace: &mut Pace, account: &mut Account) -> bool {
    pace.projection() && account.write(true)
}

/// Writes what changed in the stages of the person's messages, then "typing"
/// while a turn works on them. True when something is held for later.
fn project(
    handle: &HostHandle,
    config: &Config,
    shown: &mut Shown,
    pace: &mut Pace,
    account: &mut Account,
) -> bool {
    // New messages, and changes the outbox names (a publication among
    // them), since the last pass.
    let after = shown.cursor;
    let follow: Vec<OriginalId> = shown.follow.iter().cloned().collect();
    let Some(((next, receipts), working)) = call(handle, move |core, _| {
        (
            core.surface_receipt_changes(after, follow, Surface::Telegram),
            core.working(Surface::Telegram),
        )
    }) else {
        return false;
    };
    shown.cursor = next;
    let home = &config.conversation.id;
    let mut held = false;
    // A followed message with no stage any more (settled by a resolve) is
    // done with.
    shown
        .follow
        .retain(|id| receipts.iter().any(|r| &r.original == id));
    let followed = &shown.follow;
    shown.stage.retain(|id, _| followed.contains(id));
    for r in receipts.into_iter().filter(|r| r.conversation.0 == *home) {
        shown.follow.insert(r.original.clone());
        if shown.stage.get(&r.original) == Some(&r.stage) {
            continue;
        }
        if held || !may_project(pace, account) {
            held = true;
            continue;
        }
        let sent = react(config, &r);
        limit(account, &sent);
        match sent {
            // Written; or refused for good (the message is gone, or not one
            // the relay lets this entry touch): never tried again.
            Sent::Answered { status, .. } if status != 429 && status < 500 => {
                if status != 200 {
                    eprintln!(
                        "daimon-entry: reaction on {} refused ({status})",
                        r.original.0
                    );
                }
                if last(r.stage) {
                    // Durable: a restart before this is recorded shows the
                    // final stage again, never leaves it unshown (review of
                    // #1777, round 2).
                    let (id, stage) = (r.original.clone(), r.stage);
                    match call(handle, move |core, now| {
                        core.surface_receipt_shown(now, &id, stage)
                    }) {
                        Some(Ok(())) => {
                            shown.follow.remove(&r.original);
                            shown.stage.remove(&r.original);
                        }
                        Some(Err(e)) => {
                            eprintln!(
                                "daimon-entry: reaction on {} not recorded: {e}",
                                r.original.0
                            );
                            // Shown again on a later pass, and recorded then.
                            held = true;
                        }
                        None => return held,
                    }
                } else {
                    shown.stage.insert(r.original.clone(), r.stage);
                }
            }
            // A rate limit (it holds every write), or no answer: tried again.
            _ => held = true,
        }
    }
    let at_work = working.iter().any(|c| c.0 == *home);
    if !at_work {
        shown.typing = None;
    } else if !held
        && shown.typing.is_none_or(|t| t.elapsed() >= TYPING_EVERY)
        && may_project(pace, account)
    {
        let (chat, thread) = home.split_once(':').unwrap_or(("0", "0"));
        let body = json!({
            "chat_id": chat.parse::<i64>().unwrap_or(0),
            "message_thread_id": thread.parse::<i64>().unwrap_or(0),
            "action": "typing",
        });
        let sent = post(
            config,
            "sendChatAction",
            "application/json",
            body.to_string().as_bytes(),
            PROJECTION_WAIT,
        );
        limit(account, &sent);
        // Shown or not, the next one is due a full period later: "typing"
        // is never worth a retry storm.
        shown.typing = Some(Instant::now());
    } else if shown.typing.is_none() {
        // At work, and not shown yet: try again soon.
        held = true;
    }
    held
}

/// Sets (or takes away) the bot's reaction on a person's message.
fn react(config: &Config, r: &SurfaceReceipt) -> Sent {
    let (chat, _) = r.conversation.0.split_once(':').unwrap_or(("0", "0"));
    let Some(message) = r.message.as_ref().and_then(|m| m.parse::<i64>().ok()) else {
        // Nothing on Telegram to react on: done with it.
        return Sent::Answered {
            status: 400,
            body: Vec::new(),
        };
    };
    let reaction: Vec<Value> = emoji(r.stage)
        .map(|e| json!({ "type": "emoji", "emoji": e }))
        .into_iter()
        .collect();
    let body = json!({
        "chat_id": chat.parse::<i64>().unwrap_or(0),
        "message_id": message,
        "reaction": reaction,
    });
    post(
        config,
        "setMessageReaction",
        "application/json",
        body.to_string().as_bytes(),
        PROJECTION_WAIT,
    )
}

fn post(config: &Config, method: &str, kind: &str, body: &[u8], wait: Duration) -> Sent {
    let url = format!("{}/{method}", config.telegram);
    http::post(&url, &[("Content-Type", kind)], body, wait)
}

/// Where a delivery goes, as the Bot API names it.
fn address(d: &Delivery) -> Value {
    let to = &d.destination;
    let (chat, thread) = to.conversation.split_once(':').unwrap_or(("0", "0"));
    let mut body = json!({
        "chat_id": chat.parse::<i64>().unwrap_or(0),
        "message_thread_id": thread.parse::<i64>().unwrap_or(0),
    });
    if let Some(m) = to.message.as_ref().and_then(|m| m.parse::<i64>().ok()) {
        body["reply_parameters"] = json!({ "message_id": m, "allow_sending_without_reply": true });
    }
    body
}

/// One POST of a file. A picture goes as a photo. Telegram refuses some
/// (their shape, or what it cannot decode) with a 400, which proves nothing
/// was published: `None`, and the caller sends it again as a `document`,
/// a POST of its own under the pacing and the budget.
fn send_file(
    handle: &HostHandle,
    config: &Config,
    d: &Delivery,
    file: &TurnFile,
    document: bool,
) -> Option<Sent> {
    let digest = file.digest.clone();
    let Some(Ok(Some(bytes))) = call(handle, move |core, _| core.file(&digest)) else {
        eprintln!("daimon-entry: the bytes of {} are not here", d.id.0);
        return Some(Sent::Unacknowledged);
    };
    let upload = |method: &str, field: &str| {
        let (kind, body) = form(&address(d), field, file, &bytes);
        post(config, method, &kind, &body, FILE_WAIT)
    };
    let photo = matches!(file.media_type.as_str(), "image/png" | "image/jpeg");
    if photo && file.bytes <= MAX_PHOTO && !document {
        let sent = upload("sendPhoto", "photo");
        if matches!(sent, Sent::Answered { status: 400, .. }) {
            return None;
        }
        return Some(sent);
    }
    Some(upload("sendDocument", "document"))
}

/// The form of one upload and its content type. The boundary names the file's
/// own digest, which the file cannot contain.
fn form(address: &Value, field: &str, file: &TurnFile, bytes: &[u8]) -> (String, Vec<u8>) {
    let boundary = format!("daimon-{}", file.digest.trim_start_matches("sha256:"));
    let mut body = Vec::new();
    for (name, value) in address.as_object().into_iter().flatten() {
        let name = format!("Content-Disposition: form-data; name=\"{name}\"");
        let _ = write!(body, "--{boundary}\r\n{name}\r\n\r\n{value}\r\n");
    }
    let name = format!("name=\"{field}\"; filename=\"{}\"", file.name);
    let kind = format!("Content-Type: {}", file.media_type);
    let _ = write!(
        body,
        "--{boundary}\r\nContent-Disposition: form-data; {name}\r\n{kind}\r\n\r\n"
    );
    body.extend_from_slice(bytes);
    let _ = write!(body, "\r\n--{boundary}--\r\n");
    (format!("multipart/form-data; boundary={boundary}"), body)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review of #1777, item 3: two replies in a row keep the configured
    /// interval; nothing lets the second one through at once.
    #[test]
    fn two_replies_keep_the_interval() {
        let every = Duration::from_millis(150);
        let mut pace = Pace::new(every);
        assert!(pace.reply(), "the first reply");
        assert!(!pace.reply(), "a second reply inside the interval");
        std::thread::sleep(every + Duration::from_millis(20));
        assert!(pace.reply(), "a reply after the interval");
    }

    /// A projection goes only on a chat idle for two intervals, and counts
    /// as a write: the next reply waits one interval after it.
    #[test]
    fn a_projection_needs_an_idle_chat_and_counts() {
        let every = Duration::from_millis(150);
        let mut pace = Pace::new(every);
        assert!(pace.reply());
        std::thread::sleep(every + Duration::from_millis(20));
        assert!(
            !pace.projection(),
            "a projection one interval after a reply"
        );
        std::thread::sleep(every);
        assert!(pace.projection(), "a projection on an idle chat");
        assert!(!pace.reply(), "a reply right after a projection");
    }
}
