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
    /// It comes along from outside this core, told when it was first given.
    Carried {
        /// What it was given with, if anything.
        mark: Option<&'a ProjectMark>,
        /// Its text, which ends with what was said of it then.
        text: &'a str,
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
    /// It is about a project whose guide was not applied to it.
    #[serde(skip)]
    unguided: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    says: Option<String>,
    /// The part of that its text already ends with.
    #[serde(skip)]
    brought: Option<String>,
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
            unguided: false,
            brought: None,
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
                current: t.project.as_ref().is_some_and(|p| {
                    p.at_return == Some(ProjectState::Current) && p.began.is_empty()
                }),
                unguided: t.unguided.is_some(),
                brought: None,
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
            Born::Received { asked, said } => {
                let unsaid = none(asked, Some("whoever did it did not say at which revision"));
                let Some((mark, says)) = said else {
                    return unsaid;
                };
                let brought = Some(says.to_string());
                match unsaid.says.filter(|_| asked != Some(mark.id.as_str())) {
                    // It was done for another one than was asked: both are said.
                    Some(own) => Self {
                        says: Some(format!("{says}\n\n{own}")),
                        brought,
                        ..none(asked, None)
                    },
                    None => Self {
                        project: Some(mark.clone()),
                        says: brought.clone(),
                        brought,
                        ..none(None, None)
                    },
                }
            }
            Born::Carried { mark, text } => {
                let says = mark.and_then(|m| ending(text, &m.id)).map(str::to_owned);
                Self {
                    project: mark.cloned(),
                    brought: says.clone(),
                    says,
                    ..none(None, None)
                }
            }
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
        let due = self.unguided || self.project.is_some() && !self.current;
        self.says.as_deref().filter(|_| due)
    }

    /// This text as it is given to whoever is no person. What another entry
    /// already told at its end is not told twice.
    #[must_use]
    pub fn tells(&self, text: &str) -> Told {
        let (work, text) = match (&self.says, text.trim_end()) {
            (None, _) => (text.len(), text.to_string()),
            (Some(says), "") => (0, says.clone()),
            (Some(says), text) => {
                let brought = self.brought.as_ref().unwrap_or(says);
                match text.strip_suffix(brought.as_str()) {
                    Some(work) => {
                        let rest = says.strip_prefix(brought.as_str()).unwrap_or_default();
                        (work.trim_end().len(), format!("{text}{rest}"))
                    }
                    None => (text.len(), format!("{text}\n\n{says}")),
                }
            }
        };
        Told {
            work: work.min(text.len()),
            text,
            project: self.project.clone(),
        }
    }
}

/// What a text that was given with its provenance ends with.
fn ending<'a>(text: &'a str, project: &str) -> Option<&'a str> {
    let text = text.trim_end();
    let last = text.rfind("\n\n").map_or(text, |at| &text[at + 2..]);
    let of = last.strip_prefix("[Project ")?.strip_prefix(project)?;
    (of.starts_with([',', ':']) && of.ends_with(']')).then_some(last)
}

impl Told {
    /// The text, with what it says of its provenance.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The same with the work's own words cut by `cut`: what is said of its
    /// provenance goes whole, before them.
    pub(crate) fn shortened(&self, cut: impl Fn(&str) -> String) -> String {
        let (work, says) = self.text.split_at(self.work);
        let short = cut(work);
        if short == work.trim() {
            return self.text.clone();
        }
        // What it came along with from outside this core is in its text, which
        // was cut.
        match &self.project {
            Some(p) if says.is_empty() => format!(
                "[Project {}: worked at {}.]\n\n{short}",
                p.id,
                p.revision
                    .as_ref()
                    .map_or_else(|| "no known revision".into(), |r| format!("revision {r}"))
            ),
            _ if says.is_empty() => short,
            _ => format!("{}\n\n{short}", says.trim()),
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

#[cfg(test)]
mod tests {
    use super::*;

    /// What came along from outside this core has its warning in its text: a cut
    /// of the work keeps it whole, before the work.
    #[test]
    fn what_came_along_keeps_its_warning_when_it_is_cut() {
        let mark = ProjectMark {
            id: "alpha".into(),
            revision: Some("a1".into()),
        };
        let cut = |text: &str| {
            let mark = Some(&mark);
            let by = Provenance::of(Born::Carried { mark, text });
            let told = by.tells(text);
            assert_eq!(told.text(), text);
            told.shortened(|t| t.chars().take(4).collect())
        };
        let says = "[Project alpha, guide at revision a1: NOT CURRENT: it changed.]";
        assert_eq!(
            cut(&format!("a long work\n\n{says}")),
            format!("{says}\n\na lo")
        );
        let kept = cut("a long work\n\n[Project alphabet: no.]");
        assert_eq!(kept, "[Project alpha: worked at revision a1.]\n\na lo");
    }
}
