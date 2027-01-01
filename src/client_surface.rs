//! The client surface a human original was written from (Telegram, the
//! DaimonApp web client, Holodeck or voice), with its device class when the
//! client reports one. Every harness turn prompt carries it as one tiny line
//! ("From: DaimonApp web (phone)") so the daimon knows where the human is.
//! It is presentation context reported by the client, never authority.
//! `deploy-canary` marks the synthetic original that daimon-deploy's canary
//! submits through owner control: it is not the human speaking, so it is kept
//! in the conversation record but never echoed to Telegram.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Surface {
    Telegram,
    /// The person's own app.
    Daimonapp,
    DaimonappWeb,
    Holodeck,
    Voice,
    DeployCanary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Device {
    Phone,
    Tablet,
    Desktop,
    Headset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientSurface {
    pub surface: Surface,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<Device>,
}

impl ClientSurface {
    pub const TELEGRAM: Self = Self {
        surface: Surface::Telegram,
        device: None,
    };
    pub const VOICE: Self = Self {
        surface: Surface::Voice,
        device: None,
    };

    /// The operator's deploy canary, not the human: no Telegram echo.
    pub fn is_deploy_canary(surface: Option<Self>) -> bool {
        surface.is_some_and(|client| client.surface == Surface::DeployCanary)
    }

    /// One short line. Fixed ASCII labels, the same in every language.
    pub fn line(&self) -> String {
        format!("From: {}", self.label())
    }

    pub fn label(&self) -> String {
        let surface = match self.surface {
            Surface::Telegram => "Telegram",
            Surface::Daimonapp => "DaimonApp",
            Surface::DaimonappWeb => "DaimonApp web",
            Surface::Holodeck => "Holodeck",
            Surface::Voice => "voice",
            Surface::DeployCanary => "daimon-deploy canary",
        };
        match self.device {
            Some(device) => {
                let device = match device {
                    Device::Phone => "phone",
                    Device::Tablet => "tablet",
                    Device::Desktop => "desktop",
                    Device::Headset => "headset",
                };
                format!("{surface} ({device})")
            }
            None => surface.to_owned(),
        }
    }

    /// The surface of a retained original: a Telegram channel is Telegram; a
    /// Conversation original uses what its client reported, a voice capture
    /// is voice. Session-authored and Gateway-authored inputs have none.
    pub fn of_original(channel: &str, reported: Option<Self>, voice: bool) -> Option<Self> {
        if channel.starts_with("telegram:") || channel == "telegram" {
            return Some(Self::TELEGRAM);
        }
        if channel != "conversation" {
            return None;
        }
        match (reported, voice) {
            // A Telegram voice clip is still written from Telegram.
            (Some(reported), _) if reported.surface == Surface::Telegram => Some(reported),
            // The person accepted that app: what they say there comes from it.
            (Some(reported), _) if reported.surface == Surface::Daimonapp => Some(reported),
            (Some(reported), true) => Some(Self {
                surface: Surface::Voice,
                device: reported.device,
            }),
            (None, true) => Some(Self::VOICE),
            (reported, false) => reported,
        }
    }
}

/// Put the surface line above the human's text. A slash command stays
/// first so native commands (for example `/goal`) keep their meaning.
pub fn prefixed(surface: Option<ClientSurface>, text: &str) -> String {
    match surface {
        Some(surface) if !text.trim_start().starts_with('/') => {
            format!("{}\n{text}", surface.line())
        }
        _ => text.to_owned(),
    }
}

/// Put the surface line right after a prompt's first bracketed header line
/// (for example `[Interaction controller]`), so the header stays first.
pub fn after_header(surface: Option<ClientSurface>, text: &str) -> String {
    match (surface, text.split_once('\n')) {
        (Some(surface), Some((first, rest))) if first.starts_with('[') => {
            format!("{first}\n{}\n{rest}", surface.line())
        }
        _ => prefixed(surface, text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_surface_renders_one_short_line() {
        let web: ClientSurface =
            serde_json::from_str(r#"{"surface":"daimonapp-web","device":"phone"}"#).unwrap();
        assert_eq!(web.line(), "From: DaimonApp web (phone)");
        let own: ClientSurface =
            serde_json::from_str(r#"{"surface":"daimonapp","device":"phone"}"#).unwrap();
        assert_eq!(own.line(), "From: DaimonApp (phone)");
        assert_eq!(ClientSurface::TELEGRAM.line(), "From: Telegram");
        assert_eq!(ClientSurface::VOICE.line(), "From: voice");
        let holodeck: ClientSurface = serde_json::from_str(r#"{"surface":"holodeck"}"#).unwrap();
        assert_eq!(holodeck.line(), "From: Holodeck");
        let canary: ClientSurface = serde_json::from_str(r#"{"surface":"deploy-canary"}"#).unwrap();
        assert_eq!(canary.line(), "From: daimon-deploy canary");
        assert!(ClientSurface::is_deploy_canary(Some(canary)));
        assert!(!ClientSurface::is_deploy_canary(Some(holodeck)));
        assert!(!ClientSurface::is_deploy_canary(None));
        for line in [web.line(), holodeck.line(), ClientSurface::TELEGRAM.line()] {
            assert!(!line.contains('\n') && line.len() <= 40, "{line}");
        }
        assert!(serde_json::from_str::<ClientSurface>(r#"{"surface":"fax"}"#).is_err());
        assert!(serde_json::from_str::<ClientSurface>(r#"{"surface":"holodeck","x":1}"#).is_err());
    }

    #[test]
    fn the_original_channel_selects_the_surface() {
        let web = ClientSurface {
            surface: Surface::DaimonappWeb,
            device: Some(Device::Desktop),
        };
        assert_eq!(
            ClientSurface::of_original("telegram:42", None, false),
            Some(ClientSurface::TELEGRAM)
        );
        assert_eq!(
            ClientSurface::of_original("conversation", Some(web), false),
            Some(web)
        );
        assert_eq!(
            ClientSurface::of_original("conversation", Some(web), true)
                .unwrap()
                .surface,
            Surface::Voice
        );
        let own = ClientSurface {
            surface: Surface::Daimonapp,
            device: Some(Device::Phone),
        };
        assert_eq!(
            ClientSurface::of_original("conversation", Some(own), true),
            Some(own)
        );
        assert_eq!(
            ClientSurface::of_original("conversation", None, false),
            None
        );
        assert_eq!(
            ClientSurface::of_original("local-session", Some(web), false),
            None
        );
    }

    #[test]
    fn a_slash_command_keeps_its_place() {
        let s = Some(ClientSurface::TELEGRAM);
        assert_eq!(prefixed(s, "hola"), "From: Telegram\nhola");
        assert_eq!(prefixed(s, "/goal ship it"), "/goal ship it");
        assert_eq!(prefixed(None, "hola"), "hola");
        assert_eq!(
            after_header(s, "[Interaction controller]\nRelayed input"),
            "[Interaction controller]\nFrom: Telegram\nRelayed input"
        );
        assert_eq!(after_header(s, "hola"), "From: Telegram\nhola");
    }
}
