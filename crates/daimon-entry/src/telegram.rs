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
//! Every answer Telegram gives (published, proven not published, perhaps
//! published; created, refused, perhaps created; a final reaction shown) is
//! held as a [`Known`] result until the core records it
//! (`daimon_core::report`, review of #1777, #1779 and #1798, round 4): a
//! record that fails is retried alone, the write is never repeated for it,
//! and nothing new is written while one is held.
//!
//! A long answer arrives here already split: the core writes it as ordered
//! parts within Telegram's 4,096-unit limit, each a delivery with its own
//! receipt (`daimon_core::segment`), so this loop posts one part per write
//! and never a text over the limit. A file of an answer (#1555) is a delivery
//! of its own after the text, with the same receipts; the core keeps its bytes.
//!
//! The texts a turn completes while it runs stand in one silent message,
//! each added to it by an edit (#1931, `daimon_core::engine::progress`); the
//! answer is a new message, and is taken out of the progress one if it was
//! already there. An edit is idempotent, so it is made again when nobody
//! knows whether it arrived. Where the relay or Telegram takes no edit, the
//! next texts begin a new message, silent too.
//!
//! Every text goes as Telegram's HTML, rendered from the markdown the core
//! keeps with the old engine's own renderer (`daimon_telegram_text`), at the
//! moment it is sent ([`Format`]). A format Telegram refuses proves that
//! nothing was published: the same text is owed again, and goes as it is.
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
use std::sync::mpsc;
use std::time::{Duration, Instant};

use daimon_core::engine::progress::{MadeOf, ProgressRemoval};
use daimon_core::engine::status_line::{StatusEnd, StatusWrite};
use daimon_core::host::HostHandle;
use daimon_core::ids::{DeliveryId, OriginalId, Timestamp, TopicCreationId};
use daimon_core::model::{
    Delivery, ReturnAddress, Surface, TopicCreation, TopicCreationState, TurnFile,
};
use daimon_core::observe::{ReceiptStage, SurfaceReceipt};
use daimon_core::report::{PendingReports, Report};
use daimon_core::{Core, CoreError};
use daimon_engine_flag::{BotBudget, ConversationKey, Engine, FlagStore};
use serde_json::{Value, json};

use crate::copies::Copies;
use crate::http::{self, Sent};
use crate::settings::{Icon, Outcome, Rename, Settings};
use crate::{Config, Flag, call, now, record};

const TEXT_WAIT: Duration = Duration::from_secs(10);
/// How long an upload may take, through the relay and to Telegram.
const FILE_WAIT: Duration = Duration::from_secs(150);
/// How long a reaction or a chat action may take.
const PROJECTION_WAIT: Duration = Duration::from_secs(5);
/// The longest wait before an edit with no answer that tells is made again.
const EDIT_AGAIN: Duration = Duration::from_secs(30);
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

    /// Whether a reply may go now; it takes no turn.
    fn ready(&self) -> bool {
        self.last.is_none_or(|at| at.elapsed() >= self.every)
    }

    fn take(&mut self, idle: Duration) -> bool {
        if self.every.is_zero() {
            return true;
        }
        if self.last.is_some_and(|at| at.elapsed() < idle) {
            return false;
        }
        let now = Instant::now();
        self.last = Some(now);
        #[cfg(test)]
        tests::granted(now);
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
    const BUDGET: BotBudget = BotBudget::TELEGRAM;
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

    /// Until when no write of the bot may go, if any: a rate limit, or no
    /// place left. It takes none.
    fn held(&mut self) -> Option<Instant> {
        match self.with(|s, bot, now| {
            let until = s.bot_busy(bot, now, false, Self::BUDGET)?;
            Ok(until.map(|t| t.saturating_sub(now)))
        }) {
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

/// What a text is, for how it is shown.
pub(crate) enum Wording {
    /// Of a message that is read back by its words when a person answers it.
    AsItIs,
    /// The daimon's markdown: the texts it is made of.
    Markdown(MadeOf),
    /// What a person wrote, as they wrote it, under a heading of so many bytes.
    Theirs { heading: usize },
}

/// Each text by its own marks; as it is where nobody knows how it was cut.
fn markdown(text: &str, made_of: &MadeOf) -> String {
    let mut html = String::new();
    let mut from = 0;
    for (end, cut) in made_of {
        let piece = text.get(from..*end).unwrap_or_default();
        from = *end;
        if piece.is_empty() {
            continue;
        }
        html.push_str(&match cut {
            Some(cut) => {
                let part = daimon_telegram_text::Part {
                    block: cut.block.as_deref(),
                    closes: cut.closes,
                    begun: cut.begun,
                    goes_on: cut.goes_on,
                };
                daimon_telegram_text::render_part(piece, &part)
            }
            None => daimon_telegram_text::render_said("", piece),
        });
    }
    html
}

/// How the texts go: as Telegram's HTML, or as they are where Telegram or an
/// earlier relay refused that. Only this process knows of a refusal: after a
/// start the text is refused once more, which publishes nothing either.
#[derive(Default)]
struct Format {
    /// Texts whose format was refused.
    refused: BTreeSet<String>,
    /// The last edit that the relay refused.
    by_relay: Option<String>,
    /// The relay of an earlier release lets no edit through that says how its
    /// text is to be read.
    bare_edits: bool,
}

impl Format {
    /// How many refused texts are kept: each is sent again at once.
    const KEPT: usize = 64;

    /// Writes `text` in `body`.
    fn put(&self, body: &mut Value, wording: &Wording, text: &str) {
        let edit = body.get("message_id").is_some();
        let bare = self.refused.contains(text) || edit && self.bare_edits;
        let html = match wording {
            _ if bare => None,
            Wording::AsItIs => None,
            Wording::Markdown(made_of) => Some(markdown(text, made_of)),
            Wording::Theirs { heading } => {
                let (heading, words) = text.split_at_checked(*heading).unwrap_or((text, ""));
                Some(daimon_telegram_text::render_said(heading, words))
            }
        };
        body["text"] = json!(html.as_deref().unwrap_or(text));
        if html.is_some() {
            body["parse_mode"] = json!("HTML");
        }
    }

    /// Whether this answer refuses the format `text` was sent in, which
    /// proves it unpublished: it is owed again, as it is.
    fn is_refused(&mut self, body: &Value, text: &str, sent: &Sent) -> bool {
        let formatted = body.get("parse_mode").is_some();
        let edit = body.get("message_id").is_some();
        let Sent::Answered { status, body } = sent else {
            return false;
        };
        if !formatted {
            // The same edit passes without it: this relay takes no format.
            self.bare_edits |= edit && *status == 200 && self.by_relay.as_deref() == Some(text);
            return false;
        }
        let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
        let why = v["description"].as_str().unwrap_or("").to_lowercase();
        let refused = match status {
            400 => [
                "parse entities",
                "too long",
                "text is empty",
                "text must be non-empty",
            ]
            .iter()
            .any(|w| why.contains(w)),
            403 => edit && why.starts_with("relay:"),
            _ => false,
        };
        if refused {
            eprintln!("daimon-entry: a text goes with no format: {why}");
            if self.refused.len() >= Self::KEPT {
                self.refused.clear();
            }
            self.refused.insert(text.to_string());
            if *status == 403 {
                self.by_relay = Some(text.to_string());
            }
        }
        refused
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

/// What Telegram answered to one write, or what followed from it, until the
/// core records it.
#[derive(Debug, Clone)]
pub(crate) enum Known {
    /// The delivery is published, as this message.
    Published(DeliveryId, Option<String>),
    /// Proven not published (no connection, a 429, a picture refused as a
    /// photo): owed again.
    Unsent(DeliveryId),
    /// Perhaps published: never written again by itself.
    Unacknowledged(DeliveryId),
    /// These texts stand in this progress message (#1931).
    Progress(Vec<DeliveryId>, Option<String>),
    /// They do not yet: owed again.
    ProgressUnsent(Vec<DeliveryId>),
    /// Perhaps in a new message: never written again by itself.
    ProgressUnacknowledged(Vec<DeliveryId>),
    /// The message they were to be added to is gone.
    ProgressGone(Vec<DeliveryId>, String),
    /// Their message takes no edit: owed in a new one.
    ProgressRefused(Vec<DeliveryId>),
    /// The status line of a progress message is as asked, or can never be.
    Line(StatusWrite, StatusEnd),
    /// Taken out of the progress message.
    ProgressRemoved(Vec<DeliveryId>),
    /// The topic exists, with this thread.
    TopicPosted(TopicCreationId, String),
    /// Proven not created: asked again, or withdrawn after a Stop.
    TopicUnsent(TopicCreationId),
    /// Refused by Telegram or the relay, and why.
    TopicFailed(TopicCreationId, String),
    /// Perhaps created: never posted again.
    TopicUnacknowledged(TopicCreationId),
    /// Its owner is recorded as the new engine.
    TopicCreated(TopicCreationId, String),
    /// Its owner could not be recorded, and why.
    TopicAssignFailed(TopicCreationId, String),
    /// The reaction of this final stage is on the person's message.
    Shown(OriginalId, ReceiptStage),
}

impl Report for Known {
    fn operation(&self) -> String {
        match self {
            Self::Published(id, _) => format!("published {}", id.0),
            Self::Unsent(id) => format!("unsent {}", id.0),
            Self::Unacknowledged(id) => format!("unacknowledged {}", id.0),
            Self::Progress(ids, _) => format!("progress {}", names(ids)),
            Self::ProgressUnsent(ids) => format!("progress unsent {}", names(ids)),
            Self::ProgressUnacknowledged(ids) => format!("progress unacknowledged {}", names(ids)),
            Self::ProgressGone(ids, _) => format!("progress gone {}", names(ids)),
            Self::ProgressRefused(ids) => format!("progress refused {}", names(ids)),
            Self::Line(w, _) => format!(
                "status line of {} in message {}",
                w.turn.0,
                w.message.as_deref().unwrap_or("(new)")
            ),
            Self::ProgressRemoved(ids) => format!("progress removed {}", names(ids)),
            Self::TopicPosted(id, _) => format!("topic posted {}", id.0),
            Self::TopicUnsent(id) => format!("topic unsent {}", id.0),
            Self::TopicFailed(id, _) => format!("topic failed {}", id.0),
            Self::TopicUnacknowledged(id) => format!("topic unacknowledged {}", id.0),
            Self::TopicCreated(id, _) => format!("topic created {}", id.0),
            Self::TopicAssignFailed(id, _) => format!("topic owner failed {}", id.0),
            Self::Shown(id, _) => shown_operation(id),
        }
    }

    fn record(&self, core: &mut Core, now: Timestamp) -> Result<(), CoreError> {
        match self.clone() {
            Self::Published(id, message) => core.delivery_published(now, &id, message),
            Self::Unsent(id) => core.delivery_unsent(now, &id),
            Self::Unacknowledged(id) => core.delivery_unacknowledged(now, &id),
            Self::Progress(ids, message) => core.progress_published(now, &ids, message.as_deref()),
            Self::ProgressUnsent(ids) => core.progress_unsent(now, &ids),
            Self::ProgressUnacknowledged(ids) => core.progress_unacknowledged(now, &ids),
            Self::ProgressGone(ids, message) => core.progress_gone(now, &ids, &message),
            Self::ProgressRefused(ids) => core.progress_refused(now, &ids),
            Self::Line(w, end) => core.status_written(now, &w, end),
            Self::ProgressRemoved(ids) => core.progress_removed(now, &ids),
            Self::TopicPosted(id, thread) => core.topic_posted(now, &id, thread),
            Self::TopicUnsent(id) => core.topic_unsent(now, &id),
            Self::TopicFailed(id, reason) => core.topic_failed(now, &id, reason),
            Self::TopicUnacknowledged(id) => core.topic_unacknowledged(now, &id),
            Self::TopicCreated(id, thread) => core.topic_created(now, &id, thread),
            Self::TopicAssignFailed(id, error) => core.topic_assign_failed(now, &id, error),
            Self::Shown(id, stage) => core.surface_receipt_shown(now, &id, stage),
        }
    }
}

fn names(ids: &[DeliveryId]) -> String {
    let ids: Vec<&str> = ids.iter().map(|id| id.0.as_str()).collect();
    ids.join(" ")
}

/// The operation of a final reaction's record.
fn shown_operation(id: &OriginalId) -> String {
    format!("shown {}", id.0)
}

/// The send loop: woken by every core change.
#[allow(clippy::too_many_lines)]
pub(crate) fn run(
    handle: &HostHandle,
    config: &Config,
    flag: &Flag,
    settings: &Settings,
    mut copies: Copies,
) {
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
    // Pictures, videos and sounds refused as such, owed again as documents.
    let mut as_document: BTreeSet<DeliveryId> = BTreeSet::new();
    let mut edits = Edits::default();
    let mut format = Format::default();
    let mut icons_at: Option<Instant> = None;
    let mut reports: PendingReports<Known> = PendingReports::new();
    let mut seen = wake.seen();
    let mut opening: Option<Opening> = None;
    loop {
        opened(&mut opening, &mut account, &mut format, &mut reports);
        // A result Telegram gave and the core has not recorded comes first:
        // only its record is retried, and nothing new is written before it.
        match record(handle, &mut reports) {
            Some(true) => {}
            Some(false) => {
                seen = wake.wait(seen, Duration::from_millis(100));
                continue;
            }
            None => return,
        }
        if !copies.look(handle) {
            return;
        }
        // What the person wrote in the app, before any answer.
        let wait = loop {
            match copy(
                handle,
                config,
                &mut copies,
                true,
                &mut Sender {
                    pace: &mut pace,
                    account: &mut account,
                    format: &mut format,
                    as_document: &mut as_document,
                },
            ) {
                Copied::Sent => {}
                Copied::Later => break true,
                Copied::Nothing => break false,
            }
        };
        // A text that may still prove to be the answer waits for that, and one
        // whose message is on its way for its id.
        let (early, pending): (Vec<_>, Vec<_>) = call(handle, |core, now| {
            (core.pending_deliveries(Surface::Telegram).into_iter())
                .partition(|d| core.progress_waits(d, now))
        })
        .unwrap_or_default();
        let mut pending = pending;
        pending.retain(|d| !opening.as_ref().is_some_and(|o| o.holds(d)));
        let mut held = wait;
        let mut together: BTreeSet<DeliveryId> = BTreeSet::new();
        let replies_owed = (pending.iter()).any(|d| d.progress.is_none() || !edits.wait());
        for d in pending {
            // An edit that waits holds no other message, least of all an answer.
            if together.contains(&d.id) || d.progress.is_some() && edits.wait() {
                continue;
            }
            if account.held().is_some() || !pace.reply() || !account.write(false) {
                held = true;
                break;
            }
            if d.progress.is_some() {
                match progress(
                    handle,
                    config,
                    &d.id,
                    &mut edits,
                    &mut account,
                    &mut format,
                    &mut reports,
                ) {
                    Some(Ok(ids)) => together.extend(ids),
                    Some(Err(())) => {
                        held = true;
                        break;
                    }
                    None => return,
                }
                continue;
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
            let Some((sent, misread)) = write(
                handle,
                config,
                &d,
                &wording(handle, &d),
                &mut format,
                as_document.contains(&d.id),
            ) else {
                // Refused as what it is, which proves it unpublished: owed
                // again, first, as a document; that POST asks the
                // pacing and the bot's budget like any other (review of
                // #1777, round 2).
                // Held until recorded (review of #1777, round 4): a
                // failed record is retried alone, the file is not
                // posted again for it.
                as_document.insert(d.id.clone());
                reports.hold(Known::Unsent(d.id.clone()));
                if record(handle, &mut reports).is_none() {
                    return;
                }
                held = true;
                break;
            };
            limit(&mut account, &sent);
            as_document.remove(&d.id);
            let id = d.id.clone();
            // Known not written: no connection, or a refusal for the rate limit
            // or for the format.
            let unsent =
                misread || matches!(sent, Sent::Refused | Sent::Answered { status: 429, .. });
            reports.hold(match sent {
                Sent::Answered { status: 200, body } => {
                    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    let message = v["result"]["message_id"].as_i64().map(|m| m.to_string());
                    Known::Published(id, message)
                }
                _ if unsent => Known::Unsent(id),
                // It may have reached Telegram (a relay 502 after Telegram
                // took it, a lost answer, another refusal): never sent again
                // by itself; the human resolves it.
                _ => Known::Unacknowledged(id),
            });
            let Some(recorded) = record(handle, &mut reports) else {
                return;
            };
            if unsent || !recorded {
                // Owed again, first: no later part goes out before it.
                held = true;
                break;
            }
        }
        // The rest of the app's: one at a time, so an answer of this topic
        // that comes meanwhile goes before it.
        if !replies_owed && !held {
            held = match copy(
                handle,
                config,
                &mut copies,
                false,
                &mut Sender {
                    pace: &mut pace,
                    account: &mut account,
                    format: &mut format,
                    as_document: &mut as_document,
                },
            ) {
                Copied::Sent => copies.owes(),
                Copied::Later => true,
                Copied::Nothing => false,
            };
        }
        // What came after its turn, which TeleDaimon shows: it holds nothing.
        let mut soon = None;
        if !replies_owed && !held {
            let limited;
            (soon, limited) = copies.give(handle, flag, || {
                account.held().is_none() && pace.reply() && account.write(false)
            });
            if let Some(ms) = limited {
                account.rate_limited(ms.div_ceil(1_000));
            }
        }
        // A created topic whose owner is not recorded yet: only the record
        // is retried (nothing is written to Telegram).
        for t in call(handle, |core, _| {
            core.pending_topic_assignments(Surface::Telegram)
        })
        .unwrap_or_default()
        {
            if !assign_owner(handle, config, flag, &t, &mut reports) {
                held = true;
                break;
            }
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
                    held |= create_topic(handle, config, flag, &t, &mut account, &mut reports);
                }
            }
        }
        // A name the person changed in Telegram itself.
        name_told(config, flag, settings);
        // A rename the person asked for (#1825), with the same send control.
        if !replies_owed
            && !held
            && let Some(r) = settings.get().rename
            && !(looks_up(&r) && waits(icons_at))
        {
            if account.held().is_some() || !pace.reply() || !account.write(false) {
                held = true;
            } else {
                held |= rename(
                    handle,
                    config,
                    flag,
                    settings,
                    &r,
                    &mut account,
                    &mut icons_at,
                );
            }
        }
        // An icon the person changed in Telegram itself.
        if !replies_owed && !held {
            held |= icon_named(config, settings, &mut pace, &mut account, &mut icons_at);
        }
        // Answers that also stand in a progress message, out of it.
        if !replies_owed && !held && !edits.wait() {
            let removals = call(handle, |core, _| core.progress_removals(Surface::Telegram))
                .unwrap_or_default();
            for r in removals {
                if account.held().is_some() || !may_project(&mut pace, &mut account) {
                    held = true;
                    break;
                }
                if !take_out(config, &r, &mut edits, &mut account, &mut format) {
                    held = true;
                    break;
                }
                reports.hold(Known::ProgressRemoved(r.deliveries));
                match record(handle, &mut reports) {
                    Some(true) => {}
                    Some(false) => {
                        held = true;
                        break;
                    }
                    None => return,
                }
            }
        }
        // The last line of a progress message: state, time and tools.
        if !replies_owed && !held && !edits.wait() {
            let lines = call(handle, |core, now| {
                core.status_writes(Surface::Telegram, now)
            })
            .unwrap_or_default();
            for w in lines {
                if w.message.is_none() && opening.is_some() {
                    continue;
                }
                if account.held().is_some() || !may_project(&mut pace, &mut account) {
                    held = true;
                    break;
                }
                if w.message.is_none() {
                    let shown = w.clone();
                    match call(handle, move |core, now| core.status_writing(now, &shown)) {
                        Some(Ok(())) => opening = Some(Opening::send(config, w, &format)),
                        Some(Err(e)) => {
                            eprintln!("daimon-entry: a status line not marked: {e}");
                            held = true;
                            break;
                        }
                        None => return,
                    }
                    continue;
                }
                match line(
                    handle,
                    config,
                    w,
                    &mut edits,
                    &mut account,
                    &mut format,
                    &mut reports,
                ) {
                    Some(true) => {}
                    Some(false) => {
                        held = true;
                        break;
                    }
                    None => return,
                }
            }
        }
        // What the person sees of their own messages: never while a reply or
        // a topic is owed, never in a rate limit.
        if !replies_owed && !held {
            if account.held().is_some() {
                held = true;
            } else {
                held |= project(
                    handle,
                    config,
                    &mut shown,
                    &mut pace,
                    &mut account,
                    &mut reports,
                );
            }
        }
        let timeout = if held || !early.is_empty() || opening.is_some() {
            Duration::from_millis(100)
        } else if edits.wait() {
            Duration::from_secs(1)
        } else if shown.typing.is_some() {
            TYPING_EVERY
                .saturating_sub(shown.typing.map_or(TYPING_EVERY, |t| t.elapsed()))
                .max(Duration::from_millis(100))
        } else {
            Duration::from_secs(1)
        };
        seen = wake.wait(seen, soon.map_or(timeout, |s| s.min(timeout)));
    }
}

/// Edits of progress messages with no answer that tells, in a row. Made again
/// they change nothing, so they are until one is answered, each later than the
/// one before.
#[derive(Default)]
struct Edits {
    failed: u32,
    again: Option<Instant>,
}

impl Edits {
    fn wait(&self) -> bool {
        self.again.is_some_and(|t| Instant::now() < t)
    }

    fn answered(&mut self, answer: &Edited) {
        *self = if matches!(answer, Edited::Unknown) {
            let pause = Duration::from_secs(1 << self.failed.min(5)).min(EDIT_AGAIN);
            Self {
                failed: self.failed + 1,
                again: Some(Instant::now() + pause),
            }
        } else {
            Self::default()
        };
    }
}

/// How long the first message of what a turn is writing waits for its answer:
/// longer than the relay waits for Telegram (20 s), for without its id it can
/// be neither edited nor deleted.
const OPENING_WAIT: Duration = Duration::from_secs(25);

/// That message on its way, on a thread of its own: meanwhile the texts of its
/// turn wait to go into it, and nothing else does.
struct Opening {
    w: StatusWrite,
    body: Value,
    answer: mpsc::Receiver<Sent>,
}

impl Opening {
    fn send(config: &Config, w: StatusWrite, format: &Format) -> Self {
        let mut body = place(&w.to);
        format.put(&mut body, &Wording::Markdown(w.made_of.clone()), &w.text);
        body["disable_notification"] = json!(true);
        let (tx, answer) = mpsc::channel();
        let (config, bytes) = (config.clone(), body.to_string());
        std::thread::spawn(move || {
            let _ = tx.send(post(
                &config,
                "sendMessage",
                "application/json",
                bytes.as_bytes(),
                OPENING_WAIT,
            ));
        });
        Self { w, body, answer }
    }

    fn holds(&self, d: &Delivery) -> bool {
        d.progress.is_some() && d.turn.as_ref() == Some(&self.w.turn)
    }
}

/// Takes the answer of the message on its way, once there is one.
fn opened(
    opening: &mut Option<Opening>,
    account: &mut Account,
    format: &mut Format,
    reports: &mut PendingReports<Known>,
) {
    let sent = match opening.as_ref().map(|o| o.answer.try_recv()) {
        None | Some(Err(mpsc::TryRecvError::Empty)) => return,
        Some(Ok(sent)) => Some(sent),
        Some(Err(mpsc::TryRecvError::Disconnected)) => None,
    };
    let (Some(o), Some(sent)) = (opening.take(), sent) else {
        return;
    };
    limit(account, &sent);
    let misread = format.is_refused(&o.body, &o.w.text, &sent);
    let end = match (edited(&sent), new_message(&sent)) {
        _ if misread => StatusEnd::Unsent,
        (Edited::Done, Some(message)) => StatusEnd::Sent(message),
        (Edited::Later | Edited::Refused(_), _) => StatusEnd::Unsent,
        // Perhaps there, and nobody can say which it is: no other is sent.
        _ => return,
    };
    reports.hold(Known::Line(o.w, end));
}

/// The answer to an edit, or to a deletion, of a progress message.
enum Edited {
    /// It holds the text (or it did already).
    Done,
    /// There is no such message.
    Gone,
    /// Not now: a rate limit, or no connection.
    Later,
    /// No answer that tells.
    Unknown,
    /// Refused for good.
    Refused(u16),
}

fn edited(sent: &Sent) -> Edited {
    match sent {
        Sent::Answered { status: 200, .. } => Edited::Done,
        Sent::Answered { status: 429, .. } | Sent::Refused => Edited::Later,
        Sent::Answered { status, body } if (400..500).contains(status) => {
            let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            let why = v["description"].as_str().unwrap_or("").to_lowercase();
            if why.contains("message is not modified") {
                Edited::Done
            } else if why.contains("message to edit not found")
                || why.contains("message to delete not found")
            {
                Edited::Gone
            } else {
                Edited::Refused(*status)
            }
        }
        _ => Edited::Unknown,
    }
}

/// The id of the message that this answer says was sent.
fn new_message(sent: &Sent) -> Option<String> {
    let Sent::Answered { status: 200, body } = sent else {
        return None;
    };
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    v["result"]["message_id"].as_i64().map(|m| m.to_string())
}

/// Where a progress message is, to edit or to delete it.
fn standing(to: &ReturnAddress, message: &str) -> Value {
    json!({
        "chat_id": to.conversation.split_once(':').map_or("0", |(c, _)| c).parse::<i64>().unwrap_or(0),
        "message_id": message.parse::<i64>().unwrap_or(0),
    })
}

/// Adds this text, and those due after it, to the turn's progress message
/// (#1931): silently, for the answer is what notifies. Which texts it wrote,
/// an error when the caller must wait, `None` when the core is gone.
fn progress(
    handle: &HostHandle,
    config: &Config,
    id: &DeliveryId,
    edits: &mut Edits,
    account: &mut Account,
    format: &mut Format,
    reports: &mut PendingReports<Known>,
) -> Option<Result<Vec<DeliveryId>, ()>> {
    let id = id.clone();
    let write = call(handle, move |core, now| {
        let write = core.progress_write(&id, now)?;
        Some(
            core.progress_sending(now, &write.deliveries, write.message.as_deref())
                .map(|()| write),
        )
    })?;
    let write = match write {
        Some(Ok(write)) => write,
        // Changed since it was read.
        None => return Some(Ok(Vec::new())),
        Some(Err(e)) => {
            eprintln!("daimon-entry: a progress text not marked sending: {e}");
            return Some(Err(()));
        }
    };
    let ids = write.deliveries;
    let mut body = write
        .message
        .as_ref()
        .map_or_else(|| place(&write.to), |m| standing(&write.to, m));
    format.put(&mut body, &Wording::Markdown(write.made_of), &write.text);
    let method = if write.message.is_some() {
        "editMessageText"
    } else {
        body["disable_notification"] = json!(true);
        "sendMessage"
    };
    let bytes = body.to_string();
    let sent = post(
        config,
        method,
        "application/json",
        bytes.as_bytes(),
        TEXT_WAIT,
    );
    limit(account, &sent);
    let misread = format.is_refused(&body, &write.text, &sent);
    let known = if let Some(message) = write.message {
        let answer = if misread {
            Edited::Later
        } else {
            edited(&sent)
        };
        edits.answered(&answer);
        match answer {
            Edited::Done => Known::Progress(ids.clone(), Some(message)),
            Edited::Gone => Known::ProgressGone(ids.clone(), message),
            Edited::Later | Edited::Unknown => Known::ProgressUnsent(ids.clone()),
            Edited::Refused(status) => {
                eprintln!("daimon-entry: progress message {message} not edited ({status})");
                Known::ProgressRefused(ids.clone())
            }
        }
    } else {
        match sent {
            _ if misread => Known::ProgressUnsent(ids.clone()),
            Sent::Answered { status: 200, .. } => Known::Progress(ids.clone(), new_message(&sent)),
            Sent::Refused | Sent::Answered { status: 429, .. } => {
                Known::ProgressUnsent(ids.clone())
            }
            _ => Known::ProgressUnacknowledged(ids.clone()),
        }
    };
    let settled = matches!(
        known,
        Known::Progress(..) | Known::ProgressUnacknowledged(_)
    ) || edits.wait();
    reports.hold(known);
    let recorded = record(handle, reports)?;
    Some(if settled && recorded {
        Ok(ids)
    } else {
        Err(())
    })
}

/// Takes the answer out of a progress message. False when it is to be tried
/// again; a message that cannot be changed any more is left as it is.
fn take_out(
    config: &Config,
    r: &ProgressRemoval,
    edits: &mut Edits,
    account: &mut Account,
    format: &mut Format,
) -> bool {
    let mut body = standing(&r.to, &r.message);
    let method = if let Some(text) = &r.text {
        format.put(&mut body, &Wording::Markdown(r.made_of.clone()), text);
        "editMessageText"
    } else {
        "deleteMessage"
    };
    let bytes = body.to_string();
    let sent = post(
        config,
        method,
        "application/json",
        bytes.as_bytes(),
        PROJECTION_WAIT,
    );
    limit(account, &sent);
    let misread = (r.text.as_ref()).is_some_and(|text| format.is_refused(&body, text, &sent));
    let answer = if misread {
        Edited::Later
    } else {
        edited(&sent)
    };
    edits.answered(&answer);
    match answer {
        Edited::Done | Edited::Gone => true,
        Edited::Later | Edited::Unknown => false,
        Edited::Refused(status) => {
            eprintln!(
                "daimon-entry: the answer stays in progress message {} ({status})",
                r.message
            );
            true
        }
    }
}

/// Shows, renews or takes out the status line of a progress message. False
/// when the caller must wait, `None` when the core is gone.
fn line(
    handle: &HostHandle,
    config: &Config,
    w: StatusWrite,
    edits: &mut Edits,
    account: &mut Account,
    format: &mut Format,
    reports: &mut PendingReports<Known>,
) -> Option<bool> {
    if w.shows {
        let shown = w.clone();
        if let Err(e) = call(handle, move |core, now| core.status_writing(now, &shown))? {
            eprintln!("daimon-entry: a status line not marked: {e}");
            return Some(false);
        }
    }
    // One that holds nothing else is deleted.
    let mut body = standing(&w.to, w.message.as_deref().unwrap_or_default());
    let method = if w.text.is_empty() {
        "deleteMessage"
    } else {
        format.put(&mut body, &Wording::Markdown(w.made_of.clone()), &w.text);
        "editMessageText"
    };
    let bytes = body.to_string();
    let sent = post(
        config,
        method,
        "application/json",
        bytes.as_bytes(),
        PROJECTION_WAIT,
    );
    limit(account, &sent);
    let misread = format.is_refused(&body, &w.text, &sent);
    let answer = if misread {
        Edited::Later
    } else {
        edited(&sent)
    };
    edits.answered(&answer);
    let end = match answer {
        Edited::Done => StatusEnd::Done,
        Edited::Gone => StatusEnd::Never,
        Edited::Refused(status) => {
            eprintln!(
                "daimon-entry: status line of message {} not written ({status})",
                w.message.as_deref().unwrap_or_default()
            );
            StatusEnd::Never
        }
        // One to take out is owed still; one to show comes with the next.
        Edited::Later | Edited::Unknown => return Some(false),
    };
    reports.hold(Known::Line(w, end));
    record(handle, reports)
}

/// Creates one topic this conversation asked for. True when it waits for
/// a later pass (a rate limit, no connection, a result not recorded yet).
fn create_topic(
    handle: &HostHandle,
    config: &Config,
    flag: &Flag,
    t: &TopicCreation,
    account: &mut Account,
    reports: &mut PendingReports<Known>,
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
    let (known, wait) = match sent {
        Sent::Answered { status: 200, body } => {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            match v["result"]["message_thread_id"].as_i64() {
                // It exists, with this identity, whatever happens next:
                // durable before its owner is recorded, so a failed record
                // is retried alone and the topic is never created again.
                Some(thread) => (Known::TopicPosted(id, thread.to_string()), false),
                None => (Known::TopicUnacknowledged(id), false),
            }
        }
        // The 429 holds every write of the bot (`limit` above).
        Sent::Answered { status: 429, .. } | Sent::Refused => (Known::TopicUnsent(id), true),
        // Refused by Telegram or the relay: nothing was created.
        Sent::Answered { status, body } if (400..500).contains(&status) => {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let reason = v["description"]
                .as_str()
                .map_or_else(|| format!("status {status}"), str::to_string);
            (Known::TopicFailed(id, reason), false)
        }
        // It may exist: never posted again.
        _ => (Known::TopicUnacknowledged(id), false),
    };
    let posted = match &known {
        Known::TopicPosted(_, thread) => Some(thread.clone()),
        _ => None,
    };
    reports.hold(known);
    match record(handle, reports) {
        Some(true) => {}
        // Held: recorded on a later pass, and its owner then.
        Some(false) | None => return true,
    }
    if let Some(thread) = posted {
        let mut posted = t.clone();
        posted.state = TopicCreationState::Posted {
            thread,
            at: Timestamp(now()),
            assign_error: None,
        };
        return !assign_owner(handle, config, flag, &posted, reports);
    }
    wait
}

/// Renames the topic (`editForumTopic`), tells the person how it went,
/// once, and settles the rename (#1825, #1846). The writer claims that exact
/// rename before it posts, so a rename that another command replaced, or one
/// already claimed, is never posted; one claimed and never answered (a
/// restart in between) is told as uncertain, never posted again and never
/// taken as done because a name matches. The new name is registered with the
/// flag store apart from the call, again on later passes until it is; the
/// rename is settled only then. True when it waits for a later pass.
fn rename(
    handle: &HostHandle,
    config: &Config,
    flag: &Flag,
    settings: &Settings,
    r: &Rename,
    account: &mut Account,
    icons_at: &mut Option<Instant>,
) -> bool {
    // Which icon it is, before anything is claimed: nothing changes yet.
    let icon = match r.icon.as_ref().filter(|_| looks_up(r)) {
        None => None,
        Some(asked) => match icons(config, account) {
            Icons::Later => {
                *icons_at = Some(Instant::now());
                return true;
            }
            Icons::Refused(why) => {
                let _ = amend(settings, &r.key, |x| {
                    x.outcome = Some(Outcome::Refused { why });
                });
                return true;
            }
            Icons::Are(icons) => match chosen_icon(&icons, asked) {
                Ok(icon) => Some(icon),
                Err(why) => {
                    let _ = amend(settings, &r.key, |x| {
                        x.outcome = Some(Outcome::Refused { why });
                    });
                    return true;
                }
            },
        },
    };
    let r = if r.outcome.is_some() {
        r.clone()
    } else if r.posting {
        match amend(settings, &r.key, |x| x.outcome = Some(Outcome::Uncertain)) {
            Some(r) => r,
            None => return true,
        }
    } else {
        let mut claimed = false;
        let took = settings.update(|c| {
            if let Some(x) = c
                .rename
                .as_mut()
                .filter(|x| x.key == r.key && !x.posting && x.outcome.is_none())
            {
                x.posting = true;
                claimed = true;
            }
        });
        if took.is_err() || !claimed {
            return true;
        }
        let (chat, thread) = config.conversation.telegram().unwrap_or((0, 0));
        let mut body = json!({ "chat_id": chat, "message_thread_id": thread });
        match &icon {
            Some(icon) => body["icon_custom_emoji_id"] = json!(icon.id),
            None => body["name"] = json!(r.name),
        }
        let sent = post(
            config,
            "editForumTopic",
            "application/json",
            body.to_string().as_bytes(),
            TEXT_WAIT,
        );
        limit(account, &sent);
        let outcome = match sent {
            Sent::Answered { status: 200, .. } => Outcome::Renamed,
            // Proven not posted: asked again on a later pass.
            Sent::Answered { status: 429, .. } | Sent::Refused => {
                let _ = amend(settings, &r.key, |x| x.posting = false);
                return true;
            }
            Sent::Answered { status, body } if (400..500).contains(&status) => {
                let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let why = v["description"]
                    .as_str()
                    .map_or_else(|| format!("status {status}"), str::to_string);
                // It has that name already, as after a rename whose answer
                // was lost: what the person asked is so.
                if why.contains("TOPIC_NOT_MODIFIED") {
                    Outcome::Renamed
                } else {
                    Outcome::Refused { why }
                }
            }
            _ => Outcome::Uncertain,
        };
        let renamed = outcome == Outcome::Renamed;
        let name = r.name.clone();
        let kept = settings.update(|c| {
            if let Some(x) = c.rename.as_mut().filter(|x| x.key == r.key) {
                x.outcome = Some(outcome);
                if renamed && icon.is_some() {
                    c.icon = icon;
                } else if renamed {
                    c.name = Some(name);
                }
            }
        });
        // Not recorded: told as uncertain on the next pass, never posted again.
        match kept.ok().and_then(|c| c.rename).filter(|x| x.key == r.key) {
            Some(r) => r,
            None => return true,
        }
    };
    settle_rename(handle, config, flag, settings, r)
}

/// What follows once it is known how the rename went: the new name registered,
/// the person told, and the rename settled. True when it waits for a later pass.
pub(crate) fn settle_rename(
    handle: &HostHandle,
    config: &Config,
    flag: &Flag,
    settings: &Settings,
    mut r: Rename,
) -> bool {
    let renamed = r.outcome == Some(Outcome::Renamed);
    if renamed && !r.registered {
        // The other entries of this engine ask it by its new name (#1778):
        // the one it has now, which the person may have changed since.
        let name = settings.get().name.unwrap_or_else(|| r.name.clone());
        match flag
            .with(|s| s.rename_conversation(&ConversationKey::new(&config.conversation.id), &name))
        {
            Some(Ok(())) => match amend(settings, &r.key, |x| x.registered = true) {
                Some(next) => r = next,
                None => return true,
            },
            Some(Err(e)) => eprintln!("daimon-entry: the new name is not registered yet: {e}"),
            None => {}
        }
    }
    if !r.told {
        let text = match &r.outcome {
            outcome if r.icon.is_some() => {
                icon_told(outcome.as_ref(), settings.get().icon.as_ref())
            }
            Some(Outcome::Renamed) => format!("Topic renamed to \"{}\".", r.name),
            Some(Outcome::Refused { why }) => format!("The topic was not renamed: {why}."),
            _ => format!(
                "The rename to \"{}\" may or may not have reached Telegram: look at the topic's name; it is not sent again.",
                r.name
            ),
        };
        if !tell_renamed(handle, &r, text) {
            return true;
        }
        match amend(settings, &r.key, |x| x.told = true) {
            Some(next) => r = next,
            None => return true,
        }
    }
    if renamed && !r.registered {
        return true;
    }
    settings
        .update(|c| {
            if c.rename.as_ref().is_some_and(|x| x.key == r.key) {
                c.rename = None;
            }
            c.renamed = Some(r.key.clone());
        })
        .is_err()
}

/// The icons Telegram gives topics.
enum Icons {
    Are(Vec<Icon>),
    /// Not now.
    Later,
    /// It does not give them, and why.
    Refused(String),
}

/// Asks Telegram for them.
fn icons(config: &Config, account: &mut Account) -> Icons {
    let sent = post(
        config,
        "getForumTopicIconStickers",
        "application/json",
        b"{}",
        TEXT_WAIT,
    );
    limit(account, &sent);
    match sent {
        Sent::Answered { status: 200, body } => {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let all = v["result"].as_array().into_iter().flatten();
            let icon = |s: &Value| {
                Some(Icon {
                    id: s["custom_emoji_id"].as_str()?.to_string(),
                    emoji: Some(s["emoji"].as_str()?.to_string()),
                })
            };
            Icons::Are(all.filter_map(icon).collect())
        }
        Sent::Answered { status, body } if status != 429 && (400..500).contains(&status) => {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let why = v["description"].as_str().unwrap_or("no reason given");
            Icons::Refused(format!("Telegram's icons could not be read ({why})"))
        }
        _ => Icons::Later,
    }
}

/// The icon a person asked for, or which there are.
fn chosen_icon(icons: &[Icon], asked: &str) -> Result<Icon, String> {
    // The same emoji is written with and without its presentation mark.
    let plain = |s: &str| s.replace('\u{fe0f}', "");
    if matches!(asked.to_lowercase().as_str(), "default" | "reset") {
        return Ok(Icon {
            id: String::new(),
            emoji: Some(String::new()),
        });
    }
    let named = |i: &&Icon| i.emoji.as_deref().is_some_and(|e| plain(e) == plain(asked));
    icons.iter().find(named).cloned().ok_or_else(|| {
        let all: Vec<&str> = icons.iter().filter_map(|i| i.emoji.as_deref()).collect();
        format!(
            "/icon takes `default` or one of Telegram's icons for topics: {}",
            all.join(" ")
        )
    })
}

/// What the person is told of a change of icon.
fn icon_told(outcome: Option<&Outcome>, icon: Option<&Icon>) -> String {
    match outcome {
        Some(Outcome::Renamed) => match icon.and_then(|i| i.emoji.as_deref()) {
            Some(emoji) if !emoji.is_empty() => format!("Topic icon changed to {emoji}."),
            _ => "The topic has its default icon again.".into(),
        },
        Some(Outcome::Refused { why }) => format!("The icon was not changed: {why}."),
        _ => "The change of icon may or may not have reached Telegram: look at the topic; it is not sent again.".into(),
    }
}

/// How long an icon that could not be looked up waits for the next try.
const ICON_AGAIN: Duration = Duration::from_secs(60);

fn waits(looked: Option<Instant>) -> bool {
    looked.is_some_and(|t| t.elapsed() < ICON_AGAIN)
}

/// Whether this one must first know which icon was asked for.
fn looks_up(r: &Rename) -> bool {
    r.icon.is_some() && r.outcome.is_none() && !r.posting
}

/// The name the person gave in Telegram's own interface is told to the other
/// entries and the app.
fn name_told(config: &Config, flag: &Flag, settings: &Settings) {
    let chosen = settings.get();
    if let Some(name) = chosen.name.filter(|_| chosen.register) {
        let key = ConversationKey::new(&config.conversation.id);
        match flag.with(|s| s.rename_conversation(&key, &name)) {
            Some(Ok(())) => {
                let _ = settings.update(|c| {
                    if c.name.as_ref() == Some(&name) {
                        c.register = false;
                    }
                });
            }
            Some(Err(e)) => eprintln!("daimon-entry: the new name is not registered yet: {e}"),
            None => {}
        }
    }
}

/// The icon the person gave there is looked up for `/status`. True when it
/// must wait for its turn to ask.
fn icon_named(
    config: &Config,
    settings: &Settings,
    pace: &mut Pace,
    account: &mut Account,
    looked: &mut Option<Instant>,
) -> bool {
    let Some(icon) = settings.get().icon.filter(|i| i.emoji.is_none()) else {
        return false;
    };
    if waits(*looked) {
        return false;
    }
    if account.held().is_some() || !may_project(pace, account) {
        return true;
    }
    *looked = Some(Instant::now());
    let emoji = match icons(config, account) {
        Icons::Later => return false,
        Icons::Refused(_) => String::new(),
        Icons::Are(all) => (all.into_iter())
            .find(|i| i.id == icon.id)
            .and_then(|i| i.emoji)
            .unwrap_or_default(),
    };
    *looked = None;
    let _ = settings.update(|c| {
        if let Some(i) = c.icon.as_mut().filter(|i| i.id == icon.id) {
            i.emoji = Some(emoji);
        }
    });
    false
}

/// Changes the outstanding rename if it is still this one: what it is
/// then, `None` when it is not or that could not be written.
pub(crate) fn amend(settings: &Settings, key: &str, f: impl FnOnce(&mut Rename)) -> Option<Rename> {
    settings
        .update(|c| {
            if let Some(x) = c.rename.as_mut().filter(|x| x.key == key) {
                f(x);
            }
        })
        .ok()
        .and_then(|c| c.rename)
        .filter(|x| x.key == key)
}

/// Tells the person the rename's outcome, once (under its own key). True
/// once told.
fn tell_renamed(handle: &HostHandle, r: &Rename, text: String) -> bool {
    let key = format!("{}:renamed", r.key);
    let address = r.reply.clone();
    let told = call(handle, move |core, now| {
        core.apply_once(now, &key, |core, now| core.notify(now, address, text))
            .map(|_| ())
    });
    matches!(told, Some(Ok(())))
}

/// Records a created topic as the new engine's before anyone hears of it.
/// A failure keeps it created and is retried on a later pass; a repeated
/// failure for the same reason is not recorded again. False when what it
/// learned is held, not recorded yet.
pub(crate) fn assign_owner(
    handle: &HostHandle,
    config: &Config,
    flag: &Flag,
    t: &TopicCreation,
    reports: &mut PendingReports<Known>,
) -> bool {
    let TopicCreationState::Posted {
        thread,
        assign_error,
        ..
    } = &t.state
    else {
        return true;
    };
    let chat = config
        .conversation
        .id
        .split_once(':')
        .map_or("0", |(c, _)| c);
    let key = ConversationKey::new(format!("{chat}:{thread}"));
    // Its name too, where somebody opens the entry it has not yet (#1778): a
    // request to it by name waits for that entry. Where nobody does, it has
    // no name until its entry says it, and such a request is declined at once.
    // In the app alone nothing else shows it: it is always written down, or
    // whoever opens entries would not find it later.
    let recorded = |s: &mut daimon_engine_flag::FlagStore| {
        s.assign(&key, Engine::New, now())?;
        if config.app_home.is_some() || s.opener_works(now()).unwrap_or(false) {
            s.register_conversation(&key, &t.name, now())?;
        }
        Ok::<_, daimon_engine_flag::FlagError>(())
    };
    let error = match flag.with(recorded) {
        Some(Ok(())) => {
            reports.hold(Known::TopicCreated(t.id.clone(), thread.clone()));
            return record(handle, reports).unwrap_or(false);
        }
        Some(Err(e)) => format!("{e}; the old engine may serve it meanwhile"),
        None => "the flag store could not be read".to_string(),
    };
    if assign_error.as_ref() == Some(&error) {
        return true;
    }
    eprintln!(
        "daimon-entry: topic {} created, owner not recorded: {error}",
        t.id.0
    );
    reports.hold(Known::TopicAssignFailed(t.id.clone(), error));
    record(handle, reports).unwrap_or(false)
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
    reports: &mut PendingReports<Known>,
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
        // Shown already, its record held: never written again for it.
        if reports.holds(&shown_operation(&r.original)) {
            continue;
        }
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
                    // #1777, round 2). Held until recorded (round 4): a
                    // failed record is retried alone, never shown again.
                    reports.hold(Known::Shown(r.original.clone(), r.stage));
                    shown.follow.remove(&r.original);
                    shown.stage.remove(&r.original);
                    match record(handle, reports) {
                        Some(true) => {}
                        Some(false) => held = true,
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
    let url = format!(
        "{}/{method}",
        config.telegram.as_deref().unwrap_or_default()
    );
    refused(http::post(&url, &[("Content-Type", kind)], body, wait))
}

/// What the relay could not begin to send (it made no connection to Telegram,
/// so nothing was written) is what no relay took. Only its own word for it
/// counts: any other 502 may have arrived.
fn refused(sent: Sent) -> Sent {
    let not_sent = matches!(&sent, Sent::Answered { status: 502, body }
        if serde_json::from_slice::<Value>(body).is_ok_and(|v| v["relay"] == "not_sent"));
    if not_sent { Sent::Refused } else { sent }
}

/// The buttons of what `/pending` shows, and of `/status`, as it stands when it is sent.
fn buttons(handle: &HostHandle, config: &Config, d: &Delivery) -> Option<Value> {
    // A text of more parts carries them under the first, which names it; a
    // press in another chat would reach no list of this conversation.
    if d.destination.conversation != config.conversation.id {
        return None;
    }
    if d.kind != daimon_core::model::DeliveryKind::Notice || d.turn.is_some() || d.part != 0 {
        return None;
    }
    let view = crate::pending::view(&d.text)?;
    let conv = daimon_core::ids::ConversationId::new(&config.conversation.id);
    call(handle, move |core, _| {
        crate::pending::buttons(core, &conv, &view)
    })?
}

/// What a write of the loop needs beside the text.
struct Sender<'a> {
    pace: &'a mut Pace,
    account: &'a mut Account,
    format: &'a mut Format,
    as_document: &'a mut BTreeSet<DeliveryId>,
}

/// One POST of a delivery, its text or its file. With it, whether its format was refused; `None` where
/// the file is refused as what it is.
fn write(
    handle: &HostHandle,
    config: &Config,
    d: &Delivery,
    wording: &Wording,
    format: &mut Format,
    document: bool,
) -> Option<(Sent, bool)> {
    if let Some(file) = &d.file {
        return send_file(handle, config, d, file, document).map(|sent| (sent, false));
    }
    let mut body = address(d);
    format.put(&mut body, wording, &d.text);
    if let Some(buttons) = buttons(handle, config, d) {
        body["reply_markup"] = buttons;
    }
    let bytes = body.to_string();
    let sent = post(
        config,
        "sendMessage",
        "application/json",
        bytes.as_bytes(),
        TEXT_WAIT,
    );
    let misread = format.is_refused(&body, &d.text, &sent);
    Some((sent, misread))
}

/// What became of asking for the next copy.
enum Copied {
    Sent,
    /// It waits: for the pacing, the budget, or to be tried again.
    Later,
    /// There is none that can go, and nothing waits for one.
    Nothing,
}

/// Writes the next message of what is copied from the app, as any reply is
/// written ([`crate::copies`]). It is marked before it takes a turn of the
/// pacing or a place of the budget: one that cannot be takes neither.
fn copy(
    handle: &HostHandle,
    config: &Config,
    copies: &mut Copies,
    words: bool,
    by: &mut Sender<'_>,
) -> Copied {
    if !copies.owes() {
        return Copied::Nothing;
    }
    if !by.pace.ready() || by.account.held().is_some() {
        return Copied::Later;
    }
    let Some(next) = copies.next(handle, config, words) else {
        return Copied::Nothing;
    };
    if !by.pace.reply() || !by.account.write(false) {
        copies.unsent();
        return Copied::Later;
    }
    let d = next.delivery;
    let document = by.as_document.contains(&d.id);
    let Some((sent, misread)) = write(handle, config, &d, &next.wording, by.format, document)
    else {
        by.as_document.insert(d.id);
        copies.unsent();
        return Copied::Later;
    };
    limit(by.account, &sent);
    if misread || matches!(sent, Sent::Refused | Sent::Answered { status: 429, .. }) {
        copies.unsent();
        return Copied::Later;
    }
    if !matches!(sent, Sent::Answered { status: 200, .. }) {
        eprintln!(
            "daimon-entry: {} is not known to be in Telegram; it is not sent again",
            d.id.0
        );
    }
    by.as_document.remove(&d.id);
    copies.sent(new_message(&sent), next.last);
    Copied::Sent
}

/// How the text of a delivery is shown: the daimon's markdown, except what is
/// read back by its words when a person answers it (`/pending`, `/status`).
fn wording(handle: &HostHandle, d: &Delivery) -> Wording {
    let d = d.clone();
    call(handle, move |core, _| {
        if crate::pending::view(core.notice_begins(&d)).is_some() {
            return Wording::AsItIs;
        }
        Wording::Markdown(vec![(d.text.len(), d.cut())])
    })
    .unwrap_or(Wording::AsItIs)
}

/// Where a delivery goes, as the Bot API names it.
fn address(d: &Delivery) -> Value {
    let mut body = place(&d.destination);
    if d.quiet {
        body["disable_notification"] = json!(true);
    }
    body
}

fn place(to: &ReturnAddress) -> Value {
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

/// How a file is shown in the chat: a picture, a video and a sound open and
/// play there (`src/tele_daimon.rs`' `file_field`); any other is a document.
fn shown_as(file: &TurnFile) -> Option<(&'static str, &'static str)> {
    let (group, _) = file.media_type.split_once('/')?;
    match (group, file.media_type.as_str()) {
        (_, "image/png" | "image/jpeg" | "image/webp") if file.bytes <= MAX_PHOTO => {
            Some(("sendPhoto", "photo"))
        }
        ("video", _) => Some(("sendVideo", "video")),
        ("audio", _) => Some(("sendAudio", "audio")),
        _ => None,
    }
}

/// One POST of a file, shown as what it is. Telegram refuses some (their
/// shape, or what it cannot decode) with a 400, and a relay of an earlier
/// release a method it does not know with a 403, which prove nothing was
/// published: `None`, and the caller sends it again as a `document`, a POST
/// of its own under the pacing and the budget.
fn send_file(
    handle: &HostHandle,
    config: &Config,
    d: &Delivery,
    file: &TurnFile,
    document: bool,
) -> Option<Sent> {
    let Some(bytes) = crate::copies::bytes(handle, config, &file.digest) else {
        eprintln!("daimon-entry: the bytes of {} are not here", d.id.0);
        return Some(Sent::Unacknowledged);
    };
    // Before it goes: the core lets go of the bytes once it is delivered.
    if config.app_stream.is_some() && crate::stream::visible_to(&d.audience, &config.human) {
        crate::stream::stage(&config.flag_store, &d.id.0, &bytes);
    }
    let upload = |method: &str, field: &str| {
        let (kind, body) = form(&address(d), field, file, &bytes);
        post(config, method, &kind, &body, FILE_WAIT)
    };
    if let Some((method, field)) = shown_as(file).filter(|_| !document) {
        let sent = upload(method, field);
        if matches!(
            sent,
            Sent::Answered {
                status: 400 | 403,
                ..
            }
        ) {
            return None;
        }
        return Some(sent);
    }
    Some(upload("sendDocument", "document"))
}

/// The longest multipart boundary the Bot API reads (RFC 2046: 1 to 70
/// characters). A longer one is refused with a bare 400 before the upload
/// is read: every document of the `BrainStorm` conversation (2026-12-20) went with a boundary
/// of 71 and none arrived.
const MAX_BOUNDARY: usize = 70;

/// The form of one upload and its content type. The boundary names the file's
/// own digest, which the file cannot contain, in 65 characters.
fn form(address: &Value, field: &str, file: &TurnFile, bytes: &[u8]) -> (String, Vec<u8>) {
    let boundary = format!("d{}", file.digest.trim_start_matches("sha256:"));
    debug_assert!(boundary.len() <= MAX_BOUNDARY, "{boundary}");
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

    fn shown(piece: &daimon_core::segment::Piece) -> String {
        markdown(&piece.0, &vec![(piece.0.len(), Some(piece.1.clone()))])
    }

    /// Review of #2158, case 4: the parts the core makes of a text, each by
    /// itself, show together what the whole shows, whatever the text is and
    /// wherever it is cut; a line that a cut goes through, as it was written.
    #[test]
    fn the_parts_of_a_text_show_what_the_whole_does() {
        use daimon_telegram_text::{plain, render_markdown_to_html};
        let bits = [
            "**",
            "*",
            "`",
            "```",
            "````",
            "\n",
            "\n",
            "\n",
            "\n```\n",
            "\n```rs\n",
            "\n````\n",
            " ",
            "a",
            "b2",
            "(2)**(3)**(4)",
            "**ñ**",
            "🐆",
            "[a](https://b)",
            "``` 30.",
            "\r\n",
            "**a b**\n",
            "- `x` _y_\n",
        ];
        let mut seed = 11u64;
        let mut next = |n: usize| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from(seed >> 33).unwrap_or(0) % n
        };
        let bare = |s: &str| s.replace(['\n', '\r'], "");
        let (mut whole_lines, mut in_code) = (0, 0);
        for _ in 0..60_000 {
            let text: String = (0..next(24)).map(|_| bits[next(bits.len())]).collect();
            let parts = daimon_core::segment::pieces(&text, 4 + next(40));
            assert_eq!(parts.iter().map(|p| p.0.as_str()).collect::<String>(), text);
            let cut_lines = parts.iter().any(|(_, c)| c.begun || c.goes_on);
            // The lines that a cut goes through, and what each part has of them.
            let mut at = 0;
            for (n, piece) in parts.iter().enumerate() {
                let html = shown(piece);
                let (part, cut) = piece;
                assert_eq!(cut.begun, at > 0 && !text[..at].ends_with('\n'), "{text:?}");
                assert_eq!(cut.goes_on, parts.get(n + 1).is_some_and(|p| p.1.begun));
                at += part.len();
                if (cut.begun || cut.goes_on) && !part.trim_end_matches('\n').contains('\n') {
                    let literal = cut.begun && !part.ends_with('\n') || cut.goes_on;
                    if literal || cut.begun {
                        assert_eq!(bare(&plain(&html)), bare(part), "{text:?} {piece:?}");
                    }
                }
            }
            if cut_lines || parts.len() < 2 {
                continue;
            }
            // A part of only marks is shown as it is: nothing would be read.
            let says = |l: &str| !l.trim().starts_with("```") && l.contains(char::is_alphanumeric);
            if !parts.iter().all(|p| p.0.lines().any(says)) {
                continue;
            }
            whole_lines += 1;
            in_code += usize::from(parts.iter().any(|p| p.1.block.is_some()));
            // A block in two parts is two, one right after the other.
            let one = |html: &str| {
                let html = bare(html);
                let mut blocks = html.split("</code></pre><pre><code");
                let mut all = blocks.next().unwrap_or_default().to_owned();
                all.extend(blocks.filter_map(|b| Some(b.split_once('>')?.1)));
                all
            };
            let all = one(&parts.iter().map(shown).collect::<String>());
            let whole = one(&render_markdown_to_html(&text));
            assert_eq!(all, whole, "{text:?} {parts:?}");
        }
        assert!(
            whole_lines > 1_000 && in_code > 300,
            "{whole_lines} {in_code}"
        );
    }

    /// The two texts of the review, in both directions, and what nobody knows
    /// how it was cut.
    #[test]
    fn a_long_block_of_code_loses_no_operator() {
        let line = "answer = (2)**(3)**(4) # ";
        for (first, second) in [
            ("ñ".repeat(1_700), "x".repeat(2_450)),
            ("x".repeat(2_450), "ñ".repeat(1_700)),
        ] {
            let text = format!("```python\n{line}{first}\n{line}{second}\n```\n**end**");
            let parts = daimon_core::segment::pieces(&text, 4_096);
            assert_eq!(parts.len(), 2);
            let mut read = String::new();
            for piece in &parts {
                let html = shown(piece);
                assert!(
                    html.starts_with("<pre><code class=\"language-python\">"),
                    "{piece:?}"
                );
                read.push_str(&daimon_telegram_text::plain(&html));
            }
            assert_eq!(read, format!("{line}{first}\n{line}{second}\nend"));
            assert!(shown(&parts[1]).ends_with("</code></pre>\n<b>end</b>"));
            let unknown = markdown(&parts[0].0, &vec![(parts[0].0.len(), None)]);
            assert_eq!(daimon_telegram_text::plain(&unknown), parts[0].0);
        }
    }

    /// One of the texts of a progress message has no mark of another's.
    #[test]
    fn the_texts_of_one_message_have_each_their_marks() {
        let (a, b) = ("```\nnot ended **x", "y** and\n```\n**so**");
        let text = format!("{a}\n\n{b}");
        let whole = Some(daimon_core::segment::Cut::default());
        let made_of = vec![
            (a.len(), whole.clone()),
            (a.len() + 2, None),
            (text.len(), whole),
        ];
        let html = markdown(&text, &made_of);
        assert_eq!(html, "```\nnot ended **x\n\ny** and\n```\n<b>so</b>");
    }

    /// the `BrainStorm` conversation, 2026-12-20: Telegram refused every `sendDocument` with a
    /// bare 400, so the document was left uncertain. The boundary was 71
    /// characters; the Bot API reads 70 at most.
    #[test]
    fn an_upload_has_a_boundary_telegram_reads() {
        let digest = format!("sha256:{}", "9".repeat(64));
        let file = TurnFile {
            path: "/tmp/x".into(),
            name: "BrainStorm-SabioAstra-2026-12-20.txt".into(),
            media_type: "text/plain".into(),
            bytes: 5,
            digest,
            audience: None,
        };
        let address = json!({ "chat_id": 1, "message_thread_id": 2,
                              "reply_parameters": { "message_id": 3, "allow_sending_without_reply": true } });
        let (kind, body) = form(&address, "document", &file, b"hello");
        let boundary = kind
            .strip_prefix("multipart/form-data; boundary=")
            .unwrap_or_default();
        assert!(
            (1..=MAX_BOUNDARY).contains(&boundary.len()),
            "{} characters",
            boundary.len()
        );
        let body = String::from_utf8(body).unwrap_or_default();
        assert!(body.starts_with(&format!("--{boundary}\r\n")), "{body}");
        assert!(body.ends_with(&format!("\r\n--{boundary}--\r\n")), "{body}");
        assert!(body.contains("filename=\"BrainStorm-SabioAstra-2026-12-20.txt\""));
    }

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

    /// Every write granted, by the name of the thread that asked: the times
    /// the interval is kept between. The relay sees arrivals, later than them
    /// by any time.
    static GRANTED: std::sync::Mutex<Vec<(String, Instant)>> = std::sync::Mutex::new(Vec::new());

    pub(super) fn granted(now: Instant) {
        if let (Some(name), Ok(mut all)) = (std::thread::current().name(), GRANTED.lock()) {
            all.push((name.to_string(), now));
        }
    }

    /// The writes granted to that thread, in order.
    pub(super) fn granted_to(name: &str) -> Vec<Instant> {
        let all = GRANTED.lock().unwrap_or_else(|e| panic!("{e}"));
        let mine = all.iter().filter(|(n, _)| n == name);
        mine.map(|(_, at)| *at).collect()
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

/// The writer against a fake Bot API relay and a real host (review of
/// #1777, #1779 and #1798, round 4): a result Telegram gave is recorded even
/// when its first record fails, and the write is never repeated for it.
#[cfg(test)]
pub(crate) mod writer_tests {
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use daimon_core::contract::ControllerOp;
    use daimon_core::host::{Host, HostHandle, Launcher};
    use daimon_core::ids::{ConversationId, HarnessName, SessionId, SystemClock, Timestamp};
    use daimon_core::model::TopicCreationState;
    use daimon_core::{Core, Store};
    use daimon_engine_flag::FlagStore;
    use serde_json::json;

    use crate::http::{self, Request};
    use crate::{Config, Flag};

    /// A worker that starts and says nothing: the session stays as it is,
    /// and nothing of it commits while the test runs.
    struct Silent;
    impl Launcher for Silent {
        fn command(&self, _: &SessionId, _: &HarnessName) -> Option<std::process::Command> {
            let mut c = std::process::Command::new("sleep");
            c.arg("60");
            Some(c)
        }
    }

    /// One entry's core, host and Telegram writer, around a fake relay
    /// whose answers the test gives.
    pub(crate) struct Writer {
        pub dir: std::path::PathBuf,
        pub handle: HostHandle,
        pub posts: Arc<Mutex<Vec<String>>>,
        stop: Arc<AtomicBool>,
    }

    impl Drop for Writer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Writer {
        /// `answer` answers each relay request by method, and may act on the
        /// core first (through the handle it is given).
        pub(crate) fn start(
            name: &str,
            setup: impl FnOnce(&mut Core),
            answer: impl Fn(&HostHandle, &str) -> (u16, String) + Send + Sync + 'static,
        ) -> Self {
            Self::paced(name, 0, setup, answer)
        }

        /// The same with a pacing, in milliseconds. The writer's thread has
        /// this name.
        fn paced(
            name: &str,
            pacing: u64,
            setup: impl FnOnce(&mut Core),
            answer: impl Fn(&HostHandle, &str) -> (u16, String) + Send + Sync + 'static,
        ) -> Self {
            Self::of(
                name,
                &json!({ "telegram_pacing_ms": pacing }),
                setup,
                answer,
            )
        }

        /// The one of a being that is only in the app: the fake relay is there,
        /// and nobody gave its address.
        pub(crate) fn in_app(name: &str, setup: impl FnOnce(&mut Core)) -> Self {
            let app = json!({ "app_home": "100:1", "app_stream": {"store": "/none"} });
            Self::of(name, &app, setup, |_, _| (500, String::new()))
        }

        fn of(
            name: &str,
            more: &serde_json::Value,
            setup: impl FnOnce(&mut Core),
            answer: impl Fn(&HostHandle, &str) -> (u16, String) + Send + Sync + 'static,
        ) -> Self {
            let dir = std::env::temp_dir().join(format!("writer-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
            let relay = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|e| panic!("{e}"));
            let port = relay.local_addr().unwrap_or_else(|e| panic!("{e}")).port();
            let mut config = json!({
                "dir": dir, "adapter": {"program": "a", "profile": "p"},
                "conversation": {"id": "100:8", "name": "Rewrite", "harness": "h"},
                "flag_store": dir.join("flag.sqlite"),
                "status": "127.0.0.1:0", "ready_file": dir.join("ready"),
                "human": "100", "being": "b", "embodiment": "e",
            });
            for (key, value) in more.as_object().into_iter().flatten() {
                config[key] = value.clone();
            }
            if config["app_home"].is_null() {
                config["telegram"] = json!(format!("http://127.0.0.1:{port}/bot"));
            }
            let config: Config = serde_json::from_value(config).unwrap_or_else(|e| panic!("{e}"));
            config.check_home().unwrap_or_else(|e| panic!("{e}"));
            let store = Store::open(&dir.join("core.sqlite")).unwrap_or_else(|e| panic!("{e}"));
            let mut core = Core::open(store, crate::core_config(&config), Timestamp::now())
                .unwrap_or_else(|e| panic!("{e}"));
            crate::prepare(&mut core, &config, None).unwrap_or_else(|e| panic!("{e}"));
            setup(&mut core);
            let copies = crate::copies::Copies::open(&config, core.sequence());
            let stop = Arc::new(AtomicBool::new(false));
            let (tx, rx) = std::sync::mpsc::channel();
            {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    let mut host = Host::new(core, Box::new(Silent), Box::new(SystemClock));
                    let _ = tx.send(host.handle());
                    let _ = host.run(|| stop.load(Ordering::Relaxed));
                });
            }
            let handle: HostHandle = rx.recv().unwrap_or_else(|e| panic!("{e}"));
            let posts = Arc::new(Mutex::new(Vec::new()));
            {
                let (handle, posts) = (handle.clone(), posts.clone());
                std::thread::spawn(move || {
                    http::serve(&relay, move |r: &Request| {
                        let method = r.path.rsplit('/').next().unwrap_or("").to_string();
                        if let Ok(mut p) = posts.lock() {
                            p.push(method.clone());
                        }
                        answer(&handle, &method)
                    });
                });
            }
            let flag = FlagStore::open(&config.flag_store).unwrap_or_else(|e| panic!("{e}"));
            let flag = Flag(Mutex::new(flag));
            {
                let handle = handle.clone();
                let settings =
                    crate::settings::Settings::open(&config.dir).unwrap_or_else(|e| panic!("{e}"));
                std::thread::Builder::new()
                    .name(name.into())
                    .spawn(move || match config.telegram {
                        Some(_) => super::run(&handle, &config, &flag, &settings, copies),
                        None => crate::app_home::run(&handle, &config, &flag, &settings),
                    })
                    .unwrap_or_else(|e| panic!("{e}"));
            }
            Self {
                dir,
                handle,
                posts,
                stop,
            }
        }

        pub(crate) fn posted(&self, method: &str) -> usize {
            self.posts
                .lock()
                .map_or(0, |p| p.iter().filter(|m| *m == method).count())
        }

        /// Waits up to `within` for `done` to hold on the core.
        pub(crate) fn until(
            &self,
            within: Duration,
            done: impl Fn(&Core) -> bool + Send + Clone + 'static,
        ) -> bool {
            let start = Instant::now();
            while start.elapsed() < within {
                let done = done.clone();
                if self.handle.call(move |h| done(&h.core)) == Some(true) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            false
        }
    }

    /// Review of #1779, round 4: a creation being posted, a Stop, a 429
    /// that proves it was not created, and the record of that fails. The
    /// result is held and recorded on a later pass: the creation ends as
    /// withdrawn (failed, the conversation told), never stuck `creating`,
    /// and `createForumTopic` is posted once.
    #[test]
    fn a_refused_creation_after_a_stop_is_recorded_when_its_first_record_fails() {
        let home = ConversationId::new("100:8");
        let w = {
            let (home, mine) = (home.clone(), home.clone());
            Writer::start(
                "topic-stop-429",
                move |core| {
                    let token = core
                        .controller_token(&mine)
                        .unwrap_or_else(|| panic!("a session"));
                    let reply = core
                        .controller(
                            Timestamp::now(),
                            &token,
                            ControllerOp::CreateTopic {
                                name: "Nuevo".into(),
                            },
                        )
                        .unwrap_or_else(|e| panic!("{e}"));
                    assert!(
                        matches!(reply, daimon_core::contract::ControllerReply::Ok { .. }),
                        "{reply:?}"
                    );
                },
                move |handle, method| {
                    if method != "createForumTopic" {
                        return (200, r#"{"ok":true,"result":{"message_id":1}}"#.into());
                    }
                    let human = daimon_core::model::Author::Human {
                        id: daimon_core::ids::HumanId::new("100"),
                    };
                    let home = home.clone();
                    let _ = handle.call(move |h: &mut Host| {
                        let now = h.now();
                        h.core.stop(now, &home, &human)
                    });
                    // After the Stop's own effects: the next commit is the
                    // writer's record of this answer.
                    let _ = handle.call(|h: &mut Host| h.core.inject_commit_failures(1));
                    (
                        429,
                        r#"{"ok":false,"error_code":429,"parameters":{"retry_after":1}}"#.into(),
                    )
                },
            )
        };
        let ended = w.until(Duration::from_secs(10), |core| {
            core.topic_creations()
                .iter()
                .all(|t| matches!(t.state, TopicCreationState::Failed { .. }))
        });
        let states = w.handle.call(|h| h.core.topic_creations());
        assert!(ended, "{states:?}");
        assert_eq!(w.posted("createForumTopic"), 1, "never posted again");
    }

    /// The same rule for a positive answer: the topic was created and the
    /// record of its thread fails. The thread is recorded on a later pass,
    /// its owner after it, and the topic is never created again.
    #[test]
    fn a_created_topic_is_recorded_when_its_first_record_fails() {
        let home = ConversationId::new("100:8");
        let w = Writer::start(
            "topic-created",
            move |core| {
                let token = core
                    .controller_token(&home)
                    .unwrap_or_else(|| panic!("a session"));
                let op = ControllerOp::CreateTopic {
                    name: "Nuevo".into(),
                };
                core.controller(Timestamp::now(), &token, op)
                    .unwrap_or_else(|e| panic!("{e}"));
            },
            |handle, method| {
                if method == "createForumTopic" {
                    let _ = handle.call(|h: &mut Host| h.core.inject_commit_failures(1));
                    return (
                        200,
                        r#"{"ok":true,"result":{"message_thread_id":77}}"#.into(),
                    );
                }
                (200, r#"{"ok":true,"result":{"message_id":1}}"#.into())
            },
        );
        let created = w.until(Duration::from_secs(10), |core| {
            core.topic_creations().iter().all(
                |t| matches!(&t.state, TopicCreationState::Created { thread, .. } if thread == "77"),
            )
        });
        let states = w.handle.call(|h| h.core.topic_creations());
        assert!(created, "{states:?}");
        assert_eq!(w.posted("createForumTopic"), 1, "never created again");
    }

    /// The served conversation's session up and one person's message
    /// answered with a picture: its file delivery is owed to Telegram.
    fn answered_with_a_picture(core: &mut Core) {
        use daimon_core::Effect;
        use daimon_core::contract::{
            AdapterEvent, CONTRACT_VERSION, Capabilities, Descriptor, IdentityCheck,
            InterruptSupport, Request,
        };
        use daimon_core::engine::Incoming;
        use daimon_core::model::{
            Audience, Author, InputKind, ReturnAddress, Surface, TurnFile, TurnResult,
        };
        let now = Timestamp::now;
        let home = ConversationId::new("100:8");
        let sid = core
            .observe()
            .conversations
            .into_iter()
            .find(|c| c.id == home)
            .and_then(|c| c.session)
            .unwrap_or_else(|| panic!("a session"));
        let event = |core: &mut Core, e: AdapterEvent| {
            core.on_adapter(now(), &sid, e)
                .unwrap_or_else(|e| panic!("{e}"));
        };
        event(
            core,
            AdapterEvent::Descriptor {
                descriptor: Descriptor {
                    contract: CONTRACT_VERSION,
                    harness: "h".into(),
                    version: "v1".into(),
                    profile: "p".into(),
                    capabilities: Capabilities {
                        part_audiences: true,
                        resume: true,
                        steer: true,
                        interrupt: Some(InterruptSupport::Native),
                        acceptance_receipt: true,
                        controller_tools: true,
                        ..Capabilities::default()
                    },
                },
            },
        );
        event(
            core,
            AdapterEvent::Opened {
                native_session: "native".into(),
                identity: IdentityCheck::Attestation {
                    identity: "b@e".into(),
                },
                recovered: Vec::new(),
            },
        );
        core.receive(
            now(),
            Incoming {
                conversation: home.clone(),
                author: Author::Human {
                    id: daimon_core::ids::HumanId::new("100"),
                },
                surface: Surface::Telegram,
                kind: InputKind::Text,
                text: "a picture, please".into(),
                attachments: Vec::new(),
                return_address: ReturnAddress {
                    surface: Surface::Telegram,
                    conversation: "100:8".into(),
                    message: Some("5".into()),
                },
                audience: Audience::Everyone,
                dedup: Some("u5".into()),
                envelope: None,
                wake: daimon_core::model::WakeClass::Evidence,
            },
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let effects = core.take_effects();
        let prepare = effects.into_iter().find_map(|e| match e {
            Effect::Send {
                request: Request::Prepare { turn, inputs, .. },
                ..
            } => Some((turn, inputs)),
            _ => None,
        });
        let (turn, inputs) = prepare.unwrap_or_else(|| panic!("a turn prepared"));
        event(core, AdapterEvent::Prepared { turn: turn.clone() });
        for i in inputs {
            event(
                core,
                AdapterEvent::Accepted {
                    turn: turn.clone(),
                    attempt: i.attempt,
                },
            );
        }
        let body = b"\x89PNG not really".to_vec();
        let outputs = std::path::PathBuf::from(&core.observe().conversations[0].workspace);
        let path = outputs.join("picture.png");
        std::fs::create_dir_all(&outputs).unwrap_or_else(|e| panic!("{e}"));
        std::fs::write(&path, &body).unwrap_or_else(|e| panic!("{e}"));
        let file = TurnFile {
            path: path.display().to_string(),
            name: "picture.png".into(),
            media_type: "image/png".into(),
            bytes: body.len() as u64,
            digest: daimon_core::files::digest(&body),
            audience: None,
        };
        event(
            core,
            AdapterEvent::Outcome {
                turn,
                result: TurnResult::Completed {
                    parts: Vec::new(),
                    files: vec![file],
                },
                ran_tool: None,
                stopped_early: None,
            },
        );
        let _ = core.take_effects();
    }

    /// Review of #1777, round 4: a picture refused as a photo (a 400, which
    /// proves nothing was published), and the record of that fails. The
    /// result is held and recorded on a later pass: the picture goes as a
    /// document and is published, never left `sending` with nothing owed,
    /// and the photo is not posted again.
    #[test]
    fn a_picture_refused_as_a_photo_is_sent_as_a_document_when_its_record_fails() {
        let w = Writer::start("photo-400", answered_with_a_picture, |handle, method| {
            if method == "sendPhoto" {
                let _ = handle.call(|h: &mut Host| h.core.inject_commit_failures(1));
                return (
                    400,
                    r#"{"ok":false,"description":"IMAGE_PROCESS_FAILED"}"#.into(),
                );
            }
            (200, r#"{"ok":true,"result":{"message_id":9}}"#.into())
        });
        let published = w.until(Duration::from_secs(10), |core| {
            let files: Vec<_> = core
                .observe()
                .deliveries
                .into_iter()
                .filter(|d| d.file.is_some())
                .collect();
            !files.is_empty()
                && files
                    .iter()
                    .all(|d| matches!(d.state, daimon_core::model::DeliveryState::Published { .. }))
        });
        let states = w.handle.call(|h| h.core.observe().deliveries);
        assert!(published, "{states:?}");
        assert_eq!(w.posted("sendPhoto"), 1, "the photo is not posted again");
        assert_eq!(w.posted("sendDocument"), 1);
    }

    /// The relay says that it could not begin to send: that is owed again and
    /// arrives once. Any other 502 may have arrived: it is posted once, and
    /// uncertain.
    #[test]
    fn only_what_the_relay_did_not_begin_to_send_is_sent_again() {
        use daimon_core::model::DeliveryState as S;
        for (name, body, posts) in [
            ("not-sent", r#"{"ok":false,"relay":"not_sent"}"#, 2),
            ("maybe-sent", r#"{"ok":false,"description":"relay"}"#, 1),
        ] {
            let failed = AtomicBool::new(false);
            let w = Writer::start(name, answered_with_a_picture, move |_, _| {
                if failed.swap(true, Ordering::Relaxed) {
                    return (200, r#"{"ok":true,"result":{"message_id":9}}"#.into());
                }
                (502, body.into())
            });
            let over = w.until(Duration::from_secs(10), move |core| {
                core.observe().deliveries.iter().any(|d| {
                    d.file.is_some()
                        && match d.state {
                            S::Published { .. } => posts == 2,
                            S::Uncertain { .. } => posts == 1,
                            _ => false,
                        }
                })
            });
            assert!(over, "{:?}", w.handle.call(|h| h.core.observe().deliveries));
            assert_eq!(w.posted("sendPhoto"), posts, "{name}");
        }
    }

    /// Review of #1777, round 2: the document after a refused photo is a
    /// write like any other. Each write to Telegram has a grant of its own,
    /// and no two are closer than the interval.
    #[test]
    fn a_refused_photo_and_its_document_keep_the_interval() {
        let name = "photo-paced";
        let w = Writer::paced(name, 700, answered_with_a_picture, |_, method| {
            if method == "sendPhoto" {
                return (400, r#"{"ok":false}"#.into());
            }
            (200, r#"{"ok":true,"result":{"message_id":9}}"#.into())
        });
        let sent = w.until(Duration::from_secs(20), |core| {
            let files = core.observe().deliveries;
            files.iter().any(|d| {
                d.file.is_some()
                    && matches!(d.state, daimon_core::model::DeliveryState::Published { .. })
            })
        });
        assert!(sent, "the document never arrived");
        let posts = w.posts.lock().unwrap_or_else(|e| panic!("{e}")).clone();
        let grants = super::tests::granted_to(name);
        let at = |m| posts.iter().position(|p| p == m);
        let document = at("sendDocument").unwrap_or_else(|| panic!("{posts:?}"));
        let photo = at("sendPhoto").unwrap_or_else(|| panic!("{posts:?}"));
        assert!(photo < document, "{posts:?}");
        assert!(grants.len() > document, "written with no grant: {posts:?}");
        for pair in grants.windows(2) {
            let gap = pair[1] - pair[0];
            assert!(gap >= Duration::from_millis(700), "{gap:?}: {posts:?}");
        }
    }
}
