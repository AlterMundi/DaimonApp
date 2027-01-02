//! Gateway admission and dispatch for the optional Telegram adapter.
use super::*;
use crate::engine_flag::{EntryPoint, IngressKind};
use crate::{
    commands::new_core_bot_commands,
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
        new_core_bot_commands()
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

pub(super) type Dispatchers = StdMutex<HashMap<SessionKey, mpsc::UnboundedSender<Dispatch>>>;

pub(super) enum Dispatch {
    Live(Box<Update>),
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
        let shutdown = app.shared.shutdown.clone();
        tokio::spawn(async move {
            while let Some(work) = tokio::select! {
                _ = shutdown.cancelled() => None,
                next = receiver.recv() => next,
            } {
                let Some(shared) = shared.upgrade() else {
                    break;
                };
                let app = App { shared };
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

fn release_ready_topics(app: &App) -> Result<()> {
    for key in app.shared.store.ready_creation_update_topics()? {
        release_created_topic(app, key)?;
    }
    release_rollout_held_topics(app)
}

/// Wake every topic with Telegram updates that the Gateway before held while it
/// was being replaced. Each topic dispatcher claims them in order.
pub(super) fn release_rollout_held_topics(app: &App) -> Result<()> {
    for key in app.shared.store.rollout_held_update_topics()? {
        enqueue(app, key, Dispatch::Release)?;
    }
    Ok(())
}

/// A plain human message that would start or join ordinary work: no command,
/// callback or album member.
fn plain_message(update: &Update) -> bool {
    update.message.as_ref().is_some_and(|message| {
        message.media_group_id.is_none() && message.from.as_ref().is_some_and(|from| !from.is_bot)
    }) && typed_text(update).is_none_or(|text| !text.trim_start().starts_with('/'))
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
        Dispatch::Live(update) => {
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

/// Takes this Gateway's journal items (after an aborted handover or a
/// rollback): Telegram updates run as they would have; items of entry
/// points that retain them in this Gateway's store (instructions, returns,
/// alerts, inputs) are retried from that store, where they now resolve here.
pub(super) async fn engine_flag_loop(app: App) {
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
        if let Err(error) = say_last_topic(app) {
            tracing::warn!("The new core does not know the last topic yet: {error:#}");
        }
        if let Err(error) = know_born_topics(app) {
            tracing::warn!("Topics of the new core not known yet: {error:#}");
        }
        if let Err(error) = tell_those_that_stay(app).await {
            tracing::warn!("Not told yet that nobody answers where they wrote: {error:#}");
        }
        if let Err(error) = name_the_unborn(app) {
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
        // `/we`: what conversations of the new core run as a body.
        super::matrix::commission::settle(app);
        // #1785: answers new-core conversations owe in the app.
        super::new_core::show_answers(app);
        // #1922: the commands of the app no entry takes any more.
        super::new_core::answer_closed_commands(app);
        super::new_core::take_renames(app);
        super::stop_all::watch(app).await;
        Box::pin(routing::resend_through_doors(app)).await;
        release_waiting_choices(app).await;
    }
}

/// Writes the update in the journal of its conversation (every Telegram update,
/// also one held for a topic's creation, runs through here).
/// False: it is this Gateway's own, nothing that an entry would take.
fn journals(app: &App, update: &Update) -> Result<bool> {
    let flag = &app.shared.engine_flag;
    let message = update.message.as_ref().or_else(|| {
        update
            .callback_query
            .as_ref()
            .and_then(|callback| callback.message.as_ref())
    });
    let Some(message) = message else {
        return Ok(false);
    };
    let key = SessionKey {
        chat_id: message.chat.id,
        thread_id: message.message_thread_id.unwrap_or(0),
    };
    // Opening a Topic is no turn: this Gateway records it and gives it to the
    // new core. Kept in the journal, nobody would open it.
    if message.forum_topic_created.is_some() && !flag.foreign(key)? {
        return Ok(false);
    }
    let text = typed_text(update);
    let command =
        text.and_then(|text| normalize_command(text, app.shared.bot_username().as_deref()));
    // A typed stop order inside an ordinary message is a stop too.
    let stop_phrase = command.is_none() && text.is_some_and(daimon_engine_flag::is_stop_order);
    let stop = command
        .as_ref()
        .is_some_and(|(command, _)| matches!(command.as_str(), "/stop" | "/interrupt"))
        || stop_phrase;
    let dedup = format!("tg:{}", update.update_id);
    // The operation this Gateway recognized travels with the update, so the
    // entry applies exactly it (`/stop status` is not a stop; a stop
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
    let kind = if !stop && plain_message(update) {
        IngressKind::Human
    } else {
        IngressKind::Control
    };
    flag.admit(key, EntryPoint::Telegram, kind, &dedup, payload)?;
    Ok(true)
}

/// Tells an allowed person that what they sent waits: no entry has the
/// conversation.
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
        stops(app, update) || typed_text(update).is_some_and(daimon_engine_flag::is_stop_order);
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
        tracing::warn!("Could not say that what they wrote waits: {error:#}");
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
                    "Telegram does not take the notice that nobody answers here: it waits until this starts again (daimon-engine-flag STORE journal {id}): {error:#}"
                );
            } else {
                tracing::warn!("Not told yet that nobody answers where they wrote: {error:#}");
            }
        }
    }
    Ok(())
}

/// What the paired human wrote in a topic that waits for the new core, to be
/// asked by its name meanwhile ([`known_by_name`]).
fn name_the_unborn(app: &App) -> Result<()> {
    let shared = &app.shared;
    let Some(cfg) = shared.config.interaction.as_ref() else {
        return Ok(());
    };
    for held in shared.engine_flag.held(cfg.human_id)? {
        if let Some(key) = conversation_key(held.conversation.as_str()).filter(|_| held.person) {
            known_by_name(shared, key)?;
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

/// A topic born on the new core has no session here, and DaimonApp and the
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

/// Without Telegram nobody else numbers the topics: the new core, which makes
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

/// A conversation of the new core can be asked and chosen at once, by its name
/// (#1778), whether it was born there or was given to it: it gets the anchor
/// its first message would give it, and is listed.
pub(super) fn know_born_topics(app: &App) -> anyhow::Result<()> {
    let shared = &app.shared;
    let Some(cfg) = shared.config.interaction.as_ref() else {
        return Ok(());
    };
    for (id, name) in shared.engine_flag.owned()? {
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
        // One that has a name here keeps it.
        let named = (shared.store.get_session(key)?)
            .and_then(|session| session.session_title)
            .is_some_and(|title| !title.is_empty());
        let name = (!named).then_some(name.as_str());
        let source = serde_json::json!({"kind": "create_receipt"});
        shared
            .store
            .observe_topic(key, name, None, Some("open"), source)?;
        shared.store.save_bot_state(&listed, "1")?;
    }
    Ok(())
}

pub(super) async fn run_journaled_update(app: &App, update: Update) {
    if super::stop_all::take(app, &update).await {
        return;
    }
    match journals(app, &update) {
        Ok(false) => run_update_here(app, update).await,
        // In the journal, for the conversation's entry: not accepted here.
        Ok(true) => {
            // Never holds the hand-over: the next message tries again.
            if let Err(error) = anchor_handed_over(app, &update) {
                tracing::error!("Could not create a handed-over topic's session: {error:#}");
            }
            if let Err(error) = app.shared.store.mark_update_journaled(update.update_id) {
                tracing::error!("Could not record a journaled Telegram update: {error:#}");
            }
            // The press is kept: Telegram stops showing it as under way. What
            // came of it is its entry's to say, as a message.
            if let Some(pressed) = &update.callback_query
                && let Err(error) = app.shared.telegram.answer_callback_query(&pressed.id).await
            {
                tracing::warn!("Could not acknowledge a journaled button: {error:#}");
            }
            say_asleep(app, &update).await;
        }
        Err(error) => {
            // Nobody can take it now: nothing is accepted; the update stays
            // admitted and undispatched in this Gateway's store.
            tracing::error!("Engine flag unavailable for a Telegram update: {error:#}");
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

/// Runs an update that is this Gateway's own.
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
        enqueue(&self.app, key, Dispatch::Live(Box::new(update)))?;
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
        shared.telegram.wait_projection(human).await?;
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

/// The update a command given in the app under this id is: below the ids of
/// the journal's controls, and of no Telegram update.
pub(super) fn app_command_update(id: uuid::Uuid) -> i64 {
    -2_000_000_000 - i64::try_from(id.as_u64_pair().0 >> 2).unwrap_or(i64::MAX / 4)
}
