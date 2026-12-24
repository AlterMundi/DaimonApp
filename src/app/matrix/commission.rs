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
use super::foreground::{authenticate_foreground_body, settle_return, signed_reply};
use super::*;
use crate::interaction::{ForegroundConfig, ForegroundEngine, InteractionConfig};
use crate::store::{ConversationInput, WeCommission, WeOriginal, WePhase, WeSelection};
use daimon_engine_flag::{ConversationKey, EventKind, OVER_MATRIX, Obligation, ObligationEvent};
use std::time::Duration;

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
/// what it still answers is signed by nobody.
pub(super) fn withdraw(app: &App, cfg: &InteractionConfig, event: &str) -> Result<bool> {
    let store = &app.shared.store;
    let Some(c) = store
        .we_commissions(cfg.human_id)?
        .into_iter()
        .find(|c| c.original.event_id == event && c.phase != WePhase::Returning)
    else {
        return Ok(false);
    };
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
    app.shared
        .engine_flag
        .withdraw(&asker(&c.original.author), &[obligation_id(event)])?;
    Ok(true)
}

/// One pass: what is not handed yet is, and the answers that came are signed
/// and returned, each commission by itself, so a slow host holds no other.
pub(in crate::app) fn settle(app: &App) {
    let Some(cfg) = app.shared.config.interaction.as_ref() else {
        return;
    };
    let found = app.shared.engine_flag.pending_events().and_then(|events| {
        let events: Vec<ObligationEvent> = events
            .into_iter()
            .filter(|e| e.obligation.requester.as_str().starts_with(OVER_MATRIX))
            .collect();
        Ok((events, app.shared.store.we_commissions(cfg.human_id)?))
    });
    let (events, commissions) = match found {
        Ok(found) => found,
        Err(error) => {
            tracing::warn!("Requests over Matrix unreadable: {error:#}");
            return;
        }
    };
    let mut open = Vec::new();
    for c in commissions {
        let id = c.original.event_id.clone();
        open.push(obligation_id(&id));
        let engine = engine_named(&c.engine).unwrap_or(ForegroundEngine::Claude);
        {
            let mut active = app
                .shared
                .matrix_foreground_runs
                .lock()
                .expect("Matrix foreground mutex poisoned");
            if active.contains_key(&id) {
                continue;
            }
            active.insert(id.clone(), (engine, app.shared.shutdown.child_token()));
        }
        let mine: Vec<ObligationEvent> = events
            .iter()
            .filter(|e| e.obligation.id == obligation_id(&id))
            .cloned()
            .collect();
        let app = app.clone();
        tokio::spawn(async move {
            let _run = super::foreground::ForegroundRun {
                shared: &app.shared,
                event: &id,
            };
            if let Err(error) = advance(&app, &c, &mine).await {
                tracing::warn!(event = %id, "A request over Matrix waits: {error:#}");
            }
        });
    }
    // What a conversation still says of a request that is over.
    let running = |id: &str| {
        app.shared
            .matrix_foreground_runs
            .lock()
            .is_ok_and(|active| active.keys().any(|event| obligation_id(event) == id))
    };
    for e in events {
        if !open.contains(&e.obligation.id)
            && !running(&e.obligation.id)
            && let Err(error) = app
                .shared
                .engine_flag
                .deliver(&e.event_id, "suppressed:the request is over")
        {
            tracing::warn!(event = %e.event_id, "Its receipt is not recorded yet: {error:#}");
        }
    }
}

async fn advance(app: &App, listed: &WeCommission, events: &[ObligationEvent]) -> Result<()> {
    let cfg = app
        .shared
        .config
        .interaction
        .as_ref()
        .context("Missing integrating entry")?;
    let (store, flag) = (&app.shared.store, &app.shared.engine_flag);
    // As it is now: the pass before may have ended it since it was listed.
    let mut now = store.we_commissions(cfg.human_id)?.into_iter();
    let Some(c) = &now.find(|c| c.attempt.id == listed.attempt.id) else {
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
            tell(app, cfg, c, &Unsigned::Unconfirmed, text).await;
            moved(
                WePhase::Returning,
                WePhase::ReturnUncertain,
                json!({"reason":"author_receipt_unconfirmed"}),
            )?;
            return over(app, c, events, "return uncertain");
        }
        _ => {}
    }
    for e in events {
        let text = e.body["text"].as_str().unwrap_or_default().trim();
        // What it says while it goes on; blocked, it does not go on by itself.
        if e.kind == EventKind::Progress && e.body["report"]["state"] != "blocked" {
            let told = if c.input.is_some() {
                show(app, c, &format!("we-{}", e.event_id), text.to_owned())
            } else {
                let body = &c.engine;
                let said = match super::super::silence::spanish(&app.shared) {
                    true => format!("El cuerpo {body} sigue con lo que le pediste. Dice:"),
                    false => format!("The {body} body goes on with what you asked. It says:"),
                };
                write_to_asker(cfg, c, &e.event_id, &format!("{said}\n\n{text}")).await
            };
            if let Err(error) = &told {
                tracing::warn!(event = %c.original.event_id, "Whoever asked over Matrix is not told how it goes: {error:#}");
            }
            let receipt = told.map_or("progress, not told", |()| "progress");
            flag.deliver(&e.event_id, receipt)?;
            continue;
        }
        let why = match e.body["ended"].as_str() {
            Some(how) => Some(Unsigned::Ended(how.to_owned())),
            None => unsigned(cfg, c, e).await,
        };
        let refused = match why {
            None if text.is_empty() => Some(Unsigned::Empty),
            None if text.len() > SIGNED_LIMIT => Some(Unsigned::TooLong),
            why => why,
        };
        if let Some(why) = refused {
            let told = tell(app, cfg, c, &why, text).await;
            moved(
                WePhase::ProviderExposed,
                WePhase::ResultRetained,
                json!({"text":text,"reason":why.name(),"detail":why.detail(),"asker_told":told}),
            )?;
            return over(app, c, events, "not signed");
        }
        let config = engine_named(&c.engine)
            .and_then(|engine| cfg.matrix_foreground(engine))
            .context("Selected native foreground route is unavailable")?;
        let (observed, _) = authenticate_foreground_body(&config.transport, &c.source).await?;
        let send_id = uuid::Uuid::now_v7().to_string();
        let host = json!({"source":c.source,"body":observed,"text":text,"send_id":send_id,
            "original":{"event_id":c.original.event_id,"author":c.original.author,
                "thread_id":c.original.thread_id,"cursor":c.cursor}});
        moved(
            WePhase::ProviderExposed,
            WePhase::Returning,
            json!({"send_id":send_id,"text":text}),
        )?;
        let sent = tokio::select! {
            biased;
            _ = app.shared.shutdown.cancelled() => None,
            sent = host_command_mode(&config.transport, &host, Some("--we-return")) => sent.ok(),
        };
        let (phase, delivery) = settle_return(sent, &send_id, &c.original.thread_id);
        // Read back as its sender has it, or shown as this Gateway knows it.
        let read = match (&c.input, phase) {
            (Some(input), WePhase::Delivered) => read_back(app, cfg, c, input, &delivery).await,
            _ => Ok(()),
        };
        if phase != WePhase::Delivered {
            tell(app, cfg, c, &Unsigned::Unconfirmed, text).await;
        } else if let Err(error) = read {
            tracing::warn!(event = %c.original.event_id, "The signed answer could not be read back: {error:#}");
            let id = format!("we-{}", c.original.event_id);
            show(app, c, &id, text.to_owned())?;
        }
        moved(WePhase::Returning, phase, delivery)?;
        return over(app, c, events, "returned");
    }
    Ok(())
}

/// Its conversation answered: every event has its receipt and nothing is owed.
fn over(app: &App, c: &WeCommission, events: &[ObligationEvent], receipt: &str) -> Result<()> {
    let flag = &app.shared.engine_flag;
    for e in events {
        flag.deliver(&e.event_id, receipt)?;
    }
    flag.close_asked(&asker(&c.original.author), &c.original.event_id)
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

/// Tells whoever asked that the answer has no signature, why, and what it
/// says: the person in the app, another body in its thread, signed as the
/// Gateway's own. False: only the operator's command says it.
async fn tell(
    app: &App,
    cfg: &InteractionConfig,
    c: &WeCommission,
    why: &Unsigned,
    text: &str,
) -> bool {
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
    let said = format!("{notice}\n\n{text}");
    let (said, event) = (said.trim_end(), &c.original.event_id);
    let told = if c.input.is_some() {
        show(app, c, &format!("we-{event}"), said.to_owned())
    } else {
        write_to_asker(cfg, c, event, said).await
    };
    if let Err(error) = &told {
        tracing::warn!(event = %c.original.event_id, "Whoever asked over Matrix is not told: {error:#}");
    }
    told.is_ok()
}

/// Writes to the body that asked, in its thread, as the body this Gateway
/// signs its own messages with; once for each `of`.
async fn write_to_asker(
    cfg: &InteractionConfig,
    c: &WeCommission,
    of: &str,
    text: &str,
) -> Result<()> {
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
