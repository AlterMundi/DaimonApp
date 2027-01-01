//! What a person types in an app, read in one way by whoever takes it: the
//! Gateway, and the door of a being for its apps (#1787).
//!
//! Words are for the conversation. A control (`/stop`, a stop phrase, `/resume`)
//! and a command are for who serves it, and no model reads them. Which
//! conversation one of these is for is never guessed: what the text says at its
//! beginning (`#Topic`) and what was chosen in the app are one and the same, or
//! nothing is done.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

use crate::{explicit_selector, is_stop_order, typed_command};

/// Those commands that the Gateway gives to the general conversation as such also
/// where the person chose none. The others travel as its text, which its entry reads.
/// A door gives each one as what it is.
pub const OWN_COMMANDS: [&str; 8] = [
    "/status", "/pending", "/model", "/effort", "/think", "/rename", "/new", "/clear",
];

/// What a text is, once it was read whole. It goes with the text wherever that is
/// handed, and whoever takes it reads no words for it again: a part of them may
/// say another thing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Is {
    /// Words, for the conversation.
    Words,
    /// A control: `stop` or `resume`.
    Control(String),
    /// Another command, with its arguments.
    Command {
        /// Its name, with its `/`.
        name: String,
        /// What follows it.
        args: String,
    },
}

/// A text, as it was typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Typed<'t> {
    /// The conversation that its beginning names, if it names one.
    pub selector: Option<&'t str>,
    /// What comes after that, or all of it.
    pub body: &'t str,
    /// The control that it is: `stop` or `resume`.
    pub control: Option<&'static str>,
    /// Another command, with its arguments.
    pub command: Option<(String, &'t str)>,
}

impl<'t> Typed<'t> {
    /// `plain`: nothing goes with it. What has a file, or was said aloud, is
    /// content, whatever it says.
    #[must_use]
    pub fn read(text: &'t str, plain: bool) -> Self {
        let (selector, body) = match explicit_selector(text) {
            Some((name, body)) => (Some(name), body),
            None => (None, text),
        };
        let control = control(body, plain);
        let command = typed_command(body).filter(|_| plain && control.is_none());
        Self {
            selector,
            body,
            control,
            command,
        }
    }

    /// Whether it is for who serves the conversation, and not words for it.
    #[must_use]
    pub fn is_order(&self) -> bool {
        self.control.is_some() || self.command.is_some()
    }

    /// What it is, for who takes it.
    #[must_use]
    pub fn is(&self) -> Is {
        match (self.control, &self.command) {
            (Some(op), _) => Is::Control(op.into()),
            (None, Some((name, args))) => Is::Command {
                name: name.clone(),
                args: (*args).into(),
            },
            (None, None) => Is::Words,
        }
    }

    /// What it asks of everything at once, which is of no one conversation.
    #[must_use]
    pub fn of_all(&self) -> Option<OfAll> {
        let (name, args) = self.command.as_ref()?;
        of_all(name, args)
    }
}

/// Whether the harness of a conversation would read these words as a command of
/// its own. In the general conversation they are words like others; to another
/// one they are not sent, also with a file, where they are no order of ours.
#[must_use]
pub fn for_a_harness(words: &str) -> bool {
    words.trim_start().starts_with('/')
}

/// The control that a text is, if any, with nothing attached: `stop`
/// (`/interrupt`, `/stop` or a stop phrase) or `resume`.
#[must_use]
pub fn control(text: &str, plain: bool) -> Option<&'static str> {
    // One that begins with a name was said to somebody, or of something.
    if !plain || explicit_selector(text).is_some() {
        return None;
    }
    if is_stop_order(text) {
        return Some("stop");
    }
    // Read as every command is, so that no spelling of a control is taken
    // for another command (SabioAstra on #1922).
    match typed_command(text)? {
        (_, args) if !args.is_empty() => None,
        (name, _) => match name.as_str() {
            "/stop" | "/interrupt" => Some("stop"),
            "/resume" => Some("resume"),
            _ => None,
        },
    }
}

/// What is asked of every conversation at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfAll {
    /// To stop them.
    Order,
    /// To go on.
    End,
    /// How it is.
    Status,
}

/// Whether a command is one of those, however it is written.
#[must_use]
pub fn of_all(name: &str, args: &str) -> Option<OfAll> {
    let args = args.to_lowercase();
    let words: Vec<_> = args.split_whitespace().collect();
    match (name, words.as_slice()) {
        ("/stop", ["all"]) => Some(OfAll::Order),
        ("/stop", ["all", "status"]) => Some(OfAll::Status),
        ("/resume", ["all"]) => Some(OfAll::End),
        _ => None,
    }
}

/// The conversations that a selector names, of those that there are: by the
/// number of its thread (`t12`), or by its name in any case.
pub fn called<'a, T>(
    selector: &str,
    all: impl IntoIterator<Item = (i64, Cow<'a, str>, T)>,
) -> Vec<T> {
    let plain = |name: &str| name.trim_start_matches('#').to_lowercase();
    let number = selector.strip_prefix(['t', 'T']);
    let number = number.and_then(|n| n.parse::<i64>().ok());
    let wanted = plain(selector);
    let its = all.into_iter().filter(|(thread, name, _)| match number {
        Some(number) => *thread == number,
        None => plain(name) == wanted,
    });
    its.map(|(.., one)| one).collect()
}

/// The conversation that they chose in the app, as it is now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chosen<T> {
    /// They chose none.
    Nothing,
    /// They chose one, and it is not there, or it changed.
    Gone,
    /// It is there.
    One(T),
}

/// The conversation that an order is for, by what its text names (`typed`: the
/// selector, and the conversations that it is the name of) and by what was
/// chosen in the app. None:
/// neither says one. Otherwise why it is for none, which is for the person;
/// `nothing`: what did not happen.
pub fn meant<T: PartialEq>(
    typed: Option<(&str, Vec<T>)>,
    chosen: Chosen<T>,
    nothing: &str,
) -> Result<Option<T>, String> {
    let name = typed.as_ref().map_or("", |(name, _)| name).to_owned();
    let typed = match typed {
        None => None,
        Some((_, mut found)) if found.len() == 1 => found.pop(),
        Some(_) => {
            return Err(format!(
                "#{name} names no single conversation: {nothing}. Select the conversation again"
            ));
        }
    };
    let chosen = match chosen {
        Chosen::Nothing => None,
        Chosen::Gone => {
            return Err(format!(
                "The selected conversation is no longer available: {nothing}. Select the conversation again"
            ));
        }
        Chosen::One(one) => Some(one),
    };
    match (&typed, &chosen) {
        (Some(one), Some(other)) if one != other => Err(format!(
            "#{name} and the selected conversation disagree: {nothing}. Select one conversation"
        )),
        _ => Ok(typed.or(chosen)),
    }
}
