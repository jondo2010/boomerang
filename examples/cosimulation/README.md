# Host-driven cosimulation

Run the example from the workspace root.

```sh
cargo run -p cosimulation
```

The host simulates a plant at position zero. The controller targets position four.
Each actuator can move the plant by one unit per exchange.

```text
acquired 10 ms -> logical 11 ms
closed 11 ms: 2 commands, position 2
acquired 20 ms -> logical 21 ms
closed 21 ms: 2 commands, position 4
acquired 30 ms -> logical 31 ms
closed 31 ms: 0 commands, position 4
```

Start with [the host loop](src/main.rs). The host owns the plant and selects the exchange times.
[The reactors](src/components.rs) share no simulation control code.
[The build script](build.rs) places the controller and left actuator together.
A route carries the same command to the right actuator in a second Enclave.

```mermaid
flowchart LR
    Plant -->|position at 10 ms| Controller
    subgraph local
        Controller -->|command at 11 ms| Left
    end
    subgraph peer
        Right
    end
    Controller -->|command at 11 ms| Right
    Left -->|try_send| Queue
    Right -->|try_send| Queue
    Queue -->|apply after both proofs| Plant
```

## Follow one exchange

1. Advance the shared clock to 10 ms.
2. Submit the measurement while the clock remains at 10 ms.
3. Request output completion through 11 ms for both actuators.
4. Advance the clock to 11 ms.
5. Wait outside the reactions for both proofs.
6. Apply the queued displacements to the plant.

The physical action adds 1 ms to the admission time.
Both actuators declare `#[effect(QueueAcceptance)]`. A successful enqueue commits the command.
Only the host changes the simulated position.
The bounded channel holds one command per actuator. Neither actuator waits for space.

At 30 ms the controller sees the target position. It publishes no command.
Both observers still prove completion through every microstep at 31 ms.
An empty queue alone cannot establish this fact.

## Scope of the clock

The example enables `manual-clock` and `output-observation` on `boomerang_hosted`.
The host selects domain 7 and execution epoch 1. Use a new epoch for each run in the same domain.
`ManualClock::new` returns a source and a controller. Pass the source to `add_prepared_deployment`.
Registration binds the timeline to the prepared epoch. Workers and input producers share that timeline.
Before registration, `epoch()` returns `None`. Time reads and advances return `StaleIdentity`.
Only the host can call `advance_to`, `close` or `fail`.
Give an adapter a read-only handle with `clock.reader()`.
The adapter can call `domain()`, `epoch()` and `now()` without acquiring the deadline lock.
The host uses wall time for the five-second wait limit.
Keep the clock handle until the deployment joins. Closing or dropping it during execution interrupts the workers. A completed deployment invalidates its readers.

This plant has one synchronous producer, no intermediate timers and a known response delay.
The host chooses each next time from this model. It never submits an earlier measurement after an advance.
Independent timestamped sources need an admission and progress protocol.
An output proof alone cannot authorize a jump across a required event.

## Exercise failures

```sh
BOOMERANG_COSIMULATION_MODE=effect-failure cargo run -p cosimulation
BOOMERANG_COSIMULATION_MODE=clock-failure cargo run -p cosimulation
cargo test -p cosimulation
```

The first run limits the channel to one command. The second enqueue fails.
The first commitment remains valid. The host stops the exchange without replay.
The second run fails the clock while the output requests are pending.
Both runs exit with an error. The integration test also checks the successful trace and bounds the process lifetime.
