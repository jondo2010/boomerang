# Application build, deployment, and execution

In [your first application](quickstart.md), a source sends five integers to a sink.
Suppose you want to move the sink to a second computer.
Which parts of the application change?

The source still publishes one integer every 250 ms.
The sink still requests shutdown after the fifth value.
The **topology** still connects the same output to the same input.
You change the **placement** of the reactors and the way the value travels between them.

## Four independent properties

| Property | Choices | Question to ask |
| --- | --- | --- |
| Schedule compilation | **Runtime-compiled** or **generated** | Does the application compile its schedule at startup, or does the build produce it? |
| Execution environment | **Hosted** or **embedded** | Does the application use host services, or does a device platform supply its execution resources? |
| Placement | **Local** or **federated** | Do all reactors belong to one Federate, or do they span several Federates? |
| Execution control | **Runner-driven** or **caller-driven** | Who advances the scheduler and handles waits between turns? |

Each property answers a separate question. A particular platform can restrict the available combinations.
For example, a generated schedule can run on a laptop. A local placement can use several schedulers.

## From a declaration to a running application

1. **Declare the application.** Give each component a name. Connect its ports.
   A reusable application can declare a role, such as a camera, before you choose its implementation.
2. **Select a deployment.** Choose the components to include and the implementations for each role.
   For example, a camera role can use a physical camera or a synthetic image source.
3. **Resolve the topology.** Expand the selected components into reactors and connections.
   The compiler now knows which instances require placement.
4. **Choose a placement.** Assign reactors to Enclaves. Each Enclave has one scheduler.
   Group the Enclaves into Federates. Each Federate participates in coordination as one unit.
5. **Compile the schedule.** The compiler determines reaction order and routes between Enclaves.
   Runtime compilation performs this work at startup. Code generation emits tables and Rust bindings during the build.
6. **Execute the application.** The platform supplies resources such as storage and a clock.
   A runner can drive execution to completion. A caller can instead advance one turn at a time with `step()`.

The simple runtime-compiled example uses the default placement.
The generated example makes the placement explicit in `examples/deployment/build.rs`.
A build script can use the same resolved topology to produce several placements.

## Compare three runs

Run these commands from the repository root. All three runs use the same declarations in `examples/deployment/src/components.rs`.

| Command | Schedule | Placement |
| --- | --- | --- |
| `cargo run -q -p deployment --bin runtime` | Runtime-compiled | Local, one Enclave |
| `cargo run -q -p deployment --bin generated` | Generated | Local, two Enclaves in one process |
| `./examples/deployment/run-federated.sh` | Generated | Federated, one Enclave in each of two processes |

All three runs are **hosted** and **runner-driven**.
The third command also starts a central runtime infrastructure (RTI) process to coordinate the two Federates.

Compare the lines that begin with `sink received`. The first value arrives at `0 ms:0`.
The fifth arrives at `1000 ms:0`. The number after the colon is the [microstep](logical-time.md).
The placement changes the route. The immediate connection preserves each value's logical tag.

For a caller-driven example, see `boomerang_codegen/tests/fixtures/runtime/tests/public_application.rs`.
For an embedded example, see `examples/pico`.

## Where live input and replay fit

**Live** describes interaction with the physical world. Both runtime-compiled and generated applications can accept live input.
A recording can replace a live source at a declared input boundary.

For example, vision-tracker can deliver the same camera pixels and commands at their recorded logical tags.
A physical detector can still finish at a different time.
Any physical input or output rules out a full-system determinism guarantee.
The deterministic replay guarantee applies to the recorded deliveries at the boundary.

### Reproduce an incident

Record one session with both declared profiles.

```sh
cargo run --profile examples -p vision-tracker --features live -- --record incident.mcap --record-limit 2GiB --compression zstd
```

Replay camera footage with new physical inference.

```sh
cargo run --profile examples -p vision-tracker --features live -- --replay incident.mcap --headless
```

Verify the isolated vision subsystem without physical devices.

```sh
cargo run -p vision-tracker -- --replay incident.mcap --profile tracker
```

The isolated run verifies feedback before it delivers dependent replies.
It checks policy decisions and effective mode changes separately. Shutdown can interrupt a pending transition.

Continue with [static federation](static-federation.md) to move the sink into a separate process.
