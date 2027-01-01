//! Translate user commands into scene and inference settings.
use crate::messages::{Command, Settings};
use crate::scenario::ScenarioConfig;
use boomerang::prelude::*;
use std::time::Duration;

#[derive(Default, Interface)]
pub struct ControlPorts {
    pub command: Input<Command>,
    pub settings: Output<Settings>,
}

#[derive(Reactor)]
#[reactor(interface = ControlPorts, config = ScenarioConfig)]
pub struct Controls {
    settings: Settings,
    latency: Duration,
    pub commands: u64,
}

#[reactions]
impl Controls {
    #[init]
    fn new(config: ScenarioConfig) -> Self {
        Self {
            settings: Settings {
                person: false,
                delay: config.initial_delay.unwrap_or_default(),
            },
            latency: config.simulated_delay,
            commands: 0,
        }
    }

    #[reaction(startup, command)]
    fn update(
        &mut self,
        #[read(command)] command: Option<&Command>,
        mut settings: Out<Settings>,
        stop: Stop,
    ) -> ReactionResult {
        self.commands += u64::from(command.is_some());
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
