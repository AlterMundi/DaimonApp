//! Aggressive steering modes negotiated by a console turn.
//!
//! The console selects one mode for typed text and one for voice
//! (transcribed) originals. Gateway marks a direct paired original's steer
//! with its kind when that kind's mode is not "off". The console classifies
//! the message language-neutrally (see `adapters/claude/steer_intent.py`):
//! a stop order returns as `steer_stop`, which Gateway turns into the
//! explicit turn interruption and requeues so the message starts the next
//! turn; other messages steer early or at the next safe point by mode.
use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SteerMode {
    #[default]
    Off,
    Auto,
    On,
    /// Voice only: every voice correction steers early and any stop
    /// indication interrupts.
    Reactive,
}

impl SteerMode {
    fn parse(value: &Value, voice: bool) -> Option<Self> {
        match value.as_str()? {
            "off" => Some(Self::Off),
            "auto" => Some(Self::Auto),
            "on" => Some(Self::On),
            "reactive" if voice => Some(Self::Reactive),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Auto => "auto",
            Self::On => "on",
            Self::Reactive => "reactive",
        }
    }
}

/// The per-kind modes a console turn negotiated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SteerModes {
    pub text: SteerMode,
    pub voice: SteerMode,
}

impl SteerModes {
    /// Modes offered by a worker frame or retained in a decision receipt.
    /// `steerToolCancel` without modes keeps the first contract: text "on".
    pub(super) fn from_frame(frame: &Value) -> Option<Self> {
        if frame["steerToolCancel"] != true {
            return None;
        }
        let modes = &frame["steerModes"];
        if modes.is_null() {
            return Some(Self {
                text: SteerMode::On,
                voice: SteerMode::Off,
            });
        }
        let parsed = Self {
            text: SteerMode::parse(&modes["text"], false)?,
            voice: SteerMode::parse(&modes["voice"], true)?,
        };
        (modes.as_object().is_some_and(|object| object.len() == 2) && parsed != Self::default())
            .then_some(parsed)
    }

    pub(super) fn wire(self) -> Value {
        serde_json::json!({"text": self.text.label(), "voice": self.voice.label()})
    }

    /// The wire kind for a steer of this input, if its mode is not "off".
    pub(super) fn kind(self, voice: bool) -> Option<&'static str> {
        match (voice, if voice { self.voice } else { self.text }) {
            (_, SteerMode::Off) => None,
            (true, _) => Some("voice"),
            (false, _) => Some("text"),
        }
    }
}

/// Reason labels a console may report with `steer_stop`.
pub(super) const STOP_REASONS: &[&str] = &["stop_phrase", "repeated_token"];

#[cfg(test)]
mod tests {
    use super::{SteerMode, SteerModes};
    use serde_json::json;

    #[test]
    fn steer_modes_negotiate_per_kind() {
        assert_eq!(SteerModes::from_frame(&json!({})), None);
        let legacy = SteerModes::from_frame(&json!({"steerToolCancel": true})).unwrap();
        assert_eq!(
            legacy,
            SteerModes {
                text: SteerMode::On,
                voice: SteerMode::Off
            }
        );
        assert_eq!(
            (legacy.kind(false), legacy.kind(true)),
            (Some("text"), None)
        );
        let modes = SteerModes::from_frame(&json!({"steerToolCancel": true,
            "steerModes": {"text": "auto", "voice": "reactive"}}))
        .unwrap();
        assert_eq!(
            (modes.kind(false), modes.kind(true)),
            (Some("text"), Some("voice"))
        );
        assert_eq!(modes.wire(), json!({"text": "auto", "voice": "reactive"}));
        let voice_only = SteerModes::from_frame(&json!({"steerToolCancel": true,
            "steerModes": {"text": "off", "voice": "reactive"}}))
        .unwrap();
        assert_eq!(
            (voice_only.kind(false), voice_only.kind(true)),
            (None, Some("voice"))
        );
        for invalid in [
            json!({"text": "reactive", "voice": "off"}),
            json!({"text": "auto"}),
            json!({"text": "off", "voice": "off"}),
            json!({"text": "on", "voice": "loud"}),
            json!({"text": "on", "voice": "off", "extra": 1}),
        ] {
            assert_eq!(
                SteerModes::from_frame(&json!({"steerToolCancel": true, "steerModes": invalid})),
                None
            );
        }
    }
}
