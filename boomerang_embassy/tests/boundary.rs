use std::{
    cell::Cell,
    future::Future,
    pin::pin,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    task::{Context, Poll, Wake, Waker},
    time::Duration,
};

use boomerang_embassy::{run, EmbassyClock, EmbassySignal};
use boomerang_runtime::{
    error::ExecutionError,
    execution::{
        application::Application,
        driver::DriverStep,
        failure::{FailureSignal, WaitRegistration},
        timing::Clock,
    },
    sched::{
        lifecycle::StopRequest,
        machine::{Terminal, WaitSet},
    },
    time::{ClockSample, ExecutionEpoch},
};
use embassy_time::{Instant, MockDriver};

mod support;

static TIME_LOCK: Mutex<()> = Mutex::new(());
const EPOCH: ExecutionEpoch = ExecutionEpoch(7);

#[derive(Default)]
struct Wakes(AtomicUsize);
impl Wake for Wakes {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}
fn waker() -> (Arc<Wakes>, Waker) {
    let wakes = Arc::new(Wakes::default());
    let waker = Waker::from(wakes.clone());
    (wakes, waker)
}
fn sample(elapsed: Duration) -> ClockSample {
    ClockSample {
        epoch: EPOCH,
        elapsed,
    }
}

#[test]
fn deadlines_round_fractional_ticks_up() {
    let clock = EmbassyClock::with_origin(EPOCH, Instant::from_ticks(91));
    for (nanoseconds, ticks) in [(0, 0), (1, 1), (999, 1), (1_000, 1), (1_001, 2)] {
        assert_eq!(
            clock.deadline(sample(Duration::from_nanos(nanoseconds))),
            Ok(Instant::from_ticks(91 + ticks))
        );
    }
}

#[test]
fn deadlines_reject_foreign_epochs_and_both_overflows() {
    let clock = EmbassyClock::with_origin(EPOCH, Instant::from_ticks(1));
    assert_eq!(
        clock.deadline(ClockSample {
            epoch: ExecutionEpoch(8),
            elapsed: Duration::ZERO
        }),
        Err(ExecutionError::Timing)
    );
    assert_eq!(
        clock.deadline(sample(Duration::MAX)),
        Err(ExecutionError::Timing)
    );
    let clock = EmbassyClock::with_origin(EPOCH, Instant::MAX);
    assert_eq!(
        clock.deadline(sample(Duration::from_nanos(1))),
        Err(ExecutionError::Timing)
    );
    assert_eq!(clock.deadline(sample(Duration::ZERO)), Ok(Instant::MAX));
}

#[test]
fn samples_preserve_the_captured_or_shared_origin() {
    let _guard = TIME_LOCK.lock().unwrap();
    MockDriver::get().reset();
    MockDriver::get().advance(embassy_time::Duration::from_ticks(17));
    let mut captured = EmbassyClock::new(EPOCH);
    let mut shared = EmbassyClock::with_origin(EPOCH, Instant::from_ticks(17));
    assert_eq!(captured.sample(), Ok(sample(Duration::ZERO)));
    MockDriver::get().advance(embassy_time::Duration::from_ticks(3));
    assert_eq!(captured.sample(), Ok(sample(Duration::from_micros(3))));
    assert_eq!(shared.sample(), captured.sample());
    let mut future_origin = EmbassyClock::with_origin(EPOCH, Instant::from_ticks(21));
    assert_eq!(future_origin.sample(), Err(ExecutionError::Timing));
}

#[test]
fn signal_consumption_preserves_the_first_cause() {
    let signal = EmbassySignal::new();
    signal.latch(ExecutionError::Platform);
    signal.latch(ExecutionError::Timing);
    assert!(signal.take_wake());
    assert!(!signal.take_wake());
    assert_eq!(signal.failure(), Some(ExecutionError::Platform));
    assert_eq!(signal.register(signal.token()), WaitRegistration::Ready);
}

#[test]
fn publication_before_registration_retains_a_ready_recheck() {
    let signal = EmbassySignal::new();
    let observed = signal.token();
    signal.publish();
    assert_eq!(signal.register(observed), WaitRegistration::Ready);
    assert!(signal.take_wake());
    assert_eq!(signal.register(observed), WaitRegistration::Ready);
    assert_eq!(signal.register(signal.token()), WaitRegistration::Armed);
}

#[test]
fn publication_between_registration_and_task_wait_is_retained() {
    let signal = EmbassySignal::new();
    assert_eq!(signal.register(signal.token()), WaitRegistration::Armed);
    signal.publish();
    let (_, waker) = waker();
    let mut cx = Context::from_waker(&waker);
    assert!(pin!(signal.wait()).as_mut().poll(&mut cx).is_ready());
    assert!(signal.take_wake());
}

#[test]
fn publication_after_task_wait_wakes_the_registered_consumer() {
    let signal = EmbassySignal::new();
    let (wakes, waker) = waker();
    let mut cx = Context::from_waker(&waker);
    let mut wait = pin!(signal.wait());
    assert!(wait.as_mut().poll(&mut cx).is_pending());
    signal.publish();
    assert_eq!(wakes.0.load(Ordering::SeqCst), 1);
    assert!(wait.as_mut().poll(&mut cx).is_ready());
    assert!(signal.take_wake());
}

#[test]
fn separate_signal_consumers_have_independent_wakes_and_failures() {
    let first = EmbassySignal::new();
    let second = EmbassySignal::new();
    let (first_wakes, first_waker) = waker();
    let (second_wakes, second_waker) = waker();
    let mut first_wait = pin!(first.wait());
    let mut second_wait = pin!(second.wait());
    assert!(first_wait
        .as_mut()
        .poll(&mut Context::from_waker(&first_waker))
        .is_pending());
    assert!(second_wait
        .as_mut()
        .poll(&mut Context::from_waker(&second_waker))
        .is_pending());
    first.latch(ExecutionError::Platform);
    assert_eq!(first_wakes.0.load(Ordering::SeqCst), 1);
    assert_eq!(second_wakes.0.load(Ordering::SeqCst), 0);
    assert_eq!(second.failure(), None);
    second.publish();
    assert_eq!(second_wakes.0.load(Ordering::SeqCst), 1);
    assert!(first.take_wake());
    assert!(second.take_wake());
}

#[test]
fn production_driver_batches_steps_and_refreshes_time_after_expiry() {
    let _guard = TIME_LOCK.lock().unwrap();
    MockDriver::get().reset();
    let steps = Cell::new(0);
    let callbacks = Cell::new(0);
    let clock_wakes = Cell::new(0);
    let clock_reads = Cell::new(0);
    let signal = EmbassySignal::new();
    let mut application =
        support::application(&steps, &callbacks, &clock_wakes, &clock_reads, &signal);
    let (wakes, waker) = waker();
    let mut cx = Context::from_waker(&waker);
    let mut future = pin!(run(&mut application));
    let mut armed = false;
    for _ in 0..2_000 {
        let before = steps.get();
        let woke = wakes.0.load(Ordering::SeqCst);
        assert!(future.as_mut().poll(&mut cx).is_pending());
        assert!(steps.get() - before <= 16);
        if before == 0 {
            assert!(steps.get() > 1, "runnable work must share a poll");
        }
        if wakes.0.load(Ordering::SeqCst) == woke {
            armed = true;
            break;
        }
    }
    assert!(armed, "production driver never armed its timer");
    assert_eq!(callbacks.get(), 0);
    let reads_before_expiry = clock_reads.get();
    let before = steps.get();
    assert!(future.as_mut().poll(&mut cx).is_pending());
    assert_eq!(
        steps.get(),
        before,
        "spurious polls must preserve an armed wait"
    );
    MockDriver::get().advance(embassy_time::Duration::from_millis(50));
    let mut terminal = None;
    for _ in 0..2_000 {
        let before = steps.get();
        let result = future.as_mut().poll(&mut cx);
        assert!(steps.get() - before <= 16);
        if let Poll::Ready(result) = result {
            terminal = Some(result);
            break;
        }
    }
    assert_eq!(terminal, Some(Ok(Terminal::Idle)));
    assert_eq!(callbacks.get(), 1);
    assert!(
        clock_wakes.get() >= 1,
        "timer expiry must publish through the application's signal"
    );
    assert!(clock_reads.get() > reads_before_expiry);
}

#[test]
fn concurrent_publication_retains_notification_after_registration() {
    for _ in 0..32 {
        let signal = EmbassySignal::new();
        let observed = signal.token();
        std::thread::scope(|scope| {
            let publisher = scope.spawn(|| signal.publish());
            let _registration = signal.register(observed);
            publisher.join().unwrap();
        });
        assert_eq!(signal.register(observed), WaitRegistration::Ready);
        assert!(signal.take_wake());
        assert!(!signal.take_wake());
    }
}

struct Script<'a> {
    clock: EmbassyClock,
    signal: &'a EmbassySignal,
    steps: &'a Cell<usize>,
    continuations: usize,
    waits: usize,
    registration: WaitRegistration,
    deadline: Option<ClockSample>,
}
impl Application for Script<'_> {
    type Clock = EmbassyClock;
    type Signal = EmbassySignal;
    fn step(&mut self) -> Result<DriverStep, ExecutionError> {
        let step = self.steps.get();
        self.steps.set(step + 1);
        if step < self.continuations {
            Ok(DriverStep::Continue)
        } else if step < self.continuations + self.waits {
            Ok(DriverStep::Pending {
                wait: WaitSet {
                    input: true,
                    physical_release: self.deadline,
                    ..Default::default()
                },
                registration: self.registration,
            })
        } else {
            Ok(DriverStep::Terminal(Terminal::Graceful))
        }
    }
    fn stop(&mut self, _: StopRequest) -> Result<(), ExecutionError> {
        unreachable!()
    }
    fn clock(&self) -> &Self::Clock {
        &self.clock
    }
    fn signal(&self) -> &Self::Signal {
        self.signal
    }
}

#[test]
fn publication_interrupts_an_armed_timer_and_input_wait() {
    let _guard = TIME_LOCK.lock().unwrap();
    MockDriver::get().reset();
    let signal = EmbassySignal::new();
    let steps = Cell::new(0);
    let mut application = Script {
        clock: EmbassyClock::new(EPOCH),
        signal: &signal,
        steps: &steps,
        continuations: 0,
        waits: 1,
        registration: WaitRegistration::Armed,
        deadline: Some(sample(Duration::from_secs(60))),
    };
    let (wakes, waker) = waker();
    let mut cx = Context::from_waker(&waker);
    let mut future = pin!(run(&mut application));
    assert!(future.as_mut().poll(&mut cx).is_pending());
    assert_eq!(steps.get(), 1);
    assert_eq!(wakes.0.load(Ordering::SeqCst), 0);
    assert!(future.as_mut().poll(&mut cx).is_pending());
    assert_eq!(steps.get(), 1);
    signal.publish();
    assert_eq!(wakes.0.load(Ordering::SeqCst), 1);
    assert_eq!(
        future.as_mut().poll(&mut cx),
        Poll::Ready(Ok(Terminal::Graceful))
    );
    assert_eq!(steps.get(), 2);
    assert_eq!(Instant::now().as_ticks(), 0);
}

#[test]
fn ready_registration_rechecks_in_the_same_poll() {
    let signal = EmbassySignal::new();
    let steps = Cell::new(0);
    let mut application = Script {
        clock: EmbassyClock::with_origin(EPOCH, Instant::MIN),
        signal: &signal,
        steps: &steps,
        continuations: 0,
        waits: 1,
        registration: WaitRegistration::Ready,
        deadline: Some(ClockSample {
            epoch: ExecutionEpoch(99),
            elapsed: Duration::MAX,
        }),
    };
    let (wakes, waker) = waker();
    let mut cx = Context::from_waker(&waker);
    let mut future = pin!(run(&mut application));
    assert_eq!(
        future.as_mut().poll(&mut cx),
        Poll::Ready(Ok(Terminal::Graceful))
    );
    assert_eq!(steps.get(), 2);
    assert_eq!(wakes.0.load(Ordering::SeqCst), 0);
}

#[test]
fn armed_wait_rechecks_a_published_notification_in_the_same_poll() {
    let signal = EmbassySignal::new();
    signal.publish();
    let steps = Cell::new(0);
    let mut application = Script {
        clock: EmbassyClock::with_origin(EPOCH, Instant::MIN),
        signal: &signal,
        steps: &steps,
        continuations: 0,
        waits: 1,
        registration: WaitRegistration::Armed,
        deadline: None,
    };
    let (_, waker) = waker();
    let mut future = pin!(run(&mut application));
    assert_eq!(
        future.as_mut().poll(&mut Context::from_waker(&waker)),
        Poll::Ready(Ok(Terminal::Graceful))
    );
    assert_eq!(steps.get(), 2);
    assert!(signal.take_wake(), "the runtime must retain wake evidence");
}

#[test]
fn expired_timer_preserves_clock_wake_before_resuming() {
    let _guard = TIME_LOCK.lock().unwrap();
    MockDriver::get().reset();
    let signal = EmbassySignal::new();
    let steps = Cell::new(0);
    let mut application = Script {
        clock: EmbassyClock::with_origin(EPOCH, Instant::MIN),
        signal: &signal,
        steps: &steps,
        continuations: 0,
        waits: 1,
        registration: WaitRegistration::Armed,
        deadline: Some(sample(Duration::ZERO)),
    };
    let (_, waker) = waker();
    let mut cx = Context::from_waker(&waker);
    let mut future = pin!(run(&mut application));
    // Embassy timers yield on their first poll, including an expired timer.
    assert!(future.as_mut().poll(&mut cx).is_pending());
    assert_eq!(steps.get(), 1);
    assert_eq!(
        future.as_mut().poll(&mut cx),
        Poll::Ready(Ok(Terminal::Graceful))
    );
    assert_eq!(steps.get(), 2);
    assert!(
        signal.take_wake(),
        "timer expiry must publish clock evidence"
    );
}

#[test]
fn runnable_batches_yield_at_the_step_limit_and_resume() {
    for (continuations, waits) in [(32, 0), (0, 32)] {
        let signal = EmbassySignal::new();
        let steps = Cell::new(0);
        let mut application = Script {
            clock: EmbassyClock::with_origin(EPOCH, Instant::MIN),
            signal: &signal,
            steps: &steps,
            continuations,
            waits,
            registration: WaitRegistration::Ready,
            deadline: None,
        };
        let (wakes, waker) = waker();
        let mut cx = Context::from_waker(&waker);
        let mut future = pin!(run(&mut application));
        assert_eq!(steps.get(), 0, "constructing the runner must be lazy");
        assert!(future.as_mut().poll(&mut cx).is_pending());
        assert_eq!(steps.get(), 16);
        assert_eq!(wakes.0.load(Ordering::SeqCst), 1);
        assert!(future.as_mut().poll(&mut cx).is_pending());
        assert_eq!(steps.get(), 32);
        assert_eq!(wakes.0.load(Ordering::SeqCst), 2);
        assert_eq!(
            future.as_mut().poll(&mut cx),
            Poll::Ready(Ok(Terminal::Graceful))
        );
        assert_eq!(steps.get(), 33);
        assert_eq!(wakes.0.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn invalid_armed_deadline_latches_timing_failure() {
    let signal = EmbassySignal::new();
    let steps = Cell::new(0);
    let mut application = Script {
        clock: EmbassyClock::with_origin(EPOCH, Instant::MIN),
        signal: &signal,
        steps: &steps,
        continuations: 0,
        waits: 1,
        registration: WaitRegistration::Armed,
        deadline: Some(ClockSample {
            epoch: ExecutionEpoch(99),
            elapsed: Duration::ZERO,
        }),
    };
    let (_, waker) = waker();
    let mut future = pin!(run(&mut application));
    assert_eq!(
        future.as_mut().poll(&mut Context::from_waker(&waker)),
        Poll::Ready(Err(ExecutionError::Timing))
    );
    assert_eq!(signal.failure(), Some(ExecutionError::Timing));
    assert_eq!(steps.get(), 1);
}

#[test]
fn cancellation_preserves_the_application_and_a_retained_publication() {
    let signal = EmbassySignal::new();
    let steps = Cell::new(0);
    let mut application = Script {
        clock: EmbassyClock::with_origin(EPOCH, Instant::MIN),
        signal: &signal,
        steps: &steps,
        continuations: 0,
        waits: 1,
        registration: WaitRegistration::Armed,
        deadline: None,
    };
    let (_, waker) = waker();
    let mut cx = Context::from_waker(&waker);
    {
        let mut future = pin!(run(&mut application));
        assert!(future.as_mut().poll(&mut cx).is_pending());
        signal.publish();
    }
    assert_eq!(steps.get(), 1);
    assert!(signal.take_wake());
    assert_eq!(
        pin!(run(&mut application)).poll(&mut cx),
        Poll::Ready(Ok(Terminal::Graceful))
    );
    assert_eq!(steps.get(), 2);
}
