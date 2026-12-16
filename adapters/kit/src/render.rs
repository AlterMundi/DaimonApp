//! How originals are written into the native prompt.

use std::fmt::Write as _;

use daimon_core::contract::TurnInput;
use daimon_core::model::InputKind;

/// One input as the harness reads it: its author, its kind and its text.
pub fn input(i: &TurnInput) -> String {
    let how = match &i.kind {
        InputKind::Text => String::new(),
        InputKind::QuotedReply { quoted } => format!(" (replying to \"{quoted}\")"),
        InputKind::VoiceTranscript => " (voice transcript)".into(),
        InputKind::File => " (file)".into(),
    };
    let mut s = format!("{}{how}: {}", i.author, i.text);
    for a in &i.attachments {
        let _ = write!(s, "\n[attachment: {a:?}]");
    }
    s
}

/// A submitted turn: the continuity seed of a new native session (once),
/// the standing identity where the harness has no instruction channel, and
/// the inputs.
pub fn prompt(inputs: &[TurnInput], seed: Option<&str>, identity: Option<&str>) -> String {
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
    out.push_str(&inputs.iter().map(input).collect::<Vec<_>>().join("\n\n"));
    out
}

/// The prompt of a goal continuation the core allowed.
pub fn continuation(objective: &str) -> String {
    format!("Continue working on the goal: {objective}")
}

/// What the receiver of an answer the harness stopped early reads after it.
pub fn incomplete(reason: &str) -> String {
    format!(
        "[Incomplete answer: the harness stopped it before its end ({reason}). All it produced is above. To get the rest, ask this conversation to continue.]"
    )
}

/// Text normalized for matching an echo of a prompt.
pub fn norm(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}
