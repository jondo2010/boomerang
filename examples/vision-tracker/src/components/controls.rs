//! Translate user commands into scene and inference settings.
use crate::messages::{Command, Settings};
use boomerang::prelude::*;
use std::time::Duration;

#[derive(Default, Interface)]
pub struct ControlPorts {
    pub command: Input<Command>,
    pub settings: Output<Settings>,
}

#[derive(Clone, Copy)]
pub struct Delay {
    pub initial_ms: Option<u64>,
    pub default_ms: u64,
}

impl Delay {
    /// Hold a reply across a full 200 ms degraded sampling period.
    pub fn scripted() -> Self {
        Self {
            initial_ms: None,
            default_ms: 450,
        }
    }

    pub fn interactive(initial_ms: Option<u64>) -> Self {
        Self {
            initial_ms,
            default_ms: 150,
        }
    }
}

#[derive(Reactor)]
#[reactor(interface = ControlPorts, config = Delay)]
pub struct Controls {
    settings: Settings,
    latency: Duration,
}

#[reactions]
impl Controls {
    #[init]
    fn new(delay: Delay) -> Self {
        Self {
            settings: Settings {
                person: false,
                delay: Duration::from_millis(delay.initial_ms.unwrap_or(0)),
            },
            latency: Duration::from_millis(delay.initial_ms.unwrap_or(delay.default_ms)),
        }
    }

    #[reaction(startup, command)]
    fn update(
        &mut self,
        #[read(command)] command: Option<&Command>,
        mut settings: Out<Settings>,
        stop: Stop,
    ) -> ReactionResult {
        match command {
            Some(Command::Quit) => return stop.request(),
            Some(Command::Person) => self.settings.person = !self.settings.person,
            Some(Command::Delay) => {
                self.settings.delay = if self.settings.delay.is_zero() {
                    self.latency
                } else {
                    Duration::ZERO
                }
            }
            None => {}
        }
        settings.set(self.settings)
    }
}
