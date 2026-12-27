# External output outcomes

A reaction asks a motor to move ten steps. The driver accepts the command immediately.
The motor takes 200 ms to finish.

- **A controller** needs to know when it can discard its copy of the command. The driver takes ownership when its queue accepts the command.
- **A safety interlock** must keep a door locked until the motor reaches its target. It needs confirmation from the device.
- **A simulator** collects commands from two actuators before it advances the plant. An empty queue can mean either silence or a slow reaction.

These applications need different evidence from the same write.
A Boomerang output port carries a value to other reactions.
An **effect** is an operation outside the model, such as sending a command to a driver.
A port value proves that the reaction produced a command. It gives no evidence that the driver accepted it.

## Why declare an effect?

Boomerang cannot detect an arbitrary Rust call to a device.
Without a declaration, the scheduler treats that call as ordinary computation.
It can run the reaction in fast-forward mode. It cannot check the write or include it in the commitment count.

Use `#[effect]` to require physical release before the callback runs.
Then choose whether the application needs confirmation.

| Reaction | What Boomerang can establish |
| --- | --- |
| Ordinary reaction returning `()` | The computation finished. The scheduler assumes no external operation. |
| `#[effect]` returning `()` | The callback ran under physical pacing. The application accepts missing delivery confirmation. |
| `#[effect]` returning `DirectOutcome` | The scheduler also checks the reported driver result. A failed or uncertain operation fails the run. |

For example, losing a preview frame is acceptable. Losing a motor command can invalidate the control decision.

```rust,ignore
// A preview is optional. A busy display can drop a frame.
#[reaction]
#[effect]
fn preview(&self, #[trigger(frame)] frame: &FrameId) {
    let _ = self.display.try_send(*frame);
}
```

This is an **unsupervised effect**. The reaction explicitly ignores a send error.
It still needs a bounded call. A callback panic or a rejected logical command can still fail the run.
An observer can establish that the reaction finished, but cannot tell whether the display accepted the frame.
Use a supervised effect when delivery matters.

## Does the reaction need to block?

**Avoid blocking the reaction on a slow device.** Return as soon as the driver confirms the event you promised.
That event is the **commitment point**. Choose it according to what the consumer needs to know.

| What the consumer needs | What the reaction does | Who waits for the device? |
| --- | --- | --- |
| The driver accepted the command | Try to enqueue it. Return `Committed` on acceptance. | A driver worker handles the device independently. |
| The motor reached its target before a later action | Report queue acceptance. Send the device acknowledgment back as an [external input](./external-inputs.md). | A later reaction handles the acknowledgment and releases the interlock. |
| The write itself must confirm application | Declare `Application`. Report `Committed` only after confirmation. | Use a bounded synchronous call or a [deferred binding](#defer-a-commitment-in-a-portable-binding). |

A synchronous driver call occupies the execution worker until it returns.
Other work on that worker waits. Logical time does not advance on that worker during the call.
Use a synchronous call only if its worst-case duration fits the reaction's time budget.
Never wait inside a reaction for another reaction that needs the same worker.

For the interlock, attach a command ID to each request.
Let a driver worker wait for the device. Have it send the result to a `Physical<T>` action.
A later device fault needs the same return path. It cannot change an earlier queue commitment.
Keep the door locked until an acknowledgment with the matching ID confirms arrival at the target.
Handle a missing acknowledgment with a timer or a driver fault input.
Queue acceptance alone never authorizes the door to open.

## Write to an asynchronous driver

The [cosimulation example](#drive-a-simulation-from-the-host) uses a bounded channel as its driver queue.
Each actuator owns a `SyncSender<(Tag, i32)>` in `self.0`.
It receives a displacement on its `command` port.
Its reaction sends the logical tag and displacement to the host.

```rust,ignore
{{#include ../../examples/cosimulation/src/components.rs:67:74}}
```

1. `#[reaction]` declares the method. The `command` input triggers it.
2. `#[effect(QueueAcceptance)]` declares the event that counts as commitment.
3. `try_send` returns immediately. Success transfers the command to the queue.
4. The reaction returns a `DirectOutcome`. Boomerang records the result for this actuator instance.

The host drains the queue only after both actuators finish.
A blocking `send` on a full queue creates a circular wait.
The actuator waits for space. The host waits for the actuator.

This example treats a full or disconnected queue as a fatal rejection.
Another application can deliberately discard an obsolete frame when its inference queue is full.
If the queue accepted nothing and dropping the frame satisfies the application policy, report `Unchanged`.
Keep a disconnected worker distinct from ordinary congestion.

```rust,ignore
use std::sync::mpsc::TrySendError;

match self.worker.try_send(frame) {
    Ok(()) => DirectOutcome::Committed,
    Err(TrySendError::Full(_)) => DirectOutcome::Unchanged,
    Err(TrySendError::Disconnected(_)) => DirectOutcome::Failed,
}
```

If every command matters, arrange capacity before submission. A worker can send a readiness input when space becomes available.

## What happens after the reaction returns?

| `DirectOutcome` | When to return it | Scheduler consequence |
| --- | --- | --- |
| `Committed` | The driver confirms the declared event. | Add one commitment to this reactor's count. Execution continues. |
| `Unchanged` | No external change occurred. The application accepts this result. | Leave the count unchanged. Execution continues. |
| `Failed` | The operation failed before commitment. For example, the queue rejected the command. | Set the reactor's `failed` flag. Fail the run. |
| `Unknown` | The driver cannot determine whether commitment occurred. For example, the device lost its reply after a write. | Set the reactor's `unknown` flag. Fail the run. |

The table assumes that the rest of the invocation succeeds.
`Unchanged` completes the invocation successfully. It requests neither a retry nor a reset.
`Unknown` is a final report of uncertainty. The scheduler does not wait for a later reply.

A timeout needs interpretation. If the driver proves that it never submitted the command, return `Failed`.
If the command reached the device and the reply went missing, return `Unknown` unless other evidence resolves the result.
Repeating a relative move after a lost reply risks moving the motor twenty steps.
Read back the position or use a command ID that the device recognizes on retry.

A failure cannot undo a previous commitment, even if both writes occurred at the same logical tag.
Boomerang retains a reported commitment if it later rejects the reaction's logical commands.
A panic before the reaction returns supplies no such report.
The hosted runner can terminate before shutdown reactions run. Provide an independent safety mechanism for the device.

Run the failure case from the workspace root.

```sh
BOOMERANG_COSIMULATION_MODE=effect-failure cargo run -p cosimulation
```

This reduces the channel capacity from two commands to one.
One actuator commits. The other returns `Failed`. The host receives `Failed(Effect)`.
The program exits with an error.

## Choose the commitment point

For a supervised operation, start with `#[effect]` and document what the driver confirms.
Name the point when a deployment needs to check that contract.
A named point requires a driver outcome. A unit return gives a compile error.
The attribute does not insert a wait or inspect the device.
The driver supplies the evidence.

| Declaration | Evidence required for `Committed` |
| --- | --- |
| `#[effect(QueueAcceptance)]` | The queue accepted the command. |
| `#[effect(DmaSubmission)]` | The DMA engine accepted the transfer. |
| `#[effect(RegisterWrite)]` | The driver completed the register write. |
| `#[effect(Application)]` | The device or simulator applied the command. |
| `#[effect]` with a driver result | The driver confirmed its documented event. This selects `DriverDefined`. |

Use [native pacing](./hosted-physical-clocks.md) for both supervised and unsupervised effects.
A deployment can require a specific point through `BindingRegistry::required_commitment`.
Setup rejects a missing or different declaration before initialization.

### Run a direct driver

The `output_outcomes` example models two devices with separate call logs.
Each [initializer](./reactor-initialization.md) receives the log for its instance.
Here are the two reactions on each driver.

```rust,ignore
{{#include ../../boomerang/examples/output_outcomes.rs:17:28}}
```

```sh
cargo run -p boomerang --example output_outcomes
```

```text
Left ["apply", "stop"], right ["apply", "stop"]
```

Each log contains two calls. Each instance reports **one commitment**.
The shutdown method records its call but requires no device change.
The printed order of the logs gives no ordering guarantee between instances.

## Drive a simulation from the host

A host needs to know when it has received **all** commands for a simulation step.
A successful write proves only one operation. An empty queue proves only that nothing is available now.

An `OutputObserver` answers a different question.
Has this reactor finished all work through a specified logical bound, including its supervised external operations?
The scheduler can confirm completion even when the reactor produced no command.
The answer covers the selected instance. It excludes child reactors and downstream consumers. Request separate evidence for each actuator.

Run the example from the workspace root.

```sh
cargo run -p cosimulation
```

```text
acquired 10 ms -> logical 11 ms
closed 11 ms: 2 commands, position 2
acquired 20 ms -> logical 21 ms
closed 21 ms: 2 commands, position 4
acquired 30 ms -> logical 31 ms
closed 31 ms: 0 commands, position 4
```

At 30 ms the plant has reached its target. The controller sends no command.
After both observers confirm completion through 31 ms, the host can safely interpret the empty queue as zero movement.

### Register observers before execution

For a generated deployment, enable `output-observation` on `boomerang_hosted`.
This example also enables `manual-clock` so the host controls physical time.
The host registers the prepared deployment and selects the two instances by name.

```rust,ignore
{{#include ../../examples/cosimulation/src/main.rs:97:105}}
```

Use `deployment.output_observer(enclave, reactor)` if you already have the compiled identifiers.
For a live application, enable `output-observation` on `boomerang`.
Call `app.output_observer("left")?` on the compiled application before execution.
Keep the observer with the host. A reactor initializer cannot register it.

### Request a bound and wait on the host

- `ProgressBound::ThroughTag(tag)` includes that tag and all earlier tags.
- `ProgressBound::ThroughTime(t)` includes every [microstep](./logical-time.md) at time `t` and all earlier times.

The host holds the clock steady while it submits the measurement.
The physical input adds 1 ms of logical delay.
The host requests both observations before it advances the clock to the target time.
It waits on the host thread while the deployment runs on another thread.

```rust,ignore
{{#include ../../examples/cosimulation/src/main.rs:exchange}}
```

An observer cannot advance the clock or keep the application alive.
This example knows the next exchange time because the plant has one input delay and no intermediate timers.
Account for earlier timers and delayed actions when you choose a bound for another model.

### Read the reply

`observer.request(bound)?` returns an `OutputRequest`.
Call `wait()` to wait for a reply or `wait_timeout(duration)` to limit the host's wait.
A successful reply contains `OutputEvidence` with the execution epoch, Enclave, reactor, requested bound and `effects`.

The `EffectSummary` in `effects` contains `commitments`, `failed` and `unknown`.
The count includes all commitments known for that instance when the scheduler answers.
It can include work after the requested bound. Use tagged commands to determine the displacement for one step.

| `ObserveError` | Meaning and response |
| --- | --- |
| `Busy` | Another request owns this reactor's slot. Consume or drop it before requesting another bound. |
| `Timeout` | The host stopped waiting. This leaves accepted work intact. Request fresh evidence before you advance the plant. |
| `Failed(error)` | Execution failed. Inspect the error and reconcile any committed operations. |
| `Canceled` or `Shutdown` | The request ended without proof. Do not treat the interval as empty. |
| `UnknownOwner` or `InvalidTime` | Check the instance identifiers or the requested time. |

Dropping a request releases its slot. It does not cancel device work.
Evidence already issued remains valid after shutdown. Register new observers for a new execution.

## Implement a custom binding

Most supervised drivers only need `#[effect]` and `DirectOutcome`.
The generated binding calls `EffectReturn::effect` on the return value.
If several reactions use the same driver, implement this trait once for its local result type.
For example, a bounded register write can return one of four results.

```rust,ignore
use boomerang::{DirectOutcome, EffectReturn};

enum WriteResult {
    Written,
    AlreadySet,
    Rejected,
    ReplyLost,
}

impl EffectReturn for WriteResult {
    fn effect(self) -> DirectOutcome {
        match self {
            Self::Written => DirectOutcome::Committed,
            Self::AlreadySet => DirectOutcome::Unchanged,
            Self::Rejected => DirectOutcome::Failed,
            Self::ReplyLost => DirectOutcome::Unknown,
        }
    }
}
```

A reaction with `#[effect(RegisterWrite)]` can now return `WriteResult` directly.
Here, `AlreadySet` means the driver verified the requested value and skipped the write.
`ReplyLost` means the driver sent the write but cannot establish whether it completed.

### Report an invocation by hand

Handwritten reactor implementations return `InvocationResult`.
Use `Signature::effect` to declare the contract. Return the matching `OutputOutcome` on every successful invocation.

| `Signature::effect` | Return value |
| --- | --- |
| `None` | `Ok(().into())` produces `OutputOutcome::NotReported`. |
| `Some(EffectContract::Unsupervised)` | `Ok(OutputOutcome::Unsupervised)` confirms callback return only. |
| `Some(EffectContract::Supervised(point))` | `Ok(DirectOutcome::Committed.into())` reports a known commitment at `point`. |

The macro generates the unsupervised report for a bare `#[effect]` method with an omitted return type or an explicit `-> ()`.
A missing report from an executed effectful callback fails execution.
An unsupervised report cannot satisfy a supervised contract.
An ordinary callback that reports an undeclared effect also fails execution.
The scheduler records the output report independently of command acceptance.

### Defer a commitment in a portable binding

Use this path when the scheduler must track the **later** device acknowledgment as part of the original operation.
For example, a DMA submission returns immediately, but the contract requires evidence that the device applied the command.

Enable `deferred-effects` on `boomerang_runtime`. Configure `BoundedDeferred` and a nonzero operation quota for the binding.
In `BoundedDeferred<N, A, B>`, `N` bounds operation records and `A` bounds queued acknowledgments.
`B` bounds returned permit sets. It defaults to one for sequential execution.
The scheduler reserves fixed storage before dispatch.
Standard hosted runners use `NoDeferred` and reject deferred profiles.
An authored `#[effect]` method cannot return `Pending` as a `DirectOutcome`.

The following fragment runs inside a portable binding.
The driver takes ownership of the command and the completion handle.
The `deliver` callback returns an operation ID and its outcome to the scheduler owner.

```rust,ignore
let handle = access.permits.submit_with(PermitIndex::new(0), deliver)?;
driver.submit(command, handle);
let result = CallbackOutcome {
    effect: OutputOutcome::Pending,
    failed: false,
};
```

1. Mark the permit submitted before the driver can acknowledge it. `Pending` requires a submitted operation.
2. Return the callback report without waiting. Completion through the operation's tag remains pending.
3. At the declared event, call `handle.resolve(DeferredOutcome::Committed)`. Report `Failed` for a definite rejection or `Unknown` for uncertainty.
4. Deliver the pair through bounded storage. Wake the scheduler owner after publication.
5. Call `Machine::acknowledge(id, outcome)` on the owner. Treat a delivery failure as an execution fault.

Resolving the handle consumes it. A deferred result has no `Unchanged` variant.
The scheduler retains an early acknowledgment until it accepts the submission report.
It rejects duplicate and stale acknowledgments.
Dropping an unresolved handle reports `Unknown`.
If the device loses the handle, call `Machine::operation_timeout(id)`.
This preserves a known outcome and marks an unresolved operation unknown.
Unlike an observer timeout, an unknown operation outcome fails execution.

The owner can query `Machine::completion(scope, bound)` for one reactor or the whole Enclave.
`Machine::direct_effects(reactor)` returns the instance's summary, including resolved deferred operations.

Graceful shutdown waits for outstanding submissions and driver release.
Abort or failure closes acknowledgment intake. The scheduler preserves queued evidence and marks remaining unresolved submissions unknown.
Cleanup retains the original termination cause. Late acknowledgments and operation timeouts return `StaleIdentity`.
