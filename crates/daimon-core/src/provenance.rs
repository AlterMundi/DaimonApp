//! What a finished piece of work says of where it comes from (#1914).
//!
//! Work is born with its provenance: the turn that does it, at the revision
//! of the project's guide that turn was given, or none, with the reason. What
//! leaves (a text or a file for a person, a return to another conversation,
//! an event for another entry) cannot be made without it, and nothing that
//! sends works it out from anything else. [`Provenance::of`] is the only way
//! to one, and [`Provenance::tells`] the only way to a [`Told`].

use serde::{Deserialize, Serialize};

use crate::ids::TurnId;
use crate::model::{ProjectMark, ProjectState, Turn, TurnState};

/// How a piece of work was born.
#[derive(Debug, Clone, Copy)]
pub enum Born<'a> {
    /// This turn did it.
    Turn(&'a Turn),
    /// No turn did it, or none that can be named (`why`): the revision it was
    /// done at is not known, whatever was said before of the same project.
    Apart {
        /// The project it is about, if any.
        project: Option<&'a str>,
        /// Why no turn answers for it.
        why: &'a str,
    },
    /// Another entry gave it: what that entry said of it, told in its text.
    /// Nothing said is told as nothing known.
    Received {
        /// The project it was asked about, if any.
        asked: Option<&'a str>,
        /// What came with it: the project's mark, and what was said of it.
        said: Option<(&'a ProjectMark, &'a str)>,
    },
    /// It comes along from another engine, told when it was first given.
    Carried {
        /// What it was given with, if anything.
        mark: Option<&'a ProjectMark>,
    },
    /// The entry's own words about a request (it was refused): no work, so
    /// nothing is said of a revision.
    Word {
        /// The project the request is about, if any.
        about: Option<&'a ProjectMark>,
    },
}

/// Where a piece of work comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Provenance {
    #[serde(skip_serializing_if = "Option::is_none")]
    turn: Option<TurnId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    project: Option<ProjectMark>,
    /// Its guide was the current one when the work was finished.
    current: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    says: Option<String>,
}

/// What a turn says of its project, written once when it ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct Statement(String);

impl Statement {
    pub(crate) fn new(text: String) -> Self {
        Self(text)
    }
}

/// A text with its provenance: what a return or an event is made of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    text: String,
    /// How much of it is the work's, before what is said of its provenance.
    work: usize,
    project: Option<ProjectMark>,
}

impl Provenance {
    /// The provenance of a piece of work, by how it was born.
    #[must_use]
    pub fn of(born: Born<'_>) -> Self {
        let none = |project: Option<&str>, why: Option<&str>| Self {
            turn: None,
            project: project.map(|id| ProjectMark {
                id: id.into(),
                revision: None,
            }),
            current: false,
            says: project
                .zip(why)
                .map(|(id, why)| format!("[Project {id}: UNVERIFIED: {why}.]")),
        };
        match born {
            Born::Turn(t) => Self {
                turn: Some(t.id.clone()),
                project: t.project.as_ref().map(|p| ProjectMark {
                    id: p.id.clone(),
                    revision: p.revision.clone(),
                }),
                current: t
                    .project
                    .as_ref()
                    .is_some_and(|p| p.at_return == Some(ProjectState::Current)),
                says: match (&t.project_line, &t.project) {
                    (Some(Statement(says)), _) => Some(says.clone()),
                    (None, Some(p)) => Some(format!(
                        "[Project {}: UNVERIFIED: {}.]",
                        p.id,
                        if matches!(t.state, TurnState::Finished { .. }) {
                            "its turn did not say how its guide stood"
                        } else {
                            "given before its turn ended"
                        }
                    )),
                    (None, None) => None,
                },
            },
            Born::Apart { project, why } => none(project, Some(why)),
            Born::Received { asked, said } => match (asked, said) {
                (Some(asked), Some((mark, says))) if mark.id == asked => Self {
                    project: Some(mark.clone()),
                    says: Some(says.to_string()),
                    ..none(None, None)
                },
                _ => none(asked, Some("whoever did it did not say at which revision")),
            },
            Born::Carried { mark } => Self {
                project: mark.cloned(),
                ..none(None, None)
            },
            Born::Word { about } => none(about.map(|p| p.id.as_str()), None),
        }
    }

    /// The turn that did it.
    #[must_use]
    pub fn turn(&self) -> Option<&TurnId> {
        self.turn.as_ref()
    }

    /// What a person is told beside it: only where its guide is not known to
    /// be the current one.
    #[must_use]
    pub fn warning(&self) -> Option<&str> {
        let due = self.project.is_some() && !self.current;
        self.says.as_deref().filter(|_| due)
    }

    /// This text as it is given to whoever is no person. What another entry
    /// already told at its end is not told twice.
    #[must_use]
    pub fn tells(&self, text: &str) -> Told {
        let (work, text) = match (&self.says, text.trim_end()) {
            (None, _) => (text.len(), text.to_string()),
            (Some(says), "") => (0, says.clone()),
            (Some(says), text) => match text.strip_suffix(says.as_str()) {
                Some(work) => (work.trim_end().len(), text.to_string()),
                None => (text.len(), format!("{text}\n\n{says}")),
            },
        };
        Told {
            work: work.min(text.len()),
            text,
            project: self.project.clone(),
        }
    }
}

impl Told {
    /// The text, with what it says of its provenance.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The same with the work's own words cut by `cut`: what is said of its
    /// provenance is never what is lost.
    pub(crate) fn shortened(&self, cut: impl Fn(&str) -> String) -> String {
        let (work, says) = self.text.split_at(self.work);
        let short = cut(work);
        if short == work.trim() {
            return self.text.clone();
        }
        // What it came along with from another engine is in its text, which
        // was cut.
        match &self.project {
            Some(p) if says.is_empty() => format!(
                "{short}\n\n[Project {}: worked at {}.]",
                p.id,
                p.revision
                    .as_ref()
                    .map_or_else(|| "no known revision".into(), |r| format!("revision {r}"))
            ),
            _ => format!("{short}{says}"),
        }
    }

    /// What it says of its provenance.
    #[must_use]
    pub fn says(&self) -> &str {
        self.text[self.work..].trim()
    }

    /// The project it was worked on for, at the revision that is known.
    #[must_use]
    pub fn project(&self) -> Option<&ProjectMark> {
        self.project.as_ref()
    }
}
