//! Exercise checked frame borrows through an independent generated consumer.
#![cfg(feature = "batch-case")]
#![deny(clippy::missing_docs_in_private_items)]

include!("support/invocation.rs");

/// Generated application and fixture setup.
pub mod generated {
    include!(concat!(env!("OUT_DIR"), "/boomerang.rs"));
    include!("support/invocation_setup.rs");

    use runtime::{
        execution::{
            driver::{Bindings, CallbackFrame, CallbackResult, FrameBindings, FrameSession},
            invocation::{ActualInvocation, ImportStatus, Returned},
        },
        sched::machine::Transition,
    };

    #[test]
    fn independent_frames_use_live_machine_tickets_and_return_separate_journals() {
        super::CONCURRENT_STARTS
            .set(super::AtomicU32::new(0))
            .unwrap();
        let (mut machine, mut gate, mut bindings) = invocation_fixture();
        machine.set_batch_width(2).unwrap();
        let mut next_ticket = || {
            (0..1000)
                .find_map(|_| match machine.advance(&mut gate).unwrap() {
                    Transition::Dispatch(ticket) => Some(ticket),
                    Transition::Continue => None,
                    _ => panic!("startup callback did not dispatch"),
                })
                .expect("startup callback")
        };
        let first = next_ticket();
        let second = next_ticket();
        assert_eq!(first.tag(), second.tag());
        assert_ne!(
            machine.image().enclave().reactions()[first.reaction()].reactor(),
            machine.image().enclave().reactions()[second.reaction()].reactor(),
        );

        let (mut first_journal, mut second_journal, first_outcome, second_outcome) = {
            let mut session = bindings.frame_session();
            assert!(session
                .prepare(
                    &machine,
                    &first,
                    ActualInvocation::Handler(first.reaction())
                )
                .is_err());
            let first_frame =
                FrameSession::prepare(&mut session, &machine, &first, ActualInvocation::Body)
                    .unwrap();
            let second_frame = session
                .prepare(&machine, &second, ActualInvocation::Body)
                .unwrap();
            assert!(session
                .prepare(&machine, &first, ActualInvocation::Body)
                .is_err());
            assert!(session
                .prepare(&machine, &second, ActualInvocation::Body)
                .is_err());
            std::thread::scope(|scope| {
                let first = scope.spawn(move || {
                    let mut journal = InvocationJournal::default();
                    let outcome = first_frame.run(&mut journal, &mut |error| panic!("{error:?}"));
                    (journal, outcome)
                });
                let second = scope.spawn(move || {
                    let mut journal = InvocationJournal::default();
                    let outcome = second_frame.invoke(&mut journal);
                    (journal, outcome)
                });
                let (first_journal, first_outcome) = first.join().unwrap();
                let (second_journal, second_outcome) = second.join().unwrap();
                (first_journal, second_journal, first_outcome, second_outcome)
            })
        };

        // Return the second callback first. The machine still imports in dispatch order.
        let second = machine
            .record_return(Returned {
                invocation: second,
                actual: ActualInvocation::Body,
                effect: second_outcome.effect,
                error: None,
            })
            .unwrap();
        let first = machine
            .record_return(Returned {
                invocation: first,
                actual: ActualInvocation::Body,
                effect: first_outcome.effect,
                error: None,
            })
            .unwrap();
        assert!(!first_outcome.failed && !second_outcome.failed);
        assert_eq!(machine.executed_invocations(), 2);
        assert_eq!(
            machine.import_report(&second, &mut []).unwrap(),
            ImportStatus::Waiting,
        );
        bindings
            .frame_result(Some(&mut first_journal))
            .prepare(|error| panic!("{error:?}"))
            .unwrap();
        assert_eq!(bindings.commands().iter().flatten().count(), 3);
        assert_eq!(
            machine.import_report(&first, bindings.commands()).unwrap(),
            ImportStatus::Accepted
        );
        for _ in 0..1000 {
            match machine.advance(&mut gate).unwrap() {
                Transition::Continue => {}
                Transition::Pending(wait) if wait.active_invocation => break,
                _ => panic!("earlier journal failed to settle"),
            }
        }
        bindings
            .frame_result(Some(&mut second_journal))
            .prepare(|error| panic!("{error:?}"))
            .unwrap();
        assert_eq!(bindings.commands().iter().flatten().count(), 0);
        assert_eq!(
            machine.import_report(&second, bindings.commands()).unwrap(),
            ImportStatus::Accepted
        );
    }
}
