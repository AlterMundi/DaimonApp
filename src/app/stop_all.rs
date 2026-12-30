//! `/stop all`: the person pauses every conversation of this host for a time
//! (ruling of 26 December 2026; it replaces the Stop of everything of #1454
//! and #1544). This is the only place that orders or ends one, and only by the
//! person's own message as Telegram itself gave it; for a being with no
//! Telegram, as their own session of the app gave it, which is all the word
//! there is of them. Here one row is written,
//! who and until when; each entry reads it and applies it to its conversation
//! (`crates/daimon-entry/src/pause.rs`), and it ends by its date, also with
//! nobody here.
use super::*;
use crate::installed::{Asked as Programs, GlobalStop, Runs};
use crate::telegram::Update;
use daimon_engine_flag::{Pause, PauseAnswer, PauseAsk, PauseCame, PauseState};
use serde::{Deserialize, Serialize};

/// How long everything waits, from the date of the message.
const WINDOW_MS: u64 = 15 * 60_000;
/// Who did not answer by then is told as such.
const ANSWERS_MS: u64 = 60_000;
/// The names a list says, at most.
const NAMED: usize = 12;
/// The orders this Gateway wrote, and whether what came of the last was told.
const KEPT: &str = "stop_all";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    Order,
    End,
    Status,
}

/// What the words ask for, however they are written.
fn read(command: &str, args: &str) -> Option<Asked> {
    let args = args.to_lowercase();
    let words: Vec<_> = args.split_whitespace().collect();
    match (command, words.as_slice()) {
        ("/stop", ["all"]) => Some(Asked::Order),
        ("/stop", ["all", "status"]) => Some(Asked::Status),
        ("/resume", ["all"]) => Some(Asked::End),
        _ => None,
    }
}

/// Whether it is written exactly as an order to this bot: one slash, and no
/// name but its own, which has to be known.
fn exact(text: &str, bot: Option<&str>) -> bool {
    let command = text.split_whitespace().next().unwrap_or_default();
    let Some(command) = command.strip_prefix('/') else {
        return false;
    };
    let (name, of) = command.split_once('@').unzip();
    let name = name.unwrap_or(command);
    let ours = |of: &str| bot.is_some_and(|bot| !bot.is_empty() && of.eq_ignore_ascii_case(bot));
    ["stop", "resume"]
        .iter()
        .any(|n| name.eq_ignore_ascii_case(n))
        && of.is_none_or(ours)
}

/// Whether a message of the app asks for it.
pub(super) fn typed_in_app(command: Option<&(String, String)>) -> bool {
    command.is_some_and(|(name, args)| read(name, args).is_some())
}

/// Whether the app is where the person orders it: only for a being with no
/// Telegram, which has no better word that it is they.
pub(super) fn ordered_in_app(shared: &AppShared) -> bool {
    !shared.config.telegram.enabled
}

/// What a being with Telegram says to one: where to send it.
pub(super) fn in_app_text(shared: &AppShared) -> &'static str {
    if silence::spanish(shared) {
        "Para parar todo, o seguir, mandá /stop all o /resume all por Telegram: desde acá no puedo comprobar que sos vos. No cambié nada."
    } else {
        "To stop everything, or go on, send /stop all or /resume all in Telegram: from here I cannot tell that it is you. Nothing was changed."
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Kept {
    /// The rows this Gateway wrote, the last ones, each with the topic of the
    /// person's private chat where it was asked, if it was there.
    own: Vec<(String, Option<i64>)>,
    /// The last one whose outcome was told, or that was not of this Gateway
    /// and was told as such.
    told: Option<String>,
    /// When the last order of the app came.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    app: Option<u64>,
}

/// One order of the app, kept for good by the app's own id: sent again, however
/// late, it is the same one.
#[derive(Debug, Serialize, Deserialize)]
struct InApp {
    /// When it came first.
    at: u64,
    text: String,
}

/// One order of the app is decided at a time.
static IN_APP: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// One message of the person that orders something.
struct Sent {
    /// The row's id, if it makes one.
    id: String,
    /// When they sent it, in milliseconds.
    at: Option<u64>,
    /// Which of those of one moment it is.
    number: u64,
    /// The topic of their private chat where they wrote it, if there.
    thread: Option<i64>,
}

impl Sent {
    fn in_telegram(update: &Update, human: i64) -> Self {
        let message = update.message.as_ref();
        let at = message.and_then(|m| m.date);
        let at = at.and_then(|at| u64::try_from(at).ok());
        let thread = message.and_then(|m| asked_in_private(human, m));
        Self {
            id: format!("tg:{}", update.update_id),
            at: at.map(|at| at.saturating_mul(1000)),
            number: u64::try_from(update.update_id).unwrap_or_default(),
            thread: thread.flatten(),
        }
    }

    fn in_app(shared: &AppShared, id: &str, text: &str) -> Result<Self> {
        let by_id = by_id(id);
        let known = shared.store.bot_state_value(&by_id)?;
        let at = if let Some(known) = known {
            let known: InApp = serde_json::from_str(&known)?;
            anyhow::ensure!(
                known.text == text,
                "Original conversation input identity is immutable"
            );
            known.at
        } else {
            // Each after the one before it, also within a millisecond.
            let mut kept = kept(shared)?;
            let at = crate::engine_flag::now().max(kept.app.map_or(0, |last| last + 1));
            kept.app = Some(at);
            keep(shared, &kept)?;
            let text = text.to_owned();
            let order = serde_json::to_string(&InApp { at, text })?;
            shared.store.save_bot_state(&by_id, &order)?;
            at
        };
        // The store names a row by its number (`decide_pause`): that moment.
        Ok(Self {
            id: format!("tg:{at}"),
            at: Some(at),
            number: at,
            thread: None,
        })
    }
}

fn by_id(id: &str) -> String {
    format!("{KEPT}:app:{id}")
}

/// Whether an order of the app about everything is one that was taken already.
pub(super) fn known_in_app(shared: &AppShared, id: &str) -> Result<bool> {
    Ok(shared.store.bot_state_value(&by_id(id))?.is_some())
}

fn kept(shared: &AppShared) -> Result<Kept> {
    let kept = shared.store.bot_state_value(KEPT)?;
    Ok(kept
        .map(|k| serde_json::from_str(&k))
        .transpose()?
        .unwrap_or_default())
}

fn keep(shared: &AppShared, kept: &Kept) -> Result<()> {
    let kept = serde_json::to_string(kept)?;
    shared.store.save_bot_state(KEPT, &kept)
}

fn host() -> String {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    match name.trim() {
        "" => "(?)".into(),
        name => name.into(),
    }
}

fn hour(at: u64) -> String {
    let at = i64::try_from(at).ok();
    let at = at.and_then(chrono::DateTime::from_timestamp_millis);
    at.map_or_else(String::new, |at| {
        crate::limits::people_time(at).format("%H:%M").to_string()
    })
}

/// Where the person alone reads: their private chat with this bot, whose
/// number is their own. What names topics, or says how things stand here, goes
/// nowhere else, wherever it was asked.
struct Private {
    chat: i64,
    thread: Option<i64>,
}

/// `asked`: the topic of that chat where they wrote; else the one where this
/// daimon talks with them.
fn private(shared: &AppShared, asked: Option<i64>) -> Option<Private> {
    let cfg = shared.config.interaction.as_ref()?;
    let entry = Some(cfg.topic_id).filter(|t| *t != 0 && cfg.chat_id == cfg.human_id);
    Some(Private {
        chat: cfg.human_id,
        thread: asked.or(entry),
    })
}

/// The topic of the person's own private chat where they wrote this.
fn asked_in_private(human: i64, message: &crate::telegram::Message) -> Option<Option<i64>> {
    (message.chat.id == human && message.chat.kind == "private")
        .then_some(message.message_thread_id)
}

/// Takes a message that asks to stop or resume everything, or how that stands:
/// true, and it goes no further, whoever sent it. Before any conversation's
/// own Stop, which would take back a move or stop the topic where it was typed.
pub(super) async fn take(app: &App, update: &Update) -> bool {
    let bot = app.shared.bot_username();
    let text = telegram_ingress::typed_text(update);
    let command = text.and_then(|text| normalize_command(text, bot.as_deref()));
    let Some(asked) = command.and_then(|(name, args)| read(&name, &args)) else {
        return false;
    };
    let Some(message) = update.message.as_ref() else {
        return false;
    };
    let shared = &app.shared;
    let from = message.from.as_ref();
    let known = from.is_some_and(
        |from| matches!(shared.store.get_user(from.id), Ok(Some(user)) if user.allowed),
    );
    let human = proven(app, update);
    let exact = text.is_some_and(|text| exact(text, bot.as_deref()));
    let text = known.then(|| reply(app, update, human, exact.then_some(asked)));
    let text = text.flatten();
    if let Err(error) = shared.store.mark_update_journaled(update.update_id) {
        tracing::error!("Could not record the message that stops everything: {error:#}");
    }
    let Some(text) = text else {
        tracing::warn!(
            "An order about everything that is not this person's to this bot was ignored"
        );
        return true;
    };
    let (chat, thread) = (message.chat.id, message.message_thread_id);
    let asked_there = human.and_then(|human| asked_in_private(human, message));
    let to = human.and_then(|_| private(shared, asked_there.flatten()));
    let sent = match &to {
        None => app.send_plain_status(chat, thread, &text).await,
        Some(to) => app.send_plain_status(to.chat, to.thread, &text).await,
    };
    if let Err(error) = &sent {
        tracing::warn!("Could not say what came of the stop of everything: {error:#}");
    }
    if human.is_some() && asked_there.is_none() {
        // Others read here: only that it was read.
        let text = if sent.is_ok() {
            say(
                shared,
                "Te contesté en nuestro chat privado.",
                "I answered you in our private chat.",
            )
        } else {
            say(
                shared,
                "Leí tu mensaje, pero no pude escribirte en privado. Abrí nuestro chat privado y mandá ahí /stop all status.",
                "I read your message, but could not write to you in private. Open our private chat and send /stop all status there.",
            )
        };
        if let Err(error) = app.send_plain_status(chat, thread, &text).await {
            tracing::warn!("Could not say where the answer is: {error:#}");
        }
    }
    true
}

/// Takes one that the person wrote in the app, where their being is, and
/// answers it there.
pub(super) fn from_app(app: &App, human: i64, id: &str, text: &str) -> Result<()> {
    let shared = &app.shared;
    let cfg = shared.config.interaction.as_ref();
    anyhow::ensure!(
        ordered_in_app(shared) && cfg.is_some_and(|cfg| cfg.human_id == human),
        in_app_text(shared)
    );
    let command = normalize_command(text, None);
    let asked = command.and_then(|(name, args)| read(&name, &args));
    let asked = asked.filter(|_| exact(text, None));
    let _one = IN_APP.lock().expect("app order mutex poisoned");
    let sent = Sent::in_app(shared, id, text)?;
    let (answer, general) = (format!("all-{id}"), general(shared)?);
    // What it was answered stands. Only that says that it was taken: one whose
    // answer was not kept is answered now, as the same order.
    if (shared.store).new_core_answer_shown(general.as_str(), &answer)? {
        return Ok(());
    }
    tell_in_app(app, &answer, Some(id), settled(app, &sent, human, asked))
}

fn general(shared: &AppShared) -> Result<daimon_engine_flag::ConversationKey> {
    let cfg = shared.config.interaction.as_ref();
    let cfg = cfg.context("Missing integrating entry")?;
    Ok(crate::engine_flag::key(cfg.entry()))
}

fn tell_in_app(app: &App, id: &str, client: Option<&str>, text: String) -> Result<()> {
    new_core::answer_at(app, id, &general(&app.shared)?, None, client, text)
}

/// What is answered to someone who is allowed here; none: nothing. `asked`:
/// none where it is not written exactly.
fn reply(app: &App, update: &Update, human: Option<i64>, asked: Option<Asked>) -> Option<String> {
    let shared = &app.shared;
    let Some(human) = human else {
        // One that is not exact is for another bot, perhaps.
        return asked.map(|_| {
            say(
                shared,
                "Parar o seguir todo lo ordena solo la persona de este daimon, escribiéndolo en Telegram. No cambié nada.",
                "Only this daimon's own person stops or resumes everything, by typing it in Telegram. Nothing was changed.",
            )
        });
    };
    Some(settled(
        app,
        &Sent::in_telegram(update, human),
        human,
        asked,
    ))
}

fn settled(app: &App, sent: &Sent, human: i64, asked: Option<Asked>) -> String {
    answer(app, sent, human, asked).unwrap_or_else(|error| {
        tracing::error!("The pause of everything was not written: {error:#}");
        say(
            &app.shared,
            "No pude escribir la orden: no cambié nada. Para parar un Topic, mandá /stop ahí.",
            "The order could not be written: nothing was changed. To stop one Topic, send /stop there.",
        )
    })
}

fn say(shared: &AppShared, spanish: &str, english: &str) -> String {
    let text = if silence::spanish(shared) {
        spanish
    } else {
        english
    };
    text.into()
}

/// The paired person typed it, by Telegram's own word: no bot, no forward, no
/// socket and no one else who is allowed here.
fn proven(app: &App, update: &Update) -> Option<i64> {
    let human = app.shared.config.interaction.as_ref()?.human_id;
    let from = update.message.as_ref()?.from.as_ref()?;
    (update.direct_human_text && from.id == human).then_some(human)
}

/// What comes of the person's message, and what they are told.
fn answer(app: &App, sent: &Sent, human: i64, asked: Option<Asked>) -> Result<String> {
    let shared = &app.shared;
    let flag = &shared.engine_flag;
    let now = crate::engine_flag::now();
    match asked {
        None => Ok(say(
            shared,
            "No cambié nada: no puedo asegurar que esa orden sea para mí. Mandala exactamente así: /stop all o /resume all",
            "Nothing was changed: I cannot be sure that order is for me. Send it exactly like this: /stop all or /resume all",
        )),
        Some(Asked::Order) => order(app, sent, human, now),
        Some(Asked::End) => end(shared, sent, now),
        Some(Asked::Status) => match flag.pause()?.filter(|p| p.holds(now)) {
            Some(p) => Ok(format!(
                "{} {}",
                stands(shared, &p),
                told(shared, &flag.pause_answers(&p.id)?, true)
            )),
            None => Ok(say(
                shared,
                "No hay ninguna pausa de todo.",
                "Everything is not paused.",
            )),
        },
    }
}

fn stands(shared: &AppShared, p: &Pause) -> String {
    let until = hour(p.until);
    say(
        shared,
        &format!("Pausa hasta las {until}."),
        &format!("Paused until {until}."),
    )
}

/// How everything stands now, for an answer to a message that changed nothing.
fn as_it_is(shared: &AppShared, now: u64) -> Result<String> {
    Ok(match shared.engine_flag.pause()?.filter(|p| p.holds(now)) {
        Some(p) => stands(shared, &p),
        None => say(
            shared,
            "No hay ninguna pausa de todo.",
            "Everything is not paused.",
        ),
    })
}

/// Decides it by the order they wrote it in: Telegram dates each message to the
/// second and numbers them.
fn decided(shared: &AppShared, sent: &Sent, asks: &PauseAsk, now: u64) -> Result<PauseCame> {
    let order = (sent.at.unwrap_or(now), sent.number);
    shared.engine_flag.decide_pause(order, asks, now)
}

/// It counted already, or what was taken from the person already is later:
/// nothing is announced but how things stand.
fn before(shared: &AppShared, now: u64) -> Result<String> {
    Ok(format!(
        "{} {}",
        say(
            shared,
            "Ese mensaje ya había contado, o escribiste otro después y vale el último: no cambió nada.",
            "That message had counted already, or you wrote another after it and the last one counts: it changed nothing.",
        ),
        as_it_is(shared, now)?
    ))
}

fn end(shared: &AppShared, sent: &Sent, now: u64) -> Result<String> {
    if !shared.engine_flag.enabled() {
        return as_it_is(shared, now);
    }
    Ok(match decided(shared, sent, &PauseAsk::End, now)? {
        PauseCame::Ended => {
            tracing::info!("The person ended the pause of everything");
            let host = host();
            say(
                shared,
                &format!(
                    "Siguen todos los Topics de {host}. Los que paraste con /stop siguen parados."
                ),
                &format!(
                    "All the Topics of {host} go on. Those you stopped with /stop stay stopped."
                ),
            )
        }
        PauseCame::Nothing => say(
            shared,
            "No hay ninguna pausa de todo. No cambié nada. Para que siga un Topic parado, mandá /resume ahí.",
            "Everything is not paused. Nothing was changed. To resume one stopped Topic, send /resume there.",
        ),
        _ => before(shared, now)?,
    })
}

/// Whether the person's `/stop all` pauses anything on this host now, for whoever
/// shows it. Being configured is not enough (`GlobalStop::Kept`).
pub(super) fn is_on(shared: &AppShared) -> bool {
    *shared.engine_flag.global_stop() == GlobalStop::On
}

/// Nothing is stopped here, and why.
fn off(shared: &AppShared, why: &GlobalStop) -> String {
    let (mut spanish, mut english) = (
        "Parar todo está apagado en este host. No paré nada, tampoco este Topic. Para parar este Topic: /stop".to_string(),
        "Stopping everything is switched off on this host. Nothing was stopped, nor was this Topic. To stop this Topic: /stop".to_string(),
    );
    if let GlobalStop::Kept { unread, unknown } = why {
        if !unread.is_empty() {
            let of = unread.join(", ");
            spanish.push_str(&format!("\nEstá apagado porque en este host hay versiones que podrían volver a usarse y no entienden esta orden: {of}. Sus Topics seguirían trabajando."));
            english.push_str(&format!("\nIt is off because this host has releases that could be used again and do not understand this order: {of}. Their Topics would go on working."));
        }
        if !unknown.is_empty() {
            let of = unknown.join(", ");
            spanish.push_str(&format!(
                "\nDe estas versiones no se sabe si la entienden: {of}."
            ));
            english.push_str(&format!(
                "\nOf these releases it is not known whether they understand it: {of}."
            ));
        }
        if unread.is_empty() && unknown.is_empty() {
            spanish.push_str("\nEstá apagado porque no pude saber si todas las versiones de este host entienden esta orden.");
            english.push_str("\nIt is off because I could not find out whether every release on this host understands this order.");
        }
    }
    say(shared, &spanish, &english)
}

fn order(app: &App, sent: &Sent, human: i64, now: u64) -> Result<String> {
    let shared = &app.shared;
    let flag = &shared.engine_flag;
    if !is_on(shared) {
        if flag.enabled() {
            decided(shared, sent, &PauseAsk::Refused, now)?;
        }
        return Ok(off(shared, flag.global_stop()));
    }
    // From when the person sent it: read late, what is left of it counts.
    let at = sent.at.map_or(0, |at| at.min(now));
    let until = at + WINDOW_MS;
    let id = sent.id.clone();
    let asks = if until <= now {
        PauseAsk::Refused
    } else {
        // This Gateway's word that the row is its own goes first.
        let mut kept = kept(shared)?;
        if !kept.own.iter().any(|(own, _)| *own == id) {
            kept.own.push((id.clone(), sent.thread));
            // The last ones, and the one that stands, however old it is.
            let stands = flag.pause()?.map(|p| p.id);
            let old = |(own, _): &(String, _)| Some(own) != stands.as_ref();
            if kept.own.len() > 8
                && let Some(old) = kept.own.iter().position(old)
            {
                kept.own.remove(old);
            }
            keep(shared, &kept)?;
        }
        PauseAsk::Stand(human.to_string(), until)
    };
    match decided(shared, sent, &asks, now)? {
        PauseCame::Stands => tracing::info!(id, "The person paused everything on this host"),
        PauseCame::Nothing => {
            return Ok(say(
                shared,
                "Ese /stop all me llegó tarde: ya pasó su tiempo. No paré nada. Si todavía lo querés, mandalo de nuevo.",
                "That /stop all reached me late: its time is over. Nothing was stopped. If you still want it, send it again.",
            ));
        }
        _ => return before(shared, now),
    }
    // It stands from here on: whatever fails now, the answer says so.
    let mut apart = None;
    let (spanish, english) = match flag.pause_answers(&id) {
        Ok(all) => {
            let silent = Silent::of(&all);
            let topics = all.iter().filter(|a| a.served).count() - silent.unread.len();
            apart = silent.not_reached(shared);
            (
                format!("los {topics} Topics"),
                format!("the {topics} Topics"),
            )
        }
        Err(error) => {
            tracing::error!("The Topics that were paused were not counted: {error:#}");
            (
                "los Topics (no pude contar cuántos)".into(),
                "the Topics (how many could not be counted)".into(),
            )
        }
    };
    let (host, until) = (host(), hour(until));
    let mut text = say(
        shared,
        &format!(
            "Paro {spanish} que corren en {host}, hasta las {until}. Después siguen solos. En otros hosts no paro nada. Si escribís en un Topic, te contesto ahí. Si una cadena se desbocó, mandá /stop en ese Topic antes de esa hora: si no, después sigue. Para que sigan todos antes: /resume all"
        ),
        &format!(
            "I am stopping {english} that run on {host}, until {until}. Then they go on by themselves. Nothing is stopped on other hosts. If you write in a Topic, I answer you there. If a chain ran away, send /stop in that Topic before then: if not, it goes on after. To let all go on before: /resume all"
        ),
    );
    if let Some(apart) = apart {
        text.push_str(&format!("\n{apart}"));
    }
    if !flag.old_engine_off() {
        text.push_str(&say(
            shared,
            "\nLos Topics que siguen en el motor anterior no paran con esto: /stop en cada uno.",
            "\nThe Topics still on the engine before do not stop with this: /stop in each.",
        ));
    }
    Ok(text)
}

fn names<'a>(of: impl Iterator<Item = &'a PauseAnswer>, detail: bool) -> Option<String> {
    let all: Vec<_> = of
        .map(|a| match &a.said {
            Some((_, why)) if detail && !why.is_empty() => format!("#{} ({why})", a.name),
            _ => format!("#{}", a.name),
        })
        .collect();
    listed(&all)
}

/// Those that are served and said nothing, by what their release knows.
#[derive(Default)]
struct Silent {
    /// Their release goes on in a pause.
    unread: Vec<String>,
    /// Whether it does is not known.
    unknown: Vec<String>,
    /// It reads a pause, and nothing was heard of it.
    quiet: Vec<String>,
}

impl Silent {
    fn of(all: &[PauseAnswer]) -> Self {
        let mut programs = Programs::default();
        Self::by(all, |process| programs.of(process))
    }

    fn by(all: &[PauseAnswer], mut runs: impl FnMut(Option<u32>) -> Runs) -> Self {
        let mut silent = Self::default();
        for a in all.iter().filter(|a| a.served && a.said.is_none()) {
            let named = |release: &str| format!("#{} ({release})", a.name);
            match runs(a.process) {
                Runs::Reads => silent.quiet.push(format!("#{}", a.name)),
                Runs::Unread(release) => silent.unread.push(named(&release)),
                Runs::Unknown(Some(release)) => silent.unknown.push(named(&release)),
                Runs::Unknown(None) => silent.unknown.push(format!("#{}", a.name)),
            }
        }
        silent
    }

    fn not_reached(&self, shared: &AppShared) -> Option<String> {
        let of = listed(&self.unread)?;
        let spanish = format!(
            "No les llegó la orden y siguen trabajando, porque su versión no la entiende: {of}. Para parar uno: /stop en ese Topic."
        );
        let english = format!(
            "The order did not reach these and they go on working, because their release does not understand it: {of}. To stop one: /stop in that Topic."
        );
        Some(say(shared, &spanish, &english))
    }
}

/// The first of them, and how many more.
fn listed(all: &[String]) -> Option<String> {
    let more = all.len().saturating_sub(NAMED);
    let mut text = all[..all.len() - more].join(", ");
    if more > 0 {
        text.push_str(&format!(" +{more}"));
    }
    (!all.is_empty()).then_some(text)
}

/// What each conversation said. Stopped is only what its entry saw end.
fn told(shared: &AppShared, all: &[PauseAnswer], late: bool) -> String {
    let silent = if late {
        Silent::of(all)
    } else {
        Silent::default()
    };
    told_with(shared, all, &silent)
}

fn told_with(shared: &AppShared, all: &[PauseAnswer], silent: &Silent) -> String {
    use PauseState as S;
    let spanish = silence::spanish(shared);
    let state = |a: &PauseAnswer| a.said.as_ref().map(|(s, _)| *s);
    // What an entry that is gone said is not known to hold.
    let on = |s: S| all.iter().filter(move |a| a.served && state(a) == Some(s));
    let stopped = on(S::Stopped).count() + on(S::Mute).count();
    let mut lines = vec![if spanish {
        format!("Pararon {stopped} en {}.", host())
    } else {
        format!("{stopped} stopped on {}.", host())
    }];
    let mut line = |spanish_text: &str, english: &str, of: Option<String>| {
        if let Some(of) = of {
            let what = if spanish { spanish_text } else { english };
            lines.push(format!("{what}: {of}."));
        }
    };
    line(
        "Todavía no pararon",
        "Not stopped yet",
        names(on(S::Stopping), true),
    );
    line("No contestan", "They do not answer", listed(&silent.quiet));
    line(
        "No contestan, y no se sabe si su versión entiende la orden",
        "They do not answer, and it is not known whether their release understands the order",
        listed(&silent.unknown),
    );
    line(
        "Te contestan a vos",
        "They answer you",
        names(on(S::Answering), false),
    );
    let beside = on(S::Answering).filter(|a| a.said.as_ref().is_some_and(|(_, d)| !d.is_empty()));
    line(
        "Trabajo de fondo y lo que no se pudo confirmar (/stop en ese Topic termina sus subagentes, no un comando de fondo)",
        "Background work, and what could not be confirmed (/stop in that Topic ends its subagents, not a background command)",
        names(beside, true),
    );
    line(
        "Los sacaste de la pausa",
        "You took them out",
        names(on(S::Lifted), false),
    );
    let background = on(S::Stopped).filter(|a| a.said.as_ref().is_some_and(|(_, d)| !d.is_empty()));
    line(
        "Sigue de fondo",
        "Goes on in the background",
        names(background, true),
    );
    line(
        "No sé si su harness corre algo por su cuenta",
        "Whether their harness runs something by itself is not known",
        names(on(S::Mute), false),
    );
    line(
        "Sin proceso que los atienda, dormidos o caídos (si algo quedó corriendo ahí, no lo sé)",
        "With no process that serves them, asleep or down (whether something was left running there is not known)",
        names(all.iter().filter(|a| !a.served), false),
    );
    lines.extend(silent.not_reached(shared));
    lines.join("\n")
}

/// Tells the person once what came of the order, when all answered or their
/// time is over; and of a row that this Gateway did not write.
pub(super) async fn watch(app: &App) {
    if let Err(error) = watched(app).await {
        tracing::warn!("What came of the pause of everything was not told: {error:#}");
    }
}

async fn watched(app: &App) -> Result<()> {
    let shared = &app.shared;
    let flag = &shared.engine_flag;
    let now = crate::engine_flag::now();
    let Some(p) = flag.pause()?.filter(|p| p.holds(now)) else {
        return Ok(());
    };
    let mut kept = kept(shared)?;
    if kept.told.as_ref() == Some(&p.id) {
        return Ok(());
    }
    let own = kept.own.iter().find(|(id, _)| *id == p.id);
    let Some(to) = private(shared, own.and_then(|(_, thread)| *thread)) else {
        return Ok(());
    };
    let text = if own.is_some() {
        let all = flag.pause_answers(&p.id)?;
        let late = now >= p.since + ANSWERS_MS;
        let settled = |a: &PauseAnswer| {
            !a.served
                || a.said
                    .as_ref()
                    .is_some_and(|(s, _)| *s != PauseState::Stopping)
        };
        if !late && !all.iter().all(settled) {
            return Ok(());
        }
        told(shared, &all, late)
    } else {
        tracing::error!(
            id = p.id,
            "A pause of everything that this Gateway did not write"
        );
        let (host, until) = (host(), hour(p.until));
        say(
            shared,
            &format!(
                "Atención: todos los Topics de {host} están en pausa hasta las {until}, y esa orden no pasó por mí. Algo la escribió en este host. Para terminarla: /resume all"
            ),
            &format!(
                "Attention: all the Topics of {host} are paused until {until}, and that order did not come through me. Something wrote it on this host. To end it: /resume all"
            ),
        )
    };
    if ordered_in_app(shared) {
        // Kept by its id: said again after a crash, it is the same answer.
        tell_in_app(app, &format!("all-told-{}", p.id), None, text)?;
        kept.told = Some(p.id);
        return keep(shared, &kept);
    }
    // Once: a lost receipt is not sent again.
    kept.told = Some(p.id);
    keep(shared, &kept)?;
    app.send_plain_status(to.chat, to.thread, &text).await
}

#[cfg(test)]
#[path = "stop_all_tests.rs"]
mod tests;
