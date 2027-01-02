# Boomerang architecture

Follow the [identity and storage design rules](identity-and-storage.md) when choosing IDs, handles, keys and containers.

A **reactor** owns application state. A **reaction** describes when a method can run and which resources it can use.
An **Enclave** groups reactor instances under one scheduler. A **Federate** groups Enclaves under one local coordinator.
A deployment assigns the application to one or more Federates.

The compiler decides which work depends on other work. The scheduler decides which work can run now.
A platform adapter supplies clocks, waiting, and execution resources.

## Follow one connection

The [deployment example](../examples/deployment/README.md) uses the same [reactors and topology](../examples/deployment/src/components.rs) in three placements.
The topology connects two typed handles.

```rust
topology.connections([connect(&source.ports.output, &sink.ports.input)])?;
```

A timer releases `Source` every 250 ms, starting at zero. `Source` publishes the numbers 1 through 5.
The immediate connection preserves the logical tag. `Sink` receives 2 at offset 250 ms and microstep 0 in each placement.

| Run from the workspace root | Placement | Delivery |
| --- | --- | --- |
| `cargo run -p deployment --bin runtime` | One local Enclave | A local port publication makes the consumer ready. |
| `cargo run -p deployment --bin generated` | Two Enclaves in one process | A local route transfers a lease on the value to the destination. |
| `./examples/deployment/run-federated.sh` | Two Federates and a central runtime infrastructure (RTI) process | The sender encodes the value and destination tag for an ordered TCP connection. |

Compare values and full logical tags when you change placement. Worker order and wall-clock arrival times can differ.
For applications with physical inputs, a comparison also requires equivalent input values and assigned tags.

## From declarations to executable tables

1. **Declare the reactor.** The [facade](../boomerang/src/lib.rs) supplies the traits and typed capabilities.
   The [macros](../boomerang_macros/src) derive metadata and adapters for the selected methods.
   The interface declares public ports. Resources describe private actions, timers, and children.
   The configuration supplies construction data. The initializer creates the state for one run.
2. **Assemble the topology.** [`ApplicationBuilder`](../boomerang/src/topology.rs) registers components and checks their connections.
   `finish()` consumes the builder and returns a `ConfiguredTopology`. Configuration can describe children without constructing their runtime state.
3. **Select placement.** The runtime-compiled example uses one local Enclave. A [deployment build script](../examples/deployment/build.rs)
   can use [`PlacementBuilder`](../boomerang_builder/src/compiler/placement_builder.rs) to assign component handles to Enclaves and Federates.
   The same reactor implementation can serve several placements.
4. **Resolve and lower.** The [compiler](../boomerang_builder/src/compiler/mod.rs) resolves implementations and checks the selected topology.
   It computes reaction precedence, route dependencies, delays, and storage requirements before execution.
   Lowering produces immutable tables called *images*. A distributed build also projects coordination tables for its backend.
5. **Bind the application.** Runtime compilation binds the tables to native factories and callbacks.
   [Code generation](../boomerang_codegen/src/render/portable) emits Rust tables, concrete storage types, and target bindings.
   Each instance has separate state, even when several instances share the same implementation.

Use stable paths and schema keys across build, configuration, and process boundaries.
For example, `source` identifies an instance in the example topology.
Within one image, a typed index such as `ReactionIndex` addresses a dense table.
Recompilation can change these indices. Never persist them as component identities.
[`boomerang_runtime_types`](../boomerang_runtime_types/src/image/mod.rs) defines the image contract and checked views for both compiler and runtime.

### Reactor authoring

Manual authoring and facade projection use the same [ReactorBuilder](../boomerang_builder/src/authoring/reactor.rs).
Typed bank methods, facade projection, and deferred interfaces share [ReactorBuilder::register_bank_member](../boomerang_builder/src/authoring/bank.rs).
Registration processes one member at a time to preserve declaration order across grouped ports.
The [resolver](../boomerang_builder/src/authoring/resolve.rs) selects resource and bank keys for each trigger and argument.
The [projection](../boomerang_builder/src/authoring/lower.rs) maps those keys to declaration handles.
`Plan::children()` and `Plan::fields()` provide read-only access in declaration order.
`Plan::methods()` iterates borrowed method views. Each view resolves bank members through the plan’s field keys.
The builder checks handle ownership before it accepts a reaction.
It materializes a named `ReactorDeclaration` for descriptor validation. Explicit imports enter at this boundary.

Hosted and metadata frontends collect components in [ComponentTreeBuilder](../boomerang_builder/src/compiler/authoring/directory.rs).
The collector assigns each direct child a `ChildKey` within its parent plan.
Each child port retains that key in `Field::child`.
`ProjectedReactor` pairs the builder with a table of `ChildHandle` values indexed by that key.
Both frontends use the key to pair each configuration with its handle for `insert_child`.
Use `TopologyDraft::install` for a single component.
Use `TopologyDraft::install_tree` for a hierarchy with one root.
The draft installs parents before children and validates links before it publishes the tree.
Both methods commit implementation selections only after successful projection.
The facade retains the Rust factories and target initializer bindings.

`TopologyDraft::finish()` returns an `AuthoredApplication` with the topology, implementation catalog, and selections.
Use `finish_topology()` only when the consumer needs the structural graph alone.
For explicit compiler records, use `ApplicationTopologyBuilder` directly.
This builder constructs an `ApplicationTopology` without configured reactor declarations.

### Ownership of local compilation

The facade pairs typed Rust factories and inputs with the builder’s [AuthoredApplication](../boomerang_builder/src/authoring/application.rs).
Hosted execution and [local code generation](../boomerang_codegen/src/render/authored.rs) both use `AuthoredApplication::compile_local`.
The hosted entry point selects the current machine and enables automatic lane selection.
The generator supplies the requested target and portable options.
Both paths produce a [LocalProgram](../boomerang_builder/src/compiler/compiled/program.rs).
The facade’s [CompiledSchedule](../boomerang/src/hosted/application.rs) retains the program and the requirements for reuse.
Hosted exports and retained states use `ComponentInstanceId` as their key.
Factory construction and callback layout assignment use the same instance order.
`LocalProgram::child_id` maps each parent and local `ChildKey` to a stable `ComponentInstanceId` in declaration order.
Hosted preflight verifies the parent declaration before it uses these keys to check child implementations.

Each hosted export supplies one symbol table for resources, reactions, and deadline handlers.
Preflight resolves each required symbol once per run.
It uses `BindingSlotIndex` to match reactions to methods and checks their argument roles before initialization.

The compiler assigns port and mode indices during lowering.
It produces observation mappings only on request. Mode observations use slots outside runtime port storage.
The builder [resolves callback layouts](../boomerang_builder/src/compiler/compiled/layout.rs) once per image.
Each layout records the state position, parameter access, port and action indices, and bank members.
Hosted dispatch borrows these rows. Code generation emits equivalent static rows for portable targets.
The facade sizes each callback lane when it creates the reusable schedule.
The facade binds typed observations and checks the concrete Rust factory types before reuse.
[Replay](../boomerang_replay/src/dependencies.rs) identifies same-tag prerequisites for both provider scheduling and delivery checks.
The [hosted adapter](../boomerang_hosted/src/local/resources.rs) validates binding kinds through the runtime before reactor initialization.
It reserves scheduler storage, command buffers, the payload pool and native workers for live execution.
It also [coordinates indexed readers](../boomerang_hosted/src/prefetch.rs) through startup, cancellation and shutdown.

### Logical observation points

[`boomerang_identity`](../boomerang_identity/src/lib.rs) defines stable identities independently of the builder and runtime.
An `ObservationPoint` identifies a publication at an output or a delivery at an input by its `PortId`.
The [camera example](../boomerang_replay/README.md#publication-and-delivery) shows how a 7 ms connection delay changes the delivery tag.
Nested paths select ports during authoring. They use the same observation points as typed port handles.

### Application selection and hosted replay

The [authoring facade](../boomerang/src/deployment/mod.rs) projects Rust interfaces into root contracts.
The [builder](../boomerang_builder/src/compiler/deferred.rs) checks selected implementations before it expands any root.
It rebinds internal connections and identifies incoming edges at the selected boundary.
An excluded root never supplies a factory to the execution image.

The `builder` feature supports both immediate construction and reusable declarations.
Immediate construction uses the reactor declaration as the contract.
Selectable roots use their interface identity and version throughout the selected tree.
Runtime compilation installs reactor factories. Explicit bounds always select target metadata, even in a hosted build.
The [build script](../examples/deployment/build.rs) maps declaration handles into one resolved graph before placement.
A handle from another resolution cannot authorize placement, even if its path matches.

The [replay policy](../boomerang_replay/src/policy.rs) distinguishes input substitution, independent termination guards and isolated verification.
Output capture remains independent. The [hosted monitor](../boomerang_hosted/src/monitor.rs) checks scheduler events against the reference.
Generated resolution rejects capture and replay requests. It also rejects cut edges without providers.

The [replay crate](../boomerang_replay/README.md) owns typed histories, playback, completion checks and comparison.
It depends on runtime contracts. It has no dependency on the compiler, authoring facade or native adapter.
The [hosted adapter](../boomerang_hosted/src/capture.rs) translates accepted scheduler events into recording operations.
Only the active recorder keeps image indices. The sealed recording identifies streams by logical endpoint.

The [input reactor](../boomerang/src/deployment/provider.rs) adapts one typed playback cursor to ordinary logical action scheduling.
Each input already carries its original delivery tag. The replacement connection adds no delay.
The [vision tracker](../examples/vision-tracker/README.md#reactor-composition) uses the same application declaration for both executions.

### Persistent logical histories

The facade's `mcap` feature connects application declarations to the hosted `boomerang_mcap` adapter.
The adapter writes a sealed history one event at a time.
The replay crate owns the [evidence format](../boomerang_replay/README.md#persistent-evidence).
The codec crate supplies canonical payload bytes and structural schema identities.
Import checks each stable endpoint, contract version, payload key, schema and encoding against the new declaration.
The application validates the recorded configuration before deployment.
Source revisions and topology names provide context. They do not determine compatibility.

Persistence covers logical histories on a single host.
It excludes live capture, distributed recording, streaming workers and restoration from checkpoints.

### Physical sender bindings

A reactor initializer can request a sender for a local physical action.
The [builder](../boomerang_builder/src/compiler/authoring/validation.rs) checks each payload type and records the action slots in initializer parameter order.
The [compiler](../boomerang_builder/src/compiler/lower/enclave.rs) resolves those slots to action indices for each instance in its Enclave.

The hosted adapter connects each sender to the execution owner's [inbox](../boomerang_hosted/src/ingress/local.rs).
The [code generator](../boomerang_codegen/src/render/portable/mod.rs) requires a platform function for each requested action.
The generated factory binds the compiled action index to that function.
The [sender](../boomerang/src/sender.rs) stores the validated execution epoch and a function pointer without heap allocation.
The platform checks the epoch when it accepts a sample.
Initializers without sender parameters retain their original factory signature.

### Build and target dependencies

The [Snake manifest](../examples/snake/Cargo.toml) separates the build host from the target.
Cargo build dependencies expose metadata to the build script. Normal dependencies expose executable callbacks to the target.
Use Cargo resolver 2 or later to keep their features separate.
For a portable target, disable the default features of `boomerang` and enable `portable`.
Keep the builder and code generator in the build dependencies.
The [Cargo adapter](../boomerang_codegen/src/cargo_build.rs) tracks inputs and writes generated Rust into `OUT_DIR`.

For custom payloads, give [`PortPayload::KEY`](../boomerang/src/schema.rs) the same value on both sides.
The derive uses the Cargo package name and the path within the crate, including the type name.
Use an explicit `#[payload(key = "app/event/v1")]` across packages or when module paths differ.
Change the key when the payload contract becomes incompatible.
Explicit descriptor bindings check the descriptor fingerprint and callback ABI during target compilation.
At startup, distributed peers check their shared coordination identity before they exchange route indices.
None of these checks authenticates a peer.

## Who drives execution?

See [application build, deployment, and execution](../book/src/application-lifecycle.md) for the four independent properties of a run.

The following choices determine who constructs the bindings and who advances the scheduler.
Placement is a separate decision. A generated deployment can contain several independently driven Enclaves.

| Path | Setup | Execution owner |
| --- | --- | --- |
| [Runtime-compiled](../examples/deployment/src/bin/runtime.rs) | `app.deployment().compile()` compiles the selected application at startup. | `CompiledApplication::run` drives the native scheduler and returns a `Run` with final reactor states. |
| [Caller-driven generated](../boomerang_codegen/tests/fixtures/runtime/tests/public_application.rs) | The build emits a definition. The caller supplies the profile, clock, signal, and state factories to `GeneratedApplication::with_platform`. | The caller or platform adapter calls `step()` and handles waits. |
| [Closed generated](../tests/authoring/generated/src/main.rs) | The [build script](../tests/authoring/generated/build.rs) emits a self-contained local schedule with fixed storage. | `generated::run(generated::config())` drives logical execution to termination. |

A [runtime-compiled application](../boomerang/src/hosted/application.rs) pairs a reusable schedule with the configuration for its first run.
`into_parts()` separates them. Supply a fresh configuration for each subsequent run.
The schedule checks the topology, implementation selections, and concrete types before initialization.

The [application layer](../boomerang_runtime/src/execution/application/mod.rs) shares startup and execution across all three paths.

- `ApplicationDefinition` selects the static image, storage, admission gate, and binding types for generated applications.
  The [hosted adapter](../boomerang_hosted/src/local.rs) supplies these resources directly from the borrowed schedule and native storage.
- `ApplicationResources` prepares the machine and gate before state initialization.
  Setup checks the schedule, binding kinds, execution profile, and storage. A failed preflight prevents reactor initialization.
- `ApplicationInstance` retains the machine, bindings, execution policy, and platform services between turns.
  `Application` exposes control operations such as `step` and `stop`.
  The `Enclave` trait adds the operations that a coordinator needs for tag retirement and shutdown.

## How a deployment dispatches a reaction

In the [deployment example](../examples/deployment/src/components.rs), the scheduler selects `Sink::receive` when the input arrives.
The runtime-compiled application looks up the method on the selected reactor instance.
Both generated placements call the same generated adapter for `receive`.
Moving the producer to another Federate changes how the input arrives. The receiving Enclave still dispatches the reaction locally.

The scheduler issues a ticket with a `ReactionIndex` in the Enclave image.
The binding selects the instance and callback. The way the application binds its target determines the call path.

| Binding | How the binding selects the callback | How the callback receives inputs |
| --- | --- | --- |
| [Runtime-compiled](../boomerang/src/hosted/execution.rs) | Setup binds each reaction to an instance and a `MethodIndex`. The worker calls `ReactorImplementation::invoke`. | Each worker lane reuses storage for a borrowed `Frame`. |
| [Closed generated, authored target](../boomerang_codegen/src/render/portable/runner.rs) | `authored_schedule` emits a direct call to the method adapter for each reaction. | The portable dispatcher builds a `Frame` in fixed stack arrays. |
| [Closed generated, explicit target](../tests/authoring/generated/tests/modal.rs) | `local_runner` and `local_runner_with_payloads` resolve names during target verification. Dispatch passes the stored `MethodIndex` to `ReactorImplementation::invoke`. | The same portable dispatcher supplies the frame to generated or handwritten implementations. |
| [Generated deployment, authored target](../boomerang_codegen/src/render/portable/bindings/callbacks/authored.rs) | Generated code selects the method adapter directly. | `routed_invoke` wraps borrowed inputs in a `Frame` and forwards commands to the generated writer. |
| [Generated deployment, explicit descriptor](../boomerang_codegen/src/render/portable/bindings/callbacks/mod.rs) | Generated code calls the exported callback symbol for the reaction. | The callback receives the runtime context, state, and typed arguments directly. |

### Index domains and frame lifetime

A `MethodIndex` identifies a position in one implementation's `Describe` signatures, including deadline handlers.
Two instances can share a method index while their reactions have different image indices.
An explicit target can also declare methods in a different order from the build host.
The [target verifier](../boomerang/src/portable/mod.rs) records that mapping once, before initialization.

An `ArgumentIndex` selects one parameter in the callback signature.
For example, `Sink::receive` takes the value, tag, and stop capability in that order.
The [reaction macro](../boomerang_macros/src/authoring/methods.rs) generates typed constants for these positions.
The adapter checks the argument count, roles, and explicit paths before it borrows values.

Runtime-compiled and generated applications share [frame preparation and command routing](../boomerang/src/binding.rs).
The binding reads the scheduler's input tables and borrows payloads from the pool for one invocation.
A bank occupies one argument slot. Absent members retain their positions.
Output and action commands use the argument index and, for a bank, the member index to select a compiled destination.
`Frame::finish` preserves the first command failure and any direct effect that the callback reported.

Setup for runtime compilation reserves space for the largest frame on each lane and separate storage for parallel batches.
Payload boxing, command buffer growth, and application code can still allocate.
The [manual plan API](../boomerang/src/plan.rs) accepts named inputs and builds temporary tables for each call.
Deployed schedulers bypass that API.

## One scheduler turn

One [machine](../boomerang_runtime/src/sched/machine/mod.rs) owns the mutable scheduling state of each Enclave.
This state includes queued events, current-tag presence, ready reactions, active modes, outstanding invocations, and progress.
Bindings own concrete reactor states and payloads. The scheduler uses checked handles to refer to values.

A [driver](../boomerang_runtime/src/execution/driver/mod.rs) requests a bounded amount of scheduler work per turn.
A turn can end before a tag completes. The work quota limits scheduler operations. It does not limit callback duration.

1. The machine delivers events at the current tag. It checks active scopes, compiled dependencies, and applicable route authority.
2. The machine uses precedence and priority to select an eligible reaction. It issues an invocation ticket.
   The ticket reserves its reactor until the machine accounts for the result.
3. The driver checks [physical release and start deadlines](../boomerang_runtime/src/execution/timing/mod.rs).
   A wait retains the ticket. A start at the deadline is on time. A miss can select a handler in place of the body.
4. The binding invokes the callback outside scheduler mutation and admission locks.
   [Runtime command storage](../boomerang_runtime/src/execution/context/mod.rs) holds port writes, action requests, mode changes, and stop requests.
5. The machine validates the returned commands before it applies them. Publication can make more reactions ready.
   The driver releases payloads when the machine transfers their handles back to the binding.

The batch driver can issue independent invocations at the same dependency level.
Each lane has a private command journal. The machine applies reports in ticket order, even if callbacks finish in another order.
The scheduler cannot reverse changes that a callback already made to an external device.

### Time and presence

A [tag](../boomerang_runtime_types/src/time.rs) orders events by elapsed offset and then by microstep.
At tag `(250 ms, 3)`, the following operations have different results.

| Operation | Destination tag |
| --- | --- |
| Publish through an immediate connection | `(250 ms, 3)` |
| Schedule a logical action with zero total delay | `(250 ms, 4)` |
| Apply a positive delay of 5 ms | `(255 ms, 0)` |

A port value is present for its tag. A later microstep is a different tag.
A periodic timer computes its next release from the previous timer tag. A slow callback does not shift the timer schedule.

[Modal scopes](../boomerang_runtime/src/sched/modes/mod.rs) control reaction eligibility.
History preserves the remaining delay and microsteps of dormant logical work.
Reset cancels retained work in the affected subtree and restores the declared initial modes and restart work.

### Waiting, admission, and completion

`DriverStep::Continue` requests another turn. `Pending` identifies missing prerequisites and reports the wake registration result.
Recheck the prerequisites immediately for `WaitRegistration::Ready`. An armed registration permits a platform wait.
A wake requests another check. It grants no authority to execute a tag.

An empty queue cannot prove completion. For example, a native producer can reserve capacity before it samples a physical input.
The [admission gate](../boomerang_runtime/src/sched/admission/mod.rs) records that reservation before the timestamp exists.
The producer must publish the input or cancel the reservation.
The gate serializes these changes with publication of [computational finality](../boomerang_runtime/src/sched/progress/mod.rs).
A changed admission revision invalidates a progress scan that used the previous revision.

Computational finality means that no remaining work can affect the selected scope through a given bound.
The compiler supplies the affected-reactor sets. A completion query reads existing evidence without closing input admission.
Completion also requires resolution of applicable [external effects](../boomerang_runtime/src/sched/effects/mod.rs).
For example, publishing a port value does not prove that a device accepted a command.
Both supervised and unsupervised effects require physical release.
An unsupervised callback reports its return explicitly. Completion makes no claim about delivery and records no commitment for it.
A supervised binding defines when an operation counts as committed. It reports immediate outcomes directly. The optional `deferred-effects` policy tracks acknowledgments in bounded storage.

### Evidence for one reactor

A supervisor selects one reactor index in one Enclave and one execution epoch.
The scheduler uses the compiler's affected-reactor sets to constrain the proof.
A child's effect belongs to the child. A data dependency can still delay the parent.

1. Start with the scheduler's execution horizon. Startup and modal transitions can withhold a candidate.
2. Restrict the candidate to precede each applicable event, active invocation, pending action and scheduled shutdown.
3. Check unresolved input reservations and the earliest possible future input.
4. Check inbound route progress, including delayed deliveries. Unknown upstream progress prevents publication.
5. Recheck the admission revision under the gate. Restart the scan if a producer changed the revision.
6. Publish the bound to the admission gate and the reactor together.

A passive query reads that bound. It never installs a cutoff or schedules a callback.
The scheduler also checks for unresolved operations through the requested bound.
Failure, cancellation or uncertain device state precludes success.
An idle interval needs no command. An unrelated pending operation cannot delay this reactor's effect check.

The commitment count includes all known commitments at the time of observation.
It does not identify the input that caused an operation.
Measure response from admission to commitment only with a declared flow or correlation rule.
Output closure alone cannot authorize a simulator step across a required timer or action.

## Cosimulation architecture

A simulator chooses when to exchange data with the application.
The runtime separates three decisions at each exchange.

| Question | Authority |
| --- | --- |
| What time has the platform reached? | The [clock](../boomerang_runtime/src/execution/timing/mod.rs) supplies a monotonic sample for the current execution epoch. |
| Which work can run? | The scheduler checks dependencies, input admission and applicable coordination grants. The driver checks physical release before callback entry. |
| Which outputs are complete? | [`Machine::completion`](../boomerang_runtime/src/sched/machine/mod.rs) checks computational finality and unresolved effects for a reactor or Enclave. |

A caller-driven generated application accepts a platform clock and wake signal through `GeneratedApplication::with_platform`.
Each [`Steppable::step()`](../boomerang_runtime/src/execution/application/mod.rs) advances one bounded turn.
A pending result tells the caller what to wait for. A clock advance can wake the driver without granting execution authority.

For example, suppose a simulator advances from 10 ms to 20 ms.
A timer at 12 ms and an action at 15 ms retain their original tags and deadline rules.
To read the output through 20 ms, the simulator needs evidence for [`ProgressBound::ThroughTime`](../boomerang_runtime/src/time/mod.rs).
A proof through the tag `(20 ms, 0)` leaves later microsteps at 20 ms unresolved.
Reading the clock or observing a pending turn cannot establish completion.

The runner for runtime-compiled applications and `DeploymentRunner` use `NativeClock` by default.
`DeploymentRunner::add_prepared_deployment` binds the clock source to the epoch from the prepared execution profile.
`NativeClock::new()` captures a monotonic origin. A standalone application binds it explicitly with `.bind(epoch)`.
With `manual-clock`, `ManualClock::new(domain)` returns a single-use registration source and a host controller.
Registration selects the clock type for each `DeploymentRunner<C>`, its workers and its generated input handles.
The [hosted clock adapter](../boomerang_hosted/src/deployment/clock.rs) defines each clock's wait and startup behavior.
Native workers retain no manual clock state or runtime clock selection, even when the application enables both clocks.
The host owns the only control handle. Each `ClockReader` shares its domain, epoch and atomic nanosecond counter.
Each worker registers its earliest physical release or observation deadline.
A sender whose route progress depends on physical time also requests the next clock tick.
Registration and advancement use the same lock. A worker resamples immediately if its deadline has already passed.
An advance signals each due worker once. Closure and failure interrupt every worker.
Sampling takes no deadline lock. The deployment invalidates the readers when the runner exits.
The [cosimulation example](../examples/cosimulation/README.md) holds time fixed during admission of its single synchronous source.
The optional [output observer](../boomerang_hosted/src/deployment/output.rs) reads established evidence on the owning worker.
A native worker combines requested wake times with its clock wait. A manual worker waits for signals.
The [S6 plan](scheduler-s6-recovery.md) covers external clock control and timestamped input batches with source progress.
Each service is independently selectable in that design.

## Coordination and termination

The [local coordinator](../boomerang_runtime/src/execution/deployment/mod.rs) owns membership, startup barriers, stop decisions, and the first failure within a Federate.
The [hosted deployment runner](../boomerang_hosted/src/deployment/runner.rs) prepares a worker for each local Enclave.
It validates routes and prepares resources before factories run. All factories finish before workers execute reactions.
The runner checks worker joins separately from scheduler cleanup.
[Snake](../examples/snake/src/main.rs) uses this arrangement for its keyboard and game.

A local route keeps a publication outstanding until the destination accepts responsibility.
A [lease](../boomerang_runtime/src/storage/lease/mod.rs) lets several consumers read one immutable payload.
The final release makes the storage available for reuse. Local delivery needs no wire codec.

For multiple Federates, the [hosted member](../boomerang_hosted/src/federated/mod.rs) reports its next candidate to the central RTI.
The [RTI](../boomerang_central_rti/src/compiled/state/mod.rs) uses compiled dependencies and in-transit tags to grant safe progress.
The sender applies the route delay once. The receiver admits preceding payloads before exposing a later grant.
A member cannot infer global termination from local idle state.
See the [central protocol](federated-protocol.md) for timing, trust assumptions, and transport limits.

A [graceful stop](../boomerang_runtime/src/sched/lifecycle/mod.rs) closes fresh admission and drains eligible work.
An application timeout includes ordinary work at its boundary. A coordinated stop uses an exclusive boundary for ordinary work.
The machine schedules eligible shutdown reactions and releases resources.
Abort cancels queued work without shutdown callbacks. Failure retains the first cause.
Neither result guarantees rollback of external commitments.

## Storage and diagnostics

The default [portable runtime](../boomerang_runtime/README.md) uses `no_std` and requires no allocator.
Generated storage has fixed capacities. Count simultaneously retained payloads, queued events, and commands per invocation when you size it.
A full event queue can fail execution even when the payload pool has free space.
Runtime-compiled applications can grow host storage subject to configured limits. Use `RunOptions::storage` to set ceilings.
The [Pico example](../examples/pico/README.md) shows the [Embassy adapter](../boomerang_embassy/src/lib.rs) and linked memory checks.

[Diagnostics](../boomerang_util/README.md) expose two different views of execution.
Trace records describe individual decisions. Bounded capture can overwrite older records.
Telemetry samples scheduler counters and lifecycle state. A hosted exporter sends snapshots to the [monitor](../boomerang_monitor/src/receiver.rs) over UDP.
Neither stream guarantees complete delivery. Use application values and logical tags to check behavior.
