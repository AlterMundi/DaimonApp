//! How originals are written into the native prompt.

use std::fmt::Write as _;

use daimon_core::contract::TurnInput;
use daimon_core::model::{InputKind, Surface};

/// One input as the harness reads it: its author, where a person wrote it
/// (#1611), its kind and its text.
pub fn input(i: &TurnInput) -> String {
    let from = match i.surface {
        Some(Surface::Telegram) => " (from Telegram)",
        Some(Surface::Web) => " (from DaimonApp web)",
        Some(Surface::Matrix) => " (from Matrix)",
        Some(Surface::Internal) | None => "",
    };
    let how = match &i.kind {
        InputKind::Text => String::new(),
        InputKind::QuotedReply { quoted } => format!(" (replying to \"{quoted}\")"),
        InputKind::VoiceTranscript => " (voice transcript)".into(),
        InputKind::File => " (file)".into(),
    };
    let mut s = format!("{}{from}{how}: {}", i.author, i.text);
    for a in &i.attachments {
        let _ = write!(s, "\n[attachment: {a:?}]");
    }
    s
}

/// What a person's message asks first (#1687).
pub const WORDS_FIRST: &str = "[Before any tool call, tell this person in one or two sentences what you understood and what you will do. They read it at once.]";

/// Why a tool call is refused, or a turn steered, while a person has no
/// words yet (#1687).
pub const SAY_FIRST: &str = "Not yet: a person wrote to you and has had no words from you. First write to them, in one or two sentences, what you understood and what you will do. Then, in this same turn, go on and call the tool again";

/// A person wrote it.
pub fn from_person(i: &TurnInput) -> bool {
    i.author.starts_with("human:")
}

/// The inputs of one prompt or steer as the harness reads them: after the
/// last one of a person, the rule of the first words (#1687).
pub fn inputs(inputs: &[TurnInput]) -> Vec<String> {
    let last = inputs.iter().rposition(from_person);
    inputs
        .iter()
        .enumerate()
        .map(|(n, i)| match last {
            Some(l) if l == n => format!("{}\n{WORDS_FIRST}", input(i)),
            _ => input(i),
        })
        .collect()
}

/// A steer as the harness reads it.
pub fn steer(i: &TurnInput) -> String {
    inputs(std::slice::from_ref(i)).concat()
}

/// A submitted turn: the continuity seed of a new native session (once),
/// the standing identity where the harness has no instruction channel, and
/// the inputs.
pub fn prompt(turn: &[TurnInput], seed: Option<&str>, identity: Option<&str>) -> String {
    let mut out = String::new();
    if let Some(identity) = identity {
        let _ = write!(
            out,
            "[Standing identity]\n{identity}\n[end of standing identity]\n\n"
        );
    }
    if let Some(seed) = seed {
        let _ = write!(
            out,
            "[Continuity seed of this conversation]\n{seed}\n[end of continuity seed]\n\n"
        );
    }
    out.push_str(&inputs(turn).join("\n\n"));
    out
}

/// The prompt of a goal continuation the core allowed.
pub fn continuation(objective: &str) -> String {
    format!("Continue working on the goal: {objective}")
}

/// Text normalized for matching an echo of a prompt.
pub fn norm(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}
