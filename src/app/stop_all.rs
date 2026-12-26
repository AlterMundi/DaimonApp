//! `/stop all`: the person pauses every conversation of this host for a time
//! (ruling of 26 December 2026; it replaces the Stop of everything of #1454
//! and #1544). This is the only place that orders or ends one, and only by the
//! person's own message as Telegram itself gave it. Here one row is written,
//! who and until when; each entry reads it and applies it to its conversation
//! (`crates/daimon-entry/src/pause.rs`), and it ends by its date, also with
//! nobody here.
use super::*;
use crate::telegram::Update;
use daimon_engine_flag::{Pause, PauseAnswer, PauseState};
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

/// Whether a message of the app asks for it: there nobody can tell that the
/// person wrote it, so it is told where to send it.
pub(super) fn typed_in_app(command: Option<&(String, String)>) -> bool {
    command.is_some_and(|(name, args)| read(name, args).is_some())
}

pub(super) fn in_app_text(shared: &AppShared) -> &'static str {
    if silence::spanish(shared) {
        "Para parar todo, o seguir, mandá /stop all o /resume all por Telegram: desde acá no puedo comprobar que sos vos. No cambié nada."
    } else {
        "To stop everything, or go on, send /stop all or /resume all in Telegram: from here I cannot tell that it is you. Nothing was changed."
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Kept {
    /// The rows this Gateway wrote, the last ones.
    own: Vec<String>,
    /// When the last was written: its answers are waited for from then.
    #[serde(default)]
    wrote: u64,
    /// Where the last was asked.
    chat: i64,
    thread: Option<i64>,
    /// The last one whose outcome was told, or that was not of this Gateway
    /// and was told as such.
    told: Option<String>,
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

/// Takes a message that asks to stop or resume everything, or how that stands:
/// true, and it goes no further, whoever sent it. Before any conversation's
/// own Stop, which would take back a move or stop the topic where it was typed.
pub(super) async fn take(app: &App, update: &Update) -> bool {
    let command = telegram_ingress::typed_text(update)
        .and_then(|text| normalize_command(text, app.shared.bot_username().as_deref()));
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
    let text = known.then(|| match answer(app, update, asked) {
        Ok(text) => text,
        Err(error) => {
            tracing::error!("The pause of everything was not written: {error:#}");
            say(
                shared,
                "No pude escribir la orden: no cambié nada. Para parar un Topic, mandá /stop ahí.",
                "The order could not be written: nothing was changed. To stop one Topic, send /stop there.",
            )
        }
    });
    if let Err(error) = shared.store.mark_update_journaled(update.update_id) {
        tracing::error!("Could not record the message that stops everything: {error:#}");
    }
    let Some(text) = text else {
        tracing::warn!("A stop of everything from someone who is not allowed was ignored");
        return true;
    };
    let (chat, thread) = (message.chat.id, message.message_thread_id);
    if let Err(error) = app.send_plain_status(chat, thread, &text).await {
        tracing::warn!("Could not say what came of the stop of everything: {error:#}");
    }
    true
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

fn answer(app: &App, update: &Update, asked: Asked) -> Result<String> {
    let shared = &app.shared;
    let flag = &shared.engine_flag;
    let Some(human) = proven(app, update) else {
        return Ok(say(
            shared,
            "Parar o seguir todo lo ordena solo la persona de este daimon, escribiéndolo en Telegram. No cambié nada.",
            "Only this daimon's own person stops or resumes everything, by typing it in Telegram. Nothing was changed.",
        ));
    };
    let now = crate::engine_flag::now();
    match asked {
        Asked::Order => order(app, update, human, now),
        Asked::End => Ok(match flag.resume_all(now)? {
            Some(_) => {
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
            None => say(
                shared,
                "No hay ninguna pausa de todo. No cambié nada. Para que siga un Topic parado, mandá /resume ahí.",
                "Everything is not paused. Nothing was changed. To resume one stopped Topic, send /resume there.",
            ),
        }),
        Asked::Status => match flag.pause()?.filter(|p| p.holds(now)) {
            Some(p) => {
                let until = hour(p.until);
                Ok(format!(
                    "{} {}",
                    say(
                        shared,
                        &format!("Pausa hasta las {until}."),
                        &format!("Paused until {until}."),
                    ),
                    told(shared, &flag.pause_answers(&p.id)?, true)
                ))
            }
            None => Ok(say(
                shared,
                "No hay ninguna pausa de todo.",
                "Everything is not paused.",
            )),
        },
    }
}

fn order(app: &App, update: &Update, human: i64, now: u64) -> Result<String> {
    let shared = &app.shared;
    let flag = &shared.engine_flag;
    if !flag.global_stop() {
        return Ok(say(
            shared,
            "Parar todo está apagado en este host. No paré nada, tampoco este Topic. Para parar este Topic: /stop",
            "Stopping everything is switched off on this host. Nothing was stopped, nor was this Topic. To stop this Topic: /stop",
        ));
    }
    let message = update.message.as_ref().context("No message")?;
    // From when the person sent it: read late, what is left of it counts.
    let sent = message.date.and_then(|at| u64::try_from(at).ok());
    let at = sent.map_or(0, |at| at.saturating_mul(1000).min(now));
    let until = at + WINDOW_MS;
    if until <= now {
        return Ok(say(
            shared,
            "Ese /stop all me llegó tarde: ya pasó su tiempo. No paré nada. Si todavía lo querés, mandalo de nuevo.",
            "That /stop all reached me late: its time is over. Nothing was stopped. If you still want it, send it again.",
        ));
    }
    let id = format!("tg:{}", update.update_id);
    // This Gateway's word that the row is its own goes first.
    let mut kept = kept(shared)?;
    if !kept.own.contains(&id) {
        kept.own.push(id.clone());
        let over = kept.own.len().saturating_sub(8);
        kept.own.drain(..over);
        (kept.chat, kept.thread) = (message.chat.id, message.message_thread_id);
        kept.wrote = now;
        keep(shared, &kept)?;
    }
    flag.pause_all(&Pause {
        id: id.clone(),
        person: human.to_string(),
        // What the person wrote after it is answered, also what an entry
        // took before this row was written.
        at,
        until,
        ended: None,
    })?;
    tracing::info!(id, "The person paused everything on this host");
    // It stands from here on: whatever fails now, the answer says so.
    let (spanish, english) = match flag.pause_answers(&id) {
        Ok(all) => {
            let topics = all.iter().filter(|a| a.served).count();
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
    let more = all.len().saturating_sub(NAMED);
    let mut text = all
        .iter()
        .take(NAMED)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if more > 0 {
        text.push_str(&format!(" +{more}"));
    }
    (!all.is_empty()).then_some(text)
}

/// What each conversation said. Stopped is only what its entry saw end.
fn told(shared: &AppShared, all: &[PauseAnswer], late: bool) -> String {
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
    if late {
        let silent = all.iter().filter(|a| a.served && a.said.is_none());
        line("No contestan", "They do not answer", names(silent, false));
    }
    line(
        "Te contestan a vos",
        "They answer you",
        names(on(S::Answering), false),
    );
    let beside = on(S::Answering).filter(|a| a.said.as_ref().is_some_and(|(_, d)| !d.is_empty()));
    line(
        "Ahí su harness sigue además con lo que tenía de fondo (/stop en ese Topic termina sus subagentes; un comando de fondo sigue)",
        "Their harness also goes on there with what it had in the background (/stop in that Topic ends its subagents; a background command goes on)",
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
    let (chat, thread, text) = if kept.own.contains(&p.id) {
        let all = flag.pause_answers(&p.id)?;
        let late = now >= kept.wrote + ANSWERS_MS;
        let settled = |a: &PauseAnswer| {
            !a.served
                || a.said
                    .as_ref()
                    .is_some_and(|(s, _)| *s != PauseState::Stopping)
        };
        if !late && !all.iter().all(settled) {
            return Ok(());
        }
        (kept.chat, kept.thread, told(shared, &all, late))
    } else {
        let Some(cfg) = shared.config.interaction.as_ref() else {
            return Ok(());
        };
        tracing::error!(
            id = p.id,
            "A pause of everything that this Gateway did not write"
        );
        let (host, until) = (host(), hour(p.until));
        let text = say(
            shared,
            &format!(
                "Atención: todos los Topics de {host} están en pausa hasta las {until}, y esa orden no pasó por mí. Algo la escribió en este host. Para terminarla: /resume all"
            ),
            &format!(
                "Attention: all the Topics of {host} are paused until {until}, and that order did not come through me. Something wrote it on this host. To end it: /resume all"
            ),
        );
        let entry = cfg.entry();
        (
            entry.chat_id,
            Some(entry.thread_id).filter(|t| *t != 0),
            text,
        )
    };
    // Once: a lost receipt is not sent again.
    kept.told = Some(p.id);
    keep(shared, &kept)?;
    app.send_plain_status(chat, thread, &text).await
}

#[cfg(test)]
#[path = "stop_all_tests.rs"]
mod tests;
