//! `/we` with a conversation of the new core: a signed request to a body of
//! the being is a commission of the conversation that is that body
//! (`new_core_conversation`), and its answer goes back signed as it.
//!
//! The request is a direct obligation of the ledger both engines share, asked
//! by `matrix:BODY` (the body that signed it) and kept under the message's
//! identity: it survives a restart of either side and is handed once. The
//! conversation's entry says which body it answered as and whether that body
//! was verified; what is not that body's, or not verified now, is not signed:
//! whoever asked is told so and why, and gets the answer without a signature.
//!
//! It is over with an answer that does not say it goes on (one that says what
//! blocks it is an answer), and also when its turn ends with none, stopped or
//! not known how: nobody would ask again, so whoever asked is told, once.
//!
//! What its conversation says after that, as when what blocked it is solved,
//! goes to them too, as a later answer. And what their host does not take now
//! waits and is tried again, also after a restart: under an identity of its
//! own, so that it never arrives twice.
use super::foreground::{authenticate_foreground_body, settle_return, signed_reply};
use super::*;
use crate::interaction::{ForegroundConfig, ForegroundEngine, InteractionConfig};
use crate::store::{ConversationInput, WeCommission, WeOriginal, WePhase, WeSelection};
use daimon_engine_flag::{ConversationKey, EventKind, OVER_MATRIX, Obligation, ObligationEvent};
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The most a `/we` message carries.
const SIGNED_LIMIT: usize = 16384;
/// How long the operator's command waits for the end; `status` reads it later.
const PATIENCE: Duration = Duration::from_secs(1800);

/// The conversation of the new core that runs what this body is asked, or
/// None: the old engine's worker does. Refused, before anything is sent, where
/// neither can.
pub(in crate::app) fn runs_in(app: &App, config: &ForegroundConfig) -> Result<Option<String>> {
    let Some(named) = &config.new_core_conversation else {
        anyhow::ensure!(
            !app.shared.engine_flag.old_engine_off(),
            "The old engine is switched off and no conversation of the new core is named for this body (new_core_conversation): nothing was sent"
        );
        return Ok(None);
    };
    let key = config.new_core_key().context("Invalid conversation")?;
    anyhow::ensure!(
        super::super::new_core::owned_by_new(app, key),
        "The conversation named for this body ({named}) is not one of the new core: nothing was sent"
    );
    Ok(Some(named.clone()))
}

fn obligation_id(event: &str) -> String {
    format!("we:{event}")
}

fn asker(author: &str) -> ConversationKey {
    ConversationKey::new(format!("{OVER_MATRIX}{author}"))
}

fn engine_named(name: &str) -> Option<ForegroundEngine> {
    [
        ForegroundEngine::Claude,
        ForegroundEngine::Goose,
        ForegroundEngine::Antigravity,
    ]
    .into_iter()
    .find(|engine| engine.name() == name)
}

/// Takes one authenticated original as a commission of `conversation`.
/// `person`: the message of the app it carries, and where its sender reads
/// the thread from; without one the operator chose it, who routed it and did
/// not write it.
pub(super) async fn start(
    app: &App,
    cfg: &InteractionConfig,
    engine: ForegroundEngine,
    selected: WeSelection,
    person: Option<(&ConversationInput, &str)>,
    conversation: String,
) -> Result<Value> {
    selected.validate()?;
    let store = &app.shared.store;
    let (human, entry) = (cfg.human_id, cfg.entry());
    if store.we_status(human, entry, &selected.event_id)?.is_none() {
        let config = cfg
            .matrix_foreground(engine)
            .context("Selected native foreground route is unavailable")?;
        let source = body_of(&config.transport)?;
        let (observed, _) = authenticate_foreground_body(&config.transport, &source)
            .await
            .context("This body cannot be verified now, so it neither reads nor signs")?;
        let host = json!({"source":source,"body":observed,"original":selected});
        let original: WeOriginal = serde_json::from_value(
            host_command_mode(&config.transport, &host, Some("--we-read")).await?,
        )?;
        anyhow::ensure!(
            original.event_id == selected.event_id
                && original.author == selected.author
                && original.thread_id == selected.thread_id,
            "Matrix host returned another original"
        );
        let kept = json!({"conversation":conversation,"cursor":selected.cursor,
            "sender_cursor":person.map(|(_, cursor)| cursor)});
        store.we_start(
            human,
            entry,
            engine,
            source,
            observed,
            original,
            person.map(|(input, _)| input),
            Some(kept),
        )?;
        settle(app);
    }
    let until = tokio::time::Instant::now() + PATIENCE;
    loop {
        let status = store
            .we_status(human, entry, &selected.event_id)?
            .context("Retained original unavailable")?;
        let over = !matches!(
            status["phase"].as_str(),
            Some("starting" | "provider_exposed" | "returning")
        );
        // The person reads the answer in the app, when it comes.
        if over || person.is_some() || tokio::time::Instant::now() >= until {
            return Ok(status);
        }
        tokio::select! {
            _ = app.shared.shutdown.cancelled() => return Ok(status),
            () = tokio::time::sleep(Duration::from_millis(500)) => {}
        }
    }
}

/// The operator withdraws one: its conversation owes nothing any more, and
/// what it still answers is signed by nobody. Of one that is over, what
/// whoever asked was still to be told is dropped; one that said it is blocked
/// is its conversation's still, until then.
pub(super) fn withdraw(app: &App, cfg: &InteractionConfig, event: &str) -> Result<bool> {
    let (store, flag) = (&app.shared.store, &app.shared.engine_flag);
    let Some(c) = store.we_commission(cfg.human_id, event)? else {
        return Ok(false);
    };
    if c.ended() {
        let mut dropped = store.we_settle_owed(&c.attempt, false)?;
        for e in flag.pending_events()? {
            if e.obligation.id == obligation_id(event) {
                flag.deliver(&e.event_id, "suppressed:dropped by the operator")?;
                dropped = true;
            }
        }
        if flag.obligation_state(&obligation_id(event))?.as_deref() == Some("open") {
            flag.withdraw(&asker(&c.original.author), &[obligation_id(event)])?;
            dropped = true;
        }
        return Ok(dropped);
    }
    if !matches!(c.phase, WePhase::Starting | WePhase::ProviderExposed) {
        return Ok(false);
    }
    let phase = match c.phase {
        WePhase::Starting => WePhase::Rejected,
        _ => WePhase::ProviderUncertain,
    };
    let reason = json!({"reason":"foreground_interrupted"});
    if !store.we_transition(
        cfg.human_id,
        cfg.entry(),
        &c.attempt,
        c.phase,
        phase,
        reason,
    )? {
        return Ok(false);
    }
    flag.withdraw(&asker(&c.original.author), &[obligation_id(event)])?;
    Ok(true)
}

/// When each request that waits is tried again, and what it had then to say.
static AGAIN: Mutex<Option<HashMap<String, Wait>>> = Mutex::new(None);
/// The longest a request waits for a host that does not answer.
const LONGEST: Duration = Duration::from_secs(300);

struct Wait {
    at: Instant,
    after: Duration,
    events: usize,
}

/// Something new to say is tried at once.
fn waits(id: &str, events: usize) -> bool {
    let all = AGAIN.lock().unwrap_or_else(PoisonError::into_inner);
    (all.as_ref().and_then(|all| all.get(id)))
        .is_some_and(|w| w.events == events && Instant::now() < w.at)
}

fn went(id: &str, events: usize, well: bool) {
    let mut all = AGAIN.lock().unwrap_or_else(PoisonError::into_inner);
    let all = all.get_or_insert_default();
    let before = all.remove(id);
    if !well {
        let after = before.map_or(Duration::from_secs(1), |w| (w.after * 2).min(LONGEST));
        let at = Instant::now() + after;
        all.insert(id.to_owned(), Wait { at, after, events });
    }
}

/// One pass: what is not handed yet is, and the answers that came are signed
/// and returned, each commission by itself, so a slow host holds no other.
pub(in crate::app) fn settle(app: &App) {
    let Some(cfg) = app.shared.config.interaction.as_ref() else {
        return;
    };
    let store = &app.shared.store;
    let found = app.shared.engine_flag.pending_events().and_then(|events| {
        let mut said: HashMap<String, Vec<ObligationEvent>> = HashMap::new();
        for e in events {
            if e.obligation.requester.as_str().starts_with(OVER_MATRIX) {
                said.entry(e.obligation.id.clone()).or_default().push(e);
            }
        }
        Ok((said, store.we_commissions(cfg.human_id)?))
    });
    let (mut said, commissions) = match found {
        Ok(found) => found,
        Err(error) => {
            tracing::warn!("Requests over Matrix unreadable: {error:#}");
            return;
        }
    };
    for c in commissions {
        let events = said
            .remove(&obligation_id(&c.original.event_id))
            .unwrap_or_default();
        go(app, &c.original.event_id, &c.engine, events);
    }
    // What a conversation still says of a request that is over.
    for (id, events) in said {
        let event = id.strip_prefix("we:").unwrap_or(&id);
        match store.we_commission(cfg.human_id, event) {
            Ok(Some(c)) if c.ended() => go(app, event, &c.engine, events),
            // One that ended meanwhile is seen in the next pass.
            Ok(Some(c)) if !matches!(c.phase, WePhase::Rejected | WePhase::ProviderUncertain) => {}
            Ok(_) => {
                for e in events {
                    let done = app
                        .shared
                        .engine_flag
                        .deliver(&e.event_id, "suppressed:the request is withdrawn");
                    if let Err(error) = done {
                        tracing::warn!(event = %e.event_id, "Its receipt is not recorded yet: {error:#}");
                    }
                }
            }
            Err(error) => tracing::warn!(event, "A request over Matrix is unreadable: {error:#}"),
        }
    }
}

/// Advances one request by itself, one step at a time.
fn go(app: &App, event: &str, engine: &str, events: Vec<ObligationEvent>) {
    if waits(event, events.len()) {
        return;
    }
    let engine = engine_named(engine).unwrap_or(ForegroundEngine::Claude);
    {
        let mut active = app
            .shared
            .matrix_foreground_runs
            .lock()
            .expect("Matrix foreground mutex poisoned");
        if active.contains_key(event) {
            return;
        }
        active.insert(
            event.to_owned(),
            (engine, app.shared.shutdown.child_token()),
        );
    }
    let (app, event) = (app.clone(), event.to_owned());
    tokio::spawn(async move {
        let _run = super::foreground::ForegroundRun {
            shared: &app.shared,
            event: &event,
        };
        let done = advance(&app, &event, &events).await;
        went(&event, events.len(), done.is_ok());
        if let Err(error) = done {
            tracing::warn!(event, "A request over Matrix waits: {error:#}");
        }
    });
}

async fn advance(app: &App, event: &str, events: &[ObligationEvent]) -> Result<()> {
    let cfg = app
        .shared
        .config
        .interaction
        .as_ref()
        .context("Missing integrating entry")?;
    let (store, flag) = (&app.shared.store, &app.shared.engine_flag);
    // As it is now: the pass before may have ended it since it was listed.
    let Some(c) = &store.we_commission(cfg.human_id, event)? else {
        return Ok(());
    };
    let moved = |previous, next, what| {
        let done = store.we_transition(cfg.human_id, cfg.entry(), &c.attempt, previous, next, what);
        done.and_then(|done| {
            anyhow::ensure!(done, "The request changed meanwhile");
            Ok(())
        })
    };
    match c.phase {
        WePhase::Starting => {
            hand(app, cfg, c)?;
            return moved(WePhase::Starting, WePhase::ProviderExposed, json!({}));
        }
        // The Gateway ended while it was being sent: a signed message is never
        // sent again without knowing.
        WePhase::Returning => {
            let text = c.text.as_deref().unwrap_or_default();
            let told = tell(app, cfg, c, &Unsigned::Unconfirmed, text).await;
            let mut end = json!({"reason":"author_receipt_unconfirmed"});
            told.keep(&mut end);
            moved(WePhase::Returning, WePhase::ReturnUncertain, end)?;
            let by = |e: &&ObligationEvent| Some(&e.event_id) == c.event.as_ref();
            return match events.iter().find(by) {
                Some(e) => over(app, c, e, "return uncertain"),
                None => Ok(()),
            };
        }
        WePhase::Rejected | WePhase::ProviderUncertain => return Ok(()),
        WePhase::Delivered | WePhase::ReturnUncertain | WePhase::ResultRetained => {
            return late(app, cfg, c, events).await;
        }
        WePhase::ProviderExposed => {}
    }
    // How it goes does not hold back the answer.
    let mut untold = Vec::new();
    for e in events {
        let text = said(e);
        // What it says while it goes on; blocked, it does not go on by itself.
        if goes_on(e) {
            match progress(app, cfg, c, e).await {
                Told::Not => untold.push(e),
                told => flag.deliver(&e.event_id, told.receipt("progress"))?,
            }
            continue;
        }
        if let Some(why) = refusal(cfg, c, e).await {
            let told = tell(app, cfg, c, &why, text).await;
            let mut end = json!({"text":text,"event":e.event_id,"reason":why.name(),
                "detail":why.detail()});
            told.keep(&mut end);
            moved(WePhase::ProviderExposed, WePhase::ResultRetained, end)?;
            obsolete(app, &untold)?;
            return over(app, c, e, "not signed");
        }
        let send_id = send_id(e);
        let (config, host) = signing(cfg, c, text, &send_id).await?;
        moved(
            WePhase::ProviderExposed,
            WePhase::Returning,
            json!({"send_id":send_id,"text":text,"event":e.event_id}),
        )?;
        let sent = tokio::select! {
            biased;
            _ = app.shared.shutdown.cancelled() => None,
            sent = host_command_mode(&config.transport, &host, Some("--we-return")) => sent.ok(),
        };
        let (phase, mut delivery) = settle_return(sent, &send_id, &c.original.thread_id);
        // Read back as its sender has it, or shown as this Gateway knows it.
        let read = match (&c.input, phase) {
            (Some(input), WePhase::Delivered) => read_back(app, cfg, c, input, &delivery).await,
            _ => Ok(()),
        };
        if phase != WePhase::Delivered {
            let told = tell(app, cfg, c, &Unsigned::Unconfirmed, text).await;
            told.keep(&mut delivery);
        } else if let Err(error) = read {
            tracing::warn!(event = %c.original.event_id, "The signed answer could not be read back: {error:#}");
            let id = format!("we-{}", c.original.event_id);
            show(app, c, &id, text.to_owned())?;
        }
        moved(WePhase::Returning, phase, delivery)?;
        obsolete(app, &untold)?;
        return over(app, c, e, "returned");
    }
    anyhow::ensure!(untold.is_empty(), "Whoever asked is not told how it goes");
    Ok(())
}

/// The request is over: what whoever asked was not told, first, and then what
/// its conversation said later. Each is tried again until their host takes it.
async fn late(
    app: &App,
    cfg: &InteractionConfig,
    c: &WeCommission,
    events: &[ObligationEvent],
) -> Result<()> {
    let (store, flag) = (&app.shared.store, &app.shared.engine_flag);
    if let Some(owed) = &c.owed {
        let told = say(app, cfg, c, &c.original.event_id, owed).await;
        anyhow::ensure!(told != Told::Not, "Whoever asked is not told how it ended");
        store.we_settle_owed(&c.attempt, told == Told::Yes)?;
    }
    let withdrawn = flag.withdrawn(&obligation_id(&c.original.event_id))?;
    for e in events {
        if withdrawn {
            flag.deliver(&e.event_id, "suppressed:the request is withdrawn")?;
            continue;
        }
        // The Gateway ended before it wrote the receipt.
        if c.event.as_ref() == Some(&e.event_id) {
            over(app, c, e, "returned")?;
            continue;
        }
        let text = said(e);
        let told = if goes_on(e) {
            progress(app, cfg, c, e).await
        } else if let Some(why) = refusal(cfg, c, e).await {
            // That nobody will answer is told once.
            let known = ["stopped", "quota_after_work", "end_unknown", "no_answer"];
            let again = matches!(why, Unsigned::Ended(_))
                && c.reason.as_deref().is_some_and(|r| known.contains(&r));
            if again {
                Told::Never
            } else {
                let notice = notice(app, c, &why, text);
                say(app, cfg, c, &e.event_id, &notice).await
            }
        } else {
            let text = format!("{}\n\n{text}", later(app));
            let send_id = send_id(e);
            let (config, host) = signing(cfg, c, &text, &send_id).await?;
            let sent = host_command_mode(&config.transport, &host, Some("--we-return")).await?;
            let (phase, _) = settle_return(Some(sent), &send_id, &c.original.thread_id);
            anyhow::ensure!(
                phase == WePhase::Delivered,
                "The later answer has no receipt"
            );
            if c.input.is_some() {
                show(app, c, &format!("we-{}", e.event_id), text)?;
            }
            Told::Yes
        };
        anyhow::ensure!(
            told != Told::Not,
            "Whoever asked is not told what came later"
        );
        let receipt = told.receipt("later");
        if goes_on(e) {
            flag.deliver(&e.event_id, receipt)?;
        } else {
            over(app, c, e, receipt)?;
        }
    }
    Ok(())
}

fn later(app: &App) -> &'static str {
    match super::super::silence::spanish(&app.shared) {
        true => "Respuesta posterior a lo que pediste en este hilo:",
        false => "A later answer to what you asked in this thread:",
    }
}

fn said(e: &ObligationEvent) -> &str {
    e.body["text"].as_str().unwrap_or_default().trim()
}

fn blocked(e: &ObligationEvent) -> bool {
    e.body["report"]["state"] == "blocked"
}

fn goes_on(e: &ObligationEvent) -> bool {
    e.kind == EventKind::Progress && !blocked(e)
}

/// The identity an answer is sent under: the host takes each once.
fn send_id(e: &ObligationEvent) -> String {
    let name = format!("we-answer:{}", e.event_id);
    uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, name.as_bytes()).to_string()
}

/// What the asked body's host is given to sign `text`, once it is verified.
async fn signing<'a>(
    cfg: &'a InteractionConfig,
    c: &WeCommission,
    text: &str,
    send_id: &str,
) -> Result<(&'a ForegroundConfig, Value)> {
    let config = engine_named(&c.engine)
        .and_then(|engine| cfg.matrix_foreground(engine))
        .context("Selected native foreground route is unavailable")?;
    let (observed, _) = authenticate_foreground_body(&config.transport, &c.source).await?;
    let host = json!({"source":c.source,"body":observed,"text":text,"send_id":send_id,
        "original":{"event_id":c.original.event_id,"author":c.original.author,
            "thread_id":c.original.thread_id,"cursor":c.cursor}});
    Ok((config, host))
}

async fn progress(
    app: &App,
    cfg: &InteractionConfig,
    c: &WeCommission,
    e: &ObligationEvent,
) -> Told {
    let (body, text) = (&c.engine, said(e));
    let said = match (&c.input, super::super::silence::spanish(&app.shared)) {
        (Some(_), _) => text.to_owned(),
        (None, true) => {
            format!("El cuerpo {body} sigue con lo que le pediste. Dice:\n\n{text}")
        }
        (None, false) => {
            format!("The {body} body goes on with what you asked. It says:\n\n{text}")
        }
    };
    say(app, cfg, c, &e.event_id, &said).await
}

/// Its answer came first: how it went is not told any more.
fn obsolete(app: &App, untold: &[&ObligationEvent]) -> Result<()> {
    for e in untold {
        let flag = &app.shared.engine_flag;
        flag.deliver(&e.event_id, "progress, not told: its answer came first")?;
    }
    Ok(())
}

/// Its conversation answered with `e`, which has its receipt, and owes nothing
/// more; what is blocked is still its own to end.
fn over(app: &App, c: &WeCommission, e: &ObligationEvent, receipt: &str) -> Result<()> {
    let flag = &app.shared.engine_flag;
    if !blocked(e) {
        flag.close_asked(&asker(&c.original.author), &c.original.event_id)?;
    }
    flag.deliver(&e.event_id, receipt)
}

/// Writes the request in the ledger, where its conversation takes it. By its
/// identity: again changes nothing.
fn hand(app: &App, cfg: &InteractionConfig, c: &WeCommission) -> Result<()> {
    let flag = &app.shared.engine_flag;
    let config = engine_named(&c.engine)
        .and_then(|engine| cfg.matrix_foreground(engine))
        .context("Selected native foreground route is unavailable")?;
    anyhow::ensure!(
        runs_in(app, config)?.as_deref() == Some(c.conversation.as_str()),
        "Another conversation is named for this body now"
    );
    let (author, event) = (&c.original.author, &c.original.event_id);
    // Whose words they are is the record's, never the text's.
    let paired = match &c.input {
        Some(input) => {
            app.shared
                .store
                .conversation_input_read(cfg.human_id, cfg.entry(), input)?
                .private_matrix_host_access
        }
        None => false,
    };
    let (from, words, parent, routed) = match &c.input {
        Some(input) => (
            if paired {
                "the paired person, over Matrix"
            } else {
                "the app, over Matrix"
            },
            if paired { json!("person") } else { Value::Null },
            json!({"instruction":input,"human":cfg.human_id.to_string(),"channel":"conversation"}),
            if paired {
                "The paired person wrote it in the app to this body."
            } else {
                "It was written in the app to this body, and nothing proves that the paired person wrote it."
            },
        ),
        None => (
            "another body of this being, over Matrix",
            json!("another"),
            Value::Null,
            "The operator only chose which conversation runs it and did not write it.",
        ),
    };
    let text = format!(
        "{}\n\n[Matrix: signed by {author} in the thread {}. {routed} Your final answer goes back there, signed as this body.]",
        c.original.text, c.original.thread_id
    );
    let id = obligation_id(event);
    flag.register_obligation(&Obligation {
        id: id.clone(),
        requester: asker(author),
        executor: ConversationKey::new(&c.conversation),
        instruction: format!("we-{event}"),
        author: json!({"kind":"session_request","direct":true,"consultation":event,
            "from":asker(author).as_str(),"from_name":from,"words":words}),
        state: "open".into(),
        epoch: String::new(),
    })?;
    flag.bind_request(
        &id,
        &daimon_engine_flag::request_content(&text, &parent, true),
    )
}

/// Why an answer has no signature of the asked body.
enum Unsigned {
    /// The conversation that answered is not that body, or it is not verified.
    Body(String),
    Empty,
    TooLong,
    /// It was sent, and nobody confirmed it.
    Unconfirmed,
    /// Its turn ended with no answer: `stopped`, `quota`, `unknown`, or it
    /// said nothing.
    Ended(String),
}

impl Unsigned {
    fn name(&self) -> &'static str {
        match self {
            Self::Body(_) => "body_unverified",
            Self::Empty => "no_answer",
            Self::TooLong => "answer_too_long",
            Self::Unconfirmed => "author_receipt_unconfirmed",
            Self::Ended(how) => match how.as_str() {
                "stopped" => "stopped",
                "quota" => "quota_after_work",
                "unknown" => "end_unknown",
                _ => "no_answer",
            },
        }
    }

    fn detail(&self) -> &str {
        match self {
            Self::Body(why) => why,
            Self::Empty => "it ended with no answer",
            Self::TooLong => "it is longer than one signed message",
            Self::Unconfirmed => "its delivery is not confirmed",
            Self::Ended(how) => match how.as_str() {
                "stopped" => "its turn was stopped while it worked on it",
                "quota" => "its quota ran out after it had begun",
                "unknown" => "how its turn ended is not known",
                _ => "its turn ended with no answer",
            },
        }
    }
}

/// Why this event is no answer the asked body can sign; None: it is.
async fn refusal(
    cfg: &InteractionConfig,
    c: &WeCommission,
    e: &ObligationEvent,
) -> Option<Unsigned> {
    if let Some(how) = e.body["ended"].as_str() {
        return Some(Unsigned::Ended(how.to_owned()));
    }
    match (unsigned(cfg, c, e).await, said(e)) {
        (None, "") => Some(Unsigned::Empty),
        // With room for the words that begin a later one.
        (None, text) if text.len() > SIGNED_LIMIT - 256 => Some(Unsigned::TooLong),
        (why, _) => why,
    }
}

/// Why this answer cannot be signed as the asked body; None: it can.
async fn unsigned(
    cfg: &InteractionConfig,
    c: &WeCommission,
    e: &ObligationEvent,
) -> Option<Unsigned> {
    let why = |s: &str| Some(Unsigned::Body(s.to_owned()));
    let Some(config) = engine_named(&c.engine).and_then(|engine| cfg.matrix_foreground(engine))
    else {
        return why("this Gateway has no such body any more");
    };
    if body_of(&config.transport).ok().as_ref() != Some(&c.source)
        || config.new_core_conversation.as_deref() != Some(c.conversation.as_str())
    {
        return why("another conversation or body is named for it now");
    }
    let by = &e.body["answered_as"];
    // Why first: it may also be why no body is named.
    if let Some(reason) = by["unverified"].as_str() {
        return why(reason);
    }
    if by["embodiment_id"] != c.source.embodiment_id {
        return why("the conversation that answered is not that body");
    }
    // Its host may only be starting again.
    for wait in [2, 2, 0] {
        if authenticate_foreground_body(&config.transport, &c.source)
            .await
            .is_ok()
        {
            return None;
        }
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
    why("its Matrix host does not confirm that body now")
}

/// Whether whoever asked was told something.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Told {
    Yes,
    /// Nothing can tell them: only the operator's command says it.
    Never,
    /// Their host did not take it now.
    Not,
}

impl Told {
    fn receipt(self, said: &'static str) -> &'static str {
        match self {
            Self::Yes => said,
            _ => "not told: only the operator reads it",
        }
    }
}

/// How a notice went, with its words where it has to be tried again.
struct Notice {
    told: Told,
    said: String,
}

impl Notice {
    fn keep(self, outcome: &mut Value) {
        outcome["asker_told"] = json!(self.told == Told::Yes);
        if self.told == Told::Not {
            outcome["owed"] = json!(self.said);
        }
    }
}

/// Tells whoever asked that the answer has no signature, why, and what it says.
async fn tell(
    app: &App,
    cfg: &InteractionConfig,
    c: &WeCommission,
    why: &Unsigned,
    text: &str,
) -> Notice {
    let said = notice(app, c, why, text);
    let told = say(app, cfg, c, &c.original.event_id, &said).await;
    Notice { told, said }
}

fn notice(app: &App, c: &WeCommission, why: &Unsigned, text: &str) -> String {
    let body = &c.engine;
    let spanish = super::super::silence::spanish(&app.shared);
    let notice = match (why, spanish) {
        (Unsigned::Body(why), true) => {
            format!("El cuerpo {body} hoy no puede firmar: {why}. Su respuesta, sin firma:")
        }
        (Unsigned::Body(why), false) => {
            format!("The {body} body cannot sign today: {why}. Its answer, unsigned:")
        }
        (Unsigned::Ended(how), true) => {
            let why = match how.as_str() {
                "stopped" => "su turno se detuvo mientras trabajaba en eso",
                "quota" => "se le agotó la cuota después de empezar",
                "unknown" => "no se sabe cómo terminó su turno",
                _ => "su turno terminó sin respuesta",
            };
            format!(
                "El cuerpo {body} no va a responder a esto: {why}. Puede haber hecho una parte. Si todavía hace falta, hay que pedírselo de nuevo."
            )
        }
        (why @ Unsigned::Ended(_), false) => format!(
            "The {body} body will not answer this: {}. It may have done a part of it. If it is still needed, ask it again.",
            why.detail()
        ),
        (why, true) => format!(
            "La respuesta del cuerpo {body} no llegó firmada ({}). Dice:",
            why.detail()
        ),
        (why, false) => format!(
            "The answer of the {body} body did not arrive signed ({}). It says:",
            why.detail()
        ),
    };
    format!("{notice}\n\n{text}").trim_end().to_owned()
}

/// Says it to whoever asked, once for each `of`: the person in the app,
/// another body in its thread, signed as the Gateway's own.
async fn say(app: &App, cfg: &InteractionConfig, c: &WeCommission, of: &str, text: &str) -> Told {
    let told = if c.input.is_some() {
        show(app, c, &format!("we-{of}"), text.to_owned())
    } else {
        match writer(cfg, c) {
            Ok((origin, own)) => write_to_asker(origin, own, c, of, text).await,
            Err(error) => {
                tracing::warn!(event = %c.original.event_id, "Whoever asked over Matrix cannot be told: {error:#}");
                return Told::Never;
            }
        }
    };
    match told {
        Ok(()) => Told::Yes,
        Err(error) => {
            tracing::warn!(event = %c.original.event_id, "Whoever asked over Matrix is not told yet: {error:#}");
            Told::Not
        }
    }
}

/// The body this Gateway signs its own messages with, for one that asked.
fn writer<'a>(
    cfg: &'a InteractionConfig,
    c: &WeCommission,
) -> Result<(
    &'a crate::interaction::MatrixTransportConfig,
    crate::store::MatrixAuthor,
)> {
    let origin = cfg
        .claude_foreground
        .as_ref()
        .and_then(|claude| claude.interaction_origin.as_ref())
        .context("This Gateway has no body of its own to write with")?;
    let own = body_of(origin)?;
    anyhow::ensure!(
        own.embodiment_id != c.original.author && own.embodiment_id != c.source.embodiment_id,
        "It was asked by this Gateway's own body: its operator reads it here"
    );
    Ok((origin, own))
}

/// Writes to the body that asked, in its thread; once for each `of`.
async fn write_to_asker(
    origin: &crate::interaction::MatrixTransportConfig,
    own: crate::store::MatrixAuthor,
    c: &WeCommission,
    of: &str,
    text: &str,
) -> Result<()> {
    let mut text = text.to_owned();
    let mut end = text.len().min(SIGNED_LIMIT);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    let (observed, _) = authenticate_foreground_body(&sender_of(origin)?, &own).await?;
    let mut to = origin.clone();
    *to.command.last_mut().context("Missing origin option")? = c.original.author.clone();
    let id = uuid::Uuid::new_v5(
        &uuid::Uuid::NAMESPACE_OID,
        format!("we-unsigned:{of}").as_bytes(),
    )
    .to_string();
    let request = json!({"source":own,"body":observed,"request_id":id,
        "thread_id":c.original.thread_id,"text":text});
    let sent = host_command_mode(&to, &request, None).await?;
    anyhow::ensure!(
        sent["request_id"] == id && sent["state"] == "delivered",
        "Its receipt did not come"
    );
    Ok(())
}

/// The signed answer, as the body that asked for the person has it, goes to
/// the person's message in the app.
async fn read_back(
    app: &App,
    cfg: &InteractionConfig,
    c: &WeCommission,
    input: &str,
    delivery: &Value,
) -> Result<()> {
    let origin = cfg
        .claude_foreground
        .as_ref()
        .and_then(|claude| claude.interaction_origin.as_ref())
        .context("The sending body is not configured any more")?;
    let reply = signed_reply(
        &sender_of(origin)?,
        &c.source.embodiment_id,
        &c.original.thread_id,
        delivery,
        c.sender_cursor.clone(),
    )
    .await?;
    app.shared.store.conversation_private_matrix_record_reply(
        cfg.human_id,
        cfg.entry(),
        input,
        reply,
    )
}

fn show(app: &App, c: &WeCommission, id: &str, text: String) -> Result<()> {
    super::super::new_core::answer_at(
        app,
        id,
        &ConversationKey::new(&c.conversation),
        None,
        c.input.as_deref(),
        text,
    )
}

/// The person's message could not be given to the body they wrote to: told
/// where they wrote it.
pub(in crate::app) fn not_taken(app: &App, input: &ConversationInput, why: &anyhow::Error) {
    let sent = app
        .shared
        .store
        .conversation_input_read(input.human, input.entry, &input.id)
        .is_ok_and(|now| now.phase != "retained");
    let text = match (sent, super::super::silence::spanish(&app.shared)) {
        (false, true) => format!("No se envió nada: {why}."),
        (false, false) => format!("Nothing was sent: {why}."),
        (true, true) => format!("Tu mensaje se envió, pero ese cuerpo no lo tomó: {why}."),
        (true, false) => format!("Your message was sent, but that body did not take it: {why}."),
    };
    let from = crate::engine_flag::key(input.entry);
    let said = super::super::new_core::answer_at(
        app,
        &format!("we-not-taken-{}", input.id),
        &from,
        None,
        Some(&input.id),
        text,
    );
    if let Err(error) = said {
        tracing::warn!(input_id = %input.id, "Could not say that a body did not take a message: {error:#}");
    }
}
