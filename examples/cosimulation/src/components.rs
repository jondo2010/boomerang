//! Shared reactor definitions for the compiler and the host.
use boomerang::prelude::*;
use std::sync::mpsc::SyncSender;

pub const DELAY_NS: u64 = 1_000_000;

#[derive(Default, Interface)]
pub struct Outputs {
    pub command: Output<i32>,
}

#[derive(Resources)]
pub struct Events {
    #[default(Physical::new(DELAY_NS))]
    measurement: Physical<i32>,
}

#[derive(Default, Reactor)]
#[reactor(interface = Outputs, resources = Events)]
pub struct Controller;

#[reactions]
impl Controller {
    #[reaction]
    fn control(
        &self,
        #[trigger(measurement)] position: &i32,
        #[write(command)] mut command: Out<i32>,
    ) -> ReactionResult {
        const TARGET: i32 = 4;
        if *position != TARGET {
            command.set(TARGET.saturating_sub(*position).signum())?;
        }
        Ok(())
    }
}

#[derive(Default, Interface)]
pub struct Inputs {
    pub command: Input<i32>,
}

#[derive(Reactor)]
#[reactor(interface = Inputs)]
pub struct Actuator(pub SyncSender<(Tag, i32)>);

#[reactions]
impl Actuator {
    // The host must supply the command channel through StateFactories.
    #[init(fallible)]
    fn new(_: ()) -> Result<Self, Error> {
        Err("missing actuator command channel")
    }

    #[reaction]
    #[effect]
    fn apply(&self, #[trigger(command)] displacement: &i32, tag: Tag) -> DirectOutcome {
        match self.0.try_send((tag, *displacement)) {
            Ok(()) => DirectOutcome::Committed,
            Err(_) => DirectOutcome::Failed,
        }
    }
}
