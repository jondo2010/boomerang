// Included inside each generated application module.
use runtime::execution::application::Steppable as _;

type App = GeneratedApplication<runtime::execution::driver::NoClock>;

/// Constructs the generated owner outside the execution timer.
pub fn new() -> App {
    GeneratedApplication::new(
        runtime::execution::setup::ExecutionProfile {
            epoch: runtime::time::ExecutionEpoch(1),
            pacing: runtime::execution::setup::Pacing::Logical,
            physical_mapping: false,
            allow_execute_late: false,
        },
        runtime::execution::driver::NoClock,
    )
    .unwrap()
}

/// Executes startup, 32 messages, and graceful shutdown at 33 ns.
pub fn run(app: &mut App) {
    app.stop(runtime::sched::lifecycle::StopRequest::Graceful {
        delay: core::time::Duration::from_nanos(33),
    })
    .unwrap();
    loop {
        match app.step().unwrap() {
            runtime::execution::driver::DriverStep::Continue => {}
            runtime::execution::driver::DriverStep::Terminal(terminal) => {
                assert_eq!(terminal, runtime::sched::machine::Terminal::Graceful);
                break;
            }
            runtime::execution::driver::DriverStep::Pending { .. } => {
                panic!("logical workload requires a platform wait")
            }
        }
    }
}
