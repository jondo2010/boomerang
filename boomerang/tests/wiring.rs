//! Check nested ports, feedback, fan-out and bank addressing.
#![expect(
    dead_code,
    reason = "Included examples expose CLI entry points that tests bypass."
)]

mod hierarchy {
    include!("../examples/hierarchy.rs");

    #[test]
    fn forwarded_child_output_reaches_both_receivers() -> anyhow::Result<()> {
        let run = execute(Runner::logical())?;
        for path in ["main/print", "main/print2"] {
            assert_eq!(
                run.state::<Print>(path).unwrap().0,
                [(2, Tag::ZERO)],
                "{path}"
            );
        }
        Ok(())
    }
}

mod children {
    include!("../examples/multiple_contained.rs");

    #[test]
    fn parent_writes_both_inputs_of_one_child() -> anyhow::Result<()> {
        let run = execute(Runner::logical())?;
        assert_eq!(
            run.state::<Contained>("main/c").unwrap().0,
            [(42, Tag::ZERO); 2]
        );
        Ok(())
    }
}

mod broadcast {
    include!("../examples/connection_helpers.rs");

    #[test]
    fn connect_broadcast() -> anyhow::Result<()> {
        let run = execute(Runner::logical())?;
        assert!(run.state::<Sink>("sink").unwrap().seen);
        Ok(())
    }
}

mod feedback {
    include!("../examples/cycle.rs");

    #[test]
    fn startup_only_write_breaks_the_reaction_cycle() -> anyhow::Result<()> {
        let run = execute(Runner::logical())?;
        assert!(run.state::<B>("b").unwrap().0);
        Ok(())
    }
}

mod delayed_feedback {
    include!("../examples/enclave_cycle.rs");

    #[test]
    fn delayed_feedback_preserves_the_offset() -> anyhow::Result<()> {
        let run = execute(Runner::logical())?;
        assert_eq!(run.state::<Ping>("ping").unwrap().received, 10);
        assert_eq!(run.state::<Pong>("pong").unwrap().0, 11);
        Ok(())
    }
}

mod ordering {
    include!("../examples/determinism.rs");

    #[test]
    fn direct_and_transitive_inputs_arrive_together() -> anyhow::Result<()> {
        let run = execute(Runner::logical())?;
        assert_eq!(run.state::<Destination>("d").unwrap().0, [2]);
        Ok(())
    }
}

mod loopback {
    include!("../examples/connection_to_self_multiport.rs");

    #[test]
    fn bank_members_loop_back_to_matching_indices() -> anyhow::Result<()> {
        let run = execute(Runner::logical())?;
        for i in 0..NODES {
            assert!(
                run.state::<Node>(&format!("main/nodes[{i}]"))
                    .unwrap()
                    .received
            );
        }
        Ok(())
    }
}

mod sparse {
    include!("../examples/port_bank_reaction.rs");

    #[test]
    fn sparse_inputs_keep_their_indices() -> anyhow::Result<()> {
        let run = execute(Runner::logical())?;
        assert!(run.state::<Sink>("sink").unwrap().seen);
        Ok(())
    }
}

mod addressing {
    include!("../examples/fully_connected_addressable.rs");

    #[test]
    fn selected_lanes_reach_both_destination_banks() -> anyhow::Result<()> {
        let run = execute(Runner::logical())?;
        for bank in ["nodes", "peers"] {
            for i in 0..WIDTH {
                let name = format!("main/{bank}[{i}]");
                assert!(run.state::<Node>(&name).unwrap().received, "{name}");
            }
        }
        Ok(())
    }
}

mod parallel {
    include!("../examples/threading_multiport.rs");

    #[test]
    fn parallel_outputs_join_at_one_tag() -> anyhow::Result<()> {
        let run = execute(Runner::logical())?;
        assert!(run.state::<Destination>("main/destination").unwrap().0 > 0);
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
        type Config = ();
        type Interface = MemberPorts;
        type Resources = ();
        fn configure(_: &()) -> Result<(), Error> {
            Ok(())
        }
        fn interface(_: &()) -> Result<MemberPorts, Error> {
            Ok(MemberPorts {
                input: Input::default(),
                output: Bank::new(1, |_| Output::default()),
            })
        }
    }

    #[reactions]
    impl Member {
        #[init]
        fn new(_: ()) -> Self {
            Self
        }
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
                members: Bank::new(*width, |_| Child::new(()).unwrap()),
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
        let mut app = TopologyBuilder::new("retry")?;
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
