# Application build, deployment, and execution

Boomerang compiles a description of connected reactors into a schedule for each scheduler.
The runtime uses that schedule to decide which reactions can run at each logical tag.
The main build decision is **where the schedule compiler runs**.

- A **runtime-compiled** application builds its schedule when the executable starts.
- A **generated** application builds its schedule on the build host. The target executable contains the resulting tables and Rust bindings.

Both paths start with the same authoring API. Both require runtime checks and fresh reactor state for each execution.

```lini
{
  {{#include ../../boomerang_builder/src/compiler/diagram/orbit.style}}
  fill: --paper; direction: column; align: center; gap: 36;
  |stage::box| { width: 350; }
  |branch::box| { direction: column; gap: 12; width: 270; }
  .heading { font-weight: 700; }
}
|signal#types| "Reactor types, interfaces and reactions"
|stage#app| "Declare components and connections\nApplication"
|stage#schedule| "Select a deployment\nResolve the topology\nPlace reactors in Enclaves and Federates"
|block| { gap: 28; } [
  |branch#runtime| { fill: --mist; } [
    "Runtime-compiled" .heading
    "At program startup\nCompile schedules and routes\nKeep the CompiledApplication\nin memory"
  ]
  |branch#generated| { fill: --peach; stroke: #efa97d; } [
    "Generated" .heading
    "Compile schedules in build.rs\nEmit Rust tables and bindings\nBuild the target binary\nStart the target executable"
  ]
]
|stage#prepare| "Check bindings and resources\nInitialize reactor state"
|processor#run| "Execute until termination"
types -> app
app -> schedule
schedule -> runtime
schedule -> generated
runtime -> prepare
generated -> prepare
prepare -> run
```

## From reactor types to an application

The [authoring API](quickstart.md) describes a reactor type once.
Its interface declares typed ports. Its resources include timers and actions.
Its reactions specify what triggers each callback and which resources that callback can access.

A **component** gives a reactor a name and configuration in a particular application.
Two components can use the same reactor type. Each receives its own state when execution starts.

The deployment example in `examples/deployment/src/components.rs` declares two components and one connection.

```rust,ignore
let mut app = ApplicationBuilder::new("source-sink")?;
let source = app.component::<Source>("source", ())?;
let sink = app.component::<Sink>("sink", ())?;
app.connections([connect(&source.ports.output, &sink.ports.input)])?;
let app = app.finish()?;
```

The component handles expose typed ports while you assemble the application.
`finish()` returns a reusable `Application`. At this point, no timer has fired and no reactor state exists.

## From an application to a placed topology

### Select a deployment

`app.deployment()` selects all root components and their default implementations.
A deployment can bind a different implementation to a compatible interface.
For example, a camera interface can accept either a hardware camera or a synthetic source.

### Resolve the topology

Boomerang expands the selected components into [reactor hierarchies and connections](composite-reactors.md).
This step determines which reactor instances exist.
It precedes placement because a replacement implementation can introduce different child reactors.

For a hosted application with fixed implementations, `ApplicationBuilder::immediate` configures components as you add them.
Its `finish()` returns a `ConfiguredTopology` ready for hosted compilation.
This path skips the reusable declaration and deployment selection.

### Choose a placement

An **Enclave** groups reactors under one scheduler. A **Federate** groups one or more Enclaves into a single participant.
The hosted runtime-compiled example uses one Enclave by default.

The build script in `examples/deployment/build.rs` calls `resolve_with_bounds` to obtain a `ResolvedTopology`.
It uses `PlacementBuilder` twice on that topology. The table compares both placements with the hosted default.

| Placement of source and sink | How the value reaches the sink |
| --- | --- |
| Same Enclave | One scheduler handles the connection. |
| Different Enclaves in one local process | A local route transfers access to the retained value between schedulers. |
| Different Federates in the TCP example | The producer encodes the value. The central runtime infrastructure (RTI) forwards it to the consumer. |

## Compile the schedule

The compiler uses reaction dependencies to determine execution order.
It builds tables for triggers, ports, actions and reaction priorities.
It also determines which connections need routes between schedulers.

The resulting **schedule image** describes the work a scheduler can perform.
A **binding** connects an operation in that image to Rust code, such as a particular reactor's reaction method.
The image leaves the actual sequence of events open. Timers, inputs and reaction results determine that sequence during execution.

### Runtime-compiled applications

Cargo compiles the reactor methods and the Boomerang compiler into the hosted executable.
At startup, the executable assembles the application and selects a deployment.
`Deployment::compile()` resolves the topology and produces a `CompiledApplication` in memory.
The hosted runtime can use its schedule and registered Rust factories directly.

This path lets startup configuration select among implementations already available in the binary.
For example, the same executable can select a synthetic camera for one run and a hardware camera for another.

Runtime-compiled applications have the downside that they bake the full machinery of the authoring front-end, compiler as well as the scheduler and the dependencies of all of these, into a single binary. This may result in long build times, and large binaries.

### Generated applications

Code generation adds a step to the Cargo build. The build host can even have a different architecture and operating system from the target.

1. Cargo compiles and runs `build.rs` on the host.
2. The script uses `boomerang_codegen::CodegenInput` to compile the selected placement for the target.
3. The generator writes Rust source into Cargo's `OUT_DIR`. The source includes schedule tables, bindings and storage requirements.
4. The target crate includes the generated source with `include!`.
5. Rust compiles and links the generated code with the reactor implementations, runtime and platform support.

The target starts with the schedule already in its executable. It needs no separate schedule file or graph compiler.
Changing the placement requires a new build. The target can still supply initialization values and hardware resources at startup.

**This separation can substantially reduce the target binary size.**
The application builder, graph analysis and code generator remain build-time dependencies.
A constrained device can use a `no_std` runtime and fixed storage sized from the compiled schedule.

The Pico 2W example shows this separation in `examples/pico/Cargo.toml`.
The build script uses the builder and code generator on the host.
The firmware uses the portable API and the Embassy adapter on the device.
Only the board supplies the actual GPIO pin.

## Start the runtime

Both paths supply a schedule image and bindings to the runtime for each Enclave.
The runtime still needs to establish that the platform can execute that schedule.

1. **Preflight.** The runtime checks the required bindings against the available implementations.
   It checks the execution profile, including pacing and the mapping between logical and physical time.
2. **Construct the scheduler.** The runtime checks concrete storage capacities and support for external effects.
   For example, a queue with fewer entries than the schedule requires fails this check.
3. **Initialize reactors.** Factories use instance configuration and platform resources to construct reactor state.
   A [reactor initializer](reactor-initialization.md) runs before the scheduler invokes startup reactions.

Preflight also applies to generated code. A build can establish the required queue capacity, but the platform supplies the actual storage.

## Execute and stop

At each [logical tag](logical-time.md), the scheduler delivers events and identifies eligible reactions.
It invokes their bindings according to the compiled dependencies.
A reaction can publish a value, schedule a future action or request shutdown.

A runner can advance the scheduler and handle waits. Alternatively, a caller can use `Steppable::step()` to advance one bounded turn.
The caller then handles any wait before the next turn.
See `boomerang_codegen/tests/fixtures/runtime/tests/public_application.rs` for a caller-driven example.

A graceful stop request starts shutdown. The runtime finishes the work permitted by the stop boundary.
A hosted deployment runner waits for its workers to finish before it reports the outcome.

## Four independent properties

| Property | Choices | What the choice determines |
| --- | --- | --- |
| Schedule compilation | **Runtime-compiled** or **generated** | Whether schedule compilation runs at startup or during the build. |
| Execution environment | **Hosted** or **embedded** | Which platform supplies clocks, storage and execution resources. |
| Placement | **Local** or **federated** | Whether the application uses one Federate or spans several. |
| Execution control | **Runner-driven** or **caller-driven** | Who advances the scheduler and handles waits between turns. |

Each property answers a separate question. A platform can restrict the available combinations.
For example, a generated schedule can run on a laptop. A local placement can use several schedulers.

## Compare three runs

The `deployment` example (in `examples/deployment`) demonstrates three different constellations of these properties. All three use the same declarations in `examples/deployment/src/components.rs`.

| Command | Schedule | Placement |
| --- | --- | --- |
| `cargo run -q -p deployment --bin runtime` | Runtime-compiled | Local, one Enclave |
| `cargo run -q -p deployment --bin generated` | Generated | Local, two Enclaves in one process |
| `./examples/deployment/run-federated.sh` | Generated | Federated, one Enclave in each of two processes |

All three configurations are **hosted** and **runner-driven**.
The third command also starts a central runtime infrastructure (RTI) process to coordinate the two Federates.
Despite all 3 having different placement, the reactors behave as expected, and the output matches.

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
