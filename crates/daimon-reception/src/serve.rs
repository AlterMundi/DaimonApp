//! The door over HTTP: the paths, the answers and the errors of client API v1.
//!
//! Who asks is looked at before reading and again before answering: a device
//! that the person takes back meanwhile gets nothing.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{Semaphore, mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;

use crate::accept::{self, Asks, Who};
use crate::give::{self, Not};
use crate::grants::sha256;
use crate::live::{self, Lives, Source};
use crate::seen::Seen;
use crate::stands::Stands;
use crate::voice::{Chosen, Sound};
use crate::works::{Work, Works};
use crate::{
    Act, Answer, Ask, Authority, Config, Device, Door, Grants, Kept, Missed, Reads, Refusal, Tail,
    Topics, Unknown,
};
use daimon_client::v1::{
    API, Archived, Binding, Instructions, Journaled, OriginalId, OriginalJournaled, OriginalPage,
    OriginalSubmit, Reference, StreamPage, UNDERSTANDS_HEADER, Voice, Voices, operation,
};
use daimon_engine_flag::{ConversationKey, FlagStore};

/// How many doors are kept open for the next ones that ask.
const KEPT: usize = 8;
/// How often the index is looked at for news. It is a number of the file.
const LOOKS: Duration = Duration::from_millis(250);
/// How often who waits for news is told that the door is there, and looked at
/// again.
const BEATS: Duration = Duration::from_secs(15);
/// How many parts are read at once. The next ones wait for their turn: an app
/// asks for one ahead.
const READS: usize = 2;

struct Shared {
    config: Config,
    person: i64,
    grants: Grants,
    /// Which devices come by here. None: this door has no folder of its own.
    seen: Option<Seen>,
    doors: Mutex<Vec<Door>>,
    topics: Topics,
    /// The greatest number that is told.
    told: watch::Receiver<i64>,
    missed: watch::Receiver<Missed>,
    reading: Semaphore,
    asks: Asks,
    works: Works,
    /// What is so now.
    lives: Lives,
}

type Serves = Arc<Shared>;

/// How often it looks whether another release is in use.
const RELEASE: Duration = Duration::from_secs(5);
/// How long an app has to end what it is sending once the door ends.
const HAND: Duration = Duration::from_secs(60);

/// Serves until the process is told to end, or another release is in use.
pub async fn run(config: Config, listen: tokio::net::TcpListener) -> Result<(), String> {
    let mut end = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|e| e.to_string())?;
    let ends = async move {
        tokio::select! {
            _ = end.recv() => {}
            () = succeeded() => eprintln!("daimon-reception: another release is in use"),
        }
    };
    until_end(config, listen, ends, HAND).await
}

/// Serves until then. What was taken goes on to its end, also for an app that is
/// gone: each thing has its own time, and no other process would know of it.
async fn until_end(
    config: Config,
    listen: tokio::net::TcpListener,
    end: impl Future<Output = ()> + Send + 'static,
    hand: Duration,
) -> Result<(), String> {
    let (app, follows, works) = app(config)?;
    let (ends, ended) = tokio::sync::oneshot::channel();
    let ends = async move {
        end.await;
        follows.abort();
        let _ = ends.send(());
    };
    let served = axum::serve(listen, app).with_graceful_shutdown(ends);
    let too_long = async {
        let _ = ended.await;
        tokio::time::sleep(hand).await;
    };
    let served = tokio::select! {
        served = served => served.map_err(|e| e.to_string()),
        () = too_long => Ok(()),
    };
    works.end().await;
    served
}

/// Until the path that this was started by leads to another program: the unit
/// names `current`, and starts the one of that release when this one ends. One
/// that leads nowhere is no other.
async fn succeeded() {
    let program = std::env::args_os().next().map(std::path::PathBuf::from);
    let Some((path, this)) = program.and_then(|p| Some((p.clone(), p.canonicalize().ok()?))) else {
        return std::future::pending().await;
    };
    loop {
        tokio::time::sleep(RELEASE).await;
        if path.canonicalize().is_ok_and(|now| now != this) {
            return;
        }
    }
}

/// What answers, and who looks for news for as long as it does.
pub(crate) fn app(config: Config) -> Result<(Router, tokio::task::JoinHandle<()>, Works), String> {
    app_for(config, SERVES)
}

/// The same, for the apps that understand this much or more.
fn app_for(
    config: Config,
    serves: u32,
) -> Result<(Router, tokio::task::JoinHandle<()>, Works), String> {
    let person = (config.person.parse())
        .map_err(|_| format!("the person {} is not a number", config.person))?;
    let grants = config.devices.clone().ok_or("the devices are not said")?;
    let door = Door::open(&config).map_err(|e| format!("{e:?}"))?;
    let newest = door.newest().map_err(|e| format!("{e:?}"))?;
    let (kept, tail) = match &config.state {
        None => (None, Tail::from(newest)),
        Some(folder) => {
            let epoch = door.epoch().map_err(|e| format!("{e:?}"))?;
            let (kept, tail) = Kept::open(folder, &epoch, newest)?;
            (Some(kept), tail)
        }
    };
    let (tell, told) = watch::channel(tail.told());
    let (count, missed) = watch::channel(tail.counted());
    let follows = tokio::spawn(follow(config.clone(), (kept, tail), tell, count));
    if let Some(reads) = &config.reads {
        // one that cannot be read now is said to who asks for it
        let _ = reads.noticed(config.state.as_deref(), crate::grants::now());
    }
    let works = Works::default();
    let seen = config.state.as_deref().map(Seen::new);
    let asks = Asks::new(config.state.as_deref());
    let lives = Lives::new();
    if let Some(folder) = &config.state
        && let Err(e) = lives.serve(folder)
    {
        // without it the house hears as it always did
        eprintln!("daimon-reception: no module can read what is so now: {e}");
    }
    let shared = Arc::new(Shared {
        config,
        person,
        grants,
        seen,
        doors: Mutex::new(vec![door]),
        topics: Topics::default(),
        told,
        missed,
        reading: Semaphore::new(READS),
        asks,
        works: works.clone(),
        lives,
    });
    let app = Router::new()
        .route("/api/gateway/v1", get(descriptor))
        .route("/api/gateway/v1/stream", get(events))
        .route("/api/gateway/v1/stream/{seq}/text", get(text))
        .route("/api/gateway/v1/stream/{seq}/files/{sha256}", get(file))
        .route("/api/gateway/v1/topics", get(topics))
        .route("/api/gateway/v1/topics/{topic}/archive", post(archives))
        .route("/api/gateway/v1/changes", get(changes))
        .route("/api/gateway/v1/originals", get(originals).post(submit))
        .route("/api/gateway/v1/files", post(upload))
        .route("/api/gateway/v1/voice", post(recording))
        .route("/api/gateway/v1/speech", post(speech))
        .route("/api/gateway/v1/speech/voices", get(voices))
        .route("/api/gateway/v1/speech/voices/sample", post(voice_sample))
        .route("/api/gateway/v1/speech/voice", post(voice_choose))
        .route("/api/gateway/v1/live", post(live))
        .route("/api/gateway/v1/alerts", get(alerts))
        .route_layer(middleware::from_fn(move |asks: Request, next: Next| {
            let enough = understands(asks.headers()).is_some_and(|it| it >= serves);
            async move {
                if enough {
                    next.run(asks).await
                } else {
                    No::Older.into_response()
                }
            }
        }))
        // An older one still knows where stands what it gave here: it goes back to
        // the web only with nothing in doubt.
        .route("/api/gateway/v1/originals/{original}", get(receipt))
        .route("/v1/health", get(health))
        .merge(pages())
        .with_state(shared);
    Ok((app, follows, works))
}

/// The apps that this door serves: those that understand this much of the contract
/// or more (`v1::UNDERSTANDS`). It goes up in the same change that an older app
/// would not understand. One that was published stays for ever in some phone: it is
/// told no before anything is done, and goes on by the web.
const SERVES: u32 = 1;

/// What the app says that it understands. None: it says nothing, or nothing known.
fn understands(headers: &HeaderMap) -> Option<u32> {
    headers.get(UNDERSTANDS_HEADER)?.to_str().ok()?.parse().ok()
}

/// How it goes, for who takes care of it: no word of anybody.
async fn health(State(of): State<Serves>) -> Json<Value> {
    let missed = *of.missed.borrow();
    Json(json!({"ok": true, "told": *of.told.borrow(),
        "holes": missed.holes, "late": missed.late}))
}

/// Looks for what is new, and says how far it can be told. Now and then, also
/// what came too late to be told.
///
/// It goes on from where it was after a failure: one that started again from
/// the last number would pass over a hole that is still waited for.
async fn follow(
    config: Config,
    (mut kept, tail): (Option<Kept>, Tail),
    tell: watch::Sender<i64>,
    count: watch::Sender<Missed>,
) {
    let mut counted = Instant::now();
    let mut of = (None::<Door>, tail);
    let mut every = tokio::time::interval(LOOKS);
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut failed = false;
    loop {
        every.tick().await;
        let (door, mut tail) = of;
        let mut keeps = kept.take();
        let config = config.clone();
        let counts = counted.elapsed() >= BEATS;
        if counts {
            counted = Instant::now();
        }
        let looked = tokio::task::spawn_blocking(move || {
            let looks = || {
                let door = door.map_or_else(|| Door::open(&config), Ok)?;
                let next = |after, limit| door.numbers(after, limit);
                let until = tail.until(Instant::now(), next)?;
                if counts {
                    tail.missed(next)?;
                }
                Ok::<_, Refusal>((door, until))
            };
            let seen = looks();
            // Before it is told: the next process never goes on from further.
            let written = keeps.as_mut().map_or(Ok(()), |k| k.keep(&tail));
            let seen = seen.and_then(|seen| {
                written.map_err(Refusal::Unavailable)?;
                Ok(seen)
            });
            (keeps, tail, seen)
        });
        let Ok((keeps, tail, seen)) = looked.await else {
            return;
        };
        kept = keeps;
        match seen {
            Ok((door, until)) => {
                let missed = tail.counted();
                if missed.late > count.borrow().late {
                    eprintln!("daimon-reception: {} came too late to be told", missed.late);
                }
                count.send_replace(missed);
                of = (Some(door), tail);
                failed = false;
                tell.send_if_modified(|was| std::mem::replace(was, until) != until);
            }
            Err(why) => {
                of = (None, tail);
                if !std::mem::replace(&mut failed, true) {
                    eprintln!("daimon-reception: the index is not followed: {why:?}");
                }
            }
        }
    }
}

/// What is answered where there is no answer: as the dashboard says it, since
/// an app tells them apart by the number and shows the words.
enum No {
    Told(StatusCode, &'static str),
    /// What the person wrote was not given, and why.
    Given(String),
    /// This door does not serve an app that understands so little. Nothing was done.
    Older,
}

impl IntoResponse for No {
    fn into_response(self) -> Response {
        match self {
            Self::Told(code, why) => (code, Json(json!({ "detail": why }))).into_response(),
            Self::Given(why) => {
                let detail = format!("Not sent. The Gateway refused this message: {why}");
                let all = json!({"detail": detail, "code": "not_submitted", "reason": why,
                    "submission_attempted": false});
                (StatusCode::CONFLICT, Json(all)).into_response()
            }
            Self::Older => {
                let why = "This door serves newer apps";
                let all = json!({"detail": why, "code": "not_submitted", "reason": why,
                    "submission_attempted": false});
                (StatusCode::UPGRADE_REQUIRED, Json(all)).into_response()
            }
        }
    }
}

/// What is said of a message of which nobody here knows whether it arrived.
const NOT_KNOWN: &str =
    "It is not known whether it arrived. Look at the conversation before you write it again";

impl From<Not> for No {
    fn from(e: Not) -> Self {
        match e {
            Not::Asked(why) => Self::Told(StatusCode::BAD_REQUEST, why),
            Not::Given(why) => Self::Given(why),
            Not::Sure(why) => {
                eprintln!("daimon-reception: {why}");
                Self::Told(StatusCode::SERVICE_UNAVAILABLE, NOT_KNOWN)
            }
        }
    }
}

impl From<Unknown> for No {
    fn from(e: Unknown) -> Self {
        match e {
            Unknown::Nobody => Self::Told(
                StatusCode::UNAUTHORIZED,
                "Companion access is unavailable; operator enrollment required",
            ),
            Unknown::Now(why) => {
                eprintln!("daimon-reception: the devices: {why}");
                Self::Told(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Devices unavailable; try again",
                )
            }
        }
    }
}

impl From<Refusal> for No {
    fn from(e: Refusal) -> Self {
        match e {
            Refusal::Invalid => Self::Told(StatusCode::BAD_REQUEST, "Invalid stream cursor"),
            Refusal::Unknown => Self::Told(StatusCode::NOT_FOUND, "No such stream event"),
            Refusal::Gone => Self::Told(StatusCode::GONE, "This is no longer kept"),
            Refusal::Unavailable(why) => {
                eprintln!("daimon-reception: {why}");
                let why = "Integrator stream unavailable; read again from the same cursor";
                Self::Told(StatusCode::SERVICE_UNAVAILABLE, why)
            }
        }
    }
}

/// What is done to its end once it is taken, whatever becomes of who asked.
fn work(of: &Serves) -> Result<Work, No> {
    of.works.begin().ok_or(No::Given(
        "this door is changing its version. Send it again in a moment".into(),
    ))
}

const LOST: No = No::Told(StatusCode::SERVICE_UNAVAILABLE, "It did not end; ask again");

/// Who asks: one device, named once.
async fn device(of: &Serves, headers: &HeaderMap) -> Result<Device, No> {
    let mut said = headers.get_all(header::AUTHORIZATION).iter();
    let one = said.next().filter(|_| said.next().is_none());
    let one = one.and_then(|one| one.to_str().ok());
    let one = one.ok_or(Unknown::Nobody)?.to_owned();
    let of = of.clone();
    let known = tokio::task::spawn_blocking(move || of.grants.device(of.person, &one));
    Ok(known.await.map_err(|_| LOST)??)
}

/// The device that asks for this, if it may be done now: every path comes by here,
/// and where it waits for something, again before it gives or hands it over.
async fn allowed(of: &Serves, headers: &HeaderMap, act: Act) -> Result<Device, No> {
    let device = device(of, headers).await?;
    let said = headers.get("x-dashboard-csrf").map(HeaderValue::as_bytes);
    if act.is_told() && said != Some(device.token.as_bytes()) {
        return Err(No::Told(StatusCode::FORBIDDEN, "Action token missing"));
    }
    if device.authority.may(act) {
        if let Some(seen) = of.seen.clone() {
            let id = device.id.clone();
            // It is written once an hour, and nobody waits for it.
            tokio::task::spawn_blocking(move || seen.came(&id));
        }
        Ok(device)
    } else {
        let why = "Companion access is limited to the integrating conversation";
        Err(No::Told(StatusCode::FORBIDDEN, why))
    }
}

/// Reads, with a door that nobody uses meanwhile.
async fn read<T: Send + 'static>(
    of: &Serves,
    headers: &HeaderMap,
    act: Act,
    what: impl FnOnce(&mut Door) -> Result<T, Refusal> + Send + 'static,
) -> Result<T, No> {
    allowed(of, headers, act).await?;
    let its = of.clone();
    let done = tokio::task::spawn_blocking(move || {
        let doors = || its.doors.lock().unwrap_or_else(PoisonError::into_inner);
        let kept = doors().pop();
        let mut door = match kept {
            Some(door) => door,
            None => Door::open(&its.config)?,
        };
        let done = what(&mut door);
        // One that could not read is opened again by the next.
        if !matches!(done, Err(Refusal::Unavailable(_))) {
            let mut doors = doors();
            if doors.len() < KEPT {
                doors.push(door);
            }
        }
        done
    });
    let done = done.await.map_err(|_| LOST)?;
    allowed(of, headers, act).await?;
    Ok(done?)
}

fn private(answer: impl IntoResponse) -> Response {
    ([(header::CACHE_CONTROL, "private, no-store")], answer).into_response()
}

/// What this door does of the contract, for who may do that.
fn operations(config: &Config, authority: &Authority) -> BTreeMap<&'static str, Value> {
    let gives = config.files.is_some();
    let voice = [
        (gives, operation::VOICE_SUBMIT, "/api/gateway/v1/voice"),
        (
            config.reads.is_some(),
            operation::SPEECH_READ,
            "/api/gateway/v1/speech",
        ),
    ];
    let alerts =
        (config.alerts.iter()).map(|_| (operation::ALERT_LIST, "GET", "/api/gateway/v1/alerts"));
    let voice = voice.into_iter().filter(|(does, ..)| *does);
    // with only one there is nothing to choose
    let many = (config.reads.as_ref()).filter(|r| r.voices.len() > 1 && config.state.is_some());
    let chooses = [
        (
            operation::VOICE_LIST,
            "GET",
            "/api/gateway/v1/speech/voices",
        ),
        (
            operation::VOICE_SAMPLE,
            "POST",
            "/api/gateway/v1/speech/voices/sample",
        ),
        (
            operation::VOICE_CHOOSE,
            "POST",
            "/api/gateway/v1/speech/voice",
        ),
    ];
    let writes = [
        (operation::ORIGINAL_LIST, "GET", "/api/gateway/v1/originals"),
        (
            operation::ORIGINAL_SUBMIT,
            "POST",
            "/api/gateway/v1/originals",
        ),
        (
            operation::ORIGINAL_RECEIPT,
            "GET",
            "/api/gateway/v1/originals/{original}",
        ),
        (operation::FILE_UPLOAD, "POST", "/api/gateway/v1/files"),
        (operation::LIVE_WRITE, "POST", "/api/gateway/v1/live"),
        (
            operation::TOPIC_ARCHIVE,
            "POST",
            "/api/gateway/v1/topics/{topic}/archive",
        ),
    ];
    let read = [
        (operation::STREAM_EVENTS, "/api/gateway/v1/stream"),
        (operation::EVENT_TEXT, "/api/gateway/v1/stream/{seq}/text"),
        (
            operation::FILE_READ,
            "/api/gateway/v1/stream/{seq}/files/{sha256}",
        ),
        (operation::TOPIC_LIST, "/api/gateway/v1/topics"),
        (operation::CHANGES, "/api/gateway/v1/changes"),
    ];
    let read = read.map(|(name, path)| (name, "GET", path)).into_iter();
    read.chain(writes.into_iter().filter(|_| gives))
        .chain(alerts)
        .chain(chooses.into_iter().filter(|_| many.is_some()))
        .chain(voice.map(|(_, name, path)| (name, "POST", path)))
        .filter(|(name, ..)| authority.may(Act::of(name)))
        .map(|(name, method, path)| (name, json!({"method": method, "path": path})))
        .collect()
}

async fn descriptor(State(of): State<Serves>, headers: HeaderMap) -> Result<Response, No> {
    let device = allowed(&of, &headers, Act::See).await?;
    Ok(private(Json(json!({
        "schema": API, "api": 1, "client": {"kind": "device", "person": device.person},
        "operations": operations(&of.config, &device.authority),
        "home_publisher": {"credential": "HomePublisher", "operations": {}, "surfaces": ["web", "holodeck"]},
    }))))
}

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    after: i64,
    before: Option<i64>,
    topic: Option<String>,
    instructions: Option<String>,
}

async fn events(
    State(of): State<Serves>,
    headers: HeaderMap,
    page: Result<Query<Page>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, No> {
    let Query(page) = page.map_err(|_| Refusal::Invalid)?;
    let named = (page.instructions.as_deref()).map(|i| i.split(',').map(str::to_owned).collect());
    let asked = page.before.is_none().then_some(page.after);
    let ask = Ask::Events {
        after: page.after,
        before: page.before,
        topic: page.topic,
        instructions: named,
    };
    let told = *of.told.borrow();
    let answer = read(&of, &headers, Act::See, move |door| {
        let mut answer = door.answer(&ask)?;
        if let Answer::Page(page) = &mut answer {
            until(page, asked, told);
        }
        Ok(answer)
    });
    Ok(private(Json(answer.await?)))
}

/// Leaves for later what comes after a number, to who follows from `asked`. A
/// page that was read backwards has it all, and who goes on from it gets what
/// is after the number again.
fn until(page: &mut StreamPage, asked: Option<i64>, told: i64) {
    let Some(asked) = asked else {
        page.after = page.after.min(told);
        return;
    };
    let before = page.items.len();
    page.items.retain(|i| i.seq <= told);
    if page.items.len() < before {
        page.more = false;
        page.after = page.items.last().map_or(asked, |i| i.seq);
    }
}

/// The conversations. Who asks is looked at again after the entries answered.
async fn topics(
    State(of): State<Serves>,
    headers: HeaderMap,
    of_which: Result<Query<Which>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, No> {
    let wrong = No::Told(StatusCode::BAD_REQUEST, "Invalid list of conversations");
    let Query(Which { archived }) = of_which.map_err(|_| wrong)?;
    allowed(&of, &headers, Act::SeeTopics).await?;
    let rows = read(&of, &headers, Act::SeeTopics, move |door| {
        door.topics(archived)
    });
    let (main, gives) = (of.config.main.as_deref(), of.config.files.is_some());
    let list = if archived {
        Arc::new(crate::list(main, gives, true, rows.await?).await)
    } else {
        of.topics.list(main, gives, rows).await?
    };
    allowed(&of, &headers, Act::SeeTopics).await?;
    Ok(private(Json(&*list)))
}

#[derive(Deserialize)]
struct Which {
    #[serde(default)]
    archived: bool,
}

/// The person puts a conversation away, or brings it back. It is written where
/// the entries have what is theirs, and the index is not touched.
async fn archives(
    State(of): State<Serves>,
    headers: HeaderMap,
    Path(topic): Path<String>,
    body: Body,
) -> Result<Response, No> {
    gives(&of, &headers, Act::Archive).await?;
    let wrong = || No::Told(StatusCode::BAD_REQUEST, "Say whether it is archived");
    let body = to_bytes(body, 1024).await.map_err(|_| wrong())?;
    let said: Archived = serde_json::from_slice(&body).map_err(|_| wrong())?;
    let all = read(&of, &headers, Act::Archive, |door| door.conversations()).await?;
    let one = all.into_iter().find(|c| c.topic.as_ref() == Some(&topic));
    let one = one.ok_or(No::Told(StatusCode::NOT_FOUND, "No such conversation"))?;
    if said.archived && Some(&one.id) == of.config.main.as_ref() {
        let why = "The general conversation stays in the list";
        return Err(No::Told(StatusCode::CONFLICT, why));
    }
    let (device, store) = gives(&of, &headers, Act::Archive).await?;
    let work = work(&of)?;
    let done = tokio::task::spawn_blocking(move || {
        let _work = work;
        // One that is not there is not made here: nobody would read it.
        if !store.exists() {
            return Err("there is no store".to_owned());
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let (key, who) = (ConversationKey::new(one.id), format!("app:{}", device.id));
        let store = FlagStore::open(&store).map_err(|e| e.to_string())?;
        (store.put_away(&key, said.archived, &who, now)).map_err(|e| e.to_string())
    });
    if let Err(why) = done.await.map_err(|_| LOST)? {
        eprintln!("daimon-reception: a conversation was not archived: {why}");
        let why = "It could not be written; ask again";
        return Err(No::Told(StatusCode::SERVICE_UNAVAILABLE, why));
    }
    of.topics.forget().await;
    Ok(private(Json(said)))
}

async fn text(
    State(of): State<Serves>,
    headers: HeaderMap,
    Path(seq): Path<i64>,
) -> Result<Response, No> {
    let answer = read(&of, &headers, Act::See, move |door| {
        door.answer(&Ask::Text { seq })
    });
    Ok(private(Json(answer.await?)))
}

async fn file(
    State(of): State<Serves>,
    headers: HeaderMap,
    Path((seq, sha256)): Path<(i64, String)>,
) -> Result<Response, No> {
    let read = read(&of, &headers, Act::OpenFile, move |door| {
        door.file(seq, &sha256)
    });
    let (file, body) = read.await?;
    let named = format!("attachment; filename*=UTF-8''{}", quoted(&file.name));
    Ok((
        [
            (header::CACHE_CONTROL, "private, no-store".to_owned()),
            (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
            (header::CONTENT_DISPOSITION, named),
        ],
        body,
    )
        .into_response())
}

/// A name as a header carries it.
fn quoted(name: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"_.-~".contains(&b) {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// The same, of one that gives something, and where it is kept.
async fn gives(of: &Serves, headers: &HeaderMap, act: Act) -> Result<(Device, PathBuf), No> {
    let device = allowed(of, headers, act).await?;
    let store = of.config.files.clone().ok_or(No::Told(
        StatusCode::NOT_FOUND,
        "Nothing is taken by this door",
    ))?;
    Ok((device, store))
}

/// What the next original names as where it was written. Those that there are,
/// the stream has.
async fn originals(State(of): State<Serves>, headers: HeaderMap) -> Result<Response, No> {
    allowed(&of, &headers, Act::See).await?;
    Ok(private(Json(OriginalPage {
        schema: "telecodex.conversation-input-list/v1".into(),
        binding: give::binding(&of.config),
        items: Vec::new(),
        more: false,
        instructions: Instructions::default(),
    })))
}

/// The largest body of an original: its text is at most 32 KiB, escaped.
const ORIGINAL: usize = 256 * 1024;

async fn submit(State(of): State<Serves>, headers: HeaderMap, body: Body) -> Result<Response, No> {
    // What it takes to come in is part of how long ago it was given.
    let came = Instant::now();
    gives(&of, &headers, Act::Write).await?;
    let wrong = || Not::Asked("Provide one original message of at most 32 KiB");
    let body = to_bytes(body, ORIGINAL).await.map_err(|_| wrong())?;
    let late = since(came);
    let original = serde_json::from_slice(&body).map_err(|_| wrong())?;
    given(&of, &headers, original, None, late).await
}

/// How long it took to come in whole, in milliseconds. What is done with it after
/// that does not make it older.
fn since(came: Instant) -> u64 {
    u64::try_from(came.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// What the person said, whole: what it is, and its bytes.
struct Recorded {
    mime: String,
    audio: Vec<u8>,
}

/// Gives an original to who takes it, and says that it is there.
async fn given(
    of: &Serves,
    headers: &HeaderMap,
    original: OriginalSubmit,
    recorded: Option<Recorded>,
    late: u64,
) -> Result<Response, No> {
    let act = give::act(&original);
    let all = read(of, headers, act, |door| door.conversations()).await?;
    // Who it is now that it is whole, before any of it is kept or given.
    let (device, store) = gives(of, headers, act).await?;
    let (config, said) = (of.config.clone(), original.clone());
    let work = work(of)?;
    let given = tokio::task::spawn_blocking(move || {
        let _work = work;
        let sound = recorded.as_ref().map(|r| give::sound(&r.mime, &r.audio));
        let message = give::message(&config, &store, &all, &device, &said, sound.as_ref(), late)?;
        if let Some(of) = &recorded {
            give::hold(&store, &of.audio)?;
        }
        give::give(&message)?;
        let recorded = match (recorded, &config.sounds) {
            (None, Some(_)) => {
                give::said_beside(&store, &said).map(|(mime, audio)| Recorded { mime, audio })
            }
            (recorded, _) => recorded,
        };
        // It is there already: the app is not told that it is not for this.
        if let (Some(sounds), Some(of)) = (&config.sounds, recorded) {
            let source = json!({"id": said.id, "conversation": message.to()});
            if let Err(why) = sounds.keep(&source, &of.mime, &of.audio) {
                eprintln!("daimon-reception: a recording is not kept: {why}");
            }
        }
        Ok::<_, Not>(())
    });
    given.await.map_err(|e| Not::Sure(e.to_string()))??;
    Ok(journaled(original))
}

fn journaled(original: OriginalSubmit) -> Response {
    private(Json(OriginalJournaled {
        id: original.id,
        binding: original.binding,
        phase: Journaled::Journaled,
        more: serde_json::Map::new(),
    }))
}

/// A header, if it is there and is plain.
fn said<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// What a recording is, by what its headers say. Its words come after.
fn spoken(headers: &HeaderMap) -> Option<OriginalSubmit> {
    const SOUNDS: [&str; 5] = [
        "audio/webm",
        "audio/ogg",
        "audio/mp4",
        "audio/wav",
        "audio/mpeg",
    ];
    let kind = said(headers, "content-type")?.split(';').next()?;
    let ago = said(headers, "x-given-ago-ms").map(str::parse).transpose();
    // One without the other names nothing: it is not taken for none.
    let to = match (
        headers.contains_key("x-reply-source"),
        headers.contains_key("x-reply-revision"),
    ) {
        (false, false) => None,
        _ => Some(Reference {
            source: said(headers, "x-reply-source")?.to_owned(),
            revision: said(headers, "x-reply-revision")?.to_owned(),
        }),
    };
    let mut more = serde_json::Map::new();
    if let Some(to) = to {
        more.insert("reply".into(), json!(to));
    }
    let original = OriginalSubmit {
        binding: Binding(said(headers, "x-input-binding")?.to_owned()),
        id: OriginalId(said(headers, "x-input-id")?.to_owned()),
        text: String::new(),
        client: None,
        given_ago_ms: ago.ok()?,
        more,
    };
    SOUNDS.contains(&kind.trim()).then_some(original)
}

/// A recording of what the person said. It is the original, in its order: who
/// takes it writes it down, and says so there if it cannot.
async fn recording(
    State(of): State<Serves>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, No> {
    let came = Instant::now();
    gives(&of, &headers, Act::Write).await?;
    let wrong = || Not::Asked("Provide one finalized recording of at most 20 MiB");
    let original = spoken(&headers).ok_or_else(wrong)?;
    gives(&of, &headers, give::act(&original)).await?;
    let most = usize::try_from(give::FILE).unwrap_or(usize::MAX);
    let audio = to_bytes(body, most).await.map_err(|_| wrong())?;
    let late = since(came);
    if audio.is_empty() || Some(sha256(&audio).as_str()) != said(&headers, "x-audio-sha256") {
        return Err(wrong().into());
    }
    let recorded = Recorded {
        mime: (said(&headers, "content-type").unwrap_or_default()).to_owned(),
        audio: audio.to_vec(),
    };
    given(&of, &headers, original, Some(recorded), late).await
}

#[derive(Deserialize)]
struct Spoken {
    language: Option<String>,
}

/// What is wrong now that concerns the person.
async fn alerts(
    State(of): State<Serves>,
    headers: HeaderMap,
    Query(asked): Query<Spoken>,
) -> Result<Response, No> {
    allowed(&of, &headers, Act::SeeAlerts).await?;
    let path = of
        .config
        .alerts
        .clone()
        .ok_or(No::Told(StatusCode::NOT_FOUND, "Alerts are not configured"))?;
    let read = move || crate::wrong::wrong(&path, asked.language.as_deref());
    let said = tokio::task::spawn_blocking(read).await;
    let said = said.map_err(|_| LOST)?;
    allowed(&of, &headers, Act::SeeAlerts).await?;
    Ok(private(Json(said)))
}

/// What is asked to be read aloud.
#[derive(Deserialize)]
struct Aloud {
    /// `stream:` and the number of the event.
    source: String,
    /// The digest of its text, as the app has it.
    revision: String,
    /// From which character.
    offset: u64,
    /// Another voice than the usual one, which the person chose.
    speech_provider: Option<String>,
}

/// Reads a part of what the daimon said.
async fn speech(State(of): State<Serves>, headers: HeaderMap, body: Body) -> Result<Response, No> {
    const CHANGED: No = No::Told(
        StatusCode::CONFLICT,
        "Selected result changed or is unavailable; refresh the conversation",
    );
    allowed(&of, &headers, Act::Listen).await?;
    let reads = reader(&of)?;
    let body = to_bytes(body, 16 * 1024).await.map_err(|_| CHANGED)?;
    let asked: Aloud = serde_json::from_slice(&body).map_err(|_| CHANGED)?;
    let seq = asked.source.strip_prefix("stream:");
    let seq: i64 = seq.and_then(|s| s.parse().ok()).ok_or(CHANGED)?;
    // which one they chose is asked only where they do not say it now: another one than
    // theirs is never taken because it cannot be read
    let chosen = match asked.speech_provider {
        Some(_) => None,
        None => chosen(&of).await?,
    };
    let voice = reads.named(asked.speech_provider.as_deref(), chosen.as_ref());
    let voice = voice.ok_or(NO_VOICE)?;
    let text = read(&of, &headers, Act::Listen, move |door| {
        Ok(match door.aloud(seq) {
            Err(Refusal::Unavailable(why)) => return Err(Refusal::Unavailable(why)),
            text => text.ok(),
        })
    });
    let text = text.await?.filter(|t| sha256(t) == asked.revision);
    let text = text.ok_or(CHANGED)?;
    if usize::try_from(asked.offset).map_or(true, |from| from >= text.chars().count()) {
        return Err(CHANGED);
    }
    let sound = makes(&of, &headers, voice, (asked.source, text, asked.offset)).await?;
    Ok(match sound {
        Ok(sound) => sounds(sound),
        Err(why) => {
            eprintln!(
                "daimon-reception: {voice} did not read: {}",
                why.escape_debug()
            );
            let other = reads.other(voice);
            let mut all = json!({"detail": "This message could not be read aloud. Its text is here",
                "speech_provider": voice, "backup_available": other.is_some()});
            if let Some(other) = other {
                all["backup_provider"] = other.into();
            }
            (StatusCode::SERVICE_UNAVAILABLE, private(Json(all))).into_response()
        }
    })
}

const NO_VOICE: No = No::Told(StatusCode::CONFLICT, "This voice is not available here");

/// Who reads here.
fn reader(of: &Serves) -> Result<&Reads, No> {
    (of.config.reads.as_ref()).ok_or(No::Told(
        StatusCode::SERVICE_UNAVAILABLE,
        "Speech output is not configured",
    ))
}

/// A part of a text, read: what it is of, all of it, and from where.
async fn makes(
    of: &Serves,
    headers: &HeaderMap,
    voice: &str,
    (what, text, offset): (String, String, u64),
) -> Result<Result<Sound, String>, No> {
    // It is made to its end also if the app goes away: it is asked for again
    // when they come back, and who is at it now is not stopped halfway.
    let (its, name) = (reader(of)?.clone(), voice.to_owned());
    let (turns, who) = (of.clone(), headers.clone());
    let sound = tokio::spawn(async move {
        let turn = turns.reading.acquire().await;
        // It waited for its turn: one that may not be heard any more costs nothing.
        allowed(&turns, &who, Act::Listen).await?;
        // One that did not begin is not begun by who ends.
        let (Ok(_turn), Some(_work)) = (turn, turns.works.begin()) else {
            return Ok(Err("the door ends".into()));
        };
        Ok::<_, No>(its.read(&name, &what, &text, offset).await)
    });
    let sound = sound.await.map_err(|_| LOST)??;
    // The sound goes only to who can still ask for it.
    allowed(of, headers, Act::Listen).await?;
    Ok(sound)
}

/// How long the words of a recording are waited for, and how often they are looked for. It is
/// less than what the end of one lasts ([`daimon_client::live::ENDED_MS`]): who waits is
/// told that there are none.
const WORDS: (Duration, Duration) = (Duration::from_secs(55), Duration::from_secs(1));

/// An app says what is so now.
async fn live(State(of): State<Serves>, headers: HeaderMap, body: Body) -> Result<Response, No> {
    const WRONG: No = No::Told(StatusCode::BAD_REQUEST, "This cannot be said");
    let device = allowed(&of, &headers, Act::Write).await?;
    let body = to_bytes(body, 4096).await.map_err(|_| WRONG)?;
    let what: daimon_client::live::Write = serde_json::from_slice(&body).map_err(|_| WRONG)?;
    let (id, boot) = (what.id.clone(), what.boot.clone());
    // not the name of its grant, which is only of this door
    let source = sha256(&device.id)[..16].to_owned();
    let who = Source {
        id: &source,
        device: &device.kind,
    };
    let went = of
        .lives
        .say(who, what, live::now())
        .map_err(|no| match no {
            live::Not::Wrong => WRONG,
            live::Not::Old => No::Told(StatusCode::CONFLICT, "Something newer was said"),
            live::Not::Much => No::Told(StatusCode::TOO_MANY_REQUESTS, "It is said too often"),
        })?;
    if let Some(original) = went {
        tokio::spawn(words_of(of, (source, id, boot), original));
    }
    Ok(private(Json(json!({ "ok": true }))))
}

/// Looks for the words of a recording that an app gave, until they are written down or it is
/// known that they are not.
async fn words_of(of: Serves, (source, id, boot): (String, String, String), original: OriginalId) {
    let began = Instant::now();
    while began.elapsed() < WORDS.0 {
        tokio::time::sleep(WORDS.1).await;
        let (its, original) = (of.clone(), original.clone());
        let words = tokio::task::spawn_blocking(move || {
            let store = its.config.files.clone()?;
            let mut door = Door::open(&its.config).ok()?;
            match door.stands(&its.config, &store, &original).ok()? {
                Stands::Here(here) => here.words().map(str::to_owned),
                _ => None,
            }
        });
        if let Ok(Some(words)) = words.await {
            return of.lives.has_words(&source, &id, &boot, words, live::now());
        }
    }
    let none = String::new();
    of.lives.has_words(&source, &id, &boot, none, live::now());
}

/// The voice that the person chose, if they did.
async fn chosen(of: &Serves) -> Result<Option<Chosen>, No> {
    let (reads, state) = (reader(of)?.clone(), of.config.state.clone());
    let kept = tokio::task::spawn_blocking(move || {
        let now = crate::grants::now();
        reads.noticed(state.as_deref(), now)
    });
    kept.await.map_err(|_| LOST)?.map_err(|why| {
        eprintln!("daimon-reception: the voice that they chose: {why:?}");
        No::Told(
            StatusCode::SERVICE_UNAVAILABLE,
            "Which voice reads is not known now; try again",
        )
    })
}

/// The voices that there are, and which one reads.
async fn voices(State(of): State<Serves>, headers: HeaderMap) -> Result<Response, No> {
    allowed(&of, &headers, Act::See).await?;
    told_voices(&of, chosen(&of).await?.as_ref())
}

fn told_voices(of: &Serves, chosen: Option<&Chosen>) -> Result<Response, No> {
    let reads = reader(of)?;
    let voice = reads.reads(chosen);
    let all = reads.all().map(|(name, label)| Voice {
        name: name.to_owned(),
        label: label.to_owned(),
    });
    Ok(private(Json(Voices {
        schema: "daimon.gateway-voices/v1".into(),
        voices: all.collect(),
        voice: voice.to_owned(),
        chosen_at: (chosen.filter(|c| c.voice == voice && c.by_them())).map(|c| c.at),
    })))
}

/// One of the voices, by its name.
#[derive(Deserialize)]
struct ByName {
    voice: String,
}

async fn which(of: &Serves, body: Body) -> Result<String, No> {
    let body = to_bytes(body, 1024).await.map_err(|_| NO_VOICE)?;
    let ByName { voice } = serde_json::from_slice(&body).map_err(|_| NO_VOICE)?;
    (reader(of)?.named(Some(&voice), None).map(str::to_owned)).ok_or(NO_VOICE)
}

/// How one sounds. Who reads keeps what it did, by how the voice is made and what
/// it says: it is made once, and again only when one of these changes.
async fn voice_sample(
    State(of): State<Serves>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, No> {
    allowed(&of, &headers, Act::Listen).await?;
    let voice = which(&of, body).await?;
    let text = reader(&of)?.sample().to_owned();
    let sound = makes(&of, &headers, &voice, ("voice:sample".into(), text, 0)).await?;
    sound.map(sounds).map_err(|why| {
        eprintln!(
            "daimon-reception: {voice} has no sample: {}",
            why.escape_debug()
        );
        No::Told(
            StatusCode::SERVICE_UNAVAILABLE,
            "This voice cannot be heard now",
        )
    })
}

/// The person chooses which one reads, on each device that they have.
async fn voice_choose(
    State(of): State<Serves>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, No> {
    let device = allowed(&of, &headers, Act::Listen).await?;
    let voice = which(&of, body).await?;
    let state = of.config.state.clone().ok_or(NO_VOICE)?;
    let _work = work(&of)?;
    let one = Chosen {
        voice,
        by: device.label,
        at: crate::grants::now(),
        web: None,
    };
    let reads = reader(&of)?.clone();
    let kept = tokio::task::spawn_blocking(move || one.keep(&reads, &state)).await;
    let one = kept.map_err(|_| LOST)??;
    told_voices(&of, Some(&one))
}

fn sounds(sound: Sound) -> Response {
    let next = sound.next.map(|n| n.to_string()).unwrap_or_default();
    let headers = [
        ("content-type", "audio/wav".to_owned()),
        ("x-speech-provider", sound.provider),
        ("x-presentation-next-offset", next),
        ("x-audio-sha256", sound.sha256),
    ];
    let mut answer = private(sound.audio);
    for (name, value) in headers {
        if let Ok(value) = HeaderValue::from_str(&value) {
            answer.headers_mut().insert(name, value);
        }
    }
    answer
}

/// Where a message stands, for who does not know whether it arrived.
async fn receipt(
    State(of): State<Serves>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, No> {
    let config = of.config.clone();
    let store = (config.files.clone()).ok_or(No::Told(
        StatusCode::NOT_FOUND,
        "Nothing is taken by this door",
    ))?;
    let id = OriginalId(id);
    let stands = read(&of, &headers, Act::See, move |door| {
        let stands = door.stands(&config, &store, &id)?;
        Ok(match stands {
            Stands::Here(here) => Ok(here.receipt(&config, id)),
            Stands::Foreign => Err("original_foreign"),
            Stands::NotKnown => Err(daimon_client::v1::NOT_KNOWN),
        })
    });
    Ok(match stands.await? {
        Ok(receipt) => private(Json(receipt)),
        // Neither is an absence: who reads the number alone does not send it again.
        Err(code) => {
            let detail = match code {
                "original_foreign" => "It is of another person",
                _ => NOT_KNOWN,
            };
            (
                StatusCode::CONFLICT,
                Json(json!({"detail": detail, "code": code})),
            )
                .into_response()
        }
    })
}

/// Keeps a file that an original will name.
async fn upload(State(of): State<Serves>, headers: HeaderMap, body: Body) -> Result<Response, No> {
    gives(&of, &headers, Act::Attach).await?;
    let wrong = || Not::Asked("Original file unavailable, changed or above twenty MiB");
    let named = said(&headers, "x-file-reference").ok_or_else(wrong)?;
    let named = named.to_owned();
    let most = usize::try_from(give::FILE).unwrap_or(usize::MAX);
    let bytes = to_bytes(body, most).await.map_err(|_| wrong())?;
    let (_, store) = gives(&of, &headers, Act::Attach).await?;
    let work = work(&of)?;
    let kept = tokio::task::spawn_blocking(move || {
        let _work = work;
        give::keep(&store, &named, &bytes)
    });
    Ok(private(Json(
        kept.await.map_err(|e| Not::Sure(e.to_string()))??,
    )))
}

/// Says that something changed, as it happens: the app asks for what it is.
async fn changes(State(of): State<Serves>, headers: HeaderMap) -> Result<Response, No> {
    allowed(&of, &headers, Act::See).await?;
    let (give, gives) = mpsc::channel::<Result<Event, Infallible>>(1);
    tokio::spawn(async move {
        let mut told = of.told.clone();
        told.mark_changed();
        loop {
            let news = tokio::select! {
                () = give.closed() => return,
                news = tokio::time::timeout(BEATS, told.changed()) => news,
            };
            let changed = match news {
                Ok(Ok(())) => {
                    told.mark_unchanged();
                    true
                }
                Ok(Err(_)) => return,
                Err(_) => false,
            };
            // Nothing is told without looking right before at who it is.
            let theirs = allowed(&of, &headers, Act::See).await.is_ok();
            let event = if !theirs {
                Event::default().event("expired").data("{}")
            } else if changed {
                let what = json!({"changes": ["conversation", "stream"]});
                Event::default().data(what.to_string())
            } else {
                Event::default().comment("keepalive")
            };
            if give.send(Ok(event)).await.is_err() || !theirs {
                return;
            }
        }
    });
    let mut answer = Sse::new(ReceiverStream::new(gives)).into_response();
    let headers = answer.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    headers.insert("x-accel-buffering", header::HeaderValue::from_static("no"));
    Ok(answer)
}

/// What the person sees in their browser to accept an app, and what it asks.
fn pages() -> Router<Serves> {
    const PAGE: &str = include_str!("../../../dashboard/web/pair.html");
    const LOOKS: &str = include_str!("../../../dashboard/web/pair.css");
    const DOES: &str = include_str!("../../../dashboard/web/pair.js");
    let page = |kind, text| get(move || async move { shown(kind, text) });
    Router::new()
        .route("/pair", page("text/html; charset=utf-8", PAGE))
        .route("/assets/pair.css", page("text/css; charset=utf-8", LOOKS))
        .route(
            "/assets/pair.js",
            page("text/javascript; charset=utf-8", DOES),
        )
        .route("/api/interaction/access", get(access))
        .route("/api/gateway/v1/devices/ask", post(asks))
        .route("/api/gateway/v1/devices/claim", post(claims))
        .route("/api/gateway/v1/devices", get(devices))
        .route(
            "/api/gateway/v1/devices/waiting/{name}",
            get(waiting).post(decides),
        )
        .route("/api/gateway/v1/devices/{name}/remove", post(removes))
}

fn shown(kind: &'static str, text: &'static str) -> Response {
    let headers = [
        (header::CONTENT_TYPE, kind),
        (header::CACHE_CONTROL, "public, max-age=0, must-revalidate"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        ),
    ];
    (headers, text).into_response()
}

impl From<accept::Not> for No {
    fn from(e: accept::Not) -> Self {
        use accept::Not as E;
        let (code, why) = match e {
            E::Asked => (StatusCode::BAD_REQUEST, "Unknown request"),
            E::Already => (StatusCode::BAD_REQUEST, "This device was accepted already"),
            E::Nobody(why) => (StatusCode::NOT_FOUND, why),
            E::Full => (
                StatusCode::TOO_MANY_REQUESTS,
                "Too many devices are waiting",
            ),
            E::Now(why) => return Unknown::Now(why).into(),
        };
        Self::Told(code, why)
    }
}

/// The path of this door in the Home, if devices are accepted here.
fn entry(of: &Serves) -> Result<String, No> {
    let accepts = of.config.accepts.as_ref().map(|a| a.entry.clone());
    accepts.ok_or(No::Told(StatusCode::NOT_FOUND, "Devices are not enabled"))
}

/// The person in their own browser, and the token of what they do there. No
/// device is them.
async fn person(of: &Serves, headers: &HeaderMap) -> Result<String, No> {
    const NOBODY: No = No::Told(
        StatusCode::FORBIDDEN,
        "This account has no receiving conversation grant",
    );
    entry(of)?;
    if headers.contains_key(header::AUTHORIZATION) {
        return Err(No::Told(StatusCode::FORBIDDEN, "Do this from your Home"));
    }
    // Their Home knows them, and they may not be let in here any more.
    let now = || {
        tokio::task::spawn_blocking({
            let of = of.clone();
            move || of.grants.now(of.person)
        })
    };
    let is = |now: Result<Authority, Unknown>| match now {
        Err(Unknown::Nobody) => Err(NOBODY),
        other => Ok(other?),
    };
    let authority = is(now().await.map_err(|_| LOST)?)?;
    let accepts = of.config.accepts.as_ref().ok_or(NOBODY)?;
    let cookies = said(headers, "cookie").unwrap_or_default();
    let token = accept::person(accepts, &authority, cookies).await;
    // The same one, after the Home answered.
    if is(now().await.map_err(|_| LOST)?)? != authority {
        return Err(NOBODY);
    }
    token.map_err(|who| match who {
        Who::Nobody => No::Told(StatusCode::UNAUTHORIZED, "Sign in to your conversation"),
        Who::Other => NOBODY,
        Who::Now(why) => {
            eprintln!("daimon-reception: the Home: {why}");
            No::Told(
                StatusCode::SERVICE_UNAVAILABLE,
                "Shared authentication unavailable; retry shortly",
            )
        }
    })
}

/// The same, of one that changes something: it says it from the Home, with the
/// token that it was given.
async fn person_acts(of: &Serves, headers: &HeaderMap) -> Result<(), No> {
    let its = kept(of, |of| Ok(of.grants.now(of.person)?)).await?;
    if said(headers, "origin") != Some(its.origin.as_str()) {
        return Err(No::Told(StatusCode::FORBIDDEN, "Wrong request origin"));
    }
    let token = person(of, headers).await?;
    if said(headers, "x-dashboard-csrf") == Some(token.as_str()) {
        Ok(())
    } else {
        Err(No::Told(StatusCode::FORBIDDEN, "Action token missing"))
    }
}

async fn access(State(of): State<Serves>, headers: HeaderMap) -> Result<Response, No> {
    let token = person(&of, &headers).await?;
    Ok(private(Json(json!({ "csrf": token }))))
}

/// What a request says, of those that are short.
async fn short<T: serde::de::DeserializeOwned>(body: Body) -> Result<T, No> {
    let body = to_bytes(body, 16 * 1024).await;
    let read = body.ok().and_then(|b| serde_json::from_slice(&b).ok());
    read.ok_or_else(|| accept::Not::Asked.into())
}

/// Does it where waiting for the disk stops nobody.
async fn kept<T: Send + 'static>(
    of: &Serves,
    what: impl FnOnce(&Shared) -> Result<T, accept::Not> + Send + 'static,
) -> Result<T, No> {
    let of = of.clone();
    let done = tokio::task::spawn_blocking(move || what(&of)).await;
    Ok(done.map_err(|_| LOST)??)
}

async fn asks(State(of): State<Serves>, body: Body) -> Result<Response, No> {
    let entry = entry(&of)?;
    let ask: accept::Ask = short(body).await?;
    let said = kept(&of, move |of| {
        of.asks.ask(&of.grants, of.person, &entry, ask)
    });
    Ok(private(Json(said.await?)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    secret: String,
}

async fn claims(State(of): State<Serves>, body: Body) -> Result<Response, No> {
    let entry = entry(&of)?;
    let Claim { secret } = short(body).await?;
    let said = kept(&of, move |of| {
        of.asks.claim(&of.grants, of.person, &entry, &secret)
    });
    Ok(private(Json(said.await?)))
}

async fn devices(State(of): State<Serves>, headers: HeaderMap) -> Result<Response, No> {
    person(&of, &headers).await?;
    let all = kept(&of, |of| Ok(of.grants.list(of.person)?)).await?;
    Ok(private(Json(json!({ "devices": all }))))
}

async fn waiting(
    State(of): State<Serves>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<Response, No> {
    person(&of, &headers).await?;
    let said = kept(&of, move |of| of.asks.waiting(&of.grants, of.person, &name));
    Ok(private(Json(said.await?)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decides {
    accept: bool,
}

async fn decides(
    State(of): State<Serves>,
    headers: HeaderMap,
    Path(name): Path<String>,
    body: Body,
) -> Result<Response, No> {
    person_acts(&of, &headers).await?;
    let Decides { accept } = short(body).await?;
    let said = kept(&of, move |of| {
        of.asks.decide(&of.grants, of.person, &name, accept)
    });
    Ok(private(Json(said.await?)))
}

async fn removes(
    State(of): State<Serves>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<Response, No> {
    person_acts(&of, &headers).await?;
    if !accept::is_name(&name) {
        return Err(accept::Not::Nobody("No such device").into());
    }
    kept(&of, move |of| of.asks.remove(&of.grants, of.person, &name)).await?;
    Ok(private(Json(json!({}))))
}

#[cfg(test)]
#[path = "../tests/unit/serve.rs"]
mod tests;
