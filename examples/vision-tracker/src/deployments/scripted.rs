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
    super::replay::processing(app, config)?
        .bind::<Script>(&app.commands, ())?
        .bind::<SyntheticCamera>(&app.camera, Clock(None))
}

#[derive(Default, Resources)]
pub struct Scenario {
    event: Logical<Command>,
}

#[derive(Default, Reactor)]
#[reactor(interface = CommandPorts, resources = Scenario)]
pub struct Script;

#[reactions]
impl Script {
    #[reaction(startup)]
    fn start(&self, mut event: Schedule<Command>) -> ReactionResult {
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
