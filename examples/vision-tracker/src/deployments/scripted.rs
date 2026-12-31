//! Test the original logical command source and synthetic camera together.
use crate::{
    application::Application,
    components::{camera::SyntheticCamera, tracker::Clock},
    interfaces::CommandPorts,
    messages::Command,
    scenario::ScenarioConfig,
};
use anyhow::Result;
use boomerang::{prelude::*, Deployment};

pub fn select<'a>(app: &'a Application, config: &ScenarioConfig) -> Result<Deployment<'a>> {
    select_until(app, config, None)
}

/// Request an independent shutdown to test recordings with different input tails.
pub fn select_until<'a>(
    app: &'a Application,
    config: &ScenarioConfig,
    stop_after_ns: Option<u64>,
) -> Result<Deployment<'a>> {
    super::replay::processing(app, config)?
        .bind::<Script>(&app.commands, stop_after_ns)?
        .bind::<SyntheticCamera>(&app.camera, Clock(None))
}

#[derive(Default, Resources)]
pub struct Scenario {
    event: Logical<Command>,
}

#[derive(Reactor)]
#[reactor(interface = CommandPorts, resources = Scenario, config = Option<u64>)]
pub struct Script {
    stop_after_ns: Option<u64>,
}

#[reactions]
impl Script {
    #[init]
    fn new(stop_after_ns: Option<u64>) -> Self {
        Self { stop_after_ns }
    }

    #[reaction(startup)]
    fn start(&self, mut event: Schedule<Command>, stop: Stop) -> ReactionResult {
        if let Some(delay) = self.stop_after_ns {
            stop.request_after(delay)?;
        }
        for (ms, command) in crate::schedule::COMMANDS {
            event.after(ms * 1_000_000, command)?;
        }
        Ok(())
    }

    #[reaction]
    fn forward(
        &self,
        #[trigger(event)] event: &Command,
        mut command: Out<Command>,
    ) -> ReactionResult {
        command.set(*event)
    }
}
