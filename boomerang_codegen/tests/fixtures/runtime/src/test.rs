//! Generated setup, resource, report-rejection, and modal ownership evidence.
use super::*;
use boomerang_runtime::execution::application::Steppable;

#[cfg(not(any(
    feature = "reset-case",
    feature = "hosted-case",
    feature = "release-case"
)))]
mod ordinary {
    use super::*;
    use boomerang_runtime::{
        execution::{
            driver::NoClock,
            setup::{ExecutionProfile, Pacing},
        },
        time::ExecutionEpoch,
    };
    #[test]
    fn generated_setup_initializes_two_states_after_validation() {
        INITIALIZERS.store(0, Ordering::SeqCst);
        let profile = ExecutionProfile {
            epoch: ExecutionEpoch(1),
            pacing: Pacing::Logical,
            physical_mapping: false,
            allow_execute_late: false,
        };
        PANIC_INIT.store(2, Ordering::SeqCst);
        extern crate std;
        assert!(
            std::panic::catch_unwind(|| generated::GeneratedApplication::new(profile, NoClock)).is_err()
        );
        assert_eq!(STATE_DROPS.load(Ordering::SeqCst), 1);
        PANIC_INIT.store(0, Ordering::SeqCst);
        INITIALIZERS.store(0, Ordering::SeqCst);
        let mut app = generated::GeneratedApplication::new(profile, NoClock).unwrap();
        assert_eq!(INITIALIZERS.load(Ordering::SeqCst), 2);
        for _ in 0..10000 {
            if app.executed_invocations() == 7 {
                break;
            }
            app.step().unwrap();
        }
        assert_eq!(app.executed_invocations(), 7);
        assert_eq!(MODE_ENTRIES.load(Ordering::SeqCst), 2);
        assert_eq!(TRACE_LEN.load(Ordering::SeqCst), 5);
        let records = core::array::from_fn::<_, 5, _>(|n| TRACE[n].load(Ordering::SeqCst));
        assert_eq!(
            records,
            [
                1u64 << 48,
                2u64 << 48,
                (2u64 << 48) | 7,
                (1u64 << 48) | (1 << 24) | 11,
                (1u64 << 48) | (5 << 24) | 9
            ]
        );
        assert_eq!(DROPS.load(Ordering::SeqCst), 2);
        app.stop(boomerang_runtime::sched::lifecycle::StopRequest::Graceful {
            delay: core::time::Duration::ZERO,
        })
        .unwrap();
        let terminal = loop {
            if let boomerang_runtime::execution::driver::DriverStep::Terminal(terminal) =
                app.step().unwrap()
            {
                break terminal;
            }
        };
        assert_eq!(
            terminal,
            boomerang_runtime::sched::machine::Terminal::Graceful
        );
        assert_eq!(DROPS.load(Ordering::SeqCst), 3);
        drop(app);
        assert_eq!(STATE_DROPS.load(Ordering::SeqCst), 3);
        EXHAUST.store(true, Ordering::SeqCst);
        INITIALIZERS.store(0, Ordering::SeqCst);
        DROPS.store(0, Ordering::SeqCst);
        FIXTURE_SIGNAL.with(|signal| {
            let mut failed = generated::GeneratedApplication::with_platform(
                profile,
                NoClock,
                signal,
                generated::StateFactories::default(),
            )
            .unwrap();
            let mut terminal = None;
            for _ in 0..10000 {
                if let Ok(boomerang_runtime::execution::driver::DriverStep::Terminal(result)) =
                    failed.step()
                {
                    terminal = Some(result);
                    break;
                }
            }
            assert!(matches!(
                terminal,
                Some(boomerang_runtime::sched::machine::Terminal::Failed(_))
            ));
            drop(failed);
        });
        assert_eq!(DROPS.load(Ordering::SeqCst), 23);
        assert_eq!(STATE_DROPS.load(Ordering::SeqCst), 5);
        EXHAUST.store(false, Ordering::SeqCst);
        REJECT_SHUTDOWN.store(true, Ordering::SeqCst);
        INITIALIZERS.store(0, Ordering::SeqCst);
        DROPS.store(0, Ordering::SeqCst);
        let mut rejected = generated::GeneratedApplication::new(profile, NoClock).unwrap();
        while rejected.executed_invocations() < 7 {
            rejected.step().unwrap();
        }
        rejected
            .stop(boomerang_runtime::sched::lifecycle::StopRequest::Graceful {
                delay: core::time::Duration::ZERO,
            })
            .unwrap();
        let mut rejected_report = false;
        let mut ended = false;
        for _ in 0..10000 {
            match rejected.step() {
                Err(_) => {
                    assert_eq!(DROPS.load(Ordering::SeqCst), 4);
                    rejected_report = true;
                }
                Ok(boomerang_runtime::execution::driver::DriverStep::Terminal(result)) => {
                    assert!(matches!(
                        result,
                        boomerang_runtime::sched::machine::Terminal::Failed(_)
                    ));
                    ended = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(rejected_report && ended);
        assert_eq!(DROPS.load(Ordering::SeqCst), 4);
        drop(rejected);
        assert_eq!(DROPS.load(Ordering::SeqCst), 4);
        assert_eq!(STATE_DROPS.load(Ordering::SeqCst), 7);
        REJECT_SHUTDOWN.store(false, Ordering::SeqCst);
    }
}

#[cfg(feature = "release-case")]
#[test]
fn current_port_destruction_precedes_the_next_tag_callback() {
    use boomerang_runtime::{
        error::ExecutionError,
        execution::{
            driver::{DriverStep, NoClock},
            setup::{ExecutionProfile, Pacing},
        },
        sched::machine::Terminal,
        time::ExecutionEpoch,
    };
    // The old execution retains its handle while the new machine starts with empty port rows.
    let profile = ExecutionProfile {
        epoch: ExecutionEpoch(41),
        pacing: Pacing::Logical,
        physical_mapping: false,
        allow_execute_late: false,
    };
    let mut previous_handle = None;
    let mut reused =
        boomerang_runtime::execution::application::instantiate::<generated::Definition, _, _>(
            profile,
            NoClock,
            boomerang_runtime::execution::failure::DeterministicSignal::default(),
            |initialization| {
                let mut bindings = generated::ApplicationBindings::new(
                    initialization,
                    generated::StateFactories {
                        state_first: || crate::release_node::ReleaseNodeState {
                            own: OwnedState(0),
                        },
                    },
                )?;
                previous_handle = Some(generated::preload_port(&mut bindings));
                Ok(bindings)
            },
        )
        .unwrap();
    DELIVERIES.store(0, Ordering::SeqCst);
    for _ in 0..256 {
        reused.step().unwrap();
        if DELIVERIES.load(Ordering::SeqCst) == 1 {
            break;
        }
    }
    assert!(previous_handle.is_some());
    assert_eq!(DELIVERIES.load(Ordering::SeqCst), 1);
    drop(reused);

    FIXTURE_SIGNAL.with(|signal| {
        for value in [0, 1] {
            let profile = ExecutionProfile {
                epoch: ExecutionEpoch(u64::from(value) + 1),
                pacing: Pacing::Logical,
                physical_mapping: false,
                allow_execute_late: false,
            };
            DELIVERIES.store(0, Ordering::SeqCst);
            DROPS.store(0, Ordering::SeqCst);
            let mut app = generated::GeneratedApplication::with_platform(
                profile,
                NoClock,
                signal,
                generated::StateFactories {
                    state_first: || crate::release_node::ReleaseNodeState {
                        own: OwnedState(value),
                    },
                },
            )
            .unwrap();
            let mut terminal = None;
            for _ in 0..256 {
                match app.step() {
                    Ok(DriverStep::Terminal(result)) => {
                        terminal = Some(result);
                        break;
                    }
                    Ok(_) if value == 0 && DELIVERIES.load(Ordering::SeqCst) == 1 => break,
                    Ok(_) | Err(ExecutionError::Platform) => {}
                    Err(error) => panic!("unexpected driver error: {error:?}"),
                }
            }
            assert_eq!(DROPS.load(Ordering::SeqCst), 1);
            if value == 0 {
                assert_eq!(DELIVERIES.load(Ordering::SeqCst), 1);
            } else {
                assert_eq!(terminal, Some(Terminal::Failed(ExecutionError::Platform)));
                assert_eq!(DELIVERIES.load(Ordering::SeqCst), 0);
            }
        }
    });
}

#[cfg(feature = "reset-case")]
mod reset_test {
    use super::*;
    use boomerang_runtime::{
        execution::{
            driver::{DriverStep, NoClock},
            setup::{ExecutionProfile, Pacing},
        },
        time::ExecutionEpoch,
    };
    #[test]
    fn reset_destroys_the_mode_scoped_move_only_value_once() {
        let profile = ExecutionProfile {
            epoch: ExecutionEpoch(1),
            pacing: Pacing::Logical,
            physical_mapping: false,
            allow_execute_late: false,
        };
        let mut app = generated::GeneratedApplication::new(profile, NoClock).unwrap();
        let mut pending = false;
        for _ in 0..10000 {
            if let DriverStep::Pending { .. } = app.step().unwrap() {
                pending = true;
                break;
            }
        }
        assert!(pending);
        assert_eq!(DROPS.load(Ordering::SeqCst), 1);
        assert_eq!(DELIVERIES.load(Ordering::SeqCst), 0);
        assert!(MODE_ENTRIES.load(Ordering::SeqCst) >= 1);
        drop(app);
        assert_eq!(DROPS.load(Ordering::SeqCst), 1);
        assert_eq!(STATE_DROPS.load(Ordering::SeqCst), 1);
    }
}

#[cfg(feature = "hosted-case")]
mod hosted {
    use super::*;
    use boomerang_hosted::RunOutcome;
    use boomerang_runtime::{
        sched::{lifecycle::StopRequest, machine::Terminal},
        time::ExecutionEpoch,
    };
    #[test]
    fn native_run_preserves_pacing_pending_input_and_actual_termination() {
        use boomerang_runtime::{
            error::{AdmissionError, ExecutionError},
            execution::{
                input::InputError,
                setup::{ExecutionProfile, Pacing},
                timing::Clock,
            },
            time::ClockSample,
        };
        struct Sample {
            calls: usize,
            fail: bool,
            wrong_epoch: bool,
        }
        impl Clock for Sample {
            fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
                self.calls += 1;
                if self.fail {
                    return Err(ExecutionError::Timing);
                }
                Ok(ClockSample {
                    epoch: ExecutionEpoch(if self.wrong_epoch { 99 } else { 42 }),
                    elapsed: core::time::Duration::from_nanos(1),
                })
            }
        }
        let profile = ExecutionProfile {
            epoch: ExecutionEpoch(42),
            pacing: Pacing::Logical,
            physical_mapping: true,
            allow_execute_late: false,
        };
        let mut checked = generated::GeneratedApplication::new(
            profile,
            Sample {
                calls: 0,
                fail: true,
                wrong_epoch: false,
            },
        )
        .unwrap();
        for _ in 0..20 {
            let rejected = checked
                .submit_first_action_External_2fnative(Token(1))
                .unwrap_err();
            assert_eq!(rejected.cause, InputError::Clock(ExecutionError::Timing));
            drop(rejected);
        }
        checked.clock_mut().fail = false;
        checked.clock_mut().wrong_epoch = true;
        for _ in 0..20 {
            let rejected = checked
                .submit_first_action_External_2fnative(Token(2))
                .unwrap_err();
            assert_eq!(
                rejected.cause,
                InputError::Admission(AdmissionError::Timing)
            );
            drop(rejected);
        }
        checked.clock_mut().wrong_epoch = false;
        for value in 0..8 {
            checked
                .submit_first_action_External_2fnative(Token(value))
                .unwrap();
        }
        let before = checked.clock_mut().calls;
        let rejected = checked
            .submit_first_action_External_2fnative(Token(9))
            .unwrap_err();
        assert_eq!(
            rejected.cause,
            InputError::Admission(AdmissionError::Capacity)
        );
        assert_eq!(checked.clock_mut().calls, before);
        drop(rejected);
        checked.stop(StopRequest::Abort).unwrap();
        let mut aborted = false;
        for _ in 0..10000 {
            if let boomerang_runtime::execution::driver::DriverStep::Terminal(terminal) =
                checked.step().unwrap()
            {
                assert_eq!(terminal, Terminal::Aborted);
                aborted = true;
                break;
            }
        }
        assert!(aborted);
        let before = checked.clock_mut().calls;
        let rejected = checked
            .submit_first_action_External_2fnative(Token(10))
            .unwrap_err();
        assert_eq!(
            rejected.cause,
            InputError::Admission(AdmissionError::Closed)
        );
        assert_eq!(checked.clock_mut().calls, before);
        drop(rejected);
        drop(checked);
        assert_eq!(DROPS.load(Ordering::SeqCst), 50);
        DROPS.store(0, Ordering::SeqCst);
        STATE_DROPS.store(0, Ordering::SeqCst);
        INITIALIZERS.store(0, Ordering::SeqCst);
        let mut app = native_application(ExecutionEpoch(42)).unwrap();
        let origin = app.clock_mut().origin();
        assert!(
            matches!(boomerang_hosted::run(&mut app).unwrap(), RunOutcome::Pending { wait, .. } if wait.input)
        );
        assert!(
            PHYSICAL_TIME.get().unwrap().duration_since(origin)
                >= core::time::Duration::from_millis(5)
        );
        assert_eq!(app.direct_effects().unwrap()[0].1.commitments, 1);
        app.submit_first_action_External_2fnative(Token(33))
            .unwrap();
        assert!(matches!(
            boomerang_hosted::run(&mut app).unwrap(),
            RunOutcome::Pending { .. }
        ));
        assert_eq!(NATIVE_VALUE.load(Ordering::SeqCst), 33);
        assert_eq!(DROPS.load(Ordering::SeqCst), 1);
        app.stop(StopRequest::Graceful {
            delay: core::time::Duration::ZERO,
        })
        .unwrap();
        assert!(matches!(
            boomerang_hosted::run(&mut app).unwrap(),
            RunOutcome::Terminal(Terminal::Graceful)
        ));
        assert!(matches!(
            boomerang_hosted::run(&mut app).unwrap(),
            RunOutcome::Terminal(Terminal::Graceful)
        ));
        let rejected = app
            .submit_first_action_External_2fnative(Token(44))
            .unwrap_err();
        assert_eq!(rejected.value.0, 44);
        assert_eq!(DROPS.load(Ordering::SeqCst), 1);
        drop(rejected);
        assert_eq!(DROPS.load(Ordering::SeqCst), 2);
        drop(app);
        assert_eq!(STATE_DROPS.load(Ordering::SeqCst), 1);
        FAIL_INPUT.store(true, Ordering::SeqCst);
        let mut failed = native_application(ExecutionEpoch(43)).unwrap();
        assert!(matches!(
            boomerang_hosted::run(&mut failed).unwrap(),
            RunOutcome::Pending { .. }
        ));
        failed
            .submit_first_action_External_2fnative(Token(99))
            .unwrap();
        let operation_error = boomerang_hosted::run(&mut failed).unwrap_err();
        assert_eq!(failed.direct_effects().unwrap()[0].1.commitments, 1);
        assert!(
            matches!(boomerang_hosted::run(&mut failed).unwrap(), RunOutcome::Terminal(Terminal::Failed(cause)) if cause == operation_error)
        );
        assert_eq!(failed.direct_effects().unwrap()[0].1.commitments, 1);
        drop(failed);
        assert_eq!(DROPS.load(Ordering::SeqCst), 4);
        assert_eq!(STATE_DROPS.load(Ordering::SeqCst), 2);
    }
}
