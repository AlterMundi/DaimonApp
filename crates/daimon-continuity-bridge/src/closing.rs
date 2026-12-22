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
//! - Requests of sessions and modules as a count; their list goes apart.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde_json::Value;

use super::inventory::{Entry, Label, inventory};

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

fn line(e: &Entry) -> String {
    let none = match e.carried {
        Some("voice") => "(un audio)",
        Some("photo") => "(una foto)",
        Some("document") => "(un archivo)",
        _ => "(sin texto)",
    };
    let first = e
        .text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or(none);
    let mut out: String = first.chars().take(100).collect();
    if first.chars().count() > 100 {
        out.push('…');
    }
    out
}

/// The closing message of a bundle exported after the closing act. `list`
/// says where the sessions' and modules' list is kept.
#[must_use]
pub fn closing_message(m1: &Value, list: &str) -> Closing {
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
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for e in inv.entries.values() {
        *counts.entry(e.state).or_insert(0) += 1;
    }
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
    let mut text = String::from(
        "Este tema ya funciona en el núcleo nuevo. Antes de mudarlo cerré en el motor viejo lo que había quedado pendiente, sin procesarlo. No rehago nada por mi cuenta: decime qué querés retomar.",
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
        for e in &people {
            let _ = write!(
                text,
                "\n- {}, {}: {} — {}.",
                when(e),
                who(&e.label),
                line(e),
                said(e.state)
            );
        }
    }
    if !internal.is_empty() {
        let closed = internal.iter().filter(|e| e.state == "closed").count();
        let _ = write!(
            text,
            "\n\nPedidos de sesiones y módulos que no terminaron con una respuesta: {}{}. La lista está aparte, en {list}.",
            internal.len(),
            if closed > 0 {
                format!(" ({closed} cerrados por la mudanza, sin procesar)")
            } else {
                String::new()
            }
        );
    }
    let n = |k: &str| counts.get(k).copied().unwrap_or(0);
    let _ = write!(
        text,
        "\n\nEn total, de {} registros: {} cerrados con respuesta registrada en el motor viejo, {} que no sé si se hicieron, {} que se cortaron y {} cerrados por la mudanza sin procesar.",
        inv.entries.len(),
        n("settled"),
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
            said(e.state),
            line(e)
        );
    }
    Closing {
        text,
        internal: list_text,
    }
}
