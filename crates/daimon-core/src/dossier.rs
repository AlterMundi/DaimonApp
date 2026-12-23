//! What is known of a project where its rulings are made (#1784).
//!
//! One dossier per project and conversation asked about it, in three layers
//! that never mix: what the people said, word for word; the rulings as they
//! were returned, written by the core with the result itself; and the notes
//! of whoever rules, which they keep up themselves. It is given at the
//! opening of the project's conversation and after each compaction, and the
//! entry writes it to files that people and the other conversations read.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ids::{ConversationId, OriginalId, Timestamp, TurnId};
use crate::margin::one_line_end;
use crate::model::CommissionState;

/// The largest notes, in bytes.
pub const NOTES_MAX: usize = 12 * 1024;
/// The most of one text an entry keeps, in bytes.
pub const TEXT_MAX: usize = 32 * 1024;
/// What the short form gives to the people's words, and to the rulings.
const WORDS_MAX: usize = 6 * 1024;
const RULINGS_MAX: usize = 6 * 1024;
/// Characters of one of each in the short form.
const WORD_CHARS: usize = 1_200;
const LINE_CHARS: usize = 300;

/// The dossier of one project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Dossier {
    /// The project's conversation, whether it was opened yet or not.
    pub id: ConversationId,
    /// The conversation that is asked.
    pub parent: ConversationId,
    /// The project.
    pub project: String,
    /// The notes of whoever rules.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    /// Their revision; 0 before the first.
    #[serde(default)]
    pub revision: u64,
    /// When they were last written, and in which conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noted: Option<(Timestamp, ConversationId)>,
    /// Grows with everything written here.
    pub seq: u64,
    /// How its files stand.
    #[serde(default)]
    pub file: DossierFile,
}

/// How the files of a dossier stand.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct DossierFile {
    /// What of it is in them ([`Dossier::seq`]).
    pub seq: u64,
    /// When they were written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<Timestamp>,
    /// Why the last write failed; it is tried again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Failures in a row.
    pub failures: u32,
    /// When it is tried next.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<Timestamp>,
    /// The human was told of the failure.
    pub told: bool,
}

/// One thing said or ruled about the project. Never changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DossierEntry {
    /// Identifier.
    pub id: String,
    /// Its dossier.
    pub dossier: ConversationId,
    /// Its place in it.
    pub seq: u64,
    /// When.
    pub at: Timestamp,
    /// What.
    pub what: Entry,
}

/// What an entry of a dossier is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Entry {
    /// A person's words about the project.
    Words {
        /// Who.
        by: String,
        /// Word for word.
        text: String,
        /// The message.
        original: OriginalId,
    },
    /// A request and its answer.
    Ruling(Box<Ruling>),
    /// A private message about the project, answered in the main
    /// conversation: what it said is kept nowhere else.
    Private,
}

/// A request about the project and how it was answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Ruling {
    /// Who asked.
    pub asked_by: String,
    /// The request, by the id its asker knows.
    pub request: String,
    /// What was asked.
    pub question: String,
    /// The answer.
    pub answer: String,
    /// Where the request stood then.
    pub state: CommissionState,
    /// The turn that answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<TurnId>,
    /// The guide's revision that turn began with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guide: Option<String>,
    /// The harness compacted meanwhile, and the revision the guide was given
    /// again at; empty: it was not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<String>,
    /// How the guide stood at the return, as the answer said it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stands: Option<String>,
    /// Answered in the main conversation, not in the project's own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub main: bool,
}

impl Ruling {
    /// The first line of the answer that says something.
    #[must_use]
    pub fn verdict(&self) -> String {
        let text = one_line_end(&self.answer);
        let said = text
            .lines()
            .map(|l| l.trim_matches(|c: char| c.is_whitespace() || "#*_>-=`".contains(c)))
            .find(|l| l.chars().any(char::is_alphanumeric) && !l.starts_with('['));
        cut(said.unwrap_or("(no words)"), LINE_CHARS)
    }

    /// The guide the answer stood on.
    fn read(&self) -> String {
        let of = |r: &Option<String>| r.as_deref().map_or("not known".into(), str::to_owned);
        match self.again.as_deref() {
            None => format!("guide read at {}", of(&self.guide)),
            Some("") => format!(
                "guide read at {}; the context was compacted meanwhile and the guide was NOT given again",
                of(&self.guide)
            ),
            Some(r) => format!(
                "guide read at {}, and again at {r} after a compaction",
                of(&self.guide)
            ),
        }
    }

    fn place(&self) -> &'static str {
        if self.main {
            " (in the main conversation)"
        } else {
            ""
        }
    }
}

/// Other dossiers of a project, kept by other conversations of this host.
pub trait Dossiers: Send + Sync + std::fmt::Debug {
    /// Who keeps one, and what each says now, in its short form.
    ///
    /// # Errors
    /// They cannot be read, in words.
    fn others(&self, project: &str) -> Result<Vec<(String, String)>, String>;
}

/// The files of a dossier that are to be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DossierFiles {
    /// The dossier.
    pub id: ConversationId,
    /// Its project.
    pub project: String,
    /// What of it they hold ([`Dossier::seq`]).
    pub seq: u64,
    /// The short form.
    pub current: String,
    /// The whole record of each month that changed (`2026-12`).
    pub months: BTreeMap<String, String>,
}

/// At most this many characters, on one line.
#[must_use]
pub fn cut(text: &str, chars: usize) -> String {
    let text = one_line_end(text.trim()).replace('\n', " ");
    match text.char_indices().nth(chars) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text,
    }
}

/// At most [`TEXT_MAX`] bytes, and what was left out.
#[must_use]
pub fn bounded(text: &str) -> String {
    let text = text.trim();
    if text.len() <= TEXT_MAX {
        return text.to_string();
    }
    let end = (0..=TEXT_MAX)
        .rev()
        .find(|at| text.is_char_boundary(*at))
        .unwrap_or(0);
    format!("{}\n[… {} bytes left out]", &text[..end], text.len() - end)
}

/// Text of others inside the dossier: quoted, so none of its lines passes for
/// one of the dossier's own.
fn quoted(text: &str) -> String {
    let lines = one_line_end(text.trim());
    let lines: Vec<String> = lines.lines().map(|l| format!("> {l}")).collect();
    lines.join("\n")
}

/// `2026-12-20 02:56 UTC`.
fn when(t: Timestamp) -> String {
    let r = t.rfc3339();
    format!("{} {} UTC", &r[..10], &r[11..16])
}

/// The latest pieces that fit, oldest first, and how many were left out.
fn latest(pieces: Vec<String>, max: usize) -> (Vec<String>, usize) {
    let all = pieces.len();
    let mut size = 0;
    let mut kept: Vec<String> = pieces
        .into_iter()
        .rev()
        .enumerate()
        .take_while(|(n, p)| {
            size += p.len();
            *n == 0 || size <= max
        })
        .map(|(_, p)| p)
        .collect();
    kept.reverse();
    let out = all - kept.len();
    (kept, out)
}

impl Dossier {
    /// An empty one.
    #[must_use]
    pub fn new(id: ConversationId, parent: ConversationId, project: &str) -> Self {
        Self {
            id,
            parent,
            project: project.into(),
            notes: String::new(),
            revision: 0,
            noted: None,
            seq: 0,
            file: DossierFile::default(),
        }
    }

    /// The short form: what whoever rules reads first. `entries`: oldest
    /// first.
    #[must_use]
    pub fn current(&self, entries: &[&DossierEntry]) -> String {
        let mut out = format!("# Dossier of project {}\n", self.project);
        let rulings: Vec<(&DossierEntry, &Ruling)> = entries
            .iter()
            .filter_map(|e| match &e.what {
                Entry::Ruling(r) => Some((*e, &**r)),
                _ => None,
            })
            .collect();
        if let Some((e, r)) = rulings.last() {
            let _ = writeln!(
                out,
                "\nThe guide itself is in the project's repository; the last ruling, {}, had the {}.",
                when(e.at),
                r.read()
            );
        }
        let by = self.noted.as_ref().map_or_else(String::new, |(at, by)| {
            let main = if *by == self.parent {
                ", from the main conversation"
            } else {
                ""
            };
            format!(", written {}{main}", when(*at))
        });
        let _ = write!(out, "\n## Notes (revision {}{by})\n", self.revision);
        out.push_str(if self.notes.is_empty() {
            "None yet.\n"
        } else {
            &self.notes
        });
        if !out.ends_with('\n') {
            out.push('\n');
        }
        let words = entries
            .iter()
            .filter_map(|e| match &e.what {
                Entry::Words { by, text, .. } => Some(format!(
                    "- {}, {by}:\n{}",
                    when(e.at),
                    quoted(&crate::engine::continuity::trim(text, WORD_CHARS))
                )),
                _ => None,
            })
            .collect();
        section(
            &mut out,
            "What the people said, word for word",
            words,
            WORDS_MAX,
        );
        let lines = rulings
            .iter()
            .enumerate()
            .map(|(n, (e, r))| {
                let open = if r.state.closes() { "" } else { " OPEN" };
                format!(
                    "- {}. {}{}{open} ({}), asked by {} as {}: «{}» → {}. {}.",
                    n + 1,
                    when(e.at),
                    r.place(),
                    r.state.as_str(),
                    r.asked_by,
                    r.request,
                    cut(&r.question, LINE_CHARS),
                    r.verdict(),
                    r.read()
                )
            })
            .collect();
        section(&mut out, "Rulings", lines, RULINGS_MAX);
        let private = entries.iter().filter(|e| e.what == Entry::Private).count();
        if private > 0 {
            let _ = write!(
                out,
                "\n{private} private message(s) about it were answered in the main conversation; what they said is not kept here.\n"
            );
        }
        out
    }

    /// The whole record of the months that hold something later than `since`.
    #[must_use]
    pub fn months(&self, entries: &[&DossierEntry], since: u64) -> BTreeMap<String, String> {
        let month = |e: &DossierEntry| e.at.rfc3339()[..7].to_string();
        let mut out: BTreeMap<String, String> = entries
            .iter()
            .filter(|e| e.seq > since)
            .map(|e| (month(e), String::new()))
            .collect();
        let mut n = 0;
        for e in entries {
            n += usize::from(matches!(e.what, Entry::Ruling(_)));
            let Some(text) = out.get_mut(&month(e)) else {
                continue;
            };
            if text.is_empty() {
                let _ = writeln!(text, "# Project {}, {}", self.project, month(e));
            }
            let at = when(e.at);
            let _ = match &e.what {
                Entry::Words {
                    by,
                    text: said,
                    original,
                } => write!(
                    text,
                    "\n## {at}: words of {by} ({original})\n{}\n",
                    quoted(said)
                ),
                Entry::Private => write!(
                    text,
                    "\n## {at}: a private message, answered in the main conversation\n"
                ),
                Entry::Ruling(r) => write!(
                    text,
                    "\n## {at}: ruling {n}{}\nAsked by {} as {}; {}; {}.\n{}\n\nAsked:\n{}\n\nAnswered:\n{}\n",
                    r.place(),
                    r.asked_by,
                    r.request,
                    r.state.as_str(),
                    r.read(),
                    r.stands.as_deref().unwrap_or_default(),
                    quoted(&r.question),
                    quoted(&r.answer)
                ),
            };
        }
        out
    }
}

fn section(out: &mut String, title: &str, pieces: Vec<String>, max: usize) {
    if pieces.is_empty() {
        return;
    }
    let (kept, before) = latest(pieces, max);
    let _ = write!(out, "\n## {title}\n");
    if before > 0 {
        let _ = writeln!(out, "({before} earlier ones are in the record by month.)");
    }
    for piece in kept {
        out.push_str(&piece);
        out.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(seq: u64, at: u64, what: Entry) -> DossierEntry {
        DossierEntry {
            id: format!("e{seq}"),
            dossier: ConversationId::new("m#p"),
            seq,
            at: Timestamp(at),
            what,
        }
    }

    fn ruling(answer: &str) -> Entry {
        Entry::Ruling(Box::new(Ruling {
            asked_by: "Asker".into(),
            request: "r-1".into(),
            question: "is it\naligned?".into(),
            answer: answer.into(),
            state: CommissionState::Done,
            turn: None,
            guide: Some("aaa".into()),
            again: None,
            stands: None,
            main: false,
        }))
    }

    #[test]
    fn the_verdict_is_the_first_line_that_says_something() {
        for (answer, verdict) in [
            ("## **ALIGNED**\nbecause", "ALIGNED"),
            ("\n---\n[Project p]\nNot yet", "Not yet"),
            ("", "(no words)"),
        ] {
            let Entry::Ruling(r) = ruling(answer) else {
                unreachable!()
            };
            assert_eq!(r.verdict(), verdict);
        }
    }

    #[test]
    fn the_short_form_is_bounded_and_the_months_hold_all_of_it() {
        let d = Dossier {
            notes: "n".repeat(NOTES_MAX),
            ..Dossier::new(ConversationId::new("m#p"), ConversationId::new("m"), "p")
        };
        let day = 24 * 3_600_000;
        let long = "word ".repeat(400);
        let all: Vec<DossierEntry> = (1..=60)
            .map(|n| {
                let what = if n % 2 == 0 {
                    ruling(&format!("# Verdict {n}\n{long}"))
                } else {
                    Entry::Words {
                        by: "human:7".into(),
                        text: format!("say {n}\n# not a title {long}"),
                        original: OriginalId::new(format!("o{n}")),
                    }
                };
                entry(n, n * day, what)
            })
            .collect();
        let all: Vec<&DossierEntry> = all.iter().collect();
        let current = d.current(&all);
        assert!(current.len() < NOTES_MAX + WORDS_MAX + RULINGS_MAX + 2_048);
        assert!(current.contains("Verdict 60") && !current.contains("Verdict 2 "));
        assert!(current.contains("earlier ones are in the record by month"));
        assert!(!current.contains("\n# not a title"));
        let months = d.months(&all, 0);
        assert_eq!(months.len(), 3);
        for n in 1..=60 {
            let what = if n % 2 == 0 { "Verdict" } else { "say" };
            assert!(
                months
                    .values()
                    .any(|m| m.contains(&format!("{what} {n}\n")))
            );
        }
        // Only what changed since is written again.
        assert_eq!(d.months(&all, 59).len(), 1);
    }
}
