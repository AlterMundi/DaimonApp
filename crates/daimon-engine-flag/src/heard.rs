//! What a microphone heard that calls the daimon (#2189), as the module that
//! listens gives it to the conversation it is configured for. Only what calls
//! the daimon comes this way, never all that is heard.

use serde::Deserialize;
use serde_json::{Value, json};

/// The longest text, and the longest name, in characters.
const TEXT: usize = 4_000;
const NAME: usize = 80;
/// How far ahead the clock of a microphone may be, in milliseconds.
const AHEAD: u64 = 5 * 60 * 1_000;
/// 2020-01-01, in milliseconds: a time in seconds is before it.
const SINCE: u64 = 1_577_836_800_000;

/// What is given.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Given {
    text: String,
    place: String,
    microphone: String,
    /// When it was said, in milliseconds.
    at: u64,
    seems: Option<String>,
    sure: Option<f64>,
}

/// The journal's payload of what `given` says, heard by `now`.
///
/// # Errors
/// What is missing in it, or out of its bounds.
pub fn payload(dedup: &str, given: &str, now: u64) -> Result<Value, String> {
    let Given {
        text,
        place,
        microphone,
        at,
        seems,
        sure,
    } = serde_json::from_str(given).map_err(|e| e.to_string())?;
    let bounded = |of: &str, most| !of.trim().is_empty() && of.chars().count() <= most;
    let name = |of: &str| bounded(of, NAME) && !of.chars().any(char::is_control);
    let wrong = if !name(&place) || !name(&microphone) || !seems.as_deref().is_none_or(name) {
        format!("place, microphone and seems are names of 1 to {NAME} characters, in one line")
    } else if !bounded(&text, TEXT) {
        format!("text has 1 to {TEXT} characters")
    } else if !(SINCE..=now.saturating_add(AHEAD)).contains(&at) {
        "at is when it was said, in milliseconds since 1970, and not in the future".into()
    } else if !sure.is_none_or(|s| seems.is_some() && (0.0..=1.0).contains(&s)) {
        "sure goes from 0 to 1, and with seems".into()
    } else if dedup.trim().is_empty() {
        "DEDUP is empty".into()
    } else {
        // As `Heard` of the new core's model reads it.
        let mut heard = json!({"place": place, "microphone": microphone, "at": at});
        if let Some(seems) = seems {
            heard["seems"] = seems.into();
        }
        if let Some(sure) = sure {
            heard["sure"] = sure.into();
        }
        return Ok(
            json!({"module": "heard", "kind": "heard", "dedup": dedup, "text": text, "heard": heard}),
        );
    };
    Err(wrong)
}
