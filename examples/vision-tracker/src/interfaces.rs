//! Contracts between application roots. Each deployment selects implementations for these ports.
use crate::messages::{Command, Frame, Reply, Settings, Update};
use boomerang::prelude::*;

#[derive(Default, Interface)]
pub struct CommandPorts {
    pub command: Output<Command>,
}

#[derive(Default, Interface)]
#[interface(contract = "vision-tracker.camera", contract_version = 1)]
pub struct CameraPorts {
    pub settings: Input<Settings>,
    pub frame: Output<Frame>,
}

#[derive(Default, Interface)]
#[interface(contract = "vision-tracker.vision", contract_version = 1)]
pub struct VisionPorts {
    pub command: Input<Command>,
    pub frame: Input<Frame>,
    pub reply: Input<Reply>,
    pub settings: Output<Settings>,
    pub request: Output<Frame>,
    pub update: Output<Update>,
}

#[derive(Default, Interface)]
pub struct InferencePorts {
    pub settings: Input<Settings>,
    pub request: Input<Frame>,
    pub reply: Output<Reply>,
}

#[derive(Default, Interface)]
pub struct DisplayPorts {
    pub update: Input<Update>,
}
