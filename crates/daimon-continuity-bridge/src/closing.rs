//! The one message a moved conversation gets when the move ends
//! (`SabioFable`'s ruling on #1883, B): what did not end well in the old
//! engine, from the same classification as the import ([`inventory`]). In
//! Spanish, plain, without promising more than the record says: answered
//! ones are "cerrados", never "entregados"; nothing is redone on its own.
//!
//! - First, a person's Telegram message the closing act closed unanswered,
//!   with its words, as old and not run.
//! - Then each request of a person (or of an unknown author) that did not
//!   end with an answer: its date in Córdoba time, who by its label, one
//!   line of what it was, and "no sé si se hizo" or "se cortó".
//!   Consecutive ones of the same day, author and state with no text of
//!   their own (a voice note, a photo, a file) share one line with a count.
//! - Requests of sessions and modules as a count; their list goes apart
//!   and is offered, never named by a path (the person is on another host).
//!   Every one is counted. One that carries a message told first (the
//!   late packet the old engine packed it into) is said to carry it, only
//!   by the recorded link between the packet and its originals (never by
//!   matching words): with no recorded link, nothing carries anything.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde_json::Value;

use super::inventory::{Entry, Label, inventory};
use super::{parsed, table_rows, text};

/// The recorded links of late packets: (packet instruction, original
/// instruction), where the packet's row lists the original among its
/// originals, of the same session, and the original's `late_context`
/// names that packet and its instruction, delivered as late context.
/// Anything less is no link.
pub(crate) fn late_links(m1: &Value) -> Vec<(String, String)> {
    let docs: BTreeMap<String, (Value, Value)> = table_rows(m1, "interaction_instructions")
        .into_iter()
        .map(|i| {
            (
                text(i.get("id")),
                (
                    parsed(i.get("doc")),
                    i.get("session_id").cloned().unwrap_or(Value::Null),
                ),
            )
        })
        .collect();
    let mut out = Vec::new();
    for p in table_rows(m1, "late_original_packets") {
        let (packet, carrier) = (text(p.get("id")), text(p.get("instruction")));
        let session = p.get("session_id").cloned().unwrap_or(Value::Null);
        let originals = parsed(p.get("originals"));
        for o in originals
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            let Some((doc, own)) = docs.get(o) else {
                continue;
            };
            let late = &doc["late_context"];
            if *own == session
                && docs.get(&carrier).is_some_and(|(_, s)| *s == session)
                && late["state"] == "delivered_as_late_context"
                && late["packet"].as_str() == Some(packet.as_str())
                && late["instruction"].as_str() == Some(carrier.as_str())
            {
                out.push((carrier.clone(), o.to_string()));
            }
        }
    }
    out
}

fn instruction_key(e: &Entry) -> Option<&str> {
    (e.row.table == "interaction_instructions")
        .then(|| e.row.key.as_str())
        .flatten()
}

/// The closing message and the list that goes apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closing {
    /// The message, in Spanish.
    pub text: String,
    /// Sessions' and modules' requests that did not end with an answer, one
    /// per line (date | who | state | what).
    pub internal: String,
}

/// Córdoba is UTC-3 all year.
const CORDOBA: i64 = -3 * 3600;

/// A Unix time in milliseconds as `DD/MM/YYYY HH:MM` in Córdoba (H.
/// Hinnant's civil date from days); None for 0, "not recorded".
fn cordoba(ms: u64) -> Option<String> {
    if ms == 0 {
        return None;
    }
    let secs = i64::try_from(ms / 1000).ok()? + CORDOBA;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    Some(format!(
        "{d:02}/{m:02}/{y:04} {:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60
    ))
}

fn when(e: &Entry) -> String {
    cordoba(e.written).unwrap_or_else(|| "fecha no registrada".into())
}

fn who(label: &Label) -> String {
    match label {
        Label::Paired { .. } => "vos".into(),
        Label::Person { human } => format!("otra persona ({human})"),
        Label::Unknown => "autor desconocido".into(),
        other => other.seed_name(),
    }
}

/// The state said plainly.
fn said(state: &str) -> &'static str {
    match state {
        "uncertain" => "no sé si se hizo",
        "closed" => "se cortó: cerrado por la mudanza, sin procesar",
        _ => "se cortó",
    }
}

/// What a request with no text of its own was, singular and plural.
fn wordless(e: &Entry) -> (&'static str, &'static str) {
    match e.carried {
        Some("voice") => ("un audio", "audios"),
        Some("photo") => ("una foto", "fotos"),
        Some("document") => ("un archivo", "archivos"),
        _ => ("sin texto", "mensajes sin texto"),
    }
}

/// The first line of its own text, if it has any.
fn own_line(e: &Entry) -> Option<&str> {
    e.text.lines().map(str::trim).find(|l| !l.is_empty())
}

fn line(e: &Entry) -> String {
    let none = format!("({})", wordless(e).0);
    let first = own_line(e).unwrap_or(&none);
    let mut out: String = first.chars().take(100).collect();
    if first.chars().count() > 100 {
        out.push('…');
    }
    out
}

/// The day of a request (`DD/MM/YYYY`), for grouping.
fn day(e: &Entry) -> Option<String> {
    cordoba(e.written).map(|w| w[..10].to_string())
}

/// The people's lines: one per request, except consecutive ones of the
/// same day, author and state with no text of their own and of the same
/// kind, which share one line with a count.
fn people_lines(people: &[&&Entry]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < people.len() {
        let e = people[i];
        let mut j = i + 1;
        if own_line(e).is_none() && day(e).is_some() {
            while j < people.len() {
                let f = people[j];
                let same = own_line(f).is_none()
                    && day(f) == day(e)
                    && f.label == e.label
                    && f.state == e.state
                    && wordless(f) == wordless(e);
                if !same {
                    break;
                }
                j += 1;
            }
        }
        if j - i > 1 {
            let last = when(people[j - 1]);
            out.push(format!(
                "- {} a {}, {}: {} {} — {}.",
                when(e),
                &last[11..],
                who(&e.label),
                j - i,
                wordless(e).1,
                said(e.state)
            ));
        } else {
            out.push(format!(
                "- {}, {}: {} — {}.",
                when(e),
                who(&e.label),
                line(e),
                said(e.state)
            ));
        }
        i = j;
    }
    out
}

/// What a Topic that moves by itself says once of what it left: to the person
/// their own words that nobody answered, and to its daimon the whole of them
/// and the answers it asked for and never read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Left {
    /// For the person, a line each. Empty when nothing of theirs was left.
    pub person: String,
    /// For the daimon: each one whole, under the number the person sees.
    pub daimon: String,
    /// The voices whose words nobody ever had, by file name: kept beside
    /// that list, which names them.
    pub sounds: BTreeMap<String, Vec<u8>>,
}

/// How much of each one the person sees.
const BEGINNING: usize = 90;

/// What was left in the old engine, of a bundle exported after the closing act
/// of a Topic that moves by itself (`SabioFable`'s ruling of 2026-12-24).
/// `spanish`: the language of the person.
#[must_use]
pub fn left_behind(m1: &Value, spanish: bool) -> Left {
    let inv = inventory(m1);
    let dispatched: Vec<i64> = inv
        .entries
        .values()
        .filter(|e| e.origin == "instruction")
        .filter_map(|e| e.update)
        .collect();
    let record = |e: &Entry| {
        e.fate != Some("travels") && matches!(e.label, Label::Record { .. } | Label::Producer(_))
    };
    // The return of a session may be here twice, as the instruction and as its
    // delivery: it is read once, from the one that says who sent it.
    let carried: Vec<String> = table_rows(m1, "general_deliveries")
        .iter()
        .filter(|g| text(g.get("kind")) == "session_return")
        .filter(|g| {
            let of = inv
                .entries
                .get(&format!("o-instr-{}", text(g.get("source"))));
            of.is_some_and(|i| matches!(i.state, "closed" | "settled"))
        })
        .map(|g| text(g.get("id")))
        .collect();
    let twice = |e: &Entry| {
        e.origin == "general delivery"
            && e.row
                .key
                .as_str()
                .is_some_and(|k| carried.iter().any(|c| c == k))
    };
    let mut left: Vec<&Entry> = inv
        .entries
        .values()
        .filter(|e| e.state == "closed" || e.fate == Some("cut") || e.never_heard())
        .filter(|e| e.fate != Some("elsewhere") && !twice(e))
        .filter(|e| {
            e.origin != "telegram update" || !e.update.is_some_and(|u| dispatched.contains(&u))
        })
        .collect();
    left.sort_by_key(|e| e.written);
    let mut person = String::new();
    let mut daimon = String::new();
    let mut sounds = BTreeMap::new();
    let mut apart = String::new();
    for (n, e) in (1..).zip(left.iter().filter(|e| !record(e))) {
        let _ = write!(
            person,
            "\n{n}. {}: {}{}{}",
            when_in(e, spanish),
            beginning(e, spanish),
            match (&e.label, spanish) {
                (Label::Paired { .. }, _) => "",
                (Label::Person { .. }, true) => " (lo escribió otra persona)",
                (Label::Person { .. }, false) => " (somebody else wrote it)",
                (Label::Record { .. }, true) => " (lo traía el Gateway, y no llegó)",
                (Label::Record { .. }, false) =>
                    " (the Gateway had it for here, and it never arrived)",
                (_, true) => " (no quedó registrado quién lo escribió)",
                (_, false) => " (who wrote it was not recorded)",
            },
            match (e.fate, e.never_heard(), e.missing.is_some(), spanish) {
                (Some("cut"), .., true) => " — empezó, y no sé si se hizo",
                (Some("cut"), .., false) => " — it started, and I do not know whether it was done",
                (_, true, true, true) =>
                    " — se perdió antes de la mudanza: no quedó ni el sonido ni el texto",
                (_, true, true, false) =>
                    " — lost before the move: neither its sound nor its words are left",
                (_, true, false, true) => " — nunca se pasó a texto; el sonido está guardado",
                (_, true, false, false) => " — it was never written down; its sound is kept",
                _ => "",
            }
        );
        let _ = write!(
            daimon,
            "\n\n## {n}. {} | {} | {}\n{}",
            when(e),
            match e.label {
                Label::Paired { .. } => "the person".into(),
                _ => who(&e.label),
            },
            if e.fate == Some("cut") {
                "it started; whether it was done is not known"
            } else {
                "never run"
            },
            e.text.trim()
        );
        if let Some(name) = sound_of(e).filter(|_| e.missing.is_none() && e.never_heard()) {
            let data = m1["files"][format!("voice/{name}")]["data"].as_str();
            let bytes = data.and_then(|d| {
                base64::Engine::decode(&base64::engine::general_purpose::STANDARD, d).ok()
            });
            if let Some(bytes) = bytes {
                let _ = write!(daimon, "Its sound: the file {name}");
                sounds.insert(name, bytes);
            }
        }
    }
    // A voice whose sound was already gone but whose words are here is named
    // apart.
    for e in inv.entries.values().filter(|e| {
        e.missing.is_some()
            && !left.iter().any(|l| std::ptr::eq::<Entry>(*l, *e))
            && !e.never_heard()
    }) {
        let _ = write!(
            apart,
            "\n{}: {}",
            when_in(e, spanish),
            beginning(e, spanish)
        );
    }
    if !person.is_empty() {
        person = format!(
            "{}\n{person}\n\n{}",
            if spanish {
                "Esto quedó sin respuesta en este Topic antes de que cambiara de motor. Es viejo, no ejecutado:"
            } else {
                "This got no answer in this Topic before it changed engines. It is old, not run:"
            },
            if spanish {
                "No retomo nada por mi cuenta: decime cuál querés que retome. Si querés el texto completo de alguno, pedímelo por su número."
            } else {
                "I take nothing up by myself: tell me which one you want. For the whole text of one, ask me by its number."
            }
        );
    }
    if !apart.is_empty() {
        if !person.is_empty() {
            person.push_str("\n\n");
        }
        person.push_str(if spanish {
            "Aparte, de esto no quedó copia del sonido desde antes de la mudanza; el texto sí está:"
        } else {
            "Apart from that, of this no copy of the sound is left since before the move; its words are here:"
        });
        person.push_str(&apart);
    }
    let answers: Vec<&&Entry> = left
        .iter()
        .filter(
            |e| matches!(&e.label, Label::Record { name } if name.starts_with("session_result") || name == "session_return" || name == "local-session-result"),
        )
        .collect();
    if !answers.is_empty() {
        daimon.push_str("\n\n# Answers to what this conversation asked, never read here. They are old: nothing in them is new work");
        for e in answers {
            let _ = write!(
                daimon,
                "\n\n## {} | {}\n{}",
                when(e),
                match who(&e.label).split_once(" from ") {
                    Some((_, conversation)) => format!("sent by the conversation {conversation}"),
                    None => who(&e.label),
                },
                e.text.trim()
            );
        }
    }
    Left {
        person,
        daimon: daimon.trim_start().to_owned(),
        sounds,
    }
}

/// The capture a voice of the app is kept under.
fn sound_of(e: &Entry) -> Option<String> {
    e.row.key.as_str().map(str::to_owned)
}

fn when_in(e: &Entry, spanish: bool) -> String {
    let none = if spanish { "sin fecha" } else { "no date" };
    cordoba(e.written).unwrap_or_else(|| none.into())
}

/// What somebody wrote, without what the Gateway put before it in a delivery
/// (`tribu_packet` and `quota_packet`: its name, whose it is, and a blank line).
fn written_in(e: &Entry) -> &str {
    let whole = e.text.as_str();
    if e.origin != "general delivery" || !whole.starts_with("[Gateway ") {
        return whole;
    }
    match whole.split_once("\n\n") {
        Some((header, words)) if header.contains("]\nAttribution: ") => words
            .strip_prefix("Original paired human text:\n")
            .unwrap_or(words),
        _ => whole,
    }
}

/// The beginning of its words, or what it was when it has none.
fn beginning(e: &Entry, spanish: bool) -> String {
    let words = if e.never_heard() {
        String::new() // Its mark is for whoever reads the history.
    } else {
        written_in(e)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let sound = e.carried == Some("voice");
    let kind = match (e.carried, spanish) {
        (Some("voice"), _) => "audio",
        (Some("photo"), true) => "foto",
        (Some("photo"), false) => "photo",
        (Some("document"), true) => "archivo",
        (Some("document"), false) => "file",
        (_, true) => "sin texto",
        (_, false) => "no text",
    };
    if words.is_empty() {
        let long = e.seconds.map(|s| format!(", {}:{:02}", s / 60, s % 60));
        return format!("{kind}{}", long.unwrap_or_default());
    }
    let mut out: String = words.chars().take(BEGINNING).collect();
    if words.chars().count() > BEGINNING {
        out.push('…');
    }
    if sound {
        format!("audio, «{out}»")
    } else {
        format!("«{out}»")
    }
}

/// The closing message of a bundle exported after the closing act.
#[must_use]
pub fn closing_message(m1: &Value) -> Closing {
    let inv = inventory(m1);
    // A Telegram update the old engine turned into an instruction is told
    // once, as that instruction.
    let dispatched: Vec<i64> = inv
        .entries
        .values()
        .filter(|e| e.origin == "instruction")
        .filter_map(|e| e.update)
        .collect();
    let mut entries: Vec<&Entry> = inv
        .entries
        .values()
        .filter(|e| {
            e.origin != "telegram update" || !e.update.is_some_and(|u| dispatched.contains(&u))
        })
        .collect();
    entries.sort_by_key(|e| e.written);
    let open = |e: &&&Entry| e.state != "settled";
    let unanswered: Vec<&&Entry> = entries
        .iter()
        .filter(|e| {
            e.state == "closed"
                && e.telegram
                && !matches!(e.label, Label::Record { .. } | Label::Producer(_))
        })
        .collect();
    let people: Vec<&&Entry> = entries
        .iter()
        .filter(open)
        .filter(|e| !matches!(e.label, Label::Record { .. } | Label::Producer(_)))
        .filter(|e| !(e.state == "closed" && e.telegram))
        .collect();
    let internal: Vec<&&Entry> = entries
        .iter()
        .filter(open)
        .filter(|e| matches!(e.label, Label::Record { .. } | Label::Producer(_)))
        .collect();
    // A session's or module's request that carries a message told above:
    // only by the recorded link of a late packet to its originals.
    let links = late_links(m1);
    let told: Vec<&str> = unanswered
        .iter()
        .filter_map(|e| instruction_key(e))
        .collect();
    let carries = |e: &Entry| {
        instruction_key(e).is_some_and(|k| {
            links
                .iter()
                .any(|(c, o)| c == k && told.contains(&o.as_str()))
        })
    };
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for e in inv.entries.values() {
        *counts.entry(e.state).or_insert(0) += 1;
    }
    let mut text = String::from(
        "Este tema ya funciona en el motor nuevo. Antes de mudarlo cerré en el motor viejo lo que había quedado pendiente, sin procesarlo. No rehago nada por mi cuenta: decime qué querés retomar.",
    );
    for e in &unanswered {
        let _ = write!(
            text,
            "\n\nMensaje que quedó sin responder ({}, {}). Es anterior a la mudanza y no lo ejecuté:\n«{}»",
            when(e),
            who(&e.label),
            e.text.trim()
        );
    }
    if !people.is_empty() {
        text.push_str("\n\nPedidos de personas que no terminaron con una respuesta:");
        for l in people_lines(&people) {
            text.push('\n');
            text.push_str(&l);
        }
    }
    if !internal.is_empty() {
        let closed = internal.iter().filter(|e| e.state == "closed").count();
        let carrying = internal.iter().filter(|e| carries(e)).count();
        let mut notes = Vec::new();
        if closed > 0 {
            notes.push(format!("{closed} cerrados por la mudanza, sin procesar"));
        }
        match carrying {
            0 => {}
            1 => notes.push("uno de ellos lleva el mensaje de arriba".into()),
            n => notes.push(format!("{n} de ellos llevan mensajes de arriba")),
        }
        let _ = write!(
            text,
            "\n\nPedidos de sesiones y módulos que no terminaron con una respuesta: {}{}. Si querés, te paso la lista.",
            internal.len(),
            if notes.is_empty() {
                String::new()
            } else {
                format!(" ({})", notes.join("; "))
            }
        );
    }
    let n = |k: &str| counts.get(k).copied().unwrap_or(0);
    // Closed with its answer recorded, or only closed: an update the old
    // engine `handled` (dispatched) or an input or return it `routed` has
    // no answer of its own recorded here (`SabioAstra`'s r3).
    let routed = inv
        .entries
        .values()
        .filter(|e| e.state == "settled" && matches!(e.old_state.as_str(), "handled" | "routed"))
        .count();
    let answered = n("settled") - routed;
    let _ = write!(
        text,
        "\n\nEn total, de {} registros: {} cerrados con respuesta registrada en el motor viejo, {}{} que no sé si se hicieron, {} que se cortaron y {} cerrados por la mudanza sin procesar.",
        inv.entries.len(),
        answered,
        if routed > 0 {
            format!("{routed} cerrados, ")
        } else {
            String::new()
        },
        n("uncertain"),
        n("interrupted") + n("refused"),
        n("closed")
    );
    let mut list_text = String::new();
    for e in &internal {
        let _ = writeln!(
            list_text,
            "{} | {} | {} | {}",
            when(e),
            who(&e.label),
            if carries(e) {
                format!("lleva el mensaje de arriba; {}", said(e.state))
            } else {
                said(e.state).to_string()
            },
            line(e)
        );
    }
    Closing {
        text,
        internal: list_text,
    }
}
