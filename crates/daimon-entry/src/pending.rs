//! What `/pending` tells the paired human: what waits for them in the
//! conversation, the same text on Telegram and in the app (the ingress' one
//! command path), read from the core's own records.
//!
//! What waits for them is what the daimon opened for the person. The other
//! commissions that are blocked, asked of another conversation or left running,
//! are listed apart and not counted: nothing is asked of the person there.
//! Each has its number, also the older ones, and `/pending done NUMBER` takes it off with
//! no turn of the model ([`done`]). Then a Stop or the loop brake, which only
//! the person lifts (the general conversation lists those of the others too,
//! `crate::holds`), and, apart, the requests the daimon holds until their
//! conditions hold, with what each waits for, and what was not confirmed: messages with no
//! certain outcome and answers that may not have arrived. The native
//! questions of a harness, which the old engine lists too, are not recorded:
//! the list says so.
//!
//! Each one can be opened whole, answered, said to be done or cancelled, and
//! the history tells how those that do not wait any more ended. In Telegram
//! this is what the buttons do: each carries the command it stands for
//! ([`buttons`]), so that a press and the same words typed there or in the app
//! are one path ([`ask`], [`told`]). Which buttons a message has is read from
//! its own first line ([`view`]) and what waits when it is sent; one pressed
//! later is checked against what waits then.

use serde_json::{Value, json};

use daimon_core::engine::{Blocked, Ended, HeldRequest, Incoming, Settled};
use daimon_core::ids::{ConversationId, Timestamp};
use daimon_core::model::{Audience, DeliveryKind, DeliveryState, ReturnAddress, Surface};
use daimon_core::segment::shortened;
use daimon_core::{Core, CoreError};

use crate::settings::Chosen;
use crate::status;
use crate::{Config, holds};

/// How much of each text is shown, in Telegram's units.
const SHOWN: usize = 160;
/// How many of each part are told in full.
const LINES: usize = 5;
/// How much of an older one that waits is shown beside its number.
const SHORT: usize = 60;
/// How much of its name a button shows.
const BUTTON: usize = 40;
/// How much of why it waited, and of how it ended, a whole one tells: the
/// two and the rest fit in one message.
const WHOLE: usize = 1_600;
/// How many a page has, of buttons or of the history.
const PAGE: usize = 20;
/// How long the answer that was asked for with a button is waited for as the
/// person's next text; a reply to that message is one at any time.
const ASKED_FOR_MS: u64 = 60 * 60 * 1000;

/// The command, which is also what a button of it carries.
pub(crate) const COMMAND: &str = "/pending";
/// The most Telegram lets a button carry, in bytes.
const CARRIED: usize = 64;

/// What the first line of each message begins with; [`view`] reads it.
const LIST: &str = "Waiting for you in ";
const HISTORY: &str = "Historial · History: ";
const CARD: &str = "Te espera · It waits for you: ";
/// The same, of one that waits for somebody else.
const OURS: &str = "Entre nosotros · Between us: ";
const ASK: &str = "Tu respuesta a · Your answer to: ";
const PAST: &str = "Ya no te espera · It does not wait any more: ";
/// The line of `/status` that says how many wait.
const COUNT: &str = "Te esperan · Waiting for you: ";
const SHOWN_ONCE: &str = "Blocked: commission ";

/// What was asked with `/pending`, typed or pressed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ask {
    /// The list; the page is of its buttons.
    List(usize),
    /// What does not wait any more, and how each ended.
    History(usize),
    /// That one, whole.
    Show(String),
    /// It is done.
    Done(String),
    /// It is not wanted any more.
    Cancel(String),
    /// To write the answer of that one.
    Write(String),
    /// The answer of that one.
    Answer(String, String),
}

/// What `/pending ARGS` asks, or what to tell who typed anything else.
pub(crate) fn ask(args: &str) -> Result<Ask, String> {
    let wrong = || {
        "Nothing was changed. /pending lists what waits for you; /pending NUMBER shows one whole; /pending done NUMBER takes it off; /pending cancel NUMBER, if you do not want it any more; /pending answer NUMBER and your words, to answer it; /pending history, what was settled.\n\
         No se cambió nada. /pending muestra lo que te espera; /pending NÚMERO, uno entero; /pending done NÚMERO lo da por hecho; /pending cancel NÚMERO, si ya no lo querés; /pending answer NÚMERO y tus palabras, para responderlo; /pending history, lo ya resuelto."
            .to_string()
    };
    let item = |word: &str| {
        let item = word.trim_start_matches('#');
        let named = item.ends_with(|c: char| c.is_ascii_digit());
        named.then(|| item.to_string()).ok_or_else(wrong)
    };
    let page = |word: &str| word.parse().ok().filter(|n| *n > 0).ok_or_else(wrong);
    let words: Vec<&str> = args.split_whitespace().collect();
    let first = words.first().map(|w| w.to_ascii_lowercase());
    match (first.as_deref(), &words[..]) {
        (None, _) => Ok(Ask::List(1)),
        (Some("page"), [_, n]) => page(n).map(Ask::List),
        (Some("history"), [_]) => Ok(Ask::History(1)),
        (Some("history"), [_, n]) => page(n).map(Ask::History),
        (Some("done"), [_, one]) => item(one).map(Ask::Done),
        (Some("cancel"), [_, one]) => item(one).map(Ask::Cancel),
        (Some("answer"), [_, one]) => item(one).map(Ask::Write),
        (Some("answer"), [_, one, ..]) => {
            // The words as they were written, with their lines.
            let rest = args.trim_start()["answer".len()..].trim_start();
            let words = rest.get(one.len()..).unwrap_or_default().trim();
            Ok(Ask::Answer(item(one)?, words.to_string()))
        }
        (_, [one]) => item(one).map(Ask::Show),
        _ => Err(wrong()),
    }
}

/// Which of these messages a text is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum View {
    List(usize),
    History(usize),
    /// `/status`, where it says that something waits.
    Status,
    /// One, whole: opened from the list, or shown when it began to wait.
    One(String),
    /// The one whose answer is being written.
    Write(String),
}

impl View {
    /// The one a reply to it answers.
    pub(crate) fn item(self) -> Option<String> {
        match self {
            Self::One(item) | Self::Write(item) => Some(item),
            Self::List(_) | Self::History(_) | Self::Status => None,
        }
    }
}

pub(crate) fn view(text: &str) -> Option<View> {
    let line = text.lines().next()?;
    let page = || {
        let last = line
            .rsplit_once(" (page ")
            .and_then(|(_, n)| n.strip_suffix(')'));
        last.and_then(|n| n.parse().ok()).unwrap_or(1)
    };
    let until = |rest: &str, end: &str| Some(rest.split_once(end)?.0.to_string());
    if line.starts_with(LIST) {
        Some(View::List(page()))
    } else if line.starts_with(HISTORY) {
        Some(View::History(page()))
    } else if line.starts_with(status::BEGINS) {
        let counts = text.lines().nth(2)?.starts_with(COUNT);
        counts.then_some(View::Status)
    } else if let Some(rest) = line.strip_prefix(CARD).or(line.strip_prefix(OURS)) {
        until(rest, ". ").map(View::One)
    } else if let Some(rest) = line.strip_prefix(ASK) {
        until(rest, ". ").map(View::Write)
    } else {
        until(line.strip_prefix(SHOWN_ONCE)?, ",").map(View::One)
    }
}

/// Whether a text is one that `/pending` answers only to show: it changed
/// nothing and tells of nothing that happened.
fn only_shows(text: &str) -> bool {
    [LIST, HISTORY, CARD, OURS, ASK, PAST, status::BEGINS]
        .iter()
        .any(|begins| text.starts_with(begins))
}

/// What the paired human's `/status` says first, with the button of the list:
/// how many wait for them here, if any does. A Stop or the loop brake is
/// already in its state.
pub(crate) fn count(core: &Core, conv: &ConversationId) -> Option<String> {
    let waits = for_them(&core.blocked_commissions(conv));
    (waits > 0).then(|| format!("{COUNT}{waits} ({COMMAND})"))
}

/// How many of them wait for the person.
fn for_them(blocked: &[Blocked]) -> usize {
    blocked.iter().filter(|b| b.for_person).count()
}

/// The buttons under a message of `/pending`, as the Bot API takes them: what
/// can be done with what waits now.
pub(crate) fn buttons(core: &Core, conv: &ConversationId, view: &View) -> Option<Value> {
    let button = |text: String, command: String| {
        let data = carried(conv, command);
        (data.len() <= CARRIED).then(|| json!({"text": text, "callback_data": data}))
    };
    let named = |state: &str, number: &str, what: &str, id: &str| {
        let what = shortened(what.trim(), BUTTON, "…").replace('\n', " ");
        let row = button(
            format!("{state}{number} · {what}"),
            format!("{COMMAND} {id}"),
        );
        row.map(|b| vec![b])
    };
    let turning = |command: &str, page: usize, count: usize| {
        let pages = count.div_ceil(PAGE).max(1);
        let before = (page > 1 && page <= pages).then(|| page - 1);
        let after = (page < pages).then(|| page + 1);
        [("Anterior · Previous", before), ("Siguiente · Next", after)]
            .into_iter()
            .filter_map(|(text, to)| button(text.into(), format!("{COMMAND} {command} {}", to?)))
            .collect::<Vec<Value>>()
    };
    // Shown from the last: what waits for the person, and then the others.
    let mut waits = core.blocked_commissions(conv);
    waits.sort_by_key(|b| b.for_person);
    let them = for_them(&waits);
    let to_list = |count: usize| {
        let row = button(format!("Pendientes · Pending ({count})"), COMMAND.into());
        row.into_iter().collect::<Vec<Value>>()
    };
    let mut rows: Vec<Vec<Value>> = Vec::new();
    match view {
        View::List(page) => {
            let on = waits.iter().rev().skip((page - 1) * PAGE).take(PAGE);
            rows.extend(on.filter_map(|b| {
                let mark = if b.for_person { "" } else { "↔ " };
                named(mark, &b.number, &b.what, &b.id.0)
            }));
            rows.push(turning("page", *page, waits.len()));
            let settled = core.settled_items(conv).len();
            let text = format!("Historial · History ({settled})");
            rows.push(
                button(text, format!("{COMMAND} history"))
                    .into_iter()
                    .collect(),
            );
        }
        View::History(page) => {
            let settled = core.settled_items(conv);
            let on = settled.iter().skip((page - 1) * PAGE).take(PAGE);
            rows.extend(on.filter_map(|s| {
                let mark = format!("{} ", ended(s.how).0);
                named(&mark, s.number(), &s.what, &s.id.0)
            }));
            rows.push(turning("history", *page, settled.len()));
            rows.push(to_list(them));
        }
        View::One(item) => {
            if let Some(b) = core.blocked_item(conv, item) {
                let does = |text: &str, what: &str| {
                    button(text.into(), format!("{COMMAND} {what} {}", b.id.0))
                };
                rows.push(does("Responder · Answer", "answer").into_iter().collect());
                let ends = [
                    does("Hecho · Done", "done"),
                    does("Cancelar · Cancel", "cancel"),
                ];
                rows.push(ends.into_iter().flatten().collect());
            }
            rows.push(to_list(them));
        }
        View::Status if them == 0 => return None,
        View::Status => rows.push(to_list(them)),
        // The app opens the reply by itself.
        View::Write(item) => {
            core.blocked_item(conv, item)?;
            return Some(json!({
                "force_reply": true, "selective": true,
                "input_field_placeholder": "Tu respuesta · Your answer",
            }));
        }
    }
    rows.retain(|row| !row.is_empty());
    Some(json!({ "inline_keyboard": rows }))
}

/// Does what was asked, but an answer ([`answer`]), and says what came of it.
pub(crate) fn told(
    core: &mut Core,
    now: Timestamp,
    config: &Config,
    chosen: &Chosen,
    ask: &Ask,
    reply: &ReturnAddress,
) -> Result<String, CoreError> {
    let conv = ConversationId::new(&config.conversation.id);
    Ok(match ask {
        Ask::List(page) => {
            let list = text(core, config, chosen, reply);
            match (page, list.split_once('\n')) {
                (2.., Some((first, rest))) => format!("{first} (page {page})\n{rest}"),
                _ => list,
            }
        }
        Ask::History(page) => history(&core.settled_items(&conv), *page),
        Ask::Show(item) => match core.blocked_item(&conv, item) {
            Some(b) => card(&b, reply.surface),
            None => match settled(core, &conv, item) {
                Some(s) => past(&s),
                None => not_waiting(core, &conv, item),
            },
        },
        Ask::Done(item) => done(core, now, &conv, item)?,
        Ask::Cancel(item) => match core.cancel_item(now, &conv, item)? {
            Some(b) => {
                let what = line(&b.what, SHOWN);
                format!(
                    "Cancelled: {}. {what}. It does not wait for you any more, and the daimon learns with its next turn that you do not want it. What already runs is not stopped by this.\n\
                     Cancelado. Ya no te espera, y el daimon se entera en su próximo turno de que no lo querés. Lo que ya esté en marcha no se detiene con esto.",
                    b.number
                )
            }
            None => not_waiting(core, &conv, item),
        },
        Ask::Write(item) => match core.blocked_item(&conv, item) {
            Some(b) if reply.surface.capabilities().buttons => format!(
                "{ASK}{}. {}\n\nEscribí tu respuesta: tu próximo texto acá, o una respuesta a este mensaje.\n\
                 Write your answer: your next text here, or a reply to this message.",
                b.number,
                line(&b.what, SHOWN)
            ),
            Some(b) => format!(
                "To answer {0}, write /pending answer {0} and your words after it.\n\
                 Para responder {0}, escribí /pending answer {0} y después tus palabras.",
                b.number
            ),
            None => not_waiting(core, &conv, item),
        },
        Ask::Answer(item, _) => not_waiting(core, &conv, item),
    })
}

/// Gives the person's answer to one that waits for them, and what to tell
/// them of it. `None`: that one does not wait, and nothing was given.
pub(crate) fn answer(
    core: &mut Core,
    now: Timestamp,
    conv: &ConversationId,
    item: &str,
    incoming: Incoming,
) -> Result<Option<String>, CoreError> {
    let given = core.answer_item(now, conv, item, incoming)?;
    Ok(given.map(|(b, closed)| {
        let what = line(&b.what, SHOWN);
        if closed {
            format!(
                "Your answer reached the daimon: {}. {what}. It does not wait for you any more.\n\
                 Tu respuesta le llegó al daimon. Ya no te espera.",
                b.number
            )
        } else {
            format!(
                "Your answer reached the daimon: {0}. {what}. It stays in your list until the daimon resolves it; /pending done {0} takes it off.\n\
                 Tu respuesta le llegó al daimon. Sigue en tu lista hasta que lo resuelva; /pending done {0} lo saca.",
                b.number
            )
        }
    }))
}

/// The person's text that replies to the message where one is shown, or that
/// comes after its answer was asked for: the answer of that one while it
/// waits; if it does not, a message as any other, and they are told.
pub(crate) fn reply(
    core: &mut Core,
    now: Timestamp,
    conv: &ConversationId,
    item: &str,
    incoming: Incoming,
) -> Result<(), CoreError> {
    let to = incoming.return_address.clone();
    if core.blocked_item(conv, item).is_some() {
        return match answer(core, now, conv, item, incoming)? {
            Some(told) => core.notify(now, to, told),
            None => Ok(()),
        };
    }
    core.receive(now, incoming)?;
    let Some(s) = settled(core, conv, item) else {
        return Ok(());
    };
    let (mark, es, en) = ended(s.how);
    let (number, what) = (s.number(), line(&s.what, SHOWN));
    let told = format!(
        "{number}. {what} did not wait for you any more ({mark} {en}): your message reached the daimon as any other.\n\
         Ya no te esperaba ({mark} {es}): tu mensaje le llegó al daimon como cualquier otro."
    );
    core.notify(now, to, told)
}

/// What a Stop leaves for [`asked_for`]: the number of the newest id then.
const STOPPED: &str = "pending-answer-ended";

/// A Stop ends the wait for an answer that was asked for before it.
pub(crate) fn stopped(core: &mut Core, now: Timestamp) -> Result<(), CoreError> {
    let newest = core.sequence().to_string();
    core.set_mark(now, STOPPED, newest)
}

/// The one whose answer was asked for with its button, where this is the
/// person's next text in the Topic: some Telegram clients do not make it a
/// reply. The question must have been in the chat when they wrote: it was
/// published, and the text's message number is greater than its own. An hour,
/// a Stop, any other message of theirs or another one opened ends the wait.
pub(crate) fn asked_for(
    core: &Core,
    now: Timestamp,
    conv: &ConversationId,
    text: &Incoming,
) -> Result<Option<String>, CoreError> {
    let since = Timestamp(now.0.saturating_sub(ASKED_FOR_MS));
    let mut opened = Vec::new();
    let asked = core
        .notices_here(conv, Surface::Telegram, since)
        .into_iter()
        .find_map(|d| match view(&d.text)? {
            View::Write(item) => Some((d, item)),
            View::One(item) if !d.text.starts_with(SHOWN_ONCE) => {
                opened.push(item);
                None
            }
            _ => None,
        });
    let Some((question, item)) = asked else {
        return Ok(None);
    };
    let number = |m: Option<&String>| m.and_then(|m| m.parse::<i64>().ok());
    let shown = match &question.state {
        DeliveryState::Published { message, .. } => number(message.as_ref()),
        _ => None,
    };
    let written = number(text.return_address.message.as_ref());
    let (Some(shown), Some(written)) = (shown, written) else {
        return Ok(None);
    };
    let digits = question
        .id
        .0
        .trim_start_matches(|c: char| !c.is_ascii_digit());
    let made = digits.parse::<u64>().unwrap_or(0);
    let stop = core.mark(STOPPED)?.and_then(|n| n.parse::<u64>().ok());
    let ended = stop.is_some_and(|stop| made <= stop)
        || opened.iter().any(|other| *other != item)
        || core.wrote_after(conv, (Surface::Telegram, &text.author), shown);
    if written <= shown || ended {
        return Ok(None);
    }
    Ok(core.blocked_item(conv, &item).map(|b| b.id.0))
}

/// What a button carries: the command, and the Topic it is in. For a message
/// that is old, Telegram may tell of a press without its Topic.
fn carried(conv: &ConversationId, command: String) -> String {
    let topic = conv.0.rsplit_once(':').map_or("", |(_, thread)| thread);
    let whole = format!("{command} @{topic}");
    if topic.is_empty() || whole.len() > CARRIED {
        command
    } else {
        whole
    }
}

/// The arguments of the command that a button of `/pending` carries, and its
/// Topic when it says it.
pub(crate) fn pressed(data: &str) -> Option<(&str, Option<&str>)> {
    let args = data.strip_prefix(COMMAND)?;
    Some(match args.rsplit_once(" @") {
        Some((args, topic)) => (args, Some(topic)),
        None => (args, None),
    })
}

fn line(text: &str, most: usize) -> String {
    shortened(text.trim(), most, "…").replace('\n', " ")
}

fn settled(core: &Core, conv: &ConversationId, item: &str) -> Option<Settled> {
    let mut ended = core.settled_items(conv).into_iter();
    ended.find(|s| s.id.0 == item || s.number() == item)
}

/// Its mark, and how it ended, in Spanish and in English.
fn ended(how: Ended) -> (&'static str, &'static str, &'static str) {
    match how {
        Ended::Done => ("✅", "lo diste por hecho", "you said it was done"),
        Ended::Cancelled => ("◻️", "lo cancelaste", "you cancelled it"),
        Ended::Answered => ("💬", "lo respondiste", "you answered it"),
        Ended::Closed => ("☑️", "se resolvió sin vos", "it was settled without you"),
    }
}

fn not_waiting(core: &Core, conv: &ConversationId, item: &str) -> String {
    if let Some(s) = settled(core, conv, item) {
        let (mark, es, en) = ended(s.how);
        let number = s.number();
        return format!(
            "Nothing was changed: no {number} waits for you here any more ({mark} {en}). /pending lists what does.\n\
             No se cambió nada: {number} ya no te espera ({mark} {es})."
        );
    }
    let item = shortened(item, SHOWN, "…");
    format!(
        "Nothing was changed: no {item} waits for you here. /pending lists what does.\n\
         No se cambió nada: acá no te espera ningún {item}."
    )
}

/// One that waits, whole, with what can be done with it where it is read.
fn card(b: &Blocked, surface: Surface) -> String {
    let (n, what) = (&b.number, line(&b.what, SHOWN));
    let why = shortened(b.why.trim(), WHOLE, "…");
    let ways = if surface.capabilities().buttons {
        "Respondé a este mensaje, o usá los botones.\nReply to this message, or use the buttons."
            .to_string()
    } else {
        format!(
            "/pending answer {n} + texto · text: responder · answer it\n\
             /pending done {n}: está hecho · it is done\n\
             /pending cancel {n}: ya no lo querés · you do not want it any more"
        )
    };
    let begins = if b.for_person { CARD } else { OURS };
    format!("{begins}{n}. {what}\n\n{why}\n\n{ways}")
}

/// One that does not wait any more, whole. It is only read.
fn past(s: &Settled) -> String {
    let (mark, es, en) = ended(s.how);
    let mut out = vec![format!("{PAST}{}. {}", s.number(), line(&s.what, SHOWN))];
    out.extend(s.why.as_ref().map(|why| shortened(why.trim(), WHOLE, "…")));
    out.push(format!("{mark} {es} · {en}"));
    out.extend(
        s.word
            .as_ref()
            .map(|word| shortened(word.trim(), WHOLE, "…")),
    );
    out.join("\n\n")
}

/// What does not wait any more, newest first.
fn history(all: &[Settled], page: usize) -> String {
    let pages = all.len().div_ceil(PAGE).max(1);
    let on = if page > 1 {
        format!(" (page {page})")
    } else {
        String::new()
    };
    let mut lines = vec![format!("{HISTORY}{}{on}", all.len())];
    if all.is_empty() {
        lines.push("Todavía no hay nada resuelto.\nNothing was settled yet.".into());
    }
    for s in all.iter().skip((page - 1) * PAGE).take(PAGE) {
        let (mark, es, en) = ended(s.how);
        let (n, what) = (s.number(), line(&s.what, SHORT));
        lines.push(format!("{mark} {n}. {what}: {es} · {en}"));
    }
    if pages > 1 {
        lines.push(format!(
            "\nPágina · Page {page}/{pages}: /pending history {}",
            if page < pages { page + 1 } else { 1 }
        ));
    }
    lines.push("\n/pending NÚMERO · NUMBER: uno entero · one whole".into());
    lines.join("\n")
}

/// What waits for the person, for an answer read at `reply`.
pub(crate) fn text(core: &Core, config: &Config, chosen: &Chosen, reply: &ReturnAddress) -> String {
    let id = ConversationId::new(&config.conversation.id);
    let name = chosen.name.as_deref().unwrap_or(&config.conversation.name);
    let seen = core.observe().conversations;
    let view = seen.iter().find(|c| c.id == id);
    let cut = |text: &str| shortened(text.trim(), SHOWN, "…").replace('\n', " ");

    let (items, ours): (Vec<Blocked>, Vec<Blocked>) = core
        .blocked_commissions(&id)
        .into_iter()
        .partition(|b| b.for_person);
    let mut waits = Vec::new();
    if view.is_some_and(|c| c.stopped) {
        waits.push("The conversation is stopped: /resume continues it.".to_string());
    }
    if let Some(pause) = view.and_then(|c| c.loop_paused.as_ref()) {
        waits.push(format!(
            "The loop brake holds it until your next message: {}",
            cut(&pause.reason)
        ));
    }

    let held_there = holds::elsewhere(config);

    // A text goes back only where it was written or sent: what was said in
    // the app, or to one person, is not repeated in the Topic.
    let mut unconfirmed = Vec::new();
    for o in core.unsettled_messages(&id, &crate::human(config)) {
        let what = if here(&o.return_address, &o.audience, reply) {
            format!("Your message «{}»", cut(&o.text))
        } else {
            format!("A message you sent from {}", place(&o.surface))
        };
        unconfirmed.push(format!(
            "{what}: it is not known whether it was done, or its answer could not be shown. Nothing repeats it; send it again if you still want it."
        ));
    }
    for d in core.uncertain_deliveries(&id) {
        // What only showed this same list, or one of it, is nothing to look
        // for: it is asked for again, as here.
        if d.kind == DeliveryKind::Notice && d.turn.is_none() && only_shows(core.notice_begins(&d))
        {
            continue;
        }
        let kind = match d.kind {
            DeliveryKind::File => "A file",
            DeliveryKind::Notice => "A notice",
            DeliveryKind::Answer | DeliveryKind::Progress => "An answer",
        };
        let what = if here(&d.destination, &d.audience, reply) {
            format!("{kind} «{}»", cut(&d.text))
        } else {
            format!("{kind} sent to {}", place(&d.destination.surface))
        };
        unconfirmed.push(format!(
            "{what}: it may not have arrived. It is not sent again by itself; ask for it here if you do not see it."
        ));
    }

    let count = items.len() + waits.len() + held_there.theirs.len();
    let mut lines = vec![format!("{LIST}{name}: {count}")];
    lines.extend(waits.into_iter().map(|w| format!("- {w}")));
    lines.extend(held_there.theirs);
    lines.extend(numbered(&items));
    if !items.is_empty() {
        lines.push("Answer here, or take one off with /pending done NUMBER.".into());
    }
    if !ours.is_empty() || !held_there.ours.is_empty() {
        lines.push(format!(
            "\nEntre nosotros · Between us, nothing for you to do: {}",
            ours.len() + held_there.ours.len()
        ));
        lines.extend(numbered(&ours));
        lines.extend(held_there.ours);
    }
    let held = core.held_requests(&id);
    if !held.is_empty() {
        lines.push(format!(
            "\nHeld until something happens: {} (nothing to do; to withdraw one, tell the daimon)",
            held.len()
        ));
        let line = |h: HeldRequest| {
            let (what, waits) = (cut(&h.what), cut(&h.awaited));
            let (id, until) = (h.id, h.until);
            format!("{what}: sent once {waits}, or not at all after {until} (commission {id})")
        };
        lines.extend(listed(held.into_iter().map(line).collect()));
    }
    lines.push(format!("\nNot confirmed: {}", unconfirmed.len()));
    lines.extend(listed(unconfirmed));
    lines.push(
        "\nWhat the daimon only asks in an answer is not listed: answer it by writing here.".into(),
    );
    lines.push(
        "\n/pending NUMBER shows one whole, to answer it or cancel it; /pending history, what was settled.\n\
         /pending NÚMERO muestra uno entero, para responderlo o cancelarlo; /pending history, lo ya resuelto."
            .into(),
    );
    lines.join("\n")
}

/// `/pending done ITEM`: takes it off the person's list, and says so.
fn done(
    core: &mut Core,
    now: Timestamp,
    conv: &ConversationId,
    item: &str,
) -> Result<String, CoreError> {
    let off = core.take_off(now, conv, item)?;
    Ok(off.map_or_else(
        || not_waiting(core, conv, item),
        |b| {
            format!(
                "Taken off your list: {}. {}. The daimon learns it with its next turn.\n\
                 Hecho: ya no te espera. El daimon se entera en su próximo turno.",
                b.number,
                line(&b.what, SHOWN)
            )
        },
    ))
}

/// Whether a text of that address and audience may be repeated at `reply`.
fn here(address: &ReturnAddress, audience: &Audience, reply: &ReturnAddress) -> bool {
    *audience == Audience::Everyone
        && (address.surface, &address.conversation) == (reply.surface, &reply.conversation)
}

fn place(surface: &Surface) -> &str {
    match surface {
        Surface::Telegram => "Telegram",
        Surface::Web => "the app",
        other => other.client(),
    }
}

/// What can be taken off, newest first: each with its number, so that none
/// is out of reach; the reason of the newest [`LINES`] alone.
fn numbered(items: &[Blocked]) -> Vec<String> {
    let cut = |text: &str, most| shortened(text.trim(), most, "…").replace('\n', " ");
    let line = |(i, b): (usize, &Blocked)| {
        if i < LINES {
            let (what, why) = (cut(&b.what, SHOWN), cut(&b.why, SHOWN));
            format!("- {}. {what}: {why}", b.number)
        } else {
            format!("- {}. {}", b.number, cut(&b.what, SHORT))
        }
    };
    items.iter().rev().enumerate().map(line).collect()
}

/// The newest [`LINES`] of them, and how many are older.
fn listed(mut items: Vec<String>) -> Vec<String> {
    let older = items.len().saturating_sub(LINES);
    let mut out: Vec<String> = items.drain(older..).map(|i| format!("- {i}")).collect();
    if older > 0 {
        out.push(format!("- and {older} older"));
    }
    out
}

#[cfg(test)]
#[path = "../tests/unit/pending.rs"]
mod tests;
