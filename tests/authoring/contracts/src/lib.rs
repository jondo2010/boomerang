#![no_std]
use rx::{Input, Interface, Output};
#[derive(Default, Interface)]
pub struct GainPorts {
    pub input: Input<u32>,
    pub output: Output<u32>,
}
pub use GainPorts as Reexport;
