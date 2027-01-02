use crate::application::{gain::Gain, Hello, Observer, Source};
use rx::prelude::*;
pub const FACTORS: [u32; 2] = [2, 3];
pub const OFFSET: u64 = 5;
pub fn assemble(topology: &mut ApplicationBuilder<Immediate>) -> anyhow::Result<()> {
    topology.component::<Hello>("hello", ())?;
    let src = topology.component::<Source>("source", OFFSET)?.ports;
    let left = topology.component::<Gain>("first", FACTORS[0])?.ports;
    let right = topology.component::<Gain>("second", FACTORS[1])?.ports;
    let obs = topology.component::<Observer>("observer", ())?.ports;
    topology.connect(&src.sample, &obs.sample)?;
    topology.connect(&src.pair, &obs.pair)?;
    topology.connect(&src.output, &left.input)?;
    topology.connect(&src.output, &right.input)?;
    topology.connect(&left.output, &obs.left)?;
    topology.connect(&right.output, &obs.right)?;
    Ok(())
}
