use rx::prelude::*;
#[derive(Default, Interface)]
pub struct SourcePorts {
    pub scalar: Output<u32>,
    pub out: [Output<u32>; 3],
}
#[derive(Default)]
enum Scope {
    #[default]
    On,
}
impl rx::Mode for Scope {
    fn name(self) -> &'static str {
        "on"
    }
}
#[derive(rx::Resources)]
pub struct Local {
    modes: rx::Modes<Scope>,
    #[mode(Scope::On)]
    start: rx::Once,
    #[mode(Scope::On)]
    nodes: [rx::Child<Node>; 2],
}
impl Reactor for Source {
    type Interface = SourcePorts;
    type Config = ();
    type Resources = Local;
    fn configure(_: &()) -> Result<Local, rx::Error> {
        Ok(Local {
            modes: Default::default(),
            start: rx::Once(0),
            nodes: [
                rx::Child::new(11)?,
                rx::Child::new(23)?.select::<Alternative>(),
            ],
        })
    }
}
#[derive(Default, Interface)]
pub struct NodePorts {
    stream: Stream,
}
#[derive(Default, Interface)]
pub struct Stream {
    value: Output<u32>,
}
#[derive(Reactor)]
#[reactor(interface=NodePorts,config=u32)]
pub struct Node(pub u32);
#[reactions]
impl Node {
    #[init]
    fn new(value: u32) -> Self {
        Self(value)
    }
    #[reaction(startup)]
    fn start(&self, mut out: rx::Out<u32>) -> ReactionResult {
        out.set(self.0)
    }
}

pub struct Alternative(pub u32);
#[reactions(Node, Alternative)]
impl Alternative {
    #[init]
    fn new(value: u32) -> Self {
        Self(value)
    }
    #[reaction(startup)]
    fn start(&self, mut out: rx::Out<u32>) -> ReactionResult {
        out.set(self.0 + 1)
    }
}
pub struct Source(pub bool);
#[reactions]
impl Source {
    #[init]
    fn new(_: ()) -> Self {
        Self(false)
    }
    #[mode(Scope::On)]
    #[reaction]
    fn collect(&mut self, #[trigger(nodes.stream.value)] inputs: Inputs<u32>) {
        assert!(inputs.enumerate_present().eq([(0, &11), (1, &24)]));
        self.0 = true;
    }
    #[mode(Scope::On)]
    #[reaction(start)]
    fn publish(
        &self,
        #[write(out)] mut out: Outputs<u32>,
        mut scalar: rx::Out<u32>,
    ) -> ReactionResult {
        scalar.set(4)?;
        out.set(0, 1)?;
        out.set(2, 2)
    }
}
#[derive(Default, Interface)]
pub struct SinkPorts {
    pub input: [Input<u32>; 3],
}
#[derive(Reactor)]
#[reactor(interface=SinkPorts)]
pub struct Sink(pub bool);
#[reactions]
impl Sink {
    #[init]
    fn new(_: ()) -> Self {
        Self(false)
    }
    #[reaction]
    fn observe(&mut self, #[trigger(input)] input: Inputs<u32>) {
        assert!(!self.0);
        assert_eq!(input.width(), 3);
        assert!(input.enumerate_present().eq([(0, &1), (2, &2)]));
        self.0 = true;
    }
}
