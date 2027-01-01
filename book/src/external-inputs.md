# External inputs

Suppose a device sends a sample after the last startup reaction returns.
The scheduler has no pending work. How can it wait for the sample?

A runtime-compiled application can bind a sender to a `Physical<T>` action before it compiles the graph.
A reactor can also [request its own sender](./reactor-initialization.md#give-a-reactor-its-own-physical-sender) in `#[init]`.
The sender keeps the idle execution open.
A worker thread owns the sender. The reactor receives each accepted sample through a reaction.

## Receive a value from a worker

Run this example from the workspace root.

```sh
cargo run -p boomerang --example physical_action_with_keepalive
```

The program prints `Received input: true`. Two channels connect the application to the worker.

- A Rust channel carries a startup signal from the `Starter` reactor to the worker.
- A physical action carries the value `434` from the worker to the `Main` reactor.

Open `boomerang/examples/physical_action_with_keepalive.rs`.
The `Main` reactor needs a resource to receive the sample.
The type parameter on `Physical<u32>` determines the type of its payload.

```rust,ignore
{{#include ../../boomerang/examples/physical_action_with_keepalive.rs:7:10}}

{{#include ../../boomerang/examples/physical_action_with_keepalive.rs:27:42}}
```

The attribute `#[trigger(act)]` binds the reaction parameter to the action.
The reaction borrows the value for one invocation.
After it checks the value, it records success and requests shutdown.

## Connect the worker

The `Starter` reactor receives a Rust channel sender through its configuration.
Its startup reaction sends the unit value `()` to signal that the run has started.

```rust,ignore
{{#include ../../boomerang/examples/physical_action_with_keepalive.rs:11:25}}
```

The `execute` function creates the graph and starts the worker.

```rust,ignore
{{#include ../../boomerang/examples/physical_action_with_keepalive.rs:44:65}}
```

The string `"main"` identifies the reactor instance. The string `"act"` identifies its resource.
The graph checks both names and the payload type when you call `physical_input::<u32>`.
Bind all senders before `graph.compile()` consumes the graph.

The worker uses a timeout to detect a missing startup signal.
Compiling the graph first keeps compilation time out of this timeout.
After the signal arrives, the worker waits 20 ms before it calls `tx.send(434)`.

## Understand what a send confirms

`tx.send(434)` blocks until the scheduler accepts or rejects the input.
Call it from a producer thread. A reaction or initializer that waits for admission can deadlock its own execution.

| Result | Meaning |
| --- | --- |
| `Ok(())` | The scheduler accepted the value. The reaction can still be pending. |
| `Err(value)` | The caller owns the rejected value. The run can already be closed. |

For example, a physical action can belong to a [mode](./modal-reactors.md).
If that mode is inactive at the delivery tag, the runtime discards the event.
A later history transition does not restore it.

In the example, `receive` requests shutdown explicitly.
For automatic termination, drop every sender clone when the producer finishes.
A retained stop handle also keeps an idle run open.
Join the worker after the runner returns. Join it even if the run failed.

## Submit a sample without waiting

If the producer cannot wait, call `producer.try_send(value)`.
Hosted targets support this operation with both runtime-compiled and generated schedules.
An `Ok(())` result transfers ownership to the transport. The scheduler decides whether to admit the sample later.
An `Err(value)` result returns the original sample to the producer.

The transport for a runtime-compiled application accepts a sample only when the execution owner is ready to receive it.
Use `send` on a producer thread if the producer needs the scheduler's admission decision.

## Bind a generated sender

For each `#[sender]` parameter, bind a target function in the build script before you compile the deployment.
This example uses the `Device` instance from the [initialization chapter](./reactor-initialization.md#give-a-reactor-its-own-physical-sender).
The variable `device` holds the instance handle that `ApplicationBuilder::component` returned.

```rust,ignore
let mut app = boomerang_codegen::CodegenInput::from_authored(graph)?;
app.bind_physical_sender(device.id(), "sample", "crate::enqueue")?;
```

The target function receives the execution epoch, the action index and the sample.
It must return immediately and reject stale epochs.
The platform supplies queue storage and wakes the execution owner when a sample arrives.
The owner drains the queue through the generated input method.

In `tests/deployment/tests/physical.rs`, the test drives the scheduler directly.
Its queue holds one sample. The first call to `try_send(42)` succeeds.
The next call, `try_send(43)`, returns `Err(43)` while the queue is full.

```rust,ignore
{{#include ../../tests/deployment/tests/physical.rs:19:31}}
```

Action indices are local to an Enclave. Use a separate transport for each admission domain.
Use a sender in an interrupt handler only if the platform function supports that context.

## Try a late reply

The `async_callback` example issues ten requests. A worker replies twice to each request.
Here is the part of the worker loop that produces the two replies.

```rust,ignore
{{#include ../../boomerang/examples/async_callback.rs:90:92}}
```

Run the example twice. Give the second run a timeout shorter than the worker delay.

```sh
cargo run -p boomerang --example async_callback
cargo run -p boomerang --example async_callback -- --timeout 20ms
```

The first run prints `Received 20 replies`. The second prints `Received 0 replies`.
The timeout closes admission while the worker still owns its sender.
The first late send returns `Err(0)`. The `?` operator ends the worker before the second send.

## Choose the input path

| When does the value become available? | Runtime-compiled API | Who waits? |
| --- | --- | --- |
| During initialization | [`initial_input`](./reactor-initialization.md#supply-a-physical-input-during-initialization) | The initializer calls `try_send` on a Rust channel. A missing value fails startup. |
| During execution | `physical_input` or `#[sender]` | A producer thread waits for admission on each call to `send`. |
| During execution | `PhysicalSender::try_send` | The producer returns immediately after the handoff attempt. |

## Keep acquisition time separate

The scheduler samples its [physical clock](./hosted-physical-clocks.md) during admission.
It cannot infer when a device took a reading.
Include the acquisition time in the payload if the reaction needs that information.
A timestamp in the payload does not set the event tag or hold back logical progress.
