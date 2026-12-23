# External output outcomes

Suppose a reaction sends a motor command to a device queue.
The queue accepts the command. The motor has yet to move.
Has the reaction succeeded?

The answer depends on the driver's **commitment point**.
This is the event that makes the operation count as accepted.
If the driver promises queue acceptance, a successful enqueue is enough.
If it promises physical movement, the same enqueue provides insufficient evidence.

A Boomerang output port publishes a value to connected reactions.
A device operation changes state outside the model.
Declare a reaction that performs such an operation with `#[effect]`.
Return a `DirectOutcome` to report what happened during that invocation.

## Run two device instances

Run the example from the workspace root.

```sh
cargo run -p boomerang --example output_outcomes
```

The example uses a list of calls in place of a device.
Each instance receives its own list through its [initializer](./reactor-initialization.md).
The application retains access to both lists so it can inspect them after shutdown.

```rust,ignore
{{#include ../../boomerang/examples/output_outcomes.rs}}
```

The program prints the following result.

```text
Left ["apply", "stop"], right ["apply", "stop"]
```

The startup reaction reports `Committed`. The shutdown reaction reports `Unchanged`.
The list records both calls, even though the second call requires no device change.

Each list shows the order of operations on one instance.
The printed order of the lists tells you nothing about which driver started first.
If one operation depends on another, express that dependency in the model.
Separate device writes do not form an atomic operation.

## Report the result of a real write

Choose a result for each return path.

| `DirectOutcome` | Evidence from the driver |
| --- | --- |
| `Committed` | The operation reached its commitment point. |
| `Unchanged` | The operation left the device state unchanged. |
| `Failed` | The operation failed before commitment. |
| `Unknown` | The operation can have changed the device state. The driver cannot confirm the result. |

Consider a driver that promises queue acceptance.
Its transport distinguishes a definite rejection from a lost acknowledgment.
A small function can translate that distinction into the reaction result.

```rust,ignore
use boomerang::prelude::DirectOutcome;

enum WriteError {
    Rejected,
    LostAcknowledgment,
}

fn report(result: Result<(), WriteError>) -> DirectOutcome {
    match result {
        Ok(()) => DirectOutcome::Committed,
        Err(WriteError::Rejected) => DirectOutcome::Failed,
        Err(WriteError::LostAcknowledgment) => DirectOutcome::Unknown,
    }
}
```

Return `Unchanged` if the driver determines that the device already has the requested setting.
This outcome does not send a zero or reset command.
Use [native pacing](./hosted-physical-clocks.md) for direct effects.
Keep the driver call bounded. An unbounded wait for an acknowledgment blocks the reaction.

## Handle an uncertain outcome

Both `Failed` and `Unknown` fail the run.
A failed run cannot undo an earlier commitment.
After a lost acknowledgment, an automatic retry can apply the same command twice.
Read back the device state or use a command identifier that the device can recognize on retry.

Do not rely on a shutdown reaction to make a device safe after failure.
The hosted failure test records a partial operation and returns `Failed`.
The runner returns an error before the shutdown callback runs.

```sh
cargo test -p boomerang --test effects failed_effect_stops_before_shutdown_callbacks
```

A direct outcome covers one invocation.
It gives no guarantee that other reactions, child reactors or devices have finished.
The live runner rejects requests for a passive output observer before it calls the user initializer.
