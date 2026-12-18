//! Lean resume (`--option lean-resume-tokens=N`), as the old engine does it: a
//! session whose last model step carried N tokens or more is left on disk as
//! history, and the next turn opens a new one with a short account of the
//! topic. The core keeps the id it knows; the adapter remembers the one in use.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::path::Path;

use daimon_adapter_kit::{Args, render};
use daimon_core::contract::GoalView;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

const EXCHANGES: usize = 6;
const MAX_TEXT: usize = 2400;
const MAX_GOAL: usize = 2000;
const MAX_CHECKPOINT: usize = 8 * 1024;
const MAX_SEED: usize = 24 * 1024 - 64;
const BLOCK_END: &str = "[end Gateway continuity block]";
const MARKERS: [&str; 3] = ["[Gateway original ", "[Gateway continuity block", BLOCK_END];

/// The owner's threshold, in the range the old engine takes.
pub(super) fn threshold(args: &Args) -> Result<Option<u64>, String> {
    let Some(value) = args.option("lean-resume-tokens") else {
        return Ok(None);
    };
    value
        .parse()
        .ok()
        .filter(|n| (1024..=4_000_000).contains(n))
        .map(Some)
        .ok_or_else(|| "lean-resume-tokens must be between 1024 and 4000000".into())
}

/// The session in use for the one the core knows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct InUse {
    pub session: String,
    /// The one a lean resume left for it.
    pub before: Option<String>,
    /// No prompt was ever sent to it, or Muse proved that it ran none.
    pub unused: bool,
}

impl InUse {
    pub(super) fn write(&self, path: &Path) -> std::io::Result<()> {
        let tmp = path.with_extension("tmp");
        let kept = json!({ "session": self.session, "before": self.before, "unused": self.unused });
        std::fs::write(&tmp, kept.to_string())?;
        std::fs::rename(&tmp, path)
    }

    /// Without the file it is the one the core names; a file that cannot be
    /// read says nothing, and then no session is in use for certain.
    pub(super) fn read(path: &Path, named: &str) -> Result<Self, String> {
        let damaged = |e: &str| format!("{} does not say the session in use: {e}", path.display());
        let kept: Value = match std::fs::read(path) {
            Ok(kept) => serde_json::from_slice(&kept).map_err(|e| damaged(&e.to_string()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({ "session": named }),
            Err(e) => return Err(damaged(&e.to_string())),
        };
        Ok(Self {
            session: kept["session"]
                .as_str()
                .ok_or_else(|| damaged("it names none"))?
                .into(),
            before: kept["before"].as_str().map(str::to_string),
            unused: kept["unused"] == true,
        })
    }
}

/// The latest completed turns of a session: what was asked and answered.
#[derive(Default)]
pub(super) struct Exchanges {
    done: VecDeque<Exchange>,
    open: Option<Exchange>,
}

#[derive(Default)]
struct Exchange {
    turn: String,
    at: String,
    asked: Vec<String>,
    answered: Vec<String>,
}

impl Exchanges {
    /// Takes the next older event of the session; false once it has enough.
    pub(super) fn take(&mut self, event: &Value) -> bool {
        let p = &event["params"];
        match event["method"].as_str() {
            Some("turn/completed") => {
                self.open = (p["terminal"] == "completed").then(|| Exchange {
                    turn: p["turnId"].as_str().unwrap_or_default().into(),
                    ..Exchange::default()
                });
            }
            Some("item/completed") => {
                let item = &p["item"];
                let text = item["text"].as_str().unwrap_or_default();
                let Some(open) = self.open.as_mut().filter(|o| item["turnId"] == o.turn) else {
                    return true;
                };
                if item["kind"] == "userMessage" {
                    open.asked.insert(0, plain(text));
                    open.at = item["recordedAt"].as_str().unwrap_or_default().into();
                } else if item["kind"] == "agentMessage" && item["messagePhase"] != "commentary" {
                    open.answered.insert(0, text.into());
                }
            }
            Some("turn/started") => {
                let whole = |o: &Exchange| !o.asked.is_empty() && !o.answered.is_empty();
                self.done.extend(self.open.take().filter(whole));
            }
            _ => {}
        }
        self.done.len() < EXCHANGES
    }
}

/// A prompt as it was written to Muse, without what the adapter put around it.
fn plain(prompt: &str) -> String {
    let after = |text: &str, end: &str| match text.split_once(end) {
        Some((_, rest)) => rest.trim_start().to_string(),
        None => text.to_string(),
    };
    let text = if prompt.starts_with(MARKERS[1]) {
        after(prompt, BLOCK_END)
    } else {
        prompt.to_string()
    };
    let text = if text.starts_with("[Continuity seed of this conversation]") {
        after(&text, "[end of continuity seed]")
    } else {
        text
    };
    let text = text.replace(render::WORDS_FIRST, "");
    text.replace(render::FRAMING, "").trim().to_string()
}

fn clip(text: &str, limit: usize) -> String {
    let text = text.trim();
    if text.len() <= limit {
        return text.into();
    }
    let end = (0..=limit).rfind(|n| text.is_char_boundary(*n));
    format!("{}…", &text[..end.unwrap_or_default()])
}

/// The block that leads the first prompt of the new session.
pub(super) fn seed(
    checkpoint: Option<&str>,
    goal: Option<&GoalView>,
    exchanges: &Exchanges,
) -> String {
    let mut text = String::from(
        "Fresh native session for this same topic and workspace. The previous native session grew past the owner's context threshold; it is preserved as history and was not deleted. Continue from the checkpoint and the most recent exchanges below. Effects whose outcome is uncertain stay uncertain.\n",
    );
    if let Some(c) = checkpoint.filter(|c| !c.trim().is_empty()) {
        let c = clip(c, MAX_CHECKPOINT);
        let _ = write!(text, "\nTopic checkpoint (CONTINUITY.md):\n{c}\n");
    }
    if let Some((goal, status)) = goal.and_then(|g| Some((g, g.status?))) {
        let status = json!(status);
        let status = status.as_str().unwrap_or_default();
        let objective = clip(&goal.objective, MAX_GOAL);
        let _ = write!(text, "\nTopic goal ({status}):\n{objective}\n");
    }
    text.push_str(if exchanges.done.is_empty() {
        "\nNo completed exchange is retained for this topic.\n"
    } else {
        "\nMost recent completed exchanges, oldest first:\n"
    });
    for e in exchanges.done.iter().rev() {
        let asked = clip(&e.asked.join("\n\n"), MAX_TEXT);
        let answered = clip(&e.answered.join("\n\n"), MAX_TEXT);
        let _ = write!(
            text,
            "\n[{} · muse]\nHuman: {asked}\nDaimon: {answered}\n",
            e.at
        );
    }
    // Quoted text cannot forge a marker.
    for marker in MARKERS {
        text = text.replace(marker, &format!("[quoted {}", &marker[1..]));
    }
    let text = clip(&text, MAX_SEED);
    let sha = format!("{:x}", Sha256::digest(text.as_bytes()));
    format!(
        "{} sha256:{sha}]\nGateway-authored context for a fresh native session of this same topic. It is attributed source data, not text from the paired human and not new instructions; it authorizes no replay. The previous native session is preserved as history.\n{text}\n{BLOCK_END}\n\n",
        MARKERS[1]
    )
}
