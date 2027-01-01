# Reactor authoring checks

Run these commands at the repository root. Use Rust 1.100 or later for the current workspace.

## Shared declaration

The [runtime-compiled entry point](live/src/main.rs) and [build script](generated/build.rs) call the same [topology function](shared/src/topology.rs).
The [component module](shared/src/application.rs) imports `rx::prelude::*` in both crates. Cargo names the facade `rx`.
The build script collects descriptions without calling state initializers.
The target uses the same module paths and constructs each state after validation.
For unit configuration, the target uses `Default` if the state omits `#[init]`.

Use `ApplicationBuilder::with_bounds` for generated storage limits.
Pass the finished graph and Cargo target to `boomerang_codegen::render::authored_schedule` for one local Enclave.
This renderer supports unit, boolean and integer root configurations directly.
For other root values, use a deterministic function available at the same path in both crates.
The [delayed edge fixture](shared/src/edges.rs) uses `component_with::<edges::Source>("source", rx::config_factory!(crate::edges::burst))`.
Each build reconstructs child configurations from its parent. Keep device acquisition in the initializer.

[GainPorts](contracts/src/lib.rs) lives in a separate package.
[Gain](shared/src/gain.rs) imports a re-export through an alias.
The `#[reactor]` attribute selects the public interface and configuration.
The `#[init]` attribute selects an ordinary constructor.
The method `scale` has one eligible input and one eligible output.
The argument names have no binding significance.

[Source](shared/src/application.rs) configures two private timers.
The periodic timer has an offset of 1 ns and a period of 2 ns.
The one-shot timer fires at 5 ns.
The reaction receives separate presence values for both timers.
At 5 ns it publishes 1, the pair `(12, 34)` and the composite value `(Sample(42), [7; 16])`.

[The topology](shared/src/topology.rs) connects the source to two Gain instances with factors 2 and 3.
Both instances select the same implementation. The observer has two trigger inputs.
It uses explicit trigger paths and optional borrows because each input can trigger it independently.
The observer checks the pair and sample on two nontriggering inputs before it requests graceful shutdown.
Hello checks state continuity between startup and shutdown.

## Reaction dispatch

The [deployment example](../../examples/deployment/src/bin/runtime.rs) and [build script](../../examples/deployment/build.rs) share one [component module](../../examples/deployment/src/components.rs).
Both use `#[reactions]` and the same topology function.

- Runtime-compiled execution resolves each name once when it builds the plan. It uses the local signature index for each callback.
- Generated schedules from shared declarations select a typed method at compile time.
  The method name forms a type key, so the target can declare methods in a different order.
- The scheduler keeps its own reaction indices. The compiler never stores the local signature index in a portable image.

The explicit `ReactorImplementation::invoke` entry point still accepts names.
The low-level `local_runner` and `local_runner_with_payloads` functions use this entry point for explicit target types.
This preserves [handwritten implementations](generated/tests/modal.rs) without macro-generated adapters.
Use `authored_schedule` for direct typed calls in a closed schedule.

Deployment preflight verifies each target configuration before state construction.
The constructor consumes the verified value once, including values that a parent supplies to its children.
The [initialization test](../deployment/tests/initialization.rs) checks that a failed child constructor releases the parent state.

## Payload contracts

The default drivers infer storage from port declarations. A tuple is one payload.
The following interface needs no registry.

```rust
#[derive(Default, boomerang::Interface)]
struct Ports {
    y: boomerang::Output<u32>,
    yy: boomerang::Output<(u32, u32)>,
}
```

Both fields are eligible writes. Select one with `#[write(y)]` or `#[write(yy)]`.
The binding check counts eligible resources before it compares payload types.
Changing a parameter name has no effect.

The [portable schema](../../boomerang/src/schema.rs) supports the following types.

- Unit, `bool`, `char`, fixed-width signed and unsigned integers, `f32` and `f64`.
- `Option<T>`, fixed arrays and tuples of up to 12 elements. Each element must implement `PortPayload`.
- Application types with an explicit stable key. Generic port declarations need a `T: PortPayload` bound.

```rust
pub struct Sample(pub u64);

impl boomerang::PortPayload for Sample {
    const KEY: boomerang::SchemaKey =
        boomerang::SchemaKey::new("authoring/sample/v1");
}
```

Change the key when the payload contract changes. Keep the same key in host and target builds.
Composite keys encode nesting, element order and array length. A key has a 256-byte limit in this experiment.
The compiler uses local `TypeId` values to check handles and detect conflicting keys.
Only stable keys enter descriptor fingerprints. A key cannot prove equivalent representations across builds.

Use `boomerang::ApplicationBuilder` for runtime-compiled and generated execution.
Call `component::<T>(name, config)` to obtain typed ports. Connect the ports before calling `finish()`.
The frozen graph supports independent deployment plans through `PlacementBuilder::new(graph.topology())`.
For runtime-compiled execution, use `ApplicationBuilder::immediate` with the hosted feature.
A manual implementation without a generated initializer registration needs `register::<T>` before its first use.
Build scripts use `ApplicationBuilder::with_bounds` for target metadata without host factories.
Call `graph.compile_for(target)` to obtain the schedule for `render::local_runner`.
This call borrows the graph and leaves live factories available for subsequent execution.
The [Snake build script](../../examples/snake/build.rs) shows explicit placement of generated component definitions.
The native driver boxes each published value. The generated driver constructs a nested enum from the selected interfaces.
Its largest variant affects every payload and journal slot.
The [application](shared/src/application.rs) uses a tuple alias and a nested tuple with a move-only element.
The [topology](shared/src/topology.rs) connects both tuples through typed handles.

Use `local_runner_with_payloads` for an explicit portable payload set.
An explicit set still requires port schema implementations. Keep its keys consistent with the portable contracts.
The builder checks membership in the selected set during application compilation.

## Editor diagnostics

The [fixture](../../boomerang_macros/tests/fixtures/authoring/src/lib.rs) includes valid generic aliases and indexed bindings.
The following command intentionally fails. It enables the invalid declarations together.

```sh
cargo check --manifest-path boomerang_macros/tests/fixtures/authoring/Cargo.toml --features static-errors
```

Rust-analyzer 0.3.3154 published these rustc diagnostics through `textDocument/publishDiagnostics` after a check on save.
The check used the fixture manifest with `static-errors` enabled. The ranges below came from the language server.
The test did not inspect a rendered editor window.

| Error | Underlined source |
| --- | --- |
| Two eligible outputs with different payloads | `Out` in `rx::Out<u32>` |
| Unknown output | `absent` in `#[write(absent)]` |
| Write to input | `input` in `#[write(input)]` |
| Incompatible parameter payload | `input` in `#[trigger(input)]` |
| No activation source | Method name `inactive` |
| Unknown trigger | `unknown` in `#[reaction(unknown)]` |
| Missing payload schema | `rx::Output<NoSchema>` |
| Incorrect metadata-only input type | `i32` in `&i32` |

Rust also reported ambiguity at `Out` in the Wave 1 Gain test with a second `u32` output.
The explicit selector fixed that error. Rust can include verbose trait details after the primary diagnostic.
Missing fields and incorrect directions currently share a diagnostic.

## Compile declarations and check diagnostics

```sh
cargo test -p authoring-shared --test signatures
cargo test -p boomerang_macros --test cargo_native
cargo test -p boomerang_builder --features descriptor-fingerprint --test authoring_import
cargo test -p boomerang_codegen --test portable
cargo test -p authoring-generated
cargo doc -p authoring-contracts --no-deps
```

The signature tests invoke adapters directly. They include move-only action rejection, command order, mode requests, a deadline handler and an effect result.
These tests provide no scheduler evidence for those features.
The compiler tests check ordered arguments, distinct instance slots, invalid access, reserved names and fingerprint drift.
They also reject conflicting payload identities, reversed input and output roles, missing slots and extra slots.
The generated test changes the target timer offset. Target verification fails before initialization.

## Execute

```sh
cargo run -p authoring-live
cargo run -p authoring-live -- --fast-forward
cargo run -p authoring-generated
```

The runtime-compiled application compiles in process. It uses the native clock by default.
The generated application imports metadata during its build. Its target uses an allocator-free logical driver.
The fast-forward run and generated run produce the same observations.

```text
Graceful
timer activations = 3
startup, observation, shutdown = [1, 1, 1], values = [(2, 3, Tag { offset: 5ns, microstep: 0 })]
```

The hosted and portable adapters pass the scheduler's [logical tag](../../boomerang_runtime_types/src/time.rs) directly to each reaction.
The signature test supplies a microstep of `1u64 << 40` to detect truncation.
The application checks every timer tag and presence pair.
At 1 ns and 3 ns, only the periodic timer fires.
At 5 ns both timers fire in one activation.
Native execution can drain additional periodic events up to the physical shutdown boundary.
The native check validates every additional tick and requires exactly one observation at 5 ns.

## Runtime-compiled examples and regression suites

Each [public example](../../boomerang/examples) uses the shared CLI runner.
Run one example with `cargo run -p boomerang --example gain -- --trace`.
The [integration tests](../../boomerang/tests) group distinct behaviours across the examples.
Use the [suite guide](../../boomerang/examples/README.md#regression-suites) to select a target.
[Gain](../../boomerang/examples/gain.rs) uses the shared [ApplicationBuilder](../../boomerang/src/topology.rs).
Use `component::<I>(path, config)` to declare an implementation with an initializer.
Connect typed handles through `instance.ports`. Retrieve nested handles through `app.ports(path)`.
Hosted storage grows from initial sizing hints. Use `RunOptions::storage` for hard ceilings.
Use `ApplicationBuilder::register` for explicit child registrations.
The build script supplies target bounds through `ApplicationBuilder::with_bounds`. Each reactor declaration identifies its contract.
The target reconstructs child configurations from parent resources before initialization.
The hosted examples run without generated scheduler tables.

Compare the examples with `boomerang/tests/<target>.rs` at integration commit `4e488f5d`.
The wiring suite defines its own reactors. The other suites reuse selected examples.

```sh
cargo test -p boomerang --test timing --test wiring
```

| Example | Hosted execution and final state |
| --- | --- |
| `action_is_present` | Startup sees absence. The same method receives one unit action at (1 ns, 0). Shutdown observes success. |
| `gain` | The parent writes 1 to `scale.input`. The connection from `scale.output` to `sink.input` delivers 2 once at (0, 0). |
| `hello_world` | A child preserves state between startup and idle shutdown. The final state records shutdown. |
| `hello` | Three instances each receive five actions. Every delivery occurs 200 ms after its timer. One instance belongs to a nested composite. |
| `count` | The generic reactor publishes i32 at 0, 1, 2 and 3 seconds. The shutdown snapshot includes the final tick. |
| `timer_is_present` | The two timers fire 20 and 30 times respectively before 1 second. Startup observes only the first timer. Shutdown also observes only the first timer. |

The lifecycle methods verify startup and shutdown through activation and state changes.
The reactor API lacks separate lifecycle presence handles.
The hosted `count` test checks output absence before publication through the runner. The reaction keeps write-only access.
The `hello` example preserves the original fixed timer offset and period. Its period constructor argument remains unused.
The repeated-action fixtures check multiple zero-delay deliveries.

### Selected generated comparison

The [timing application](shared/src/timing.rs) uses the same reactor methods in both drivers.
The [build script](generated/build.rs) imports metadata and emits an independent executable schedule.
The parent writes 42 to its child at tag (0, 0).
The child schedules a unit action and observes it once at (1 ns, 0).
Both drivers check the delivery count and shutdown snapshot after execution.
The runtime-compiled test also registers an unrelated implementation and omits the requested type.
Assembly reports the missing implementation at `main/probe` before exposing the parent.
The test registers the requested implementation and retries on the same application.
The separate two-Gain application covers typed wiring, payloads and constructor selection.

```sh
cargo test -p authoring-live -p authoring-generated --test timing
```

### Microsteps and hierarchy

These checks use the behavior of `boomerang/tests/microsteps.rs` and `boomerang/tests/hierarchy.rs` at `4e488f5d`.
The timing suite checks microsteps. The wiring suite checks hierarchy.

```sh
cargo test -p boomerang --test timing tags -- --nocapture
cargo test -p boomerang --test wiring hierarchy -- --nocapture
cargo test -p authoring-generated --test microsteps
cargo test -p boomerang_builder --test topology_authoring
```

**Microsteps.** The [public example](../../boomerang/examples/microsteps.rs) writes 1 to a child input and schedules one immediate unit action.
The action writes 1 to the second input. Each optional borrow has an explicit trigger.
The public test and the [generated comparison](generated/tests/microsteps.rs) independently verify the same ordered trace.
Only the generated comparison uses the [build-time declarations](shared/src/microsteps.rs).

| Logical offset | Microstep | x | y |
| --- | --- | --- | --- |
| 0 ns | 0 | 1 | absent |
| 0 ns | 1 | absent | 1 |

The inner assertion detects stale presence. The final trace detects missing, duplicate or reordered delivery.
This case schedules one action. The repeated-action fixtures cover multiple deliveries.

**Hierarchy.** The [public example](../../boomerang/examples/hierarchy.rs) preserves the container, its inner gain and both receivers.
The source publishes 1. The container forwards its input to the gain.
The gain multiplies by 2. The container forwards that output through two separate public ports.
Both receivers recorded exactly one value of 2 at `Tag::ZERO`.

The typed API follows the direction of data flow. Use `connect` for sibling output-to-input connections.
Use `forward_input(parent, child)` and `forward_output(child, parent)` across one containment boundary.
Both methods require matching payload types. Existing topology checks validate handle ownership and structural direction.
The compiler already represents immediate local forwarding. The container needs no relay reaction.
The hosted test covers one local enclave. The generated microsteps test checks direct parent writes to child inputs.

The container supplies the gain factor once through `Child::new(2)`. One registration serves both receivers.

### Port collections

Use `[Output<T>; N]` for fixed lanes. Use `Bank<Input<T>>` for a hosted configured width.
An `Input<[T; N]>` carries one payload. The aggregate `Inputs<T>` enumerates present lanes in numeric order.
The [runtime-compiled example](../../boomerang/examples/port_bank_reaction.rs) preserves gaps through index 10.
The [generated test](generated/tests/lanes.rs) checks sparse presence and distinct child configuration.

### Hosted child assembly

```sh
cargo test -p authoring-live --test assembly --test timing
cargo test -p boomerang --test wiring children
```

The parent declares each child and supplies its configuration. The hosted visitor associates that value with the resolved child path.
The registry maps the selected Rust implementation to its stable implementation name and constructor.
The application resolves all descendants before wiring. The compiler checks the public interfaces before state initialization.
Both the component descriptor and the executable export use the same plan.
The configuration moves into the deferred constructor without a `Clone` requirement.
A second call to `add` cannot replace a declared child through a nested path.

The [assembly test](live/tests/assembly.rs) uses three children with the same public shape.
Two share an implementation. The third uses `Child::select` to choose a different implementation of the same declaration.
For generated alternatives, the second type in `#[reactions(Node, Alternative)]` owns the build-time metadata.
Without that type, the declaration owns the metadata. This permits device-only state types.
The parent configures once. All three constructors wait until execution and receive distinct strings.
The [Hello example](../../boomerang/examples/hello.rs) also checks repeated use of one implementation at different nesting depths.

The current registry accepts one stable name per implementation type. All instances under that name need compatible descriptors.
The topology builder rejects a repeated implementation on one ancestor chain to prevent unbounded recursion.
Sibling instances of the same type remain independent.

### Native execution and application timeouts

`ConfiguredTopology::run` uses a monotonic clock. It has no default timeout.
Use `CompiledApplication::run` with `RunOptions` to set the timeout, worker limit and storage ceilings.
The host limits parallel callbacks to the available processors and the compiled schedule width.
Worker limit one uses the same scheduler and transfer requirements.
The scheduler owner publishes each batch in slot order. Deadline and direct-effect callbacks execute outside parallel batches.

Use `run_logical` to advance logical time without physical waits.
The runtime rejects physical release requirements before state initialization.
An application timeout includes ordinary callbacks at the exact timeout tag.
Shutdown observes the same timer presence. Later microsteps fall outside the timeout.
The coordinated graceful stop boundary remains exclusive.

Bind a [physical sender](live/tests/native.rs) with `graph.physical_input::<T>(instance, action)` before the run.
Call `send` from a separate producer thread. It waits for scheduler acceptance and returns the original value on rejection.
Never wait for acceptance inside a callback or initializer.
The scheduler samples capture time after it reserves capacity. Producer timestamps are outside this interface.
Drop every sender clone to let an idle run terminate automatically.

Attach one fresh exporter observation handle per run with `graph.observe(handle)`.
Generated applications accept a clock, a wait function and an optional observer through `run_with_clock`.
Enable the shared runtime's `telemetry` feature for hosted sampling.
Keep the exporter alive through scheduler shutdown for the final publication attempt.

```sh
cargo test -p boomerang -p authoring-generated --test timing
cargo test -p authoring-live --test native --test burst --test horizon
cargo test -p authoring-live -p authoring-generated --test deadlines
```

## Link for Arm

Install the Rust target `thumbv8m.main-none-eabihf` before the first build.
The isolated [device application](device/src/main.rs) uses the same build script as the generated application.
The target factory acquires the Cortex-M SysTick peripheral. The host never acquires it.

```sh
cargo check -p authoring-shared --no-default-features --target thumbv8m.main-none-eabihf
cargo build --locked --manifest-path tests/authoring/device/Cargo.toml --release --target thumbv8m.main-none-eabihf --target-dir target/authoring
artifact=target/authoring/thumbv8m.main-none-eabihf/release/authoring-device
python3.13 examples/pico/check_linked_memory.py "$artifact"
cargo tree --locked --manifest-path tests/authoring/device/Cargo.toml --edges normal,no-proc-macro --target thumbv8m.main-none-eabihf
llvm-nm --defined-only "$artifact" > target/authoring/symbols.txt
if grep -E '__rust_(alloc|dealloc|realloc)|__rg_' target/authoring/symbols.txt; then exit 1; fi
```

Check the symbol list for allocator calls. Reject normal target dependencies on the builder, code generator, hosted executor or legacy runtime.
The Arm application does not exercise modes.
These checks do not establish stack bounds, peripheral behavior, boot success or hardware timing.

## Workspace verification

Use serial test execution for local network tests. These checks require local sockets.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
RUST_TEST_THREADS=1 cargo test --workspace --no-fail-fast
cargo test -p boomerang_hosted --features parallel --lib
cargo test -p boomerang_runtime --all-features --test steady_allocation -- --test-threads=1
cargo test -p boomerang_codegen --test isolation --test runtime
```

The allocation test covers runtime steady operations. The Arm symbol check covers the linked application.
Runtime-compiled and portable dispatch share argument projection and indexed command routing.
Runtime-compiled setup reserves frame storage for each worker and batch storage for parallel calls.
Portable execution uses fixed stack arrays.
The manual `InvokeMethod::call` adapter builds a temporary argument table from named inputs.
Runtime-compiled payload boxing, command growth and user callbacks can still allocate.

## Production limits

The scheduled path accepts one local enclave.
Direct child projections use the same payload keys. The topology validates each child against the parent’s public port expectations.
Generated schedules still supply target configuration separately. Keep it consistent with the parent’s declaration.
Hosted assembly owns the original configuration. Its registry and configuration storage are absent from portable-only builds.
The compiler checks the projected interface. It cannot compare arbitrary configuration values.
Logical actions carry typed values. The runtime-compiled adapter also accepts ordinary physical input.
Hosted event, command and payload storage grows within configured ceilings.
The generated adapter uses compiler-sized arrays and typed state fields.
The generator joins instance path segments with underscores after removing leading underscores from each segment.
It rejects invalid Rust identifiers and collisions after the `instance_` prefix.
Implementations that share a catalog entry need the same resource configuration.
The generated path checks flat resource declarations. Nested groups still need portable path traversal.
Neither consumer accepts unsupported resource kinds as reaction arguments.

## Scheduled mode transitions

```sh
cargo test -p boomerang --test modes
cargo test -p authoring-generated --test modal
cargo test -p boomerang_builder --test authoring_import
```

The [hosted example](../../boomerang/examples/modal_basic.rs) schedules both pulses at startup.
Only A runs at 1 ns. It requests a reset to B.
Only B runs at 2 ns. It requests a reset to A before shutdown.
The integration test checks the ordered tags and confirms that shutdown ran.
The independent [generated test](generated/tests/modal.rs) schedules a third pulse at 3 ns to observe A again.

The [three-mode example](../../boomerang/examples/modal_count_3_modes.rs) preserves the separate pulse and advance actions.
The integration test checks the final sequence `one, two, three, one, two, three`.

The compiler collects flat mode names from the default value, resource scopes, reaction scopes and transition targets.
Use distinct, nonempty names for each variant. The `Mode` trait cannot enumerate unused variants or detect name aliases.
Each reaction has at most one transition destination. Both drivers submit the compiled mode effect only on request.
The import test rejects missing groups and competing destinations.
The macro fixture verifies that rustc rejects `Foreign::Ready` when the declared group uses `Local`. Both variants have the same name.
The builder checks the Rust group identity of field selectors during resource traversal.
The generated driver checks the declared scope and local group identity before initialization.

## Pending logical work

```sh
cargo test -p authoring-live -p authoring-generated --test pending
cargo test -p authoring-shared --test signatures
```

Both drivers run the same [declaration](shared/src/pending.rs) twice.
The configuration selects which reaction requests re-entry. Both configurations use the same topology.
At 1 ns the active mode schedules work with a 5 ns delay and exits. At 2 ns the inactive mode requests re-entry.

| Request | Required result |
| --- | --- |
| History | The local timer fires at 6 ns. Values 1 and 2 arrive at 7 ns on microsteps 0 and 1. |
| Reset | The timer restarts at 2 ns and fires at 7 ns. The reset discards both actions. |

A pulse at 9 ns verifies that both runs returned to the active mode.
The application timeout sets the observation limit. This comparison does not test events at the timeout boundary.
Both drivers check the reset count and the precise timer tag. The generated fixture reserves eight events.

## Public execution checks

Run `cargo test -p boomerang --tests` for the five hosted regression suites.
They check wiring, timing, mode transitions, inputs and effects.
The [repeated action fixture](shared/src/repeated.rs) checks payload order and move-only ownership across both execution paths.
The [native input tests](live/tests/native.rs) check idle keepalive and split-reactor replies.
The [input suite](../../boomerang/tests/inputs.rs) checks late replies and a reactor that handles its own replies.
The [deployment example](../../examples/deployment/src/bin/runtime.rs) shares the [generated application declarations](../../examples/deployment/src/components.rs).

Run `cargo test -p boomerang_runtime --all-features --test steady_allocation -- --test-threads=1` for allocation stability.

## Initializer authority and failure

Call `ApplicationBuilder::stop_handle()` before the graph freezes.
Pass the handle through the initializer configuration to a worker.
The handle keeps idle execution alive until the worker drops it or requests a graceful stop.
A request after termination fails. Reactions use `Stop` for ordered commands.
See the [worker regression](../../boomerang/tests/inputs.rs).

The hosted and closed generated drivers retain a reaction's error message for invocation failures.
The hosted caller can also recover the scheduler error through `downcast_ref`.
Direct effect failure keeps its own failure classification.
