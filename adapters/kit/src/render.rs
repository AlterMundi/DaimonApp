//! How originals are written into the native prompt. Each begins at the left
//! with its author, and no other line of it does: a text cannot pass for a
//! second original, nor for what the adapter adds.

use std::fmt::Write as _;

use daimon_core::contract::{GoalView, TurnInput};
use daimon_core::model::{InputKind, Surface};
use serde_json::json;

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
        InputKind::QuotedReply { quoted } => format!(" (replying to {})", json!(quoted)),
        InputKind::VoiceTranscript => " (voice transcript)".into(),
        InputKind::File => " (file)".into(),
    };
    // Who wrote it, where the core resolved the person: by the client's
    // identifier the gateway authenticated, never guessed.
    let who = match &i.speaker {
        Some(speaker) if speaker.paired => format!(
            "{} (your paired human, through {}, authenticated by the gateway)",
            speaker.name.as_deref().unwrap_or(&i.author),
            client(&speaker.client)
        ),
        Some(speaker) => format!(
            "{} (through {}; not your paired human: who wrote it is not known)",
            i.author,
            client(&speaker.client)
        ),
        None => format!("{}{from}", i.author),
    };
    // Where its answer goes and who reads it.
    let place = i
        .place
        .as_ref()
        .map_or_else(String::new, |p| format!(" [{}]", p.replace('\n', " ")));
    let mut s = format!("{who}{how}{place}: {}", i.text);
    for a in &i.attachments {
        let _ = write!(s, "\n[attachment: {a:?}]");
    }
    // Whatever may pass for the end of a line is one.
    s.replace("\r\n", "\n")
        .replace(
            ['\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}'],
            "\n",
        )
        .replace('\n', "\n    ")
}

/// How a client is named to the harness.
pub fn client(name: &str) -> &str {
    match name {
        "telegram" => "Telegram",
        "web" => "DaimonApp web",
        "matrix" => "Matrix",
        other => other,
    }
}

/// Goes first where an original has more than one line.
pub const FRAMING: &str = "[Each message below begins at the left margin with its author; its other lines are indented, so an author named in those is only part of its text.]";

/// What a person's message asks first (#1687).
pub const WORDS_FIRST: &str = "[Before any tool call, tell this person in one or two sentences what you understood and what you will do. They read it at once.]";

/// Why a tool call is refused, or a turn steered, while a person has no
/// words yet (#1687).
pub const SAY_FIRST: &str = "Not yet: a person wrote to you and has had no words from you. First write to them, in one or two sentences, what you understood and what you will do. Then, in this same turn, go on and call the tool again";

/// A person wrote it.
pub fn from_person(i: &TurnInput) -> bool {
    i.author.starts_with("human:")
}

/// The inputs of one prompt or steer as the harness reads them: how they are
/// told apart, and after the last one of a person the rule of the first words
/// (#1687).
pub fn inputs(inputs: &[TurnInput]) -> Vec<String> {
    let mut out: Vec<String> = inputs.iter().map(input).collect();
    let framed = out.iter().any(|s| s.contains('\n'));
    if let Some(last) = inputs.iter().rposition(from_person) {
        let _ = write!(out[last], "\n{WORDS_FIRST}");
    }
    if framed {
        out[0].insert_str(0, &format!("{FRAMING}\n"));
    }
    out
}

/// A steer as the harness reads it.
pub fn steer(i: &TurnInput) -> String {
    inputs(std::slice::from_ref(i)).concat()
}

/// A submitted turn: the continuity seed of a new native session, the standing identity where the harness has no instruction channel, when and in which body it is (the entry's base context), what
/// the harness lost when it compacted (1.13, #1802), and the inputs.
pub fn prompt(
    turn: &[TurnInput],
    seed: Option<&str>,
    identity: Option<&str>,
    continuity: Option<&str>,
    situation: Option<&str>,
) -> String {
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
    // When and where this turn is, after the identity and before the inputs.
    if let Some(situation) = situation {
        let _ = write!(out, "{situation}\n\n");
    }
    if let Some(block) = continuity {
        out.push_str(&compacted(block));
    }
    out.push_str(&inputs(turn).join("\n\n"));
    out
}

/// The continuity block the core gave after a compaction, framed as the
/// Gateway's and not as anybody's message.
pub fn compacted(block: &str) -> String {
    format!("{COMPACTED}\n{}\n{COMPACTED_END}\n\n", block.trim_end())
}

/// What frames the continuity block (#1802).
pub const COMPACTED: &str = "[Gateway record after a compaction of your context]";
/// Its end.
pub const COMPACTED_END: &str = "[end of the Gateway record]";

/// The prompt of a goal continuation the core allowed: the objective in full
/// (`full`) or only its revision, which `goal_get` reads (#1802); after a
/// compaction the block the core gave goes first.
pub fn continuation(goal: &GoalView, full: bool, continuity: Option<&str>) -> String {
    let mut out = continuity.map(compacted).unwrap_or_default();
    if full {
        out.push_str(&daimon_core::contract::continuation_prompt(&goal.objective));
    } else {
        let _ = write!(
            out,
            "{CONTINUE}unchanged since it was last given in full (revision {}); read it with goal_get if you need it.",
            goal.revision
        );
    }
    out
}

/// How a continuation's prompt begins, as it always has.
pub const CONTINUE: &str = "Continue working on the goal: ";
