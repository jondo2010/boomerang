//! Two instances exercise delayed forwarding through independently configured child banks.
use core::time::Duration;
use rx::prelude::*;

#[derive(Default, Interface)]
pub struct SourcePorts {
    pub out: Output<u32>,
}

#[derive(Reactor)]
#[reactor(interface = SourcePorts, config = u32)]
pub struct Source(u32);

#[reactions]
impl Source {
    #[init]
    fn new(value: u32) -> Self {
        Self(value)
    }

    #[reaction(startup)]
    fn start(&self, mut out: Out<u32>) -> ReactionResult {
        out.set(self.0)
    }
}

#[derive(Default, Interface)]
pub struct LanePorts {
    input: [Input<u32>; 3],
    output: [Output<u32>; 3],
}

#[derive(Reactor)]
#[reactor(interface = LanePorts, config = u32)]
pub struct Lane(u32);

#[reactions]
impl Lane {
    #[init]
    fn new(offset: u32) -> Self {
        Self(offset)
    }

    #[reaction]
    fn send(
        &self,
        #[trigger(input)] inputs: Inputs<u32>,
        #[write(output)] mut outputs: Outputs<u32>,
    ) -> ReactionResult {
        for (i, v) in inputs.enumerate_present() {
            outputs.set(i, *v + self.0 + i as u32)?;
        }
        Ok(())
    }
}

#[derive(Default, Interface)]
pub struct Ports {
    pub input: Input<u32>,
    pub output: [Output<u32>; 6],
}

#[derive(Resources)]
pub struct Children {
    group: Group,
}

#[derive(Resources)]
pub struct Group {
    lanes: [Child<Lane>; 2],
}

pub struct Relay;

impl Reactor for Relay {
    type Interface = Ports;
    type Resources = Children;
    type Config = ();
    fn configure(_: &()) -> Result<Children, Error> {
        Ok(Children {
            group: Group {
                lanes: [Child::new(0)?, Child::new(3)?],
            },
        })
    }
    #[builder_only]
    fn connections(
        ports: &ReactorPorts<Self>,
        children: &ReactorChildren<Self>,
    ) -> impl IntoIterator<Item = Connection> {
        [
            broadcast(&ports.input, &children.group.lanes.input).after(Duration::from_nanos(2)),
            connect(children.group.lanes.output.flatten(), &ports.output)
                .after(Duration::from_nanos(3)),
        ]
    }
}

#[reactions]
impl Relay {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
}

#[derive(Default, Interface)]
pub struct SinkPorts {
    pub input: [Input<u32>; 6],
}

#[derive(Reactor)]
#[reactor(interface=SinkPorts,config=u32)]
pub struct Sink(u32, pub bool);

#[reactions]
impl Sink {
    #[init]
    fn new(value: u32) -> Self {
        Self(value, false)
    }

    #[reaction]
    fn receive(&mut self, #[trigger(input)] inputs: Inputs<u32>, tag: Tag) {
        assert!(!self.1);
        assert_eq!(tag, Tag::new(Duration::from_nanos(5), 0));
        assert!(inputs
            .enumerate_present()
            .map(|(i, v)| (i, *v))
            .eq((0..6).map(|i| (i, self.0 + i as u32))));
        self.1 = true;
    }
}

#[builder_only]
pub fn assemble(app: &mut TopologyBuilder) -> anyhow::Result<()> {
    for (name, value) in [("a", 10), ("b", 20)] {
        let source = app.component::<Source>(&format!("source_{name}"), value)?;
        let relay = app.component::<Relay>(name, ())?;
        let sink = app.component::<Sink>(&format!("sink_{name}"), value)?;
        app.connections([
            connect(&source.ports.out, &relay.ports.input),
            connect(&relay.ports.output, &sink.ports.input),
        ])?;
    }
    Ok(())
}
