//! Replies on the conversation's Telegram home, through the loopback Bot
//! API relay (it holds the token and lets through only this chat and
//! thread). One write per chat per `telegram_pacing_ms`; a 429 holds every
//! write until it lifts. No drafts and no reactions: the projection of a
//! running turn is not part of this entry yet.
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
//! published; created, refused, perhaps created) is held as a
//! [`Known`] result until the core records it (`daimon_core::report`, review
//! of #1777, #1779 and #1798, round 4): a record that fails is retried alone,
//! the write is never repeated for it, and nothing new is written while one
//! is held.
//!
//! A long answer arrives here already split: the core writes it as ordered
//! parts within Telegram's 4,096-unit limit, each a delivery with its own
//! receipt (`daimon_core::segment`), so this loop posts one part per write
//! and never a text over the limit. A file of an answer (#1555) is a delivery
//! of its own after the text, with the same receipts; the core keeps its bytes.

use std::io::Write as _;
use std::time::{Duration, Instant};

use daimon_core::host::HostHandle;
use daimon_core::ids::{DeliveryId, TopicCreationId};
use daimon_core::model::{Delivery, Surface, TopicCreation, TopicCreationState, TurnFile};
use daimon_core::report::{PendingReports, Report};
use daimon_core::{Core, CoreError};
use daimon_engine_flag::{ConversationKey, Engine};
use serde_json::{Value, json};

use crate::http::{self, Sent};
use crate::{Config, Flag, call, now, record};

const TEXT_WAIT: Duration = Duration::from_secs(10);
/// How long an upload may take, through the relay and to Telegram.
const FILE_WAIT: Duration = Duration::from_secs(150);
/// The largest picture Telegram takes as a photo; a larger one is a document.
const MAX_PHOTO: u64 = 10_000_000;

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
}

impl Report for Known {
    fn operation(&self) -> String {
        match self {
            Self::Published(id, _) => format!("published {}", id.0),
            Self::Unsent(id) => format!("unsent {}", id.0),
            Self::Unacknowledged(id) => format!("unacknowledged {}", id.0),
            Self::TopicPosted(id, _) => format!("topic posted {}", id.0),
            Self::TopicUnsent(id) => format!("topic unsent {}", id.0),
            Self::TopicFailed(id, _) => format!("topic failed {}", id.0),
            Self::TopicUnacknowledged(id) => format!("topic unacknowledged {}", id.0),
            Self::TopicCreated(id, _) => format!("topic created {}", id.0),
            Self::TopicAssignFailed(id, _) => format!("topic owner failed {}", id.0),
        }
    }

    fn record(&self, core: &mut Core, now: daimon_core::ids::Timestamp) -> Result<(), CoreError> {
        match self.clone() {
            Self::Published(id, message) => core.delivery_published(now, &id, message),
            Self::Unsent(id) => core.delivery_unsent(now, &id),
            Self::Unacknowledged(id) => core.delivery_unacknowledged(now, &id),
            Self::TopicPosted(id, thread) => core.topic_posted(now, &id, thread),
            Self::TopicUnsent(id) => core.topic_unsent(now, &id),
            Self::TopicFailed(id, reason) => core.topic_failed(now, &id, reason),
            Self::TopicUnacknowledged(id) => core.topic_unacknowledged(now, &id),
            Self::TopicCreated(id, thread) => core.topic_created(now, &id, thread),
            Self::TopicAssignFailed(id, error) => core.topic_assign_failed(now, &id, error),
        }
    }
}

/// The send loop: woken by every core change.
pub(crate) fn run(handle: &HostHandle, config: &Config, flag: &Flag) {
    let Some(wake) = call(handle, |core, _| core.wake()) else {
        return;
    };
    let pacing = Duration::from_millis(config.telegram_pacing_ms);
    let mut last: Option<Instant> = None;
    let mut blocked_until: Option<Instant> = None;
    let mut reports: PendingReports<Known> = PendingReports::new();
    let mut seen = wake.seen();
    loop {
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
        let pending =
            call(handle, |core, _| core.pending_deliveries(Surface::Telegram)).unwrap_or_default();
        let mut held = false;
        let replies_owed = !pending.is_empty();
        for d in pending {
            let now = Instant::now();
            if blocked_until.is_some_and(|u| now < u)
                || last.is_some_and(|l| now.duration_since(l) < pacing)
            {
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
                send_file(handle, config, &d, file)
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
            last = Some(Instant::now());
            if let Sent::Answered { status: 429, body } = &sent {
                let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
                let secs = v["parameters"]["retry_after"].as_u64().unwrap_or(1).max(1);
                blocked_until = Some(Instant::now() + Duration::from_secs(secs));
            }
            let id = d.id.clone();
            // Known not written: no connection, or a refusal for the rate limit.
            let unsent = matches!(sent, Sent::Refused | Sent::Answered { status: 429, .. });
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
        // Topics, only once no reply is owed and within the same pace.
        if !replies_owed && !held {
            let topics = call(handle, |core, _| {
                core.pending_topic_creations(Surface::Telegram)
            })
            .unwrap_or_default();
            if let Some(t) = topics.into_iter().next() {
                let now_i = Instant::now();
                if blocked_until.is_some_and(|u| now_i < u)
                    || last.is_some_and(|l| now_i.duration_since(l) < pacing)
                {
                    held = true;
                } else {
                    held |=
                        create_topic(handle, config, flag, &t, &mut blocked_until, &mut reports);
                    last = Some(Instant::now());
                }
            }
        }
        let timeout = if held {
            Duration::from_millis(100)
        } else {
            Duration::from_secs(1)
        };
        seen = wake.wait(seen, timeout);
    }
}

/// Creates one topic this conversation asked for. True when it waits for
/// a later pass (a rate limit, no connection, a result not recorded yet).
fn create_topic(
    handle: &HostHandle,
    config: &Config,
    flag: &Flag,
    t: &TopicCreation,
    blocked_until: &mut Option<Instant>,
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
        Sent::Answered { status: 429, body } => {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let secs = v["parameters"]["retry_after"].as_u64().unwrap_or(1).max(1);
            *blocked_until = Some(Instant::now() + Duration::from_secs(secs));
            (Known::TopicUnsent(id), true)
        }
        Sent::Refused => (Known::TopicUnsent(id), true),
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
            at: daimon_core::ids::Timestamp(now()),
            assign_error: None,
        };
        return !assign_owner(handle, config, flag, &posted, reports);
    }
    wait
}

/// Records a created topic as the new engine's before anyone hears of it.
/// A failure keeps it created and is retried on a later pass; a repeated
/// failure for the same reason is not recorded again. False when what it
/// learned is held, not recorded yet.
fn assign_owner(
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
    let error = match flag.with(|s| s.assign(&key, Engine::New, now())) {
        Some(Ok(_)) => {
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

/// A picture goes as a photo. Telegram refuses some (their shape, or what it
/// cannot decode) with a 400, which proves nothing was published: that one
/// goes as a document.
fn send_file(handle: &HostHandle, config: &Config, d: &Delivery, file: &TurnFile) -> Sent {
    let digest = file.digest.clone();
    let Some(Ok(Some(bytes))) = call(handle, move |core, _| core.file(&digest)) else {
        eprintln!("daimon-entry: the bytes of {} are not here", d.id.0);
        return Sent::Unacknowledged;
    };
    let upload = |method: &str, field: &str| {
        let (kind, body) = form(&address(d), field, file, &bytes);
        post(config, method, &kind, &body, FILE_WAIT)
    };
    let photo = matches!(file.media_type.as_str(), "image/png" | "image/jpeg");
    if photo && file.bytes <= MAX_PHOTO {
        let sent = upload("sendPhoto", "photo");
        if !matches!(sent, Sent::Answered { status: 400, .. }) {
            return sent;
        }
    }
    upload("sendDocument", "document")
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
            let dir = std::env::temp_dir().join(format!("writer-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
            let relay = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|e| panic!("{e}"));
            let port = relay.local_addr().unwrap_or_else(|e| panic!("{e}")).port();
            let config: Config = serde_json::from_value(json!({
                "dir": dir, "adapter": {"program": "a", "profile": "p"},
                "conversation": {"id": "100:8", "name": "Rewrite", "harness": "h"},
                "flag_store": dir.join("flag.sqlite"),
                "telegram": format!("http://127.0.0.1:{port}/bot"),
                "telegram_pacing_ms": 0,
                "status": "127.0.0.1:0", "ready_file": dir.join("ready"),
                "human": "100", "being": "b", "embodiment": "e",
            }))
            .unwrap_or_else(|e| panic!("{e}"));
            let store = Store::open(&dir.join("core.sqlite")).unwrap_or_else(|e| panic!("{e}"));
            let mut core = Core::open(store, crate::core_config(&config), Timestamp::now())
                .unwrap_or_else(|e| panic!("{e}"));
            crate::prepare(&mut core, &config, None).unwrap_or_else(|e| panic!("{e}"));
            setup(&mut core);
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
                std::thread::spawn(move || super::run(&handle, &config, &flag));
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
}
