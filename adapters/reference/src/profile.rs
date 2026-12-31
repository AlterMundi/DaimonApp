//! Capability profiles of the reference adapter (A.4).

use daimon_core::contract::{Capabilities, InterruptSupport, NativeGoal};

/// How the fixture answers a steer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteerMode {
    /// Not declared.
    None,
    /// Incorporates.
    Incorporate,
    /// Always declines.
    Decline,
}

/// A named capability profile.
#[derive(Debug, Clone)]
pub struct Profile {
    pub name: String,
    pub caps: Capabilities,
    pub steer: SteerMode,
}

impl Profile {
    pub fn named(name: &str) -> Option<Self> {
        let minimal = Capabilities {
            // The fixture marks each part's audience (private=HUMAN).
            part_audiences: true,
            resume: true,
            interrupt: Some(InterruptSupport::Native),
            acceptance_receipt: true,
            // It runs only the turns it is given.
            halt: true,
            ..Capabilities::default()
        };
        let stop_hook = Capabilities {
            steer: true,
            controller_tools: true,
            native_goal: Some(NativeGoal {
                set: true,
                clear: true,
                pause: false,
            }),
            ..minimal.clone()
        };
        let (caps, steer) = match name {
            // `canary` is the zero-quota deploy canary (fixture::CANARY).
            "minimal" | "canary" => (minimal, SteerMode::None),
            // As the production adapters: every part is for the whole turn,
            // so its drafts can be shown.
            "one-audience" => (
                Capabilities {
                    part_audiences: false,
                    ..minimal
                },
                SteerMode::None,
            ),
            // The same with a live steer, as Claude.
            "words" => (
                Capabilities {
                    part_audiences: false,
                    steer: true,
                    ..minimal
                },
                SteerMode::Incorporate,
            ),
            // As Antigravity over ACP: no steer, but a stop at rest, so the
            // core emulates the steer (contract 1.11).
            "rest" => (
                Capabilities {
                    part_audiences: false,
                    interrupt_at_rest: true,
                    ..minimal
                },
                SteerMode::None,
            ),
            "steer" => (
                Capabilities {
                    steer: true,
                    ..minimal
                },
                SteerMode::Incorporate,
            ),
            "steer-declines" => (
                Capabilities {
                    steer: true,
                    ..minimal
                },
                SteerMode::Decline,
            ),
            "controller" => (
                Capabilities {
                    controller_tools: true,
                    ..minimal
                },
                SteerMode::None,
            ),
            "external-writer" => (
                Capabilities {
                    external_writer: true,
                    ..minimal
                },
                SteerMode::None,
            ),
            "stop-hook" => (stop_hook, SteerMode::Incorporate),
            "stop-hook-declines" => (stop_hook, SteerMode::Decline),
            "native-goal" => (
                Capabilities {
                    controller_tools: true,
                    native_goal: Some(NativeGoal {
                        set: true,
                        clear: true,
                        pause: true,
                    }),
                    ..minimal
                },
                SteerMode::None,
            ),
            "end-worker" => (
                Capabilities {
                    interrupt: Some(InterruptSupport::EndWorker),
                    ..minimal
                },
                SteerMode::None,
            ),
            "journey" => (
                Capabilities {
                    external_writer: true,
                    attachments: vec!["*/*".into()],
                    ..stop_hook
                },
                SteerMode::Incorporate,
            ),
            // It cannot say what it runs by itself.
            "mute" => (
                Capabilities {
                    halt: false,
                    ..stop_hook
                },
                SteerMode::Incorporate,
            ),
            _ => return None,
        };
        Some(Self {
            name: name.to_string(),
            caps,
            steer,
        })
    }
}
