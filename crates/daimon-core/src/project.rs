//! Projects as the core knows them (#1914): a name, and what its source says
//! when it is asked. Which projects there are, where each one's guide is and
//! how it is read belong to the entry ([`Projects`]); the core only decides
//! when to ask, who is given the answer and what a result says of it.
//!
//! A project's guide is text its own repository declares, read at one commit.
//! It is context for the work: nothing in it changes the identity, the
//! permissions, the destination or the policy of a conversation.

use std::collections::BTreeMap;

/// A project the source knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownProject {
    /// Its one id.
    pub id: String,
    /// Other names it is asked by.
    pub aliases: Vec<String>,
}

/// What the source says of a project now.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Look {
    /// Its guide, as far as it could be read.
    pub guide: Option<Guide>,
    /// Why the guide is not known to be the current one (a failed fetch, no
    /// such project). Absent: it is what the project's origin has now.
    pub unverified: Option<String>,
}

impl Look {
    /// Nothing could be read.
    #[must_use]
    pub fn unverified(why: impl Into<String>) -> Self {
        Self {
            guide: None,
            unverified: Some(why.into()),
        }
    }
}

/// A project's guide at one commit.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Guide {
    /// The full commit id every file of it was read from.
    pub revision: String,
    /// The guide within the bound of the entry; what does not fit is named
    /// there with the way to read it.
    pub text: String,
    /// The short form a harness's own subagents are given.
    pub brief: String,
    /// What the project does not state (a missing or unwritten map).
    pub gaps: Vec<String>,
    /// For each earlier revision asked about, the guide's files that changed
    /// since. A revision that could not be compared is absent.
    pub changed: BTreeMap<String, Vec<String>>,
}

/// Where projects are read from. Called off the core's thread, except
/// [`Projects::known`], which only reads the owner's list.
pub trait Projects: Send + Sync + std::fmt::Debug {
    /// The projects of the owner's list, read at each call.
    ///
    /// # Errors
    /// The list cannot be read, in words.
    fn known(&self) -> Result<Vec<KnownProject>, String>;

    /// The project's guide now, and what changed in it since each of these
    /// revisions. Bounded in time by the implementation.
    fn look(&self, project: &str, since: &[String]) -> Look;
}

/// The project a name means, or why there is none.
///
/// # Errors
/// The names that are known, and why this one is not taken.
pub fn resolve(projects: Option<&dyn Projects>, name: &str) -> Result<String, Unknown> {
    let Some(projects) = projects else {
        return Err(Unknown {
            known: Vec::new(),
            why: "no project registry is configured here".into(),
        });
    };
    let known = projects.known().map_err(|why| Unknown {
        known: Vec::new(),
        why: format!("the project registry cannot be read: {why}"),
    })?;
    let name = name.trim();
    known
        .iter()
        .find(|p| p.id == name)
        .or_else(|| {
            known
                .iter()
                .find(|p| p.aliases.iter().any(|a| a.eq_ignore_ascii_case(name)))
        })
        .map(|p| p.id.clone())
        .ok_or_else(|| Unknown {
            known: known.iter().map(|p| p.id.clone()).collect(),
            why: "no project has that id or alias".into(),
        })
}

/// A name that is no project's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unknown {
    /// The ids there are.
    pub known: Vec<String>,
    /// Why the name was not taken.
    pub why: String,
}

/// How a request that leaves this core names its project: its first line.
/// Every engine carries a request's text, so the name crosses all of them.
const LINE: &str = "[project: ";

/// A request's text with the project it is about.
#[must_use]
pub fn addressed(project: &str, text: &str) -> String {
    format!("{LINE}{project}]\n{text}")
}

/// Whether a conversation that `has` this project, or none yet, may be given
/// this one: its project is for good.
///
/// # Errors
/// It may not, and why.
pub fn stays(conversation: &str, has: Option<&str>, given: Option<&str>) -> Result<(), String> {
    match has {
        Some(has) if given != Some(has) => {
            let given = given.map_or("none".into(), |p| format!("project {p}"));
            Err(format!(
                "{conversation} is for project {has}, for good, and its settings give it {given}: nothing was changed. Give it project {has} there again; work of another project has its own conversation"
            ))
        }
        _ => Ok(()),
    }
}

/// The project a request's first line names, if it does.
#[must_use]
pub fn asked_about(text: &str) -> Option<&str> {
    let name = text.lines().next()?.trim().strip_prefix(LINE)?;
    Some(name.strip_suffix(']')?.trim()).filter(|n| !n.is_empty())
}

impl std::fmt::Display for Unknown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let known = if self.known.is_empty() {
            "none".to_string()
        } else {
            self.known.join(", ")
        };
        write!(f, "{}; known projects: {known}", self.why)
    }
}
