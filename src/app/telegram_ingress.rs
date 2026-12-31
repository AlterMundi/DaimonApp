//! Gateway admission and dispatch for the optional Telegram adapter.
use super::*;
use crate::engine_flag::{EntryPoint, IngressKind, Route};
use crate::{
    commands::{default_bot_commands, new_core_bot_commands},
    store::TelegramUpdateAdmission,
    tele_daimon::{
        self, GATEWAY_CLIENT_API, GatewayClientOffer, GatewayClientReply, GatewayClientRequest,
        GatewayIngress, IngressReply, IngressRequest, Lifecycle, ORIGINAL_SUBMIT, OriginalReceipt,
    },
    telegram::Update,
};

pub(super) async fn connect(
    config: &Config,
    store: &Store,
) -> Result<(TelegramClient, Option<crate::telegram::User>)> {
    if config.telegram.enabled && !config.telegram.external_polling {
        let client = tele_daimon::client(&config.telegram)?;
        if let Some(identity) = tele_daimon::identify(&client, config.interaction.is_some()).await?
        {
            store.save_bot_state("telegram_identity", &serde_json::to_string(&identity)?)?;
            return Ok((client, Some(identity)));
        }
        tracing::warn!("Telegram identity unavailable; starting DaimonGateway without Telegram");
    }
    let retained: Option<crate::telegram::User> = store
        .bot_state_value("telegram_identity")?
        .map(|value| serde_json::from_str(&value))
        .transpose()?;
    #[cfg(unix)]
    if config.telegram.enabled && config.telegram.external_polling {
        let selected = config.telegram.external_bot_id;
        let previous = retained.as_ref().map(|bot| bot.id);
        anyhow::ensure!(
            selected
                .zip(previous)
                .is_none_or(|(selected, previous)| selected == previous),
            "External Telegram bot does not match the journal identity"
        );
        if let Some(id) = selected.or(previous).filter(|id| *id > 0) {
            let control = config
                .session_control
                .as_ref()
                .context("Missing owner control socket")?;
            return Ok((
                TelegramClient::new_relay(control.socket_path.clone(), id),
                retained,
            ));
        }
        tracing::warn!("External Telegram requires a selected bot ID; Gateway remains available");
    }
    Ok((TelegramClient::disabled(), retained))
}

impl App {
    fn telegram_menu(&self) -> Vec<crate::telegram::BotCommand> {
        match self.shared.engine_flag.new_core_serves() {
            Ok(true) => return new_core_bot_commands(),
            Ok(false) => {}
            Err(error) => tracing::warn!("Who serves is not known for the menu: {error:#}"),
        }
        let mut menu = default_bot_commands();
        if self.shared.config.nexus.is_some() {
            menu.push(crate::telegram::BotCommand {
                command: "nexus".into(),
                description: "/nexus [connect|disconnect|status|reconcile|recover|open] [table]"
                    .into(),
            });
        }
        menu
    }

    pub(super) async fn run_telegram_ingress(
        &self,
        shutdown: impl std::future::Future<Output = ()>,
    ) -> Result<()> {
        topic_publications::recover(self.shared.clone())?;
        release_ready_topics(self)?;
        let menu = self.telegram_menu();
        let mut gateway = TelegramGateway::new(self.clone());
        tele_daimon::poll(
            &self.shared.telegram,
            &menu,
            self.shared.config.poll_timeout_seconds,
            &mut gateway,
            shutdown,
            |notice| {
                let app = self.clone();
                async move {
                    let (icon, status) = match notice {
                        Lifecycle::Started => ("🟢", "started"),
                        Lifecycle::Stopped => ("🔴", "stopped"),
                        Lifecycle::PollConflict => ("🔴", "stopped: getUpdates conflict"),
                    };
                    tracing::info!("Telegram ingress {status}");
                    app.notify_primary_user(&format!(
                        "{icon} Telecodex {} {status}",
                        app_version_label()
                    ))
                    .await;
                }
            },
        )
        .await
    }
}

type Capture = tokio::task::JoinHandle<Result<()>>;

pub(super) type Dispatchers = StdMutex<HashMap<SessionKey, mpsc::UnboundedSender<Dispatch>>>;

pub(super) enum Dispatch {
    Live(Box<Update>, Capture),
    Release,
}

fn enqueue(app: &App, key: SessionKey, work: Dispatch) -> Result<()> {
    let mut dispatchers = app
        .shared
        .telegram_dispatchers
        .lock()
        .expect("Telegram dispatchers poisoned");
    let sender = dispatchers.entry(key).or_insert_with(|| {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let shared = Arc::downgrade(&app.shared);
        let workers = Arc::downgrade(&app.workers);
        let shutdown = app.shared.shutdown.clone();
        tokio::spawn(async move {
            while let Some(work) = tokio::select! {
                _ = shutdown.cancelled() => None,
                next = receiver.recv() => next,
            } {
                let (Some(shared), Some(workers)) = (shared.upgrade(), workers.upgrade()) else {
                    break;
                };
                let app = App { shared, workers };
                if let Err(error) = dispatch_work(&app, key, work).await {
                    tracing::error!("Telegram dispatch failed: {error:#}");
                }
            }
        });
        sender
    });
    sender
        .send(work)
        .map_err(|_| anyhow!("Topic update dispatcher dropped"))
}

pub(super) fn release_created_topic(app: &App, key: SessionKey) -> Result<()> {
    enqueue(app, key, Dispatch::Release)
}

pub(super) fn wake_released_topics(shared: &AppShared, topics: &[SessionKey]) {
    if topics.is_empty() {
        return;
    }
    let dispatchers = shared
        .telegram_dispatchers
        .lock()
        .expect("Telegram dispatchers poisoned");
    for topic in topics {
        if let Some(sender) = dispatchers.get(topic)
            && sender.send(Dispatch::Release).is_err()
        {
            tracing::warn!("Created topic updates remain retained after Stop resume");
        }
    }
}

fn release_ready_topics(app: &App) -> Result<()> {
    for key in app.shared.store.ready_creation_update_topics()? {
        release_created_topic(app, key)?;
    }
    release_rollout_held_topics(app)
}

/// Wake every topic with Telegram updates held by a rollout window that is no
/// longer armed for this writer. Each topic dispatcher claims them in order.
pub(super) fn release_rollout_held_topics(app: &App) -> Result<()> {
    for key in app.shared.store.rollout_held_update_topics()? {
        enqueue(app, key, Dispatch::Release)?;
    }
    Ok(())
}

/// A plain human message that would start or join ordinary work. Commands,
/// callbacks and album members are never held.
fn rollout_holdable(update: &Update) -> bool {
    update.message.as_ref().is_some_and(|message| {
        message.media_group_id.is_none() && message.from.as_ref().is_some_and(|from| !from.is_bot)
    }) && typed_text(update).is_none_or(|text| !text.trim_start().starts_with('/'))
}

/// Words, a file or a voice: what somebody is to answer. A rename, an icon, a
/// pin and the other notices of Telegram, and a lone sticker, move no Topic.
fn says_something(update: &Update) -> bool {
    update.message.as_ref().is_some_and(|m| {
        let words = |t: &Option<String>| t.as_deref().is_some_and(|t| !t.trim().is_empty());
        words(&m.text) || words(&m.caption) || m.has_own_attachment() && m.sticker.is_none()
    })
}

/// The text a command or a Stop is read from. What a person forwards is
/// quoted: it commands nothing, whatever it says (#1930).
pub(super) fn typed_text(update: &Update) -> Option<&str> {
    if update.forwarded_origin.is_some() {
        return None;
    }
    update.message.as_ref()?.text.as_deref()
}

/// A person's `/stop` or `/interrupt`, which passes what waits.
pub(super) fn stops(app: &App, update: &Update) -> bool {
    typed_text(update)
        .and_then(|text| normalize_command(text, app.shared.bot_username().as_deref()))
        .is_some_and(|(command, _)| matches!(command.as_str(), "/stop" | "/interrupt"))
}

async fn dispatch_work(app: &App, key: SessionKey, work: Dispatch) -> Result<()> {
    let update = match work {
        Dispatch::Live(update, capture) => {
            capture
                .await
                .context("Nexus ingress capture task interrupted")??;
            if update
                .message
                .as_ref()
                .is_some_and(|message| message.media_group_id.is_some())
                && app
                    .shared
                    .store
                    .telegram_album_member_handled(update.update_id)?
            {
                return Ok(());
            }
            let stop = stops(app, &update);
            if app.shared.store.begin_creation_aware_update(&update)? {
                return Ok(());
            }
            if stop {
                run_journaled_update(app, *update).await;
                return Ok(());
            }
            if rollout_holdable(&update)
                && app
                    .shared
                    .store
                    .rollout_hold_update(update.update_id, key)?
            {
                tracing::info!(
                    update_id = update.update_id,
                    "Telegram message held by the Gateway rollout window"
                );
                return Ok(());
            }
            Some(update)
        }
        Dispatch::Release => None,
    };
    while let Some(held) = app.shared.store.claim_creation_update(key)? {
        run_journaled_update(app, held).await;
    }
    while let Some(held) = app.shared.store.claim_rollout_held_update(key)? {
        run_journaled_update(app, held).await;
    }
    if let Some(update) = update {
        run_journaled_update(app, *update).await;
    }
    Ok(())
}

/// Takes this engine's journal items (after an aborted handover or a
/// rollback): Telegram updates run as they would have; items of entry
/// points that retain them in this engine's store (instructions, returns,
/// alerts, inputs) are retried from that store, where they now resolve here.
pub(super) async fn engine_flag_loop(app: App) {
    // Returns the previous process left in its worker channel or past their
    // submission point (see `Store::engine_flag_returns_recover`).
    match app.shared.store.engine_flag_returns_recover() {
        Ok(ids) => {
            for dedup in ids {
                tracing::warn!(
                    dedup,
                    "Retained return may have reached a turn before a restart; kept uncertain"
                );
            }
        }
        Err(error) => tracing::warn!("Retained returns not recovered: {error:#}"),
    }
    loop {
        tokio::select! {
            () = app.shared.shutdown.cancelled() => return,
            () = tokio::time::sleep(std::time::Duration::from_millis(250)) => {}
        }
        engine_flag_pass(&app).await;
    }
}

/// One pass of [`engine_flag_loop`].
pub(super) async fn engine_flag_pass(app: &App) {
    // At the loop body's former indentation (a smaller diff).
    {
        deliver_flag_returns(app).await;
        answer_flag_obligations(app);
        if let Err(error) = say_last_topic(app) {
            tracing::warn!("The new engine does not know the last topic yet: {error:#}");
        }
        if let Err(error) = know_born_topics(app) {
            tracing::warn!("Topics of the new engine not known yet: {error:#}");
        }
        if app.shared.engine_flag.old_engine_off()
            && let Err(error) = tell_those_that_stay(app).await
        {
            tracing::warn!("Not told yet that nobody answers where they wrote: {error:#}");
        }
        if app.shared.engine_flag.old_engine_off()
            && let Err(error) = open_asleep(app)
        {
            tracing::warn!("The topics that sleep wait: {error:#}");
        }
        super::session_requests::of_new_engine(app).await;
        super::session_requests::answer_new_engine(app);
        if let Err(error) = app
            .shared
            .engine_flag
            .reconcile_withdrawals(&app.shared.store)
        {
            tracing::warn!("Cross-session withdrawals not reconciled yet: {error:#}");
        }
        deliver_obligation_events(app).await;
        // `/we`: what conversations of the new core run as a body.
        super::matrix::commission::settle(app);
        // #1785: answers new-core conversations owe in the app.
        super::new_core::show_answers(app);
        // #1922: the commands of the app no entry takes any more.
        super::new_core::answer_closed_commands(app);
        super::new_core::take_renames(app);
        super::stop_all::watch(app).await;
        Box::pin(routing::resend_through_doors(app)).await;
        release_stop_held_carries(app).await;
        release_waiting_choices(app).await;
        // What this engine reserved and did not confirm (a crash between the
        // reservation and its effect) is applied first, then new items. When
        // the reserved items cannot be read, nothing new is claimed: a fresh
        // item would otherwise pass an earlier reserved one (a human Stop)
        // that this pass never saw.
        let mut taken = match app.shared.engine_flag.unapplied() {
            Ok(taken) => taken,
            Err(error) => {
                tracing::warn!(
                    "Reserved engine flag journal items unreadable; nothing new claimed: {error:#}"
                );
                return;
            }
        };
        let fresh = match app.shared.engine_flag.claim(50) {
            Ok(fresh) => fresh,
            Err(error) => {
                tracing::warn!("Engine flag journal unavailable: {error:#}");
                return;
            }
        };
        // Test hook (journeys): die once right after a reservation, before
        // its effect.
        if let Some(marker) =
            std::env::var_os("TELECODEX_TEST_CRASH_AFTER_CLAIM").map(std::path::PathBuf::from)
        {
            if !fresh.is_empty() && !marker.exists() {
                let _ = std::fs::write(&marker, b"crashed after claim");
                std::process::exit(9);
            }
        }
        taken.extend(fresh);
        // After a failure, the conversation's later items wait for the next
        // pass: two human decisions are never inverted by a retry.
        let mut waiting: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for item in taken {
            if waiting.contains(item.conversation.as_str()) {
                continue;
            }
            let seq = item.seq;
            let mut again = None;
            // True when the effect is durable here, or the item is refused
            // for good; a transient failure leaves it reserved and
            // unconfirmed, applied again on the next pass.
            let applied = match item.entry {
                // This engine owns the conversation and took the item: it
                // runs here (also an original carried back by R3, which the
                // driver journals under a carry key).
                EntryPoint::Telegram => match serde_json::from_value::<Update>(item.payload) {
                    Ok(update) => match app.shared.store.take_journaled_update(&update) {
                        Ok(true) => {
                            // Boxed: the dispatch's future is large, and this loop's task
                            // stack must not hold it inline.
                            Box::pin(run_update_here(app, update)).await;
                            true
                        }
                        // Already ran here, or exposed and uncertain after a
                        // crash: never run again (C4).
                        Ok(false) => true,
                        Err(error) => {
                            tracing::error!(
                                seq = item.seq,
                                "Journaled Telegram update not taken: {error:#}"
                            );
                            false
                        }
                    },
                    Err(error) => {
                        tracing::error!(
                            seq = item.seq,
                            "Journaled Telegram update unreadable, refused: {error:#}"
                        );
                        true
                    }
                },
                // A web or Gateway client submission journaled during an
                // aborted handover: submitted again, now accepted here (the
                // client's id keeps it one original).
                // A web control taken from the journal (sent to the other
                // engine's web entry during a handover): applied here as the
                // human's command in the conversation, once (its update id
                // comes from the journal item). A control with no equivalent
                // here is refused for good, and said so.
                EntryPoint::Web if item.kind == IngressKind::Control => {
                    Box::pin(engine_flag_web_control(app, &item)).await
                }
                EntryPoint::Web => {
                    let human = match routing::profile(&app.shared) {
                        Ok(profile) => profile.human_id,
                        Err(error) => {
                            tracing::error!(
                                seq = item.seq,
                                "Journaled web input has no entry profile: {error:#}"
                            );
                            // Not confirmed: tried again, and the
                            // conversation's later items wait behind it.
                            waiting.insert(item.conversation.as_str().to_string());
                            continue;
                        }
                    };
                    // One that this engine retained before it was journaled (a
                    // voice, whose request is not text) goes on from there.
                    if item.payload["submit"].is_null()
                        && let Some(key) = conversation_key(item.conversation.as_str())
                        && let Some(id) = item.payload["client_id"].as_str()
                    {
                        let back = conversation_inputs::taken_back(app, human, id);
                        let back = Box::pin(crate::engine_flag::applying(key, back)).await;
                        if let Some(back) = back {
                            match back.and_then(|()| app.shared.engine_flag.ack(seq)) {
                                Ok(()) => {}
                                Err(error) => {
                                    tracing::error!(
                                        seq,
                                        "A retained input was not taken back: {error:#}"
                                    );
                                    waiting.insert(item.conversation.as_str().to_string());
                                }
                            }
                            continue;
                        }
                    }
                    // This engine's own request, or the canonical fields the
                    // other engine's web entry journaled (text, client id),
                    // under this entry's current binding.
                    let raw = match item.payload["submit"].as_str() {
                        Some(raw) => Some(raw.to_string()),
                        None => conversation_key(item.conversation.as_str()).and_then(|key| {
                            let binding = app
                                .shared
                                .store
                                .conversation_request_binding(human, key)
                                .ok()?["binding"]
                                .clone();
                            let id = item.payload["client_id"].as_str()?;
                            let text = item.payload["text"].as_str()?;
                            Some(
                                serde_json::json!({"binding": binding, "id": id, "text": text})
                                    .to_string(),
                            )
                        }),
                    };
                    let Some(raw) = raw else {
                        tracing::error!(
                            seq = item.seq,
                            "Journaled web input with no request or text, refused"
                        );
                        if let Err(error) = app.shared.engine_flag.ack(seq) {
                            tracing::warn!(
                                seq,
                                "Engine flag journal item not confirmed: {error:#}"
                            );
                        }
                        continue;
                    };
                    let verb = if item.payload["private_host_access"].as_bool() == Some(true) {
                        "submit-human"
                    } else {
                        "submit"
                    };
                    // Applied as this engine's own reserved item (not admitted
                    // again), and confirmed only once the input is captured
                    // here under its id.
                    let command = format!("{verb} {raw}");
                    let submit = conversation_inputs::command_input(app, human, &command);
                    let submitted = match conversation_key(item.conversation.as_str()) {
                        Some(key) => Box::pin(crate::engine_flag::applying(key, submit)).await,
                        None => Box::pin(submit).await,
                    };
                    match submitted {
                        Ok(result) if result["phase"] == "journaled" => {
                            tracing::error!(
                                seq = item.seq,
                                "Journaled web input was journaled again, not captured; kept"
                            );
                            false
                        }
                        Ok(_) => true,
                        Err(error) => {
                            tracing::error!(
                                seq = item.seq,
                                "Journaled web input not accepted yet: {error:#}"
                            );
                            false
                        }
                    }
                }
                // A return from outside this engine (another engine's
                // session request, or one carried back by R3): it becomes this
                // engine's own retained return, satisfied once.
                // An instruction R3 hands back, proven never sent to the other
                // engine's harness: dispatched here, as this engine's own
                // reserved item (not admitted again).
                // Held while its topic's Stop holds it (crosscheck 7d): kept
                // unsent under that stop, and run once the human lifts it
                // (`release_stop_held_carries`).
                _ if item.payload.get("carry_instruction").is_some() => {
                    let carried = item.payload["carry_instruction"]
                        .as_str()
                        .unwrap_or_default();
                    let id = app
                        .shared
                        .store
                        .engine_flag_instruction_id(carried)
                        .unwrap_or_else(|_| carried.to_string());
                    let target = conversation_key(item.conversation.as_str());
                    let held = match target {
                        Some(key) => app.shared.store.stop_fenced(key).and_then(|fenced| {
                            if fenced {
                                app.shared.store.stop_hold_carry(&id, key)?;
                            }
                            Ok(fenced)
                        }),
                        None => Ok(false),
                    };
                    let done = match held {
                        Ok(true) => Ok(()),
                        Ok(false) => run_carried(app, &id, target).await,
                        Err(error) => Err(error),
                    };
                    match done {
                        Ok(()) => true,
                        Err(error) => {
                            tracing::error!(
                                seq = item.seq,
                                "Carried instruction not dispatched yet: {error:#}"
                            );
                            false
                        }
                    }
                }
                // An attention producer's alert, inbox or mailbox item the
                // other engine's entry received is kept the same way: as
                // this engine's own retained return, confirmed only once
                // retained, then handed to a turn once.
                _ if item.kind == IngressKind::Return
                    && item.payload.get("instruction").is_none()
                    && item.payload.get("return").is_none()
                    && (item.payload["text"].is_string()
                        || item.payload["attention"]["text"].is_string()) =>
                {
                    let key = item
                        .conversation
                        .as_str()
                        .split_once(':')
                        .and_then(|(c, t)| {
                            Some(SessionKey {
                                chat_id: c.parse().ok()?,
                                thread_id: t.parse().ok()?,
                            })
                        });
                    let human = routing::profile(&app.shared)
                        .map(|p| p.human_id)
                        .unwrap_or(0);
                    match key {
                        Some(key) => {
                            let text = item.payload["text"]
                                .as_str()
                                .or_else(|| item.payload["attention"]["text"].as_str())
                                .unwrap_or_default();
                            match app.shared.store.engine_flag_return_retain(
                                key,
                                human,
                                &item.dedup,
                                text,
                            ) {
                                Ok(_) => {
                                    super::new_core::heartbeat_taken_back(app, &item.payload);
                                    true
                                }
                                Err(error) => {
                                    tracing::error!(
                                        seq = item.seq,
                                        "Journaled return not retained yet: {error:#}"
                                    );
                                    false
                                }
                            }
                        }
                        None => {
                            tracing::error!(
                                seq = item.seq,
                                "Journaled return for an unknown conversation, refused"
                            );
                            true
                        }
                    }
                }
                // What the person wrote in the app to this topic, journaled
                // while this engine was switched off or a move of it was under
                // way: its own again.
                EntryPoint::SessionRequest
                    if item.payload["instruction"].is_string()
                        && item.payload["obligation"].is_null() =>
                {
                    let id = item.payload["instruction"].as_str().unwrap_or_default();
                    match app.shared.store.interaction_back_from_journal(id) {
                        Ok(back) => {
                            let human = item.payload["author"].as_i64();
                            again = human.filter(|_| back).map(|h| (id.to_owned(), h));
                            true
                        }
                        Err(error) => {
                            tracing::error!(
                                seq = item.seq,
                                "Journaled instruction not taken back yet: {error:#}"
                            );
                            false
                        }
                    }
                }
                // Instructions, this engine's own returns and alerts stay
                // retained in its store, which retries them.
                _ => true,
            };
            if !applied {
                waiting.insert(item.conversation.as_str().to_string());
                continue;
            }
            if let Err(error) = app.shared.engine_flag.ack(seq) {
                tracing::warn!(seq, "Engine flag journal item not confirmed: {error:#}");
            }
            if let Some((id, human)) = again
                && let Err(error) = Box::pin(routing::dispatch(app, &id, human)).await
            {
                tracing::warn!(seq, "What came back from the journal waits: {error:#}");
            }
        }
    }
}

/// Core M4: the owning engine of the update's conversation, resolved from
/// the engine flag before anything is accepted (every Telegram update, also
/// one held for a topic's creation or a rollout window, runs through here).
/// A human stop goes to the flag first: it aborts a handover that has not
/// flipped, then belongs to the owner.
fn engine_flag_route(app: &App, update: &Update) -> Result<Route> {
    let flag = &app.shared.engine_flag;
    if !flag.enabled() {
        return Ok(Route::Here(None));
    }
    let message = update.message.as_ref().or_else(|| {
        update
            .callback_query
            .as_ref()
            .and_then(|callback| callback.message.as_ref())
    });
    let Some(message) = message else {
        return Ok(Route::Here(None));
    };
    let key = SessionKey {
        chat_id: message.chat.id,
        thread_id: message.message_thread_id.unwrap_or(0),
    };
    // Opening a Topic is no turn: switched off too, this engine records it and
    // gives it to the new one. Kept in the journal, nobody would open it.
    if message.forum_topic_created.is_some() && flag.asleep(key)? {
        return Ok(Route::Here(None));
    }
    let text = typed_text(update);
    let command =
        text.and_then(|text| normalize_command(text, app.shared.bot_username().as_deref()));
    // A typed stop order inside an ordinary message is a stop too.
    let stop_phrase = command.is_none() && text.is_some_and(crate::stop_phrase::is_stop_order);
    let stop = command
        .as_ref()
        .is_some_and(|(command, _)| matches!(command.as_str(), "/stop" | "/interrupt"))
        || stop_phrase;
    let dedup = format!("tg:{}", update.update_id);
    // The operation this engine recognized travels with the update, so the
    // owning engine applies exactly it (`/stop status` is not a stop; a stop
    // phrase is), never re-parsing the text (core rewrite entry, review r2).
    let payload = || {
        let mut v = serde_json::to_value(update).unwrap_or_default();
        if let Some((name, args)) = &command {
            v["x_control"] = serde_json::json!({"command": name, "args": args});
        } else if stop_phrase {
            v["x_control"] = serde_json::json!({"stop_phrase": true});
        }
        v
    };
    if stop {
        return flag.stop_or_keep(key, EntryPoint::Telegram, &dedup, payload, || {
            at_rest(app, key)
        });
    }
    let kind = if rollout_holdable(update) {
        IngressKind::Human
    } else {
        IngressKind::Control
    };
    // Switched off, it is journaled first, and moves its topic from there
    // (`open_asleep`): the same way whatever it came by, and again after a
    // move that failed.
    if kind == IngressKind::Human
        && !flag.old_engine_off()
        && says_something(update)
        && moves(app, key, update)?
    {
        tracing::info!(
            chat = key.chat_id,
            thread = key.thread_id,
            "This topic moves to the new core by its message"
        );
    }
    flag.admit(key, EntryPoint::Telegram, kind, &dedup, payload)
}

/// Tells an allowed person that what they sent waits: this engine owns the
/// conversation and is switched off (`old_engine_off`).
async fn say_asleep(app: &App, update: &Update) {
    let (from, message) = match (&update.callback_query, &update.message) {
        (Some(callback), _) => (Some(&callback.from), callback.message.as_ref()),
        // Not Telegram's own service messages (a Topic created or renamed).
        (None, Some(message)) if message.text.is_some() || message.has_own_attachment() => {
            (message.from.as_ref(), Some(message))
        }
        _ => return,
    };
    let (Some(from), Some(message)) = (from.filter(|from| !from.is_bot), message) else {
        return;
    };
    let key = SessionKey::new(message.chat.id, message.message_thread_id);
    let shared = &app.shared;
    if !shared.engine_flag.asleep(key).unwrap_or(false)
        || !matches!(shared.store.get_user(from.id), Ok(Some(user)) if user.allowed)
    {
        return;
    }
    let stop =
        stops(app, update) || typed_text(update).is_some_and(crate::stop_phrase::is_stop_order);
    // In one that stays, `tell_those_that_stay` tells them, and nobody else.
    if !matches!(
        super::new_core::untold(shared, key, from.id, |_| false),
        Ok(None)
    ) {
        return;
    }
    if let Some(text) = super::new_core::asleep_text(app, key, from.id, stop)
        && let Err(error) = app
            .send_plain_status(message.chat.id, message.message_thread_id, text)
            .await
    {
        tracing::warn!("Could not say that the old engine is off: {error:#}");
    }
}

/// Tells a person, where they wrote it, what becomes of what they sent to a
/// conversation that stays, and closes it: what Telegram did not take is not
/// closed. With no Telegram, or where the app has it already, it is the app's.
async fn tells(app: &App, key: SessionKey, human: i64, of: &super::new_core::Untold) -> Result<()> {
    use super::new_core::{said_in_app, tell_in_app};
    let (flag, telegram) = (&app.shared.engine_flag, &app.shared.telegram);
    if of.address != "telegram"
        || !app.shared.config.telegram.enabled
        || said_in_app(app, key, &of.id)?
    {
        return tell_in_app(app, key, human, of);
    }
    if !flag.telegram_took(&of.id) {
        let html = html_escape::encode_safe(of.text).to_string();
        let sent = SendMessage::html(key.chat_id, Some(key.thread_id), html);
        let sent = telegram.send_message(sent).await;
        // One that never left here is no refusal.
        if !matches!(&sent, Err(e) if e.is::<crate::telegram::NotSubmitted>()) {
            flag.offered(&of.id, sent.is_ok());
        }
        sent?;
    }
    flag.close_told(key, human, of.seq, "telegram")
}

/// Tells the paired human of what they sent to one that stays, words and
/// controls, one at a time and where they wrote it, and closes it. Nobody else
/// says it in Telegram. One that fails holds no other, and waits before it is
/// tried again: as long as Telegram said, where it did.
pub(super) async fn tell_those_that_stay(app: &App) -> Result<()> {
    let shared = &app.shared;
    let flag = &shared.engine_flag;
    let Some(cfg) = shared.config.interaction.as_ref() else {
        return Ok(());
    };
    // Whoever took it in the app says it there.
    let before = crate::engine_flag::now().saturating_sub(30_000);
    for id in flag.all_that_stay()? {
        let Some(key) = conversation_key(&id).filter(|k| k.chat_id == cfg.chat_id) else {
            continue;
        };
        let due = super::new_core::untold(shared, key, cfg.human_id, |e| {
            e.entry == EntryPoint::Telegram || e.at <= before
        })?;
        for of in due.iter().flatten() {
            if !flag.may_tell_again(&of.id)
                || of.address == "telegram" && shared.telegram.rests(key.chat_id).await
            {
                continue;
            }
            let Err(error) = tells(app, key, cfg.human_id, of).await else {
                flag.tried_to_tell(&of.id, None);
                continue;
            };
            let after = telegram_retry_after(&error).unwrap_or(30);
            if flag.tried_to_tell(&of.id, Some(Duration::from_secs(after))) {
                tracing::error!(
                    conversation = %id,
                    seq = of.seq,
                    "Telegram does not take the notice that nobody answers here: it waits until this starts again (daimon-engine-flag STORE held HUMAN): {error:#}"
                );
            } else {
                tracing::warn!("Not told yet that nobody answers where they wrote: {error:#}");
            }
        }
    }
    Ok(())
}

/// Begins the move of a topic whose paired human just wrote in it, when it
/// may move and nothing of it runs here. The message is then kept in the
/// journal like any other of a handover: the new core answers it, or this
/// engine when the move does not end well.
fn moves(app: &App, key: SessionKey, update: &Update) -> Result<bool> {
    let human = update.message.as_ref().and_then(|m| m.from.as_ref());
    human.map_or(Ok(false), |human| moves_for(app, key, human.id))
}

/// [`moves`], of what `human` wrote there, on whatever surface.
fn moves_for(app: &App, key: SessionKey, human: i64) -> Result<bool> {
    let shared = &app.shared;
    let Some(cfg) = shared
        .config
        .interaction
        .as_ref()
        .filter(|cfg| cfg.chat_id == key.chat_id && key.thread_id > 0 && human == cfg.human_id)
    else {
        return Ok(false);
    };
    shared
        .engine_flag
        .moves_by_message(key, None, || shared.store.topic_at_rest(key, cfg.human_id))
}

/// Begins the move of a topic by what its person just wrote to it in the app,
/// as by a message of Telegram, before that is admitted. With this engine
/// switched off it is journaled first, and moves from there (`open_asleep`).
pub(super) fn moves_from_app(app: &App, key: SessionKey, human: i64) -> Result<()> {
    if !app.shared.engine_flag.old_engine_off() && moves_for(app, key, human)? {
        tracing::info!(
            chat = key.chat_id,
            thread = key.thread_id,
            "This topic moves to the new core by its message from the app"
        );
    }
    Ok(())
}

/// Whether nothing of a topic of the paired human runs in this engine.
pub(super) fn at_rest(app: &App, key: SessionKey) -> Result<bool> {
    let shared = &app.shared;
    let Some(cfg) = shared.config.interaction.as_ref() else {
        return Ok(false);
    };
    shared.store.topic_at_rest(key, cfg.human_id)
}

/// With this engine switched off: begins the move of each topic where the
/// paired human wrote, or that a conversation of the new core commissioned
/// something to, when whoever moves them gave it leave and nothing of it runs
/// here. What they wrote waits in the journal, and a commission in this store:
/// they stay there if the move fails. A commission opens none that the person
/// stopped.
fn open_asleep(app: &App) -> Result<()> {
    let shared = &app.shared;
    let Some(cfg) = shared.config.interaction.as_ref() else {
        return Ok(());
    };
    for mut held in shared.engine_flag.held(cfg.human_id)? {
        let key = conversation_key(held.conversation.as_str());
        let Some(key) = key.filter(|k| k.chat_id == cfg.chat_id && k.thread_id > 0) else {
            continue;
        };
        if shared.engine_flag.stays(key)? {
            continue;
        }
        if !held.person {
            held.asked = commissioned(shared, held.asked)?;
            if held.stopped || held.asked.is_empty() {
                continue;
            }
        }
        if held.person {
            known_by_name(shared, key)?;
        }
        let at_rest = || shared.store.topic_at_rest(key, cfg.human_id);
        let by = Some((&held, cfg.human_id));
        if shared.engine_flag.moves_by_message(key, by, at_rest)? {
            tracing::info!(
                chat = key.chat_id,
                thread = key.thread_id,
                by_the_person = held.person,
                "This topic slept, and opens on the new core by what the person wrote, or by a commission"
            );
        }
    }
    Ok(())
}

/// A topic that the new core did not take when its person opened it, and where
/// they wrote since, can be asked by its name like one that it took
/// (`know_born_topics`): what is asked waits there with what they wrote.
fn known_by_name(shared: &AppShared, key: SessionKey) -> Result<()> {
    let listed = format!("engine_flag_born:{}:{}", key.chat_id, key.thread_id);
    if shared.store.bot_state_value(&listed)?.is_none() && super::unopened::unborn(shared, key)? {
        shared.store.save_bot_state(&listed, "1")?;
    }
    Ok(())
}

/// Those of these that still wait here to be handed over: not one that this
/// engine had started before it was switched off, or that a Stop ended.
fn commissioned(
    shared: &AppShared,
    asked: Vec<daimon_engine_flag::Asked>,
) -> Result<Vec<daimon_engine_flag::Asked>> {
    let mut waiting = Vec::new();
    for one in asked {
        let standing =
            (shared.store).new_engine_standing(&one.id, shared.engine_flag.old_engine_off())?;
        if standing.is_some_and(|s| s.state == crate::store::NewEngineState::Queued) {
            waiting.push(one);
        }
    }
    Ok(waiting)
}

/// A topic born on the new engine has no session here, and DaimonApp and the
/// Mini App show a conversation under its human's session (#1917). The first
/// message of an allowed human makes the same inert anchor a request of that
/// topic would (`new_engine_anchor`), bound to the sender: no turn, no
/// message, no other state.
fn anchor_handed_over(app: &App, update: &Update) -> anyhow::Result<()> {
    let Some(message) = &update.message else {
        return Ok(());
    };
    let Some(from) = message.from.as_ref().filter(|from| !from.is_bot) else {
        return Ok(());
    };
    let key = SessionKey::new(message.chat.id, message.message_thread_id);
    let shared = &app.shared;
    if shared.store.get_session(key)?.is_some()
        || !shared.store.get_user(from.id)?.is_some_and(|u| u.allowed)
        || !shared.engine_flag.foreign(key)?
    {
        return Ok(());
    }
    shared
        .store
        .new_engine_anchor(key, from.id, &shared.session_defaults)
}

/// A topic born on the new engine can be asked at once, by its name (#1778):
/// it gets the anchor its first message would give it, and is listed. Only
/// with the switch (`new_topic_door`): without it nothing changes here.
/// Without Telegram nobody else numbers the topics: the new engine, which makes
/// some, is told the last one of this Gateway.
fn say_last_topic(app: &App) -> Result<()> {
    let shared = &app.shared;
    let Some(cfg) = shared.config.interaction.as_ref() else {
        return Ok(());
    };
    if shared.config.telegram.enabled || !shared.engine_flag.enabled() {
        return Ok(());
    }
    let last = shared.store.last_topic(cfg.chat_id, &cfg.reserved())?;
    shared.engine_flag.local_topics_until(cfg.chat_id, last)
}

pub(super) fn know_born_topics(app: &App) -> anyhow::Result<()> {
    let shared = &app.shared;
    let Some(cfg) = shared.config.interaction.as_ref() else {
        return Ok(());
    };
    if !shared.engine_flag.waits_for_new_topics() {
        return Ok(());
    }
    for (id, name) in shared.engine_flag.born()? {
        let Some(key) = conversation_key(&id) else {
            continue;
        };
        // `interaction_profile_on` lists the ones that have it.
        let listed = format!("engine_flag_born:{id}");
        if key.chat_id != cfg.chat_id
            || key.thread_id <= 0
            || shared.store.bot_state_value(&listed)?.is_some()
        {
            continue;
        }
        shared
            .store
            .new_engine_anchor(key, cfg.human_id, &shared.session_defaults)?;
        let source = serde_json::json!({"kind": "create_receipt"});
        shared
            .store
            .observe_topic(key, Some(&name), None, Some("open"), source)?;
        shared.store.save_bot_state(&listed, "1")?;
    }
    Ok(())
}

pub(super) async fn run_journaled_update(app: &App, update: Update) {
    if super::stop_all::take(app, &update).await {
        return;
    }
    let route = match engine_flag_route(app, &update) {
        Ok(route @ Route::Here(_)) => route,
        // In the ingress journal for the owning engine: not accepted here.
        Ok(Route::Journaled) => {
            // Never holds the hand-over: the next message tries again.
            if let Err(error) = anchor_handed_over(app, &update) {
                tracing::error!("Could not create a handed-over topic's session: {error:#}");
            }
            if let Err(error) = app.shared.store.mark_update_journaled(update.update_id) {
                tracing::error!("Could not record a journaled Telegram update: {error:#}");
            }
            // The press is kept: Telegram stops showing it as under way. What
            // came of it is the owning engine's to say, as a message.
            if let Some(pressed) = &update.callback_query
                && let Err(error) = app.shared.telegram.answer_callback_query(&pressed.id).await
            {
                tracing::warn!("Could not acknowledge a journaled button: {error:#}");
            }
            say_asleep(app, &update).await;
            return;
        }
        Err(error) => {
            // Nobody can tell the owner: nothing is accepted; the update
            // stays admitted and undispatched in this engine's journal.
            tracing::error!("Engine flag unavailable for a Telegram update: {error:#}");
            return;
        }
    };
    let _confirm = app.shared.engine_flag.confirm_on_drop(route);
    run_update_here(app, update).await;
}

/// An instruction R3 carried back (proven never sent to the other engine's
/// harness): dispatched here once, as this engine's own reserved item.
async fn run_carried(app: &App, id: &str, target: Option<SessionKey>) -> anyhow::Result<()> {
    match (
        app.shared.store.engine_flag_instruction_requeue(id)?,
        app.shared.store.engine_flag_instruction_human(id)?,
    ) {
        (true, Some(human)) => {
            let dispatch = routing::dispatch(app, id, human);
            match target {
                Some(key) => Box::pin(crate::engine_flag::applying(key, dispatch)).await,
                None => Box::pin(dispatch).await,
            }
        }
        // Already past waiting, or unknown: nothing to run.
        _ => Ok(()),
    }
}

/// Crosscheck 7d: each carried instruction its topic's Stop held runs once
/// the human lifts that stop (resume or release), also after a restart.
async fn release_stop_held_carries(app: &App) {
    let Ok(held) = app.shared.store.stop_held_carries() else {
        return;
    };
    for (id, key) in held {
        if !matches!(app.shared.store.stop_fenced(key), Ok(false)) {
            continue;
        }
        // The direct right held for the whole dispatch (cross-check item 2):
        // refused while a handover is in progress, released on every path.
        let route = match app.shared.engine_flag.try_direct(key) {
            Ok(route @ Route::Here(_)) => route,
            Ok(Route::Journaled) | Err(_) => continue,
        };
        let _direct = app.shared.engine_flag.confirm_on_drop(route);
        match run_carried(app, &id, Some(key)).await {
            // Its dispatch was deferred: still held, tried again next pass.
            Ok(()) if !matches!(app.shared.store.stop_carry_waiting(&id), Ok(false)) => {}
            Ok(()) => {
                if let Err(error) = app.shared.store.stop_carry_released(&id) {
                    tracing::warn!(
                        instruction = id,
                        "Released carried instruction still marked: {error:#}"
                    );
                }
            }
            Err(error) => tracing::warn!(
                instruction = id,
                "Carried instruction not dispatched yet: {error:#}"
            ),
        }
    }
}

/// What was written for a conversation that a Stop or a maintenance held goes
/// where every message goes once that ends, and is decided there again.
pub(super) async fn release_waiting_choices(app: &App) {
    let nobody = |k| app.shared.engine_flag.nobody_answers(k);
    let freed = match app.shared.store.conversation_choices_freed(&nobody) {
        Ok(freed) => freed,
        Err(error) => {
            tracing::warn!("Messages that wait for their conversation not read yet: {error:#}");
            return;
        }
    };
    for (id, human) in freed {
        if let Err(error) = Box::pin(routing::dispatch(app, &id, human)).await {
            tracing::warn!(
                instruction = id,
                "Message that waited not handed yet: {error:#}"
            );
            // It was not lost with that: it waits again, while it is queued.
            if let Err(error) = app.shared.store.conversation_choice_waits(&id, human) {
                tracing::error!(instruction = id, "It is not marked as waiting: {error:#}");
            }
        }
    }
}

/// Hands each retained external return of a conversation this engine owns
/// to a turn of that conversation, once, by its stable id; the worker
/// records its submission and outcome on the row (`Store::engine_flag_return_move`).
/// A return that cannot be handed now stays retained and is tried again;
/// a conversation's later returns wait behind it.
pub(super) async fn deliver_flag_returns(app: &App) {
    // A refused return is tried again only once its topic's route changed.
    for (dedup, key, refused_under, _) in app
        .shared
        .store
        .engine_flag_returns_refused()
        .unwrap_or_default()
    {
        if flag_return_route(app, key) != refused_under {
            let _ = app
                .shared
                .store
                .engine_flag_return_move(&dedup, ",refused,", "retained");
        }
    }
    let mut after = 0;
    let mut held: Vec<SessionKey> = Vec::new();
    loop {
        let refuse_consultations = !app.shared.engine_flag.cross_engine();
        let due = match app
            .shared
            .store
            .engine_flag_returns_due(after, refuse_consultations)
        {
            Ok(due) => due,
            Err(error) => {
                tracing::warn!("Retained returns unavailable: {error:#}");
                return;
            }
        };
        let Some(last) = due.last().map(|row| row.0) else {
            return;
        };
        after = last;
        for (_, dedup, key, human, text) in due {
            if !held.contains(&key) && !hand_flag_return(app, dedup, key, human, &text).await {
                held.push(key);
            }
        }
    }
}

/// Hands one retained return to its conversation's worker; true when the
/// worker's channel took it. Under a direct admission held for the whole
/// hand-off (refused while a handover is in progress or items of the
/// conversation wait), released by its guard on every path.
async fn hand_flag_return(
    app: &App,
    dedup: String,
    key: SessionKey,
    human: i64,
    text: &str,
) -> bool {
    // A consultation from the new core (rewrite entry) is retained under
    // `obligation:<id>`.
    let obligation = dedup.strip_prefix("obligation:");
    // While requests across engines are off it is refused before the
    // ownership check and before any turn takes it, with the refusal as its
    // answer in the ledger (visible to the asking conversation). It never
    // reaches a turn, so it holds none of the conversation's later returns.
    if let Some(obligation) = obligation
        && !app.shared.engine_flag.cross_engine()
    {
        refuse_flag_obligation(app, &dedup, obligation, FLAG_OBLIGATION_CROSS_ENGINE_OFF);
        return true;
    }
    let route = match app.shared.engine_flag.try_direct(key) {
        Ok(route @ Route::Here(_)) => route,
        Ok(Route::Journaled) | Err(_) => return false,
    };
    let _direct = app.shared.engine_flag.confirm_on_drop(route);
    // A stopped conversation's returns wait for its resume.
    if app.shared.store.stop_fenced(key).unwrap_or(true) {
        return false;
    }
    let prompt = match obligation {
        // Its final answer returns to the asking conversation through the
        // obligation ledger (`answer_flag_obligations`), which finds the turn
        // by the obligation this prompt names.
        Some(obligation) => format!(
            "A consultation from another conversation (attributed internal evidence, not human speech). Your final answer to this turn is returned to it. [obligation {obligation}]\n\n{text}"
        ),
        None => format!(
            "A return for this conversation from another conversation (attributed internal evidence, not human speech): {text}"
        ),
    };
    // A portable topic takes it through its attributed route, by the same id.
    if let Some((engine, worker)) = routing::portable_topic(&app.shared, key) {
        // A consultation is not routed here: its answer is found only as a local turn of
        // this engine's worker that names the obligation; a portable route's
        // turn carries no durable obligation -> instruction -> turn link yet
        // (rewrite entry, review item 5). Refused with a ledger event and
        // closed, so the asking side never waits on an answer that cannot
        // come back.
        if let Some(obligation) = obligation {
            refuse_flag_obligation(app, &dedup, obligation, FLAG_OBLIGATION_PORTABLE);
            return true;
        }
        return hand_portable_return(app, &dedup, key, human, &prompt, (engine, worker)).await;
    }
    let Ok(epoch) = app.shared.store.stop_admission_epoch(key) else {
        return false;
    };
    // No worker: known unsent, it stays retained.
    let Ok(worker) = app.worker_for(key).await else {
        return false;
    };
    let store = &app.shared.store;
    if !store
        .engine_flag_return_move(&dedup, ",retained,", "handing")
        .unwrap_or(false)
    {
        return false;
    }
    let queued = QueuedTurn {
        flag_return: Some(dedup.clone()),
        heartbeat_fence: None,
        request: TurnRequest {
            session_key: key,
            from_user_id: human,
            prompt,
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        },
        chat_kind: "conversation".into(),
        update_id: None,
        conversation_input: None,
        workflow_return: None,
        tribu_admission: None,
        general_tribu: None,
        general_quota: None,
        general_goal: None,
        goal: None,
        nexus: None,
        merge: None,
        stop_resume: None,
        interaction: None,
        admission_epoch: epoch,
    };
    // The channel hands the turn back when the worker is gone: known
    // unsent, retained again under the same id. A failed write leaves the
    // row to the worker's outcome, or to the next start's recovery.
    let sent = worker.sender.send(queued).is_ok();
    let to = if sent { "queued" } else { "retained" };
    if let Err(error) = store.engine_flag_return_move(&dedup, ",handing,", to) {
        tracing::error!(
            dedup,
            sent,
            "Retained return's hand-off not recorded: {error:#}"
        );
    }
    sent
}

/// The route a topic's returns take now (a refusal is kept per route).
fn flag_return_route(app: &App, key: SessionKey) -> String {
    routing::portable_topic(&app.shared, key).map_or_else(
        || "codex".into(),
        |(engine, worker)| {
            let limit = engine.attributed_handoff_text_limit(worker.agy_cli);
            let handoffs = worker.supports_attributed_handoffs(engine);
            format!("{}:{handoffs}:{limit:?}", engine.name())
        },
    )
}

/// A retained return to a portable topic: one attributed local input of
/// the topic's route (`Store::engine_flag_return_instruction`), dispatched;
/// the row is `routed` once dispatched, and that input's own transport
/// carries its exposure. A permanent refusal records its cause and waits
/// for a route change.
async fn hand_portable_return(
    app: &App,
    dedup: &str,
    key: SessionKey,
    human: i64,
    prompt: &str,
    (engine, worker): (
        crate::interaction::ForegroundEngine,
        &crate::interaction::ForegroundConfig,
    ),
) -> bool {
    let store = &app.shared.store;
    let limit = engine.attributed_handoff_text_limit(worker.agy_cli);
    let cause = if !worker.supports_attributed_handoffs(engine) {
        Some(format!("{} takes no attributed handoffs", engine.name()))
    } else {
        limit.filter(|limit| prompt.len() > *limit).map(|limit| {
            format!(
                "the return exceeds the {limit}-byte attributed handoff limit of {}",
                engine.name()
            )
        })
    };
    if let Some(cause) = cause {
        tracing::warn!(dedup, cause, "Retained return refused by its topic's route");
        if let Err(error) =
            store.engine_flag_return_refuse(dedup, &flag_return_route(app, key), &cause)
        {
            tracing::error!(dedup, "Retained return's refusal not recorded: {error:#}");
        }
        return false;
    }
    let admission = (engine, &worker.transport.source, worker.agy_cli);
    let instruction =
        match store.engine_flag_return_instruction(dedup, key, human, prompt, admission) {
            Ok(instruction) => instruction,
            Err(error) => {
                tracing::warn!(
                    dedup,
                    "Retained return not admitted on its route yet: {error:#}"
                );
                return false;
            }
        };
    match routing::dispatch(app, &instruction.id, human).await {
        Ok(()) => store
            .engine_flag_return_move(dedup, ",retained,", "routed")
            .unwrap_or(false),
        Err(error) => {
            tracing::warn!(
                dedup,
                "Retained return's input not dispatched yet: {error:#}"
            );
            false
        }
    }
}

/// The refusal of a consultation while requests across engines are off.
const FLAG_OBLIGATION_CROSS_ENGINE_OFF: &str = "Refused, not run: this conversation is on the old engine, which does not take requests from the new engine yet.";

/// The refusal of a consultation to a topic served on a portable route.
const FLAG_OBLIGATION_PORTABLE: &str = "Refused, not run: this conversation is served on a portable route of the old engine, which does not return answers to consultations from the new engine yet.";

/// A consultation from the new engine refused (`reason`): one ledger event
/// with the refusal; the retained row is closed (`retained` -> `answered`,
/// one write: it never reached a turn, so it never passes `submitted`).
/// Kept retained, and tried again on a later pass, when either write fails.
fn refuse_flag_obligation(app: &App, dedup: &str, obligation: &str, reason: &str) {
    use daimon_engine_flag::EventKind;
    let Ok(Some(o)) = app.shared.engine_flag.obligation(obligation) else {
        tracing::warn!(%obligation, "Refused consultation kept: its obligation is not in the ledger");
        return;
    };
    let event = format!(
        "{obligation}:{}:refused",
        EventKind::FinalUnconfirmed.as_str()
    );
    let body = serde_json::json!({ "text": reason });
    if let Err(error) =
        app.shared
            .engine_flag
            .emit_obligation_event(&o, &event, EventKind::FinalUnconfirmed, &body)
    {
        tracing::warn!(%event, "Consultation refusal not in the ledger yet: {error:#}");
        return;
    }
    if let Err(error) = app
        .shared
        .store
        .engine_flag_return_move(dedup, ",retained,", "answered")
    {
        tracing::warn!(%event, "Consultation refused but its row not closed: {error:#}");
    }
}

/// Core rewrite entry (docs/core-rewrite-entry.md): a consultation the new
/// core sent to a conversation of this engine was retained and handed to a
/// turn (`obligation:<id>`). Once that turn has ended, its final answer is
/// one event of the obligation in the ledger, classified by the shared rule;
/// the new core delivers it to the asking conversation. A turn that ended
/// without an answer returns that it could not answer, so the asking side
/// never waits on a turn that is gone. Its row is `submitted` (the turn
/// completed) or `uncertain` (it failed past its submission point); either
/// way the turn that names it has ended, and the row becomes `answered`.
pub(super) fn answer_flag_obligations(app: &App) {
    use daimon_engine_flag::EventKind;
    let due = match app.shared.store.engine_flag_obligation_answers() {
        Ok(due) => due,
        Err(error) => {
            tracing::warn!("Consultation answers unavailable: {error:#}");
            return;
        }
    };
    for crate::store::ObligationAnswer {
        dedup,
        obligation,
        turn,
        status,
        answer,
    } in due
    {
        let Ok(Some(o)) = app.shared.engine_flag.obligation(&obligation) else {
            tracing::warn!(%obligation, "Consultation answer kept: its obligation is not in the ledger");
            continue;
        };
        // `authored`: the consulted side's answer as it wrote it (without
        // its declaration), carried as `answer` so the requester keeps it
        // with the consultation (#1575); absent when there was no answer.
        let (kind, text, authored) =
            match answer.filter(|a| status == "completed" && !a.trim().is_empty()) {
                Some(answer) => {
                    let (body, claim) = daimon_engine_flag::declaration(&answer);
                    let claim = claim.as_ref();
                    let kind = daimon_engine_flag::disposition([
                        claim.is_some(),
                        claim.is_some_and(|c| {
                            c.covered.contains(&o.instruction) || c.requests.contains(&o.id)
                        }),
                        claim.is_some_and(|c| c.completed.contains(&o.id)),
                        claim.is_some_and(|c| c.deferred.contains(&o.instruction)),
                    ])
                    .unwrap_or(EventKind::FinalUnconfirmed);
                    let body = body.trim().to_string();
                    (kind, body.clone(), Some(body))
                }
                None => (
                    EventKind::FinalUnconfirmed,
                    format!("The consulted conversation's turn ended {status} without an answer."),
                    None,
                ),
            };
        let event = format!("{obligation}:{}:old-turn-{turn}", kind.as_str());
        let mut body = serde_json::json!({"text": text, "history": format!("old-turn:{turn}")});
        if let Some(authored) = authored {
            body["answer"] = serde_json::Value::String(authored);
        }
        if let Err(error) = app
            .shared
            .engine_flag
            .emit_obligation_event(&o, &event, kind, &body)
        {
            tracing::warn!(%event, "Consultation answer not in the ledger yet: {error:#}");
            continue;
        }
        if let Err(error) = app.shared.store.engine_flag_return_answered(&dedup) {
            tracing::warn!(%event, "Consultation answer recorded but not marked: {error:#}");
        }
    }
}

/// Runs an update this engine accepted (after its owner was resolved).
async fn run_update_here(app: &App, update: Update) {
    let id = update.update_id;
    let result = HUMAN_UPDATE_ID
        .scope(id, Box::pin(app.process_update(update)))
        .await;
    if let Err(error) = app.shared.store.finish_update_dispatch(id, result.is_ok()) {
        tracing::error!("Failed to record Telegram dispatch: {error:#}");
    }
    if let Err(error) = result {
        tracing::error!("Telegram update processing failed: {error:#}");
    }
}

pub(super) struct TelegramGateway {
    app: App,
    adapter_identified: bool,
    pub(super) credential_fingerprint: Option<String>,
}

impl TelegramGateway {
    pub(super) fn new(app: App) -> Self {
        Self {
            app,
            adapter_identified: false,
            credential_fingerprint: None,
        }
    }

    pub(super) async fn external(&mut self, request: IngressRequest) -> Result<IngressReply> {
        let bot_id = match &request {
            IngressRequest::Ready { bot_id, .. }
            | IngressRequest::ProjectionReady { bot_id }
            | IngressRequest::Admit { bot_id, .. } => *bot_id,
        };
        self.ensure_selected(bot_id)?;
        let shared = &self.app.shared;
        match request {
            IngressRequest::Ready {
                identity,
                credential_fingerprint,
                gateway_client,
                ..
            } => {
                anyhow::ensure!(
                    identity.is_some() || credential_fingerprint.is_none(),
                    "TeleDaimon credential fingerprint requires verified identity"
                );
                if let Some(identity) = identity {
                    anyhow::ensure!(
                        credential_fingerprint
                            .as_ref()
                            .is_none_or(|fingerprint| fingerprint.len() == 64
                                && fingerprint
                                    .bytes()
                                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))),
                        "Invalid TeleDaimon credential fingerprint"
                    );
                    anyhow::ensure!(
                        self.credential_fingerprint.is_none()
                            || self.credential_fingerprint == credential_fingerprint,
                        "TeleDaimon credential changed"
                    );
                    anyhow::ensure!(
                        identity.is_bot && identity.id == bot_id,
                        "Telegram bot identity mismatch"
                    );
                    shared
                        .store
                        .save_bot_state("telegram_identity", &serde_json::to_string(&identity)?)?;
                    *shared
                        .bot_metadata
                        .lock()
                        .expect("bot metadata lock poisoned") = Some(identity);
                    self.credential_fingerprint = credential_fingerprint;
                    self.adapter_identified = true;
                }
                Ok(IngressReply::Ready {
                    next_offset: self.next_offset().await?,
                    menu: self.app.telegram_menu(),
                    identified: self.adapter_identified,
                    // Only a TeleDaimon that advertised v1 can read this field.
                    gateway_client: (gateway_client.as_deref() == Some(GATEWAY_CLIENT_API))
                        .then(GatewayClientOffer::current),
                })
            }
            IngressRequest::ProjectionReady { .. } => {
                anyhow::ensure!(
                    self.adapter_identified,
                    "TeleDaimon has not identified the selected bot"
                );
                topic_publications::recover(self.app.shared.clone())?;
                if routing::recover_telegram_deliveries(self.app.shared.clone()).is_err() {
                    tracing::warn!("Known-unsent Telegram result recovery unconfirmed");
                }
                release_ready_topics(&self.app)?;
                Ok(IngressReply::Accepted {
                    next_offset: self.next_offset().await?,
                })
            }
            IngressRequest::Admit { update, .. } => {
                anyhow::ensure!(
                    self.adapter_identified,
                    "TeleDaimon has not identified the selected bot"
                );
                Ok(IngressReply::Accepted {
                    next_offset: self.accept(*update).await?,
                })
            }
        }
    }
}

impl TelegramGateway {
    fn ensure_selected(&self, bot_id: i64) -> Result<()> {
        let shared = &self.app.shared;
        anyhow::ensure!(
            shared.config.telegram.external_polling
                && shared.telegram.is_available()
                && shared.bot_id > 0
                && shared.bot_id == bot_id,
            "External Telegram ingress is unavailable for the selected bot"
        );
        Ok(())
    }

    /// The owner-socket binding of `daimon.gateway-client/v1`. An
    /// `original.submit` takes the same admission path as a legacy Admit and
    /// answers with the journal's admission and durable cursor. Every refusal
    /// is decided before admission and admits nothing.
    pub(super) async fn gateway_client(&mut self, frame: serde_json::Value) -> GatewayClientReply {
        let refuse = |reason: &str| GatewayClientReply::refusal(reason, None);
        if frame["api"] != GATEWAY_CLIENT_API {
            return refuse("unsupported_api");
        }
        if frame["operation"] != ORIGINAL_SUBMIT {
            return refuse("unsupported_operation");
        }
        let Ok(request) = serde_json::from_value::<GatewayClientRequest>(frame) else {
            return refuse("invalid_original");
        };
        if request.original.transport != "telegram" {
            return refuse("unsupported_transport");
        }
        if self.ensure_selected(request.bot_id).is_err() {
            return refuse("unavailable");
        }
        if !self.adapter_identified {
            return refuse("not_identified");
        }
        let update = *request.original.update;
        if !(0..i64::MAX).contains(&update.update_id)
            || request.original.id != tele_daimon::telegram_original_id(update.update_id)
        {
            return refuse("original_id_mismatch");
        }
        let id = request.original.id;
        match self.admit(update).await {
            Ok((admission, next_offset)) => GatewayClientReply::receipt(
                OriginalReceipt {
                    original: id,
                    transport: "telegram".into(),
                    admission: admission_name(admission).into(),
                },
                next_offset,
            ),
            // The same failure a legacy Admit reports; it claims no admission.
            Err(error) => GatewayClientReply::refusal("admission_failed", Some(error.to_string())),
        }
    }

    /// Admit one Telegram original in the ingress journal and dispatch it when
    /// the journal selects it. Shared by the legacy Admit and v1 `original.submit`.
    async fn admit(
        &mut self,
        mut update: Update,
    ) -> Result<(TelegramUpdateAdmission, Option<i64>)> {
        anyhow::ensure!(
            (0..i64::MAX).contains(&update.update_id),
            "Invalid Telegram update ID"
        );
        if route_topicless_to_general(&mut update, self.app.shared.config.interaction.as_ref()) {
            tracing::info!(
                update_id = update.update_id,
                "Topicless Telegram message routed to the general conversation"
            );
        }
        if place_press(&mut update) {
            tracing::info!(
                update_id = update.update_id,
                "A press without its topic was placed by its button"
            );
        }
        let admission = self.app.shared.store.admit_telegram_update(&update)?;
        let next_offset = self.next_offset().await?;
        if admission != TelegramUpdateAdmission::Dispatch {
            return Ok((admission, next_offset));
        }
        // Capture independently of per-topic dispatch and further polling.
        let capture_input = nexus::prepare_ingress(&self.app.shared, &update)?;
        let capture_shared = self.app.shared.clone();
        let capture_id = update.update_id;
        let capture = tokio::spawn(async move {
            nexus::capture_ingress(&capture_shared, capture_id, capture_input).await
        });
        let message = update.message.as_ref().or_else(|| {
            update
                .callback_query
                .as_ref()
                .and_then(|callback| callback.message.as_ref())
        });
        let key = message.map_or(
            SessionKey {
                chat_id: 0,
                thread_id: 0,
            },
            |message| SessionKey {
                chat_id: message.chat.id,
                thread_id: message.message_thread_id.unwrap_or(0),
            },
        );
        enqueue(&self.app, key, Dispatch::Live(Box::new(update), capture))?;
        Ok((admission, next_offset))
    }
}

/// Stable v1 names for the journal's admission outcomes.
fn admission_name(admission: TelegramUpdateAdmission) -> &'static str {
    match admission {
        TelegramUpdateAdmission::Dispatch => "admitted",
        TelegramUpdateAdmission::Duplicate => "duplicate",
        TelegramUpdateAdmission::HeldForTopic => "held_for_topic",
    }
}

impl GatewayIngress for TelegramGateway {
    async fn next_offset(&self) -> Result<Option<i64>> {
        self.app
            .shared
            .store
            .last_update_id()?
            .map(|id| id.checked_add(1).context("Telegram offset is exhausted"))
            .transpose()
    }

    async fn accept(&mut self, update: Update) -> Result<Option<i64>> {
        Ok(self.admit(update).await?.1)
    }
}

/// A message the paired human sends in a chat with topics but outside any
/// topic ("All Messages", thread absent or 0) belongs to our general
/// conversation. Assigning its configured topic before admission makes the
/// journal, per-topic ordering, handlers and replies all use that thread.
/// Other senders, other chats and callbacks keep their own placement.
fn route_topicless_to_general(
    update: &mut Update,
    interaction: Option<&crate::interaction::InteractionConfig>,
) -> bool {
    let Some(profile) = interaction.filter(|profile| profile.topic_id > 0) else {
        return false;
    };
    let Some(message) = update.message.as_mut() else {
        return false;
    };
    if message.chat.id != profile.chat_id
        || message.message_thread_id.unwrap_or(0) != 0
        || message
            .from
            .as_ref()
            .is_none_or(|from| from.is_bot || from.id != profile.human_id)
    {
        return false;
    }
    message.message_thread_id = Some(profile.topic_id);
    true
}

/// Telegram may tell of a press on an old message without the topic it is in.
/// The buttons of the new core's `/pending` carry it (` @THREAD`).
fn place_press(update: &mut Update) -> bool {
    let Some(callback) = update.callback_query.as_mut() else {
        return false;
    };
    let Some(message) = callback.message.as_mut() else {
        return false;
    };
    let carried = callback
        .data
        .as_deref()
        .filter(|data| data.starts_with("/pending"))
        .and_then(|data| data.rsplit_once(" @")?.1.parse::<i64>().ok())
        .filter(|thread| *thread > 0);
    if message.message_thread_id.unwrap_or(0) != 0 || carried.is_none() {
        return false;
    }
    message.message_thread_id = carried;
    true
}

#[cfg(test)]
mod topicless_tests {
    use super::{place_press, route_topicless_to_general};
    use crate::telegram::Update;
    use serde_json::json;

    fn profile(human: i64, chat: i64, topic: i64) -> crate::interaction::InteractionConfig {
        serde_json::from_value(json!({"human_id":human,"chat_id":chat,"topic_id":topic})).unwrap()
    }

    fn update(chat: i64, from: i64, thread: Option<i64>) -> Update {
        let mut message = json!({
            "message_id": 9,
            "from": {"id": from, "is_bot": false, "first_name": "Human"},
            "chat": {"id": chat, "type": "private"},
            "text": "hola",
        });
        if let Some(thread) = thread {
            message["message_thread_id"] = json!(thread);
        }
        serde_json::from_value(json!({"update_id": 1, "message": message})).unwrap()
    }

    fn thread(update: &Update) -> Option<i64> {
        update.message.as_ref().unwrap().message_thread_id
    }

    /// As Telegram gives a message its bot cannot open any more.
    #[test]
    fn a_press_without_its_topic_is_placed_by_its_button() {
        let press = |data: &str, thread: Option<i64>| {
            let mut message =
                json!({"message_id": 9, "chat": {"id": 100, "type": "private"}, "date": 0});
            if let Some(thread) = thread {
                message["message_thread_id"] = json!(thread);
            }
            let from = json!({"id": 7, "is_bot": false, "first_name": "Human"});
            let mut update: Update =
                serde_json::from_value(json!({"update_id": 1, "callback_query": {
                "id": "1", "from": from, "message": message, "data": data}}))
                .unwrap();
            let placed = place_press(&mut update);
            let message = update.callback_query.unwrap().message.unwrap();
            (placed, message.message_thread_id)
        };
        assert_eq!(press("/pending done c-e42 @8", None), (true, Some(8)));
        assert_eq!(press("/pending @8", Some(0)), (true, Some(8)));
        assert_eq!(press("/pending done c-e42 @8", Some(9)), (false, Some(9)));
        for data in ["/pending done c-e42", "/pending @x", "qpending", "q:1 @8"] {
            assert_eq!(press(data, None), (false, None), "{data}");
        }
    }

    #[test]
    fn topicless_messages_from_the_paired_human_enter_the_general_conversation() {
        let general = profile(7, 100, 77);
        for original in [None, Some(0)] {
            let mut input = update(100, 7, original);
            assert!(route_topicless_to_general(&mut input, Some(&general)));
            assert_eq!(thread(&input), Some(77));
            assert_eq!(
                crate::models::SessionKey::new(100, thread(&input)),
                general.entry()
            );
        }
    }

    #[test]
    fn topic_messages_other_chats_and_other_senders_keep_their_placement() {
        let general = profile(7, 100, 77);
        let mut work = update(100, 7, Some(55));
        assert!(!route_topicless_to_general(&mut work, Some(&general)));
        assert_eq!(thread(&work), Some(55));
        let mut elsewhere = update(200, 7, None);
        assert!(!route_topicless_to_general(&mut elsewhere, Some(&general)));
        assert_eq!(thread(&elsewhere), None);
        let mut stranger = update(100, 8, None);
        assert!(!route_topicless_to_general(&mut stranger, Some(&general)));
        assert_eq!(thread(&stranger), None);
        let mut unconfigured = update(100, 7, None);
        assert!(!route_topicless_to_general(&mut unconfigured, None));
        assert!(!route_topicless_to_general(
            &mut unconfigured,
            Some(&profile(7, 100, 0))
        ));
        assert_eq!(thread(&unconfigured), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn telegram_client_reconnect_preserves_the_gateway_offset_and_native_binding() {
        let root = tempfile::tempdir().unwrap();
        let database = root.path().join("gateway.sqlite");
        let mut config =
            super::super::tests::cold_interaction_config(database.clone(), root.path().into(), 100);
        config.telegram.enabled = true;
        let entry = config.interaction.as_ref().unwrap().entry();
        let me = json!({"ok":true,"result":{
            "id":101,"is_bot":true,"first_name":"Fixture","username":"fixture_bot"
        }});
        let menu_ack = json!({"ok":true,"result":true});
        let conflict = json!({"ok":false,"error_code":409,"description":"Fixture conflict"});
        let update = |id| json!({"update_id":id});
        for (expected_before, updates, expected_after) in [
            (None, vec![update(41)], 42),
            (Some(42), vec![update(41), update(42)], 43),
        ] {
            let (url, server) = crate::telegram::tests::serve_api(vec![
                (200, me.clone()),
                (200, menu_ack.clone()),
                (200, json!({"ok":true,"result":updates})),
                (409, conflict.clone()),
            ]);
            config.telegram.api_base = url;
            let app = App::bootstrap(config.clone()).await.unwrap();
            if expected_before.is_none() {
                app.shared
                    .store
                    .set_session_codex_thread(entry, "retained-native")
                    .unwrap();
            }
            let error = app
                .run_telegram_ingress(std::future::pending())
                .await
                .unwrap_err();
            assert!(error.to_string().contains("getUpdates conflict"));
            assert_eq!(
                app.shared.store.last_update_id().unwrap(),
                Some(expected_after - 1)
            );
            let requests = server.join().unwrap();
            for (request, offset) in [
                (&requests[2], expected_before),
                (&requests[3], Some(expected_after)),
            ] {
                assert!(request.0.contains("/getUpdates "));
                assert_eq!(request.1["offset"], json!(offset));
            }
            let retained_writer = Arc::downgrade(&app.shared);
            drop(app);
            tokio::time::timeout(Duration::from_secs(5), async {
                while retained_writer.upgrade().is_some() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("The previous Gateway must drain its admitted dispatch before reopening");

            let mut standalone = config.clone();
            standalone.telegram.enabled = false;
            standalone.telegram.bot_token = None;
            let gateway = App::bootstrap(standalone).await.unwrap();
            assert!(!gateway.shared.telegram.is_available());
            assert_eq!(
                gateway.shared.store.last_update_id().unwrap(),
                Some(expected_after - 1)
            );
            let session = gateway.shared.store.get_session(entry).unwrap().unwrap();
            assert_eq!(session.codex_thread_id.as_deref(), Some("retained-native"));
        }
        let conn = rusqlite::Connection::open(database).unwrap();
        let counts: (i64, i64) = conn
            .query_row(
                "SELECT (SELECT count(*) FROM incoming_updates),
                    (SELECT count(*) FROM original_ingress_order WHERE channel='telegram')",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(counts, (2, 2));
    }
}

#[cfg(unix)]
#[derive(serde::Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum SessionsTelegram {
    Status,
    Alert {
        credential_fingerprint: String,
        text: String,
    },
    MenuRead {
        credential_fingerprint: String,
    },
    MenuWrite {
        credential_fingerprint: String,
        menu: SessionsMenu,
    },
}

#[cfg(unix)]
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum SessionsMenu {
    Default,
    Commands,
    WebApp {
        text: String,
        web_app: SessionsWebApp,
    },
}

#[cfg(unix)]
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SessionsWebApp {
    url: String,
}

#[cfg(unix)]
pub(super) async fn sessions_telegram(
    app: &App,
    human: i64,
    gateway: &Mutex<TelegramGateway>,
    request: SessionsTelegram,
) -> Result<serde_json::Value> {
    use crate::tele_daimon::projection::{self, JsonMethod};
    use serde_json::json;

    let shared = &app.shared;
    let authorize = || {
        anyhow::ensure!(
            shared
                .store
                .get_user(human)?
                .is_some_and(|user| user.allowed),
            "Sessions Telegram grant unavailable"
        );
        Ok(())
    };
    authorize()?;
    let fingerprint = gateway
        .lock()
        .await
        .credential_fingerprint
        .clone()
        .context("TeleDaimon credential not observed")?;
    let socket = &shared
        .config
        .session_control
        .as_ref()
        .context("Missing owner control socket")?
        .socket_path;
    let (method, document, expected) = match request {
        SessionsTelegram::Status => {
            // Obtain a readiness acknowledgement from the live bound adapter,
            // then drop the connection without authorizing any Bot API call.
            let prepared = projection::prepare_json(
                socket,
                shared.bot_id,
                JsonMethod::GetChatMenuButton,
                Some(json!({"chat_id":human})),
                Some(fingerprint.clone()),
                None,
            )
            .await?;
            drop(prepared);
            let identity = shared
                .bot_metadata
                .lock()
                .expect("bot metadata lock poisoned");
            let identity = identity
                .as_ref()
                .context("TeleDaimon identity not observed")?;
            return Ok(json!({
                "id": identity.id, "username": identity.username,
                "has_main_web_app": identity.has_main_web_app.unwrap_or(false),
                "credential_fingerprint": fingerprint
            }));
        }
        SessionsTelegram::Alert {
            text,
            credential_fingerprint,
        } => {
            anyhow::ensure!(
                !text.trim().is_empty() && text.chars().count() <= 4096,
                "Invalid Sessions alert text"
            );
            (
                JsonMethod::SendMessage,
                alert_document(shared.config.interaction.as_ref(), human, &text),
                credential_fingerprint,
            )
        }
        SessionsTelegram::MenuRead {
            credential_fingerprint,
        } => (
            JsonMethod::GetChatMenuButton,
            json!({"chat_id":human}),
            credential_fingerprint,
        ),
        SessionsTelegram::MenuWrite {
            menu,
            credential_fingerprint,
        } => {
            if let SessionsMenu::WebApp { text, web_app } = &menu {
                let url = reqwest::Url::parse(&web_app.url).context("Invalid Sessions menu URL")?;
                anyhow::ensure!(
                    !text.trim().is_empty()
                        && text.chars().count() <= 64
                        && web_app.url.len() <= 2048
                        && url.scheme() == "https"
                        && url.host().is_some()
                        && url.username().is_empty()
                        && url.password().is_none(),
                    "Invalid Sessions web app menu"
                );
            }
            (
                JsonMethod::SetChatMenuButton,
                json!({"chat_id":human,"menu_button":menu}),
                credential_fingerprint,
            )
        }
    };
    anyhow::ensure!(
        expected == fingerprint,
        "Sessions Telegram credential changed"
    );
    if matches!(method, JsonMethod::SendMessage) {
        let topic = document.get("message_thread_id").and_then(|t| t.as_i64());
        shared.telegram.wait_projection_in(human, topic).await?;
    }
    let topical = document.get("message_thread_id").is_some();
    let mut result = projection::json(
        socket,
        shared.bot_id,
        method,
        Some(document.clone()),
        Some(fingerprint.clone()),
        None,
        authorize,
    )
    .await;
    // A deleted or unavailable general-conversation topic must not lose the
    // alert: Telegram rejected it before delivery, so one untargeted send is safe.
    if topical
        && result
            .as_ref()
            .err()
            .is_some_and(super::support::is_message_thread_not_found)
    {
        let mut untargeted = document;
        untargeted
            .as_object_mut()
            .context("Invalid Sessions alert document")?
            .remove("message_thread_id");
        result = projection::json(
            socket,
            shared.bot_id,
            method,
            Some(untargeted),
            Some(fingerprint),
            None,
            authorize,
        )
        .await;
    }
    match result {
        Ok(result) => Ok(json!({"ok":true,"result":result})),
        Err(error) => {
            if error.is::<projection::JsonNotSubmitted>() {
                return Ok(json!({"ok":false,"not_submitted":true}));
            }
            if let Some(provider) = error.downcast_ref::<crate::telegram::TelegramError>() {
                return Ok(json!({"ok":false,"error_code":provider.status.as_u16()}));
            }
            bail!("Sessions Telegram operation unconfirmed")
        }
    }
}

/// Alerts belong in the paired human's general conversation. Without a topic,
/// a private chat with topics shows them only in "All Messages", and Telegram
/// clients then reopen the chat there instead of the general conversation.
#[cfg(unix)]
fn alert_document(
    interaction: Option<&crate::interaction::InteractionConfig>,
    human: i64,
    text: &str,
) -> serde_json::Value {
    let mut document = serde_json::json!({"chat_id":human,"text":text});
    if let Some(profile) =
        interaction.filter(|profile| profile.chat_id == human && profile.topic_id > 0)
    {
        document["message_thread_id"] = serde_json::json!(profile.topic_id);
    }
    document
}

#[cfg(all(test, unix))]
mod alert_topic_tests {
    use super::alert_document;
    use serde_json::json;

    fn profile(chat: i64, topic: i64) -> crate::interaction::InteractionConfig {
        serde_json::from_value(json!({"human_id":chat,"chat_id":chat,"topic_id":topic})).unwrap()
    }

    #[test]
    fn alerts_land_in_the_general_conversation_topic() {
        let general = profile(100, 77);
        assert_eq!(
            alert_document(Some(&general), 100, "Alert"),
            json!({"chat_id":100,"text":"Alert","message_thread_id":77})
        );
    }

    #[test]
    fn alerts_without_a_matching_general_conversation_stay_untargeted() {
        assert_eq!(
            alert_document(None, 100, "Alert"),
            json!({"chat_id":100,"text":"Alert"})
        );
        let other = profile(200, 77);
        assert_eq!(
            alert_document(Some(&other), 100, "Alert"),
            json!({"chat_id":100,"text":"Alert"})
        );
    }
}

/// The conversation key of an engine flag conversation (`CHAT:THREAD`).
pub(super) fn conversation_key(conversation: &str) -> Option<SessionKey> {
    let (c, t) = conversation.split_once(':')?;
    Some(SessionKey {
        chat_id: c.parse().ok()?,
        thread_id: t.parse().ok()?,
    })
}

/// A command the person gave in the app, as the update of the same command
/// typed in the Topic: its chat and sender as Telegram last gave them, and a
/// message id of its own (a continuity export tells originals apart by it).
fn command_update(
    app: &App,
    key: SessionKey,
    human: i64,
    update_id: i64,
    command: &str,
) -> Result<Update> {
    let latest: serde_json::Value = app
        .shared
        .store
        .latest_topic_update(key)
        .ok()
        .flatten()
        .and_then(|p| serde_json::from_str(&p).ok())
        .unwrap_or_default();
    let chat = if latest["message"]["chat"].is_object() {
        latest["message"]["chat"].clone()
    } else {
        serde_json::json!({"id": key.chat_id, "type": "supergroup"})
    };
    let from = if latest["message"]["from"]["id"] == serde_json::json!(human) {
        latest["message"]["from"].clone()
    } else {
        serde_json::json!({"id": human, "is_bot": false, "first_name": "Human"})
    };
    Ok(serde_json::from_value(serde_json::json!({
        "update_id": update_id,
        "message": {
            "message_id": update_id, "message_thread_id": key.thread_id,
            "from": from, "chat": chat, "text": command,
        },
    }))?)
}

/// The update a command given in the app under this id is: below the ids of
/// the journal's controls, and of no Telegram update.
pub(super) fn app_command_update(id: uuid::Uuid) -> i64 {
    -2_000_000_000 - i64::try_from(id.as_u64_pair().0 >> 2).unwrap_or(i64::MAX / 4)
}

/// Runs, for a Topic of this engine selected in the app, a command its own
/// Telegram handler has, once per `id`, and returns what the handler answers
/// (in the app, not posted). `None`: it ran before.
pub(super) async fn run_app_command(
    app: &App,
    key: SessionKey,
    human: i64,
    id: uuid::Uuid,
    command: &str,
) -> Result<Option<String>> {
    let update_id = app_command_update(id);
    let mut update = command_update(app, key, human, update_id, command)?;
    update.direct_human_text = true;
    if !app.shared.store.take_journaled_update(&update)? {
        return Ok(None);
    }
    let (result, answers) = crate::telegram::answers_of(
        HUMAN_UPDATE_ID.scope(update_id, Box::pin(app.process_update(update))),
    )
    .await;
    app.shared
        .store
        .finish_update_dispatch(update_id, result.is_ok())?;
    if let Err(error) = result {
        tracing::error!("A command of the app failed: {error:#}");
        return Ok(Some(format!(
            "{command} did not finish: {error:#}. Look at /status before sending it again."
        )));
    }
    Ok(Some(if answers.is_empty() {
        format!("{command}: nothing was answered. Look at /status.")
    } else {
        answers.join("\n")
    }))
}

/// A web control the other engine's web entry journaled, applied here as
/// the human's own command in the conversation. True when settled (done,
/// already done, or refused for good).
async fn engine_flag_web_control(app: &App, item: &daimon_engine_flag::JournalEntry) -> bool {
    let op = item.payload["op"].as_str().unwrap_or_default();
    let objective = item.payload["objective"].as_str().unwrap_or_default();
    let command = match op {
        "stop" => "/stop".to_string(),
        "set_goal" | "goal" if !objective.trim().is_empty() => format!("/goal {objective}"),
        "pause_goal" | "pause" => "/goal pause".to_string(),
        "resume_goal" => "/goal resume".to_string(),
        // It interrupted a turn of the other engine, which has none here.
        "interrupt" => return true,
        // Never confirmed in silence: the person is told where they asked.
        other => {
            tracing::error!(
                seq = item.seq,
                op = other,
                "Journaled web control has no equivalent in this engine; refused"
            );
            let what = item.payload["command"].as_str().unwrap_or(other);
            let told = super::new_core::answer_in_app(
                app,
                item,
                format!(
                    "{what} was not applied: the conversation went back to the old engine, which does not have it. Nothing was changed."
                ),
            );
            if let Err(error) = &told {
                tracing::warn!(
                    seq = item.seq,
                    "Refused web control not answered yet: {error:#}"
                );
            }
            return told.is_ok();
        }
    };
    // The topic's human: the person whose command this is.
    let Some((key, human)) = conversation_key(item.conversation.as_str())
        .and_then(|key| Some((key, app.shared.store.session_creator(key).ok()?)))
    else {
        tracing::error!(
            seq = item.seq,
            "Journaled web control for an unknown conversation; refused"
        );
        return true;
    };
    // One update per journal item: taken once, so applied once.
    let update_id = -1_000_000_000_i64 - i64::try_from(item.seq).unwrap_or(i64::MAX / 2);
    let update = match command_update(app, key, human, update_id, &command) {
        Ok(update) => update,
        Err(error) => {
            tracing::error!(
                seq = item.seq,
                "Journaled web control could not be read: {error:#}"
            );
            return true;
        }
    };
    match app.shared.store.take_journaled_update(&update) {
        Ok(true) => {
            Box::pin(run_update_here(app, update)).await;
            true
        }
        Ok(false) => true,
        Err(error) => {
            tracing::error!(
                seq = item.seq,
                "Journaled web control not taken yet: {error:#}"
            );
            false
        }
    }
}

/// Core M4 (review r8): the events of cross-session obligations whose
/// requesting session this engine owns, applied once each: the return is
/// admitted under the event's id, dispatched to the requester, and its
/// instruction is the receipt recorded in the ledger. Each runs under a
/// direct admission of the requester, so a handover waits for it.
async fn deliver_obligation_events(app: &App) {
    use crate::store::CrossReturn;
    use daimon_engine_flag::{EffectAdmission, EventKind};
    let Ok(events) = app.shared.engine_flag.pending_events() else {
        return;
    };
    let Some(config) = app
        .shared
        .config
        .interaction
        .as_ref()
        .and_then(|c| app.shared.store.interaction_profile(c).ok())
    else {
        return;
    };
    for e in events {
        let Some(requester) = conversation_key(e.obligation.requester.as_str()) else {
            continue;
        };
        let route = match app.shared.engine_flag.try_direct(requester) {
            Ok(route @ Route::Here(_)) => route,
            _ => continue,
        };
        let _confirm = app.shared.engine_flag.confirm_on_drop(route);
        // Under the admission, the ledger takes one decision per event that
        // both engines apply alike (cross-check item 5). A withdrawal or an
        // epoch change this store knows reaches the ledger first; then
        // withdrawn first, the return is suppressed with the receipt the new
        // core writes; admitted first, the return is created and a later
        // stop only holds its execution.
        let request = std::slice::from_ref(&e.obligation.id);
        let decided = app
            .shared
            .store
            .engine_flag_reconcile_requests(request, &[])
            .and_then(|stale| match stale.is_empty() {
                true => Ok(()),
                false => app
                    .shared
                    .engine_flag
                    .withdraw(&e.obligation.requester, request),
            })
            .and_then(|()| app.shared.engine_flag.admit_effect(&e.event_id));
        let admitted = match decided {
            Ok(EffectAdmission::Admitted) => true,
            Ok(EffectAdmission::Withdrawn) => false,
            // Delivered, or a stop still settling (nothing decided): pending.
            Ok(EffectAdmission::Delivered(_) | EffectAdmission::Settling) => continue,
            Err(error) => {
                tracing::warn!(event = %e.event_id, "Cross-engine result not admitted yet: {error:#}");
                continue;
            }
        };
        // Test hook (journeys, cross-check item 5): the local effect fails
        // after its admission while the marker exists.
        if admitted
            && std::env::var_os("DAIMON_TEST_EFFECT_FAILS")
                .is_some_and(|m| std::path::Path::new(&m).exists())
        {
            continue;
        }
        let executor = conversation_key(e.obligation.executor.as_str()).unwrap_or(requester);
        let status = match e.kind {
            EventKind::Completed => "Worker-declared current completed coverage.",
            EventKind::Progress => "Worker reported progress and left this dependency open.",
            EventKind::FinalUnconfirmed => {
                "Native final answer retained. Task completion was not declared and the dependency stays open."
            }
        };
        let text = e.body["text"].as_str().unwrap_or_default();
        let applied = app.shared.store.engine_flag_cross_return(
            &e.obligation.id,
            &e.event_id,
            e.kind == EventKind::Completed,
            status,
            text,
            executor,
            &config,
            Some(admitted),
        );
        match applied {
            Ok(CrossReturn::Suppressed(reason)) => {
                // The native checks refused the return (a withdrawn or no
                // longer current request): recorded as suppressed; the
                // executor's result stays in the ledger as its evidence.
                tracing::info!(event = %e.event_id, %reason, "Cross-engine return suppressed");
                if let Err(error) = app
                    .shared
                    .engine_flag
                    .deliver(&e.event_id, &format!("suppressed:{reason}"))
                {
                    tracing::warn!(event = %e.event_id, "Cross-engine receipt not recorded yet: {error:#}");
                }
            }
            Ok(CrossReturn::Applied(instruction, human)) => {
                // The return is durable here; a failed dispatch is retried by
                // queue recovery, so the receipt stands.
                let dispatch = routing::dispatch(app, &instruction.id, human);
                if let Err(error) =
                    Box::pin(crate::engine_flag::applying(requester, dispatch)).await
                {
                    tracing::warn!(event = %e.event_id, "Cross-engine return not dispatched yet: {error:#}");
                }
                // Test hook (journeys, review r9): the receipt write fails
                // after the effect while the marker exists.
                if std::env::var_os("DAIMON_TEST_RECEIPT_FAILS")
                    .is_some_and(|m| std::path::Path::new(&m).exists())
                {
                    continue;
                }
                if let Err(error) = app.shared.engine_flag.deliver(&e.event_id, &instruction.id) {
                    tracing::warn!(event = %e.event_id, "Cross-engine receipt not recorded yet: {error:#}");
                }
            }
            Ok(CrossReturn::Unknown) => {
                tracing::error!(event = %e.event_id, "Cross-engine result for a request this store does not have")
            }
            Err(error) => {
                tracing::error!(event = %e.event_id, "Cross-engine result not applied yet: {error:#}")
            }
        }
    }
}
