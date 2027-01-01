//! Check nested ports, feedback, fan-out and bank addressing.
use boomerang::prelude::*;
use boomerang_util::runner::Runner;

#[derive(Default, Reactor)]
#[interface(out: Output<i32>)]
struct Source;

#[reactions]
impl Source {
    #[reaction(startup)]
    fn send(&self, mut out: Out<i32>) -> ReactionResult {
        out.set(1)
    }
}

#[derive(Default, Reactor)]
#[interface(input: Input<i32>, out: Output<i32>)]
struct Increment;

#[reactions]
impl Increment {
    #[reaction]
    fn forward(&self, input: &i32, mut out: Out<i32>) -> ReactionResult {
        out.set(input + 1)
    }
}

#[derive(Default, Reactor)]
#[interface(input: Input<i32>)]
struct Sink(Vec<(i32, Tag)>);

#[reactions]
impl Sink {
    #[reaction]
    fn receive(&mut self, input: &i32, tag: Tag) {
        self.0.push((*input, tag));
    }
}

mod hierarchy {
    use super::*;

    #[derive(Default, Reactor)]
    #[interface(input: Input<i32>, a: Output<i32>, b: Output<i32>)]
    #[children(step: Increment)]
    #[connections(
        connect(&ports.input, &children.step.input),
        connect(&children.step.out, &ports.a),
        connect(&children.step.out, &ports.b),
    )]
    struct Forward;

    #[reactions]
    impl Forward {}

    #[derive(Default, Reactor)]
    #[children(source: Source, forward: Forward, left: Sink, right: Sink)]
    #[connections(
        connect(&children.source.out, &children.forward.input),
        connect(&children.forward.a, &children.left.input),
        connect(&children.forward.b, &children.right.input),
    )]
    struct Root;

    #[reactions]
    impl Root {}

    #[test]
    fn forwarded_child_output_reaches_both_receivers() -> anyhow::Result<()> {
        let mut app = ApplicationBuilder::immediate("hierarchy")?;
        app.component::<Root>("main", ())?;
        let run = Runner::logical().run(app.finish()?)?;
        for path in ["main/left", "main/right"] {
            assert_eq!(
                run.state::<Sink>(path).unwrap().0,
                [(2, Tag::ZERO)],
                "{path}"
            );
        }
        Ok(())
    }
}

mod children {
    use super::*;

    #[derive(Default, Reactor)]
    #[interface(a: Input<i32>, b: Input<i32>, start: Output<i32>)]
    struct ChildState(Vec<(i32, Tag)>);

    #[reactions]
    impl ChildState {
        #[reaction(startup)]
        fn start(&self, mut out: Out<i32>) -> ReactionResult {
            out.set(42)
        }

        #[reaction]
        fn first(&mut self, #[trigger(a)] value: &i32, tag: Tag) {
            self.0.push((*value, tag));
        }

        #[reaction]
        fn second(&mut self, #[trigger(b)] value: &i32, tag: Tag) {
            self.0.push((*value, tag));
        }
    }

    #[derive(Default, Reactor)]
    #[children(child: ChildState)]
    struct Parent;

    #[reactions]
    impl Parent {
        #[reaction]
        fn relay(
            &self,
            #[trigger(child.start)] value: &i32,
            #[write(child.a)] mut a: Out<i32>,
            #[write(child.b)] mut b: Out<i32>,
        ) -> ReactionResult {
            a.set(*value)?;
            b.set(*value)
        }
    }

    #[test]
    fn parent_writes_both_inputs_of_one_child() -> anyhow::Result<()> {
        let mut app = ApplicationBuilder::immediate("children")?;
        app.component::<Parent>("main", ())?;
        let run = Runner::logical().run(app.finish()?)?;
        assert_eq!(
            run.state::<ChildState>("main/child").unwrap().0,
            [(42, Tag::ZERO); 2]
        );
        Ok(())
    }
}

mod feedback {
    use super::*;

    #[derive(Default, Reactor)]
    #[interface(input: Input<i32>, out: Output<i32>)]
    struct Start(Vec<i32>);

    #[reactions]
    impl Start {
        #[reaction(startup)]
        fn send(&self, mut out: Out<i32>) -> ReactionResult {
            out.set(1)
        }

        #[reaction]
        fn receive(&mut self, input: &i32) {
            self.0.push(*input);
        }
    }

    #[test]
    fn startup_only_write_breaks_the_reaction_cycle() -> anyhow::Result<()> {
        let mut app = ApplicationBuilder::immediate("feedback")?;
        let a = app.component::<Start>("a", ())?;
        let b = app.component::<Increment>("b", ())?;
        app.connections([
            connect(&a.ports.out, &b.ports.input),
            connect(&b.ports.out, &a.ports.input),
        ])?;
        let run = Runner::logical().run(app.finish()?)?;
        assert_eq!(run.state::<Start>("a").unwrap().0, [2]);
        Ok(())
    }
}

mod delayed_feedback {
    use super::*;
    use std::time::Duration;

    #[derive(Default, Reactor)]
    #[interface(input: Input<i32>, output: Output<i32>)]
    #[resources(tick: Timer = Timer::every(Duration::from_millis(100)))]
    struct Ping {
        sent: i32,
        received: i32,
    }

    #[reactions]
    impl Ping {
        #[reaction(tick)]
        fn send(&mut self, mut output: Out<i32>) -> ReactionResult {
            output.set(self.sent)?;
            self.sent += 1;
            Ok(())
        }

        #[reaction]
        fn receive(&mut self, input: &i32, tag: Tag) {
            assert_eq!(*input, self.received);
            assert_eq!(
                tag.offset(),
                Duration::from_millis(50 + 100 * (*input as u64))
            );
            self.received += 1;
        }
    }

    #[derive(Default, Reactor)]
    #[interface(input: Input<i32>, output: Output<i32>)]
    struct Pong(i32);

    #[reactions]
    impl Pong {
        #[reaction]
        fn reply(&mut self, input: &i32, tag: Tag, mut output: Out<i32>) -> ReactionResult {
            assert_eq!(*input, self.0);
            assert_eq!(tag.offset(), Duration::from_millis(100 * (*input as u64)));
            self.0 += 1;
            output.set(*input)
        }
    }

    #[test]
    fn delayed_feedback_preserves_the_offset() -> anyhow::Result<()> {
        let mut app = ApplicationBuilder::immediate("delayed")?;
        let ping = app.component::<Ping>("ping", ())?;
        let pong = app.component::<Pong>("pong", ())?;
        app.connections([
            connect(&ping.ports.output, &pong.ports.input),
            connect(&pong.ports.output, &ping.ports.input).after(Duration::from_millis(50)),
        ])?;
        let run = Runner::logical()
            .with_timeout(Duration::from_secs(1))
            .run(app.finish()?)?;
        assert_eq!(run.state::<Ping>("ping").unwrap().received, 10);
        assert_eq!(run.state::<Pong>("pong").unwrap().0, 11);
        Ok(())
    }
}

mod ordering {
    use super::*;

    #[derive(Default, Reactor)]
    #[interface(direct: Input<i32>, indirect: Input<i32>)]
    struct Pair(Vec<(Option<i32>, Option<i32>)>);

    #[reactions]
    impl Pair {
        #[reaction]
        fn receive(
            &mut self,
            #[trigger(direct)] a: Option<&i32>,
            #[trigger(indirect)] b: Option<&i32>,
        ) {
            self.0.push((a.copied(), b.copied()));
        }
    }

    #[test]
    fn direct_and_transitive_inputs_arrive_together() -> anyhow::Result<()> {
        let mut app = ApplicationBuilder::immediate("ordering")?;
        let source = app.component::<Source>("source", ())?;
        let first = app.component::<Increment>("first", ())?;
        let second = app.component::<Increment>("second", ())?;
        let sink = app.component::<Pair>("sink", ())?;
        app.connections([
            connect(&source.ports.out, &sink.ports.direct),
            connect(&source.ports.out, &first.ports.input),
            connect(&first.ports.out, &second.ports.input),
            connect(&second.ports.out, &sink.ports.indirect),
        ])?;
        let run = Runner::logical().run(app.finish()?)?;
        assert_eq!(run.state::<Pair>("sink").unwrap().0, [(Some(1), Some(3))]);
        Ok(())
    }
}

#[derive(Default, Reactor)]
#[interface(out: [Output<i32>; N])]
struct BankSource<const N: usize>;

#[reactions]
impl<const N: usize> BankSource<N> {
    #[reaction(startup)]
    fn send(&self, #[write(out)] mut out: Outputs<i32>) -> ReactionResult {
        for i in 0..N {
            out.set(i, i as i32)?;
        }
        Ok(())
    }
}

#[derive(Default, Reactor)]
#[interface(input: [Input<i32>; N])]
struct BankSink<const N: usize>(Vec<(Tag, Vec<i32>)>);

#[reactions]
impl<const N: usize> BankSink<N> {
    #[reaction]
    fn receive(&mut self, tag: Tag, #[trigger(input)] input: Inputs<i32>) {
        self.0
            .push((tag, input.enumerate_present().map(|(_, v)| *v).collect()));
    }
}

#[test]
fn connect_broadcast() -> anyhow::Result<()> {
    let mut app = ApplicationBuilder::immediate("broadcast")?;
    let source = app.component::<Source>("source", ())?;
    let sink = app.component::<BankSink<3>>("sink", ())?;
    app.connections([broadcast(&source.ports.out, &sink.ports.input)])?;
    let run = Runner::logical().run(app.finish()?)?;
    assert_eq!(
        run.state::<BankSink<3>>("sink").unwrap().0,
        [(Tag::ZERO, vec![1; 3])]
    );
    Ok(())
}

mod parallel {
    use super::*;

    #[derive(Default, Reactor)]
    #[children(source: BankSource<4>, workers: [Increment; 4], sink: BankSink<4>)]
    #[connections(
        connect(&children.source.out, &children.workers.input),
        connect(&children.workers.out, &children.sink.input),
    )]
    struct Pipeline;

    #[reactions]
    impl Pipeline {}

    #[test]
    fn parallel_outputs_join_at_one_tag() -> anyhow::Result<()> {
        let mut app = ApplicationBuilder::immediate("parallel")?;
        app.component::<Pipeline>("main", ())?;
        let run = Runner::logical().run(app.finish()?)?;
        assert_eq!(
            run.state::<BankSink<4>>("main/sink").unwrap().0,
            [(Tag::ZERO, vec![1, 2, 3, 4])]
        );
        Ok(())
    }
}

const WIDTH: usize = 4;

// Each test supplies the values to publish on startup. None leaves a lane absent.
type Lanes = [Option<i32>; WIDTH];

#[derive(Reactor)]
#[reactor(config = Lanes)]
#[interface(input: [Input<i32>; WIDTH], output: [Output<i32>; WIDTH])]
struct Node {
    values: Lanes,
    received: Vec<Lanes>,
}

#[reactions]
impl Node {
    #[init]
    fn new(values: Lanes) -> Self {
        Self {
            values,
            received: Vec::new(),
        }
    }

    #[reaction(startup)]
    fn send(&self, #[write(output)] mut output: Outputs<i32>) -> ReactionResult {
        for (i, value) in self.values.iter().enumerate() {
            if let Some(value) = value {
                output.set(i, *value)?;
            }
        }
        Ok(())
    }

    #[reaction]
    fn receive(&mut self, #[trigger(input)] input: Inputs<i32>) {
        let mut values = [None; WIDTH];
        for (i, value) in input.enumerate_present() {
            values[i] = Some(*value);
        }
        self.received.push(values);
    }
}

mod loopback {
    use super::*;

    #[derive(Reactor)]
    #[reactor(config = [Lanes; 3])]
    #[children(nodes: [Node; 3] = *config)]
    #[connections(connect(&children.nodes.output, &children.nodes.input))]
    struct Loopback;

    #[reactions]
    impl Loopback {
        #[init]
        fn new(_: [Lanes; 3]) -> Self {
            Self
        }
    }

    #[test]
    fn bank_members_loop_back_to_matching_indices() -> anyhow::Result<()> {
        let mut app = ApplicationBuilder::immediate("loopback")?;
        let values = std::array::from_fn(|i| std::array::from_fn(|j| Some((i * WIDTH + j) as i32)));
        app.component::<Loopback>("main", values)?;
        let run = Runner::logical().run(app.finish()?)?;
        for (i, expected) in values.into_iter().enumerate() {
            let node = run.state::<Node>(&format!("main/nodes[{i}]")).unwrap();
            assert_eq!(node.received, [expected]);
        }
        Ok(())
    }
}

mod addressing {
    use super::*;

    #[derive(Resources)]
    struct Children {
        nodes: [Child<Node>; WIDTH],
        peers: [Child<Node>; WIDTH],
    }

    fn node_bank() -> Result<[Child<Node>; WIDTH], Error> {
        let node = |i: usize| {
            let mut lanes = [None; WIDTH];
            lanes[(i + 1) % WIDTH] = Some(i as i32);
            Child::new(lanes)
        };
        Ok([node(0)?, node(1)?, node(2)?, node(3)?])
    }

    #[derive(Default)]
    struct Network;

    impl Reactor for Network {
        type Config = ();
        type Interface = ();
        type Resources = Children;

        fn configure(_: &()) -> Result<Children, Error> {
            Ok(Children {
                nodes: node_bank()?,
                peers: node_bank()?,
            })
        }

        fn connections(
            _: &ReactorPorts<Self>,
            children: &ReactorChildren<Self>,
        ) -> impl IntoIterator<Item = Connection> {
            (0..WIDTH).flat_map(move |i| {
                (0..WIDTH).flat_map(move |j| {
                    let out = &children.nodes[i].output[j];
                    [
                        connect(out, &children.peers[j].input[i]),
                        connect(out, &children.nodes[j].input[i]),
                    ]
                })
            })
        }
    }

    #[reactions]
    impl Network {}

    #[test]
    fn selected_lanes_reach_both_destination_banks() -> anyhow::Result<()> {
        let mut app = ApplicationBuilder::immediate("addressing")?;
        app.component::<Network>("main", ())?;
        let run = Runner::logical().run(app.finish()?)?;
        for bank in ["nodes", "peers"] {
            for i in 0..WIDTH {
                let name = format!("main/{bank}[{i}]");
                let previous = (i + WIDTH - 1) % WIDTH;
                let mut expected = [None; WIDTH];
                expected[previous] = Some(previous as i32);
                assert_eq!(
                    run.state::<Node>(&name).unwrap().received,
                    [expected],
                    "{name}"
                );
            }
        }
        Ok(())
    }
}

mod sparse {
    use super::*;

    #[derive(Default, Interface)]
    struct SinkPorts {
        input: Bank<Input<i32>>,
    }

    struct Sink {
        seen: bool,
    }

    impl Reactor for Sink {
        type Config = usize;
        type Resources = ();
        type Interface = SinkPorts;
        fn configure(_: &usize) -> Result<(), Error> {
            Ok(())
        }
        fn interface(width: &usize) -> Result<SinkPorts, Error> {
            Ok(SinkPorts {
                input: Bank::new(*width, |_| Input::default()),
            })
        }
    }

    #[reactions]
    impl Sink {
        #[init]
        fn new(_: usize) -> Self {
            Self { seen: false }
        }
        #[reaction]
        fn receive(&mut self, #[trigger(input)] input: Inputs<i32>) {
            assert!(!self.seen);
            assert_eq!(input.width(), 12);
            let values = input
                .enumerate_present()
                .map(|(i, x)| (i, *x))
                .collect::<Vec<_>>();
            assert_eq!(values, [(0, 0), (2, 1), (10, 2)]);

            self.seen = true;
        }
    }

    #[test]
    fn sparse_inputs_keep_their_indices() -> anyhow::Result<()> {
        let mut app = ApplicationBuilder::immediate("sparse")?;
        let source = app.component::<BankSource<3>>("source", ())?;
        let sink = app.component::<Sink>("sink", 12)?;
        let inputs = [0, 2, 10].map(|i| &sink.ports.input[i]);
        app.connections([connect(&source.ports.out, &inputs)])?;
        let run = Runner::logical().run(app.finish()?)?;
        assert!(run.state::<Sink>("sink").unwrap().seen);
        Ok(())
    }
}

mod dynamic {
    use boomerang::prelude::*;

    #[derive(Interface)]
    struct Ports<const N: usize> {
        input: Input<u32>,
        output: [Output<u32>; N],
    }

    impl<const N: usize> Default for Ports<N> {
        fn default() -> Self {
            Self {
                input: Input::default(),
                output: std::array::from_fn(|_| Output::default()),
            }
        }
    }

    #[derive(Default, Interface)]
    struct MemberPorts {
        input: Input<u32>,
        output: Bank<Output<u32>>,
    }

    struct Member;

    impl Reactor for Member {
        type Config = usize;
        type Interface = MemberPorts;
        type Resources = ();
        fn configure(_: &usize) -> Result<(), Error> {
            Ok(())
        }
        fn interface(width: &usize) -> Result<MemberPorts, Error> {
            if *width == 0 {
                return Err("empty output bank");
            }
            Ok(MemberPorts {
                input: Input::default(),
                output: Bank::new(*width, |_| Output::default()),
            })
        }
    }

    #[reactions]
    impl Member {
        #[init]
        fn new(_: usize) -> Self {
            Self
        }
    }

    #[derive(Reactor)]
    #[reactor(config = [usize; N])]
    #[children(members: [Member; N] = *config)]
    #[resources(opaque: Opaque = Opaque)]
    struct FixedRouter<const N: usize>;

    #[test]
    fn child_interface_error_reaches_the_parent() {
        assert_eq!(
            FixedRouter::<2>::configure(&[1, 0]).err(),
            Some("empty output bank")
        );
    }

    struct Opaque;
    impl boomerang::Resource for Opaque {
        fn visit(&self, _: &mut dyn boomerang::Visitor) {}
    }

    #[derive(Resources)]
    struct Group {
        opaque: Opaque,
        members: Bank<Child<Member>>,
    }

    struct Router;
    impl Reactor for Router {
        type Interface = Ports<2>;
        type Resources = Group;
        type Config = usize;
        fn configure(width: &usize) -> Result<Group, Error> {
            Ok(Group {
                opaque: Opaque,
                members: Bank::new(*width, |_| Child::new(1).unwrap()),
            })
        }
        fn connections(
            ports: &ReactorPorts<Self>,
            children: &ReactorChildren<Self>,
        ) -> impl IntoIterator<Item = Connection> {
            [
                broadcast(&ports.input, &children.members.input),
                connect(children.members.output.flatten(), &ports.output),
            ]
        }
    }
    #[reactions]
    impl Router {
        #[init]
        fn new(_: usize) -> Self {
            Self
        }
    }

    #[test]
    fn width_mismatch_leaves_the_instance_name_available() -> anyhow::Result<()> {
        let mut app = ApplicationBuilder::immediate("retry")?;
        let error = app
            .component::<Router>("router", 3)
            .err()
            .expect("unequal widths");
        assert!(
            error.to_string().contains("source 3, destination 2"),
            "{error}"
        );
        app.component::<Router>("router", 2)?;
        assert_eq!(app.finish()?.topology().connections().count(), 4);
        Ok(())
    }
}
