# Boomerang Embassy adapter

This crate supplies an Embassy clock, a retained failure signal, and a cooperative application runner.

The crate supports `no_std` applications without an allocator.
Its default feature set is empty.
Production dependencies select no executor, board, time driver, or critical-section implementation.

## Application ownership

The runtime's `ApplicationInstance` owns the concrete clock, signal, and reactor state.
The generated application wraps that owner with named state factories and typed inputs.
Its generated `ApplicationDefinition` supplies concrete storage types and compiled execution policies.
The runner uses the separate `Application` control trait for execution.
Create an `EmbassyClock` with an execution epoch.
Supply that clock and an `EmbassySignal` through the generated application's `with_platform` constructor.
Codegen emits target measurements for the concrete storage, clock, and signal layouts.
`cargo boomerang resources` checks those measurements against declared byte budgets after linking.
Then await `run(&mut application)` inside an application-owned Embassy task.

```no_run
use boomerang_embassy::{run, EmbassyClock, EmbassySignal};
use boomerang_runtime::{
    error::ExecutionError,
    execution::application::Application,
    sched::machine::Terminal,
};

async fn execute<A>(application: &mut A) -> Result<Terminal, ExecutionError>
where
    A: Application,
    A::Clock: AsRef<EmbassyClock>,
    A::Signal: AsRef<EmbassySignal>,
{
    run(application).await
}
```

Recording wrappers implement `Clock` or `FailureSignal` through their wrapped services.
Their `AsRef` implementations expose the concrete Embassy service to the runner.
The runner publishes timer notifications through the application's signal, including its recording wrapper.

## Local deployments on several executors

Create an `EmbassyDeployment<N>` for the Enclaves selected by the compiled topology.
Prepare each Enclave's resources before you call `prepared`.
Call `launched` after the platform starts every worker.
Each worker calls `run_member` with its prepared resources, the common clock origin, and its factory.
The adapter releases callbacks after every factory succeeds.
After every worker returns, the platform calls `finish` to verify deployment completion.

Place each shared destination gate in a `SharedIngressBacking` in static storage.
Give a copy of its checked handle and the member signal to `RouteDestination`.
Generated route publishers retain these typed handles.
Retire the backing after all workers and publishers return.
The RP2350 example supplies the core launch, GPIO, and static backing.

## Static route payloads

`EmbassyLeaseStorage<N>` uses caller-owned fixed backing for generated local routes.
Create one `EmbassyLeaseBacking<T, N>` for each outbound source port.
Place the backing in static storage before you call `bind`.
Pass the resulting pool to the generated Enclave's `LeasePools` field for that port.
Route tokens share immutable payloads and release their counted obligations on drop.
Final release drops the payload outside the metadata critical section.
Across cores, use a multicore critical-section implementation and a payload that is `Send + Sync`.

## Clock mapping

`EmbassyClock::new(epoch)` captures the current Embassy instant as its origin.
`with_origin(epoch, origin)` shares an origin with other execution participants.
Every participant in one epoch must use the same origin.

Clock samples truncate subnanosecond fractions.
Deadline conversion rounds fractional Embassy ticks up.
The conversion rejects foreign epochs, elapsed tick overflow, and origin addition overflow with `ExecutionError::Timing`.
A sample before the origin also returns `ExecutionError::Timing`.

## Polling and notifications

`run` is an async function that borrows the application until completion or cancellation.
Each poll performs at most 16 production application steps.
Runnable results continue within that batch, including pending results with a ready registration.
An exhausted batch wakes the current task once before it yields to the executor.
This runner quota is separate from the scheduler's bookkeeping quota for each step.
It does not preempt a reaction callback or impose a wall-clock execution limit.
An armed wait observes its notification signal and its optional physical release timer.
A notification or timer that is already ready permits another step within the same batch.
A notification interrupts the timer even when the wait also names input, capacity, effect, or lifecycle prerequisites.
Timer expiry publishes a retained clock wake before the next production step.
This publication makes the runtime refresh its clock evidence.

`EmbassySignal` serializes failure, revision, and pending notification state through `CriticalSectionRawMutex`.
It retains the first failure independently of notification consumption.
Revision exhaustion retains `ExecutionError::GenerationExhausted` unless an earlier cause already exists.
Its Embassy `Signal` coalesces task notifications.

One runner consumes notifications from each signal.
Use separate signals for independent applications.
Multiple producers can share one application's signal.
Independent callers can read `FailureSignal::failure` without consuming notifications.
Do not call `wait` or `take_wake` from a second consumer while the runner uses the signal.

## Cancellation and board setup

Dropping the runner future releases its application borrow.
Cancellation performs no stop request or device release.
The application retains its execution state and first failure.
Published notifications remain available for a later runtime step.
Embassy waits can retain a canceled task's waker until a later notification or timer service removes it.
Resume execution with another `run` future.
For graceful release, request application shutdown before resuming execution to its terminal result.

The application selects its board support crate and executor.
The application also supplies the time driver, interrupt setup, and critical-section implementation.
For multicore operation, that critical-section implementation must exclude every signal producer.
This crate configures no pins, peripherals, interrupts, or network services.

Host tests enable Embassy's mock time driver through development dependencies.
The production dependency graph does not enable that driver.
