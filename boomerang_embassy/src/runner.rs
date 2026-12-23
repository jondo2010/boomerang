//! Drive a prepared application until it stops or needs an external wake.

use crate::{EmbassyClock, EmbassySignal};
use boomerang_runtime::{
    error::ExecutionError,
    execution::{
        application::Application,
        driver::DriverStep,
        failure::{FailureSignal, WaitRegistration},
    },
    sched::machine::Terminal,
};
use core::{
    future::{poll_fn, Future},
    pin::{pin, Pin},
    task::{Context, Poll},
};
use embassy_time::Timer;

/// Limits consecutive steps before the runner yields to the executor.
const STEPS_PER_POLL: usize = 16;

/// Runs a caller-owned application with at most 16 production steps per poll.
///
/// Runnable results continue within the batch. Exhausting the batch wakes the current task and yields to its executor.
/// Armed waits observe both notifications and their physical release timer.
/// Timer expiry publishes a retained clock wake before the next production step.
///
/// Dropping this future releases its borrow without stopping the application or releasing its devices.
/// Resume with another `run` future, or request lifecycle shutdown through the application before resuming.
/// The application owns all platform services. Its signal requires one notification consumer.
pub async fn run<A>(application: &mut A) -> Result<Terminal, ExecutionError>
where
    A: Application,
    A::Clock: AsRef<EmbassyClock>,
    A::Signal: AsRef<EmbassySignal>,
{
    let mut waiting = false;
    let mut timer = None;
    poll_fn(move |cx| {
        if waiting && !poll_wait(application, &mut timer, cx) {
            return Poll::Pending;
        }
        waiting = false;
        timer = None;

        for _ in 0..STEPS_PER_POLL {
            match application.step() {
                Err(error) => {
                    application.signal().latch(error);
                    return Poll::Ready(Err(error));
                }
                Ok(DriverStep::Terminal(terminal)) => return Poll::Ready(Ok(terminal)),
                Ok(DriverStep::Continue)
                | Ok(DriverStep::Pending {
                    registration: WaitRegistration::Ready,
                    ..
                }) => {}
                Ok(DriverStep::Pending {
                    wait,
                    registration: WaitRegistration::Armed,
                }) => {
                    if let Some(release) = wait.physical_release {
                        match application.clock().as_ref().deadline(release) {
                            Ok(deadline) => timer = Some(Timer::at(deadline)),
                            Err(error) => {
                                application.signal().latch(error);
                                return Poll::Ready(Err(error));
                            }
                        }
                    }
                    waiting = !poll_wait(application, &mut timer, cx);
                    if waiting {
                        return Poll::Pending;
                    }
                    timer = None;
                }
            }
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await
}

/// Registers task notification and timer waits without consuming retained runtime evidence.
fn poll_wait<A>(application: &A, timer: &mut Option<Timer>, cx: &mut Context<'_>) -> bool
where
    A: Application,
    A::Signal: AsRef<EmbassySignal>,
{
    if pin!(application.signal().as_ref().wait())
        .poll(cx)
        .is_ready()
    {
        return true;
    }
    if timer
        .as_mut()
        .is_some_and(|timer| Pin::new(timer).poll(cx).is_ready())
    {
        application.signal().publish();
        return true;
    }
    false
}
