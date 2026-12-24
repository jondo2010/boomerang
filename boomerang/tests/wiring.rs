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
        let run = broadcast(Runner::logical())?;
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
        for i in 0..WIDTH {
            assert!(run.state::<Node>(&format!("node{i}")).unwrap().received);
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
        for bank in ["node", "peer"] {
            for i in 0..WIDTH {
                let name = format!("{bank}{i}");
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
        assert!(run.state::<Destination>("b").unwrap().0 > 0);
        Ok(())
    }
}
