//! Generated new-scheduler applications for chain and fanout measurements.
#![allow(unused_mut)]

//!
//! ## Feature flags
#![doc = document_features::document_features!()]

include!("../declarations.rs");

fn check(state: &State, source: bool) {
    let expected = if source {
        [1, MESSAGES as u64, 0, 1]
    } else {
        [0, 0, MESSAGES as u64, 1]
    };
    assert_eq!(state.calls, expected);
    assert_eq!(state.sum, (0..MESSAGES).map(input).sum::<u64>());
    assert_eq!(state.sent, if source { MESSAGES } else { 0 });
}

include!(concat!(env!("OUT_DIR"), "/applications.rs"));

#[test]
fn generated_graphs_deliver_all_messages_and_shutdown_once() {
    macro_rules! check_graph {
        ($module:ident) => {{
            let mut app = $module::new();
            $module::run(&mut app);
            $module::validate(&app);
        }};
    }
    check_graph!(chain_4);
    check_graph!(chain_16);
    check_graph!(fanout_4);
    check_graph!(fanout_16);
}

#[cfg(test)]
#[test]
fn control_between_fanout_callbacks_observes_the_current_tag() {
    use boomerang_runtime::{
        error::ExecutionError,
        execution::{application::Application, driver::DriverStep, failure::FailureSignal},
        sched::{lifecycle::StopRequest, machine::Terminal},
    };

    for terminal in [
        Terminal::Failed(ExecutionError::Effect),
        Terminal::Aborted,
        Terminal::Graceful,
    ] {
        let mut app = fanout_4::new();
        // The source startup, first send, and first leaf each enter on a separate turn.
        for _ in 0..100 {
            if app.executed_invocations() == 3 {
                break;
            }
            assert!(matches!(app.step().unwrap(), DriverStep::Continue));
        }
        assert_eq!(app.executed_invocations(), 3);
        match terminal {
            Terminal::Failed(error) => app.signal().latch(error),
            Terminal::Aborted => app.stop(StopRequest::Abort).unwrap(),
            Terminal::Graceful => app
                .stop(StopRequest::Graceful {
                    delay: core::time::Duration::ZERO,
                })
                .unwrap(),
            _ => unreachable!(),
        }
        let mut result = None;
        for _ in 0..100 {
            if let DriverStep::Terminal(ended) = app.step().unwrap() {
                result = Some(ended);
                break;
            }
        }
        assert_eq!(result, Some(terminal));
        // Graceful stop finishes this tag and calls all five shutdown reactions.
        assert_eq!(
            app.executed_invocations(),
            if terminal == Terminal::Graceful {
                11
            } else {
                3
            }
        );
    }
}
