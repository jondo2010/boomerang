//! Actual authored application process with separate setup and execution measurements.
use boomerang_runtime::{
    execution::{
        application::Steppable,
        driver::{DriverStep, NoClock},
        setup::{ExecutionProfile, Pacing},
        timing::Clock,
    },
    sched::{lifecycle::StopRequest, machine::Terminal},
    time::ExecutionEpoch,
};
use generated_runtime::{generated, *};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

/// Count allocator calls only inside explicitly measured application boundaries.
struct Allocator;
/// Measurement state never enters scheduler storage.
static MEASURE: AtomicBool = AtomicBool::new(false);
/// Allocation and reallocation calls inside the selected boundary.
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if MEASURE.load(Ordering::SeqCst) {
            ALLOCATIONS.fetch_add(1, Ordering::SeqCst);
        }
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        System.dealloc(pointer, layout);
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if MEASURE.load(Ordering::SeqCst) {
            ALLOCATIONS.fetch_add(1, Ordering::SeqCst);
        }
        System.realloc(pointer, layout, size)
    }
}
#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

/// Enable a fresh allocation observation without allocating its own records.
fn begin() {
    ALLOCATIONS.store(0, Ordering::SeqCst);
    MEASURE.store(true, Ordering::SeqCst);
}
/// End an observation before printing process evidence.
fn end() -> usize {
    MEASURE.store(false, Ordering::SeqCst);
    ALLOCATIONS.load(Ordering::SeqCst)
}
/// Use the S2 logical reference profile without native time.
fn profile() -> ExecutionProfile {
    ExecutionProfile {
        epoch: ExecutionEpoch(42),
        pacing: Pacing::Logical,
        physical_mapping: false,
        allow_execute_late: false,
    }
}
/// Drain production turns until the authored callbacks produce the required records.
#[cfg(any(
    feature = "timer-case",
    feature = "modal-case",
    feature = "history-case",
    feature = "deadline-case"
))]
fn records<C: Clock>(application: &mut generated::GeneratedApplication<C>, expected: usize) {
    for _ in 0..10000 {
        if TRACE_LEN.load(Ordering::SeqCst) as usize >= expected {
            return;
        }
        application.step().unwrap();
    }
    panic!("authored callbacks did not produce the required records");
}
/// Stop through the actual lifecycle and require its retained terminal classification.
fn stop<C: Clock>(application: &mut generated::GeneratedApplication<C>) {
    application
        .stop(StopRequest::Graceful {
            delay: core::time::Duration::ZERO,
        })
        .unwrap();
    for _ in 0..10000 {
        if let DriverStep::Terminal(terminal) = application.step().unwrap() {
            assert_eq!(terminal, Terminal::Graceful);
            assert!(matches!(
                application.step().unwrap(),
                DriverStep::Terminal(Terminal::Graceful)
            ));
            return;
        }
    }
    panic!("shutdown did not reach terminal state");
}
/// Compare fixed semantic records without duplicating scheduling logic.
#[cfg(not(any(feature = "hosted-case", feature = "reset-case")))]
fn check(expected: &[(u32, u64, u64, u32)]) {
    assert_eq!(TRACE_LEN.load(Ordering::SeqCst) as usize, expected.len());
    for (index, &(state, offset, microstep, value)) in expected.iter().enumerate() {
        assert_eq!(
            TRACE[index].load(Ordering::SeqCst),
            (u64::from(state) << 48) | (offset << 24) | (microstep << 16) | u64::from(value)
        );
    }
}
/// Print semantic identities and tags after bounded execution measurement ends.
fn evidence(case: &str, setup: usize, steady: usize) {
    assert_eq!(steady, 0, "bounded execution allocated");
    println!("ALLOC setup={setup} steady={steady}");
    for record in TRACE.iter().take(TRACE_LEN.load(Ordering::SeqCst) as usize) {
        let record = record.load(Ordering::SeqCst);
        println!(
            "TRACE {case}/state{} tag={}:{} value={}",
            record >> 48,
            (record >> 24) & 0xffffff,
            (record >> 16) & 0xff,
            record & 0xffff
        );
    }
    println!(
        "OWNERS initializers={} state_drops={} payload_drops={}",
        INITIALIZERS.load(Ordering::SeqCst),
        STATE_DROPS.load(Ordering::SeqCst),
        DROPS.load(Ordering::SeqCst)
    );
    println!("PROCESS_OK {case} terminal=Graceful");
}

/// A deterministic clock places deadline selection strictly after its threshold.
#[cfg(feature = "deadline-case")]
struct Late;
#[cfg(feature = "deadline-case")]
impl Clock for Late {
    fn sample(
        &mut self,
    ) -> Result<boomerang_runtime::time::ClockSample, boomerang_runtime::error::ExecutionError>
    {
        Ok(boomerang_runtime::time::ClockSample {
            epoch: ExecutionEpoch(42),
            elapsed: core::time::Duration::from_nanos(10),
        })
    }
}

fn main() {
    let command = std::env::args().nth(1).unwrap_or_else(|| "trace".into());
    if command == "invalid-profile" {
        let selected = ExecutionProfile {
            allow_execute_late: true,
            ..profile()
        };
        assert!(generated::GeneratedApplication::new(selected, NoClock).is_err());
        assert_eq!(INITIALIZERS.load(Ordering::SeqCst), 0);
        eprintln!("SETUP_REJECTED {command} initializers=0");
        std::process::exit(23);
    }
    execute(&command);
}

#[cfg(all(
    not(feature = "timer-case"),
    not(feature = "modal-case"),
    not(feature = "history-case"),
    not(feature = "deadline-case"),
    not(feature = "hosted-case"),
    not(feature = "reset-case")
))]
fn execute(_: &str) {
    begin();
    let mut app = generated::GeneratedApplication::new(profile(), NoClock).unwrap();
    let setup = end();
    begin();
    for _ in 0..10000 {
        if app.executed_invocations() == 7 {
            break;
        }
        app.step().unwrap();
    }
    check(&[
        (1, 0, 0, 0),
        (2, 0, 0, 0),
        (2, 0, 0, 7),
        (1, 1, 0, 11),
        (1, 5, 0, 9),
    ]);
    stop(&mut app);
    check(&[
        (1, 0, 0, 0),
        (2, 0, 0, 0),
        (2, 0, 0, 7),
        (1, 1, 0, 11),
        (1, 5, 0, 9),
        (1, 5, 1, 99),
        (2, 5, 1, 99),
    ]);
    drop(app);
    let steady = end();
    assert_eq!(DROPS.load(Ordering::SeqCst), 3);
    evidence("connected", setup, steady);
}
#[cfg(feature = "timer-case")]
fn execute(_: &str) {
    begin();
    let mut app = generated::GeneratedApplication::new(profile(), NoClock).unwrap();
    let setup = end();
    begin();
    records(&mut app, 4);
    check(&[(1, 0, 0, 0), (1, 0, 1, 9), (1, 5, 0, 5), (1, 10, 0, 5)]);
    stop(&mut app);
    check(&[
        (1, 0, 0, 0),
        (1, 0, 1, 9),
        (1, 5, 0, 5),
        (1, 10, 0, 5),
        (1, 10, 1, 99),
    ]);
    drop(app);
    let steady = end();
    assert_eq!(DROPS.load(Ordering::SeqCst), 1);
    evidence("periodic", setup, steady);
}
#[cfg(feature = "modal-case")]
fn execute(_: &str) {
    begin();
    let mut app = generated::GeneratedApplication::new(profile(), NoClock).unwrap();
    let setup = end();
    begin();
    records(&mut app, 3);
    check(&[(1, 5, 0, 5), (1, 10, 0, 5), (1, 12, 0, 5)]);
    stop(&mut app);
    drop(app);
    let steady = end();
    evidence("modal-reset", setup, steady);
}
#[cfg(feature = "history-case")]
fn execute(_: &str) {
    begin();
    let mut app = generated::GeneratedApplication::new(profile(), NoClock).unwrap();
    let setup = end();
    begin();
    records(&mut app, 4);
    check(&[(1, 0, 0, 0), (1, 5, 0, 1), (1, 10, 0, 2), (1, 15, 0, 17)]);
    stop(&mut app);
    drop(app);
    let steady = end();
    assert_eq!(DROPS.load(Ordering::SeqCst), 1);
    evidence("history", setup, steady);
}
#[cfg(feature = "deadline-case")]
fn execute(_: &str) {
    let mut selected = profile();
    selected.physical_mapping = true;
    begin();
    let mut app = generated::GeneratedApplication::new(selected, Late).unwrap();
    let setup = end();
    begin();
    records(&mut app, 1);
    check(&[(1, 0, 0, 88)]);
    assert_eq!(app.executed_invocations(), 1);
    assert_eq!(app.direct_effects().unwrap()[0].1.commitments, 1);
    stop(&mut app);
    drop(app);
    let steady = end();
    println!("DEADLINE original=body actual=handler commitments=1 invocations=1");
    evidence("deadline", setup, steady);
}
#[cfg(feature = "reset-case")]
fn execute(_: &str) {
    begin();
    let mut app = generated::GeneratedApplication::new(profile(), NoClock).unwrap();
    let setup = end();
    begin();
    for _ in 0..10000 {
        if matches!(app.step().unwrap(), DriverStep::Pending { .. }) {
            break;
        }
    }
    assert_eq!(DELIVERIES.load(Ordering::SeqCst), 0);
    assert_eq!(DROPS.load(Ordering::SeqCst), 1);
    stop(&mut app);
    drop(app);
    let steady = end();
    evidence("reset-ownership", setup, steady);
}
#[cfg(feature = "hosted-case")]
fn execute(command: &str) {
    use boomerang_hosted::RunOutcome;
    begin();
    let mut app = native_application(ExecutionEpoch(42)).unwrap();
    let setup = end();
    let origin = app.clock_mut().origin();
    begin();
    assert!(
        matches!(boomerang_hosted::run(&mut app).unwrap(), RunOutcome::Pending { wait, .. } if wait.input)
    );
    assert!(
        PHYSICAL_TIME.get().unwrap().duration_since(origin) >= core::time::Duration::from_millis(5)
    );
    assert_eq!(app.direct_effects().unwrap()[0].1.commitments, 1);
    FAIL_INPUT.store(command == "failure", Ordering::SeqCst);
    app.submit_first_action_External_2fnative(Token(33))
        .unwrap();
    if command == "failure" {
        let cause = boomerang_hosted::run(&mut app).unwrap_err();
        assert!(
            matches!(boomerang_hosted::run(&mut app).unwrap(), RunOutcome::Terminal(Terminal::Failed(retained)) if retained == cause)
        );
        assert_eq!(app.direct_effects().unwrap()[0].1.commitments, 1);
        drop(app);
        let steady = end();
        assert_eq!(steady, 0);
        eprintln!("PROCESS_FAILED terminal=Failed commitments=1 initializers={} payload_drops={} setup={setup} steady={steady}", INITIALIZERS.load(Ordering::SeqCst), DROPS.load(Ordering::SeqCst));
        std::process::exit(24);
    }
    assert!(matches!(
        boomerang_hosted::run(&mut app).unwrap(),
        RunOutcome::Pending { .. }
    ));
    assert_eq!(NATIVE_VALUE.load(Ordering::SeqCst), 33);
    stop(&mut app);
    drop(app);
    let steady = end();
    println!("NATIVE input=33 commitments=1 paced=true");
    evidence("native", setup, steady);
}
