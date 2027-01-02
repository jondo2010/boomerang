# One application, three placements

All three placements share the [reactors and topology](src/components.rs).
`Source` sends one integer every 250 ms. `Sink` prints each value and requests graceful shutdown after the fifth.

All three runs are hosted and runner-driven. See [application build, deployment, and execution](../../book/src/application-lifecycle.md).

## Run from the workspace root

| Entry point | Placement | Command |
| --- | --- | --- |
| [Runtime-compiled](src/bin/runtime.rs) | One Enclave | `cargo run -p deployment --bin runtime` |
| [Generated](src/bin/generated.rs) | Two Enclaves in one process | `cargo run -p deployment --bin generated` |
| [Federated](src/bin/federated.rs) with [RTI](src/bin/rti.rs) | Separate producer and consumer processes | `./examples/deployment/run-federated.sh` |

Cargo runs `generated` by default.
The [federated launcher](run-federated.sh) starts the RTI on a loopback port. It then starts both members.

## How the binaries share the application

The `runtime` binary compiles the application at startup.
The [build script](build.rs) generates the local and federated deployments at build time.
Both use the same declaration.

```rust,ignore
let (source, sink, app) = components::assemble()?;
```

For runtime compilation, call `app.deployment().compile()?`.
For code generation, call `app.deployment().resolve_with_bounds(bounds)?`.
Both paths accept implementation overrides through `bind` before you select the backend.
Generated overrides accept unit, Boolean and integer literals.
Use `component_with` for a default that requires a target configuration factory.
A replacement supplies its own configuration. It does not inherit the default factory.

The build script gets placement handles from `resolved.instance(&source)?` and `resolved.instance(&sink)?`.
Each handle belongs to that resolution. After placement, `resolved.into_graph()` transfers ownership to the generator.
`CodegenInput::from_authored_in(graph, "deployment")` retains the selected implementations and configurations.
The generated binaries resolve the shared components through the `deployment` library.
Use `CodegenInput::from_authored(graph)` when the target binary declares the modules at its crate root.
Each generated deployment assigns the returned handles to explicit Enclaves.
The local host owns both Enclaves. The producer owns Source in the federated deployment. The consumer owns Sink.
The compiler adds TCP and Postcard to the cross-process connection.

## Expected output

All three placements preserve the logical tag from `Source.output` to `Sink.input`.
Each timestamp shows the logical time in milliseconds followed by the microstep.

```text
sink received 1 at 0 ms:0
sink received 2 at 250 ms:0
sink received 3 at 500 ms:0
sink received 4 at 750 ms:0
sink received 5 at 1000 ms:0
```

The `runtime` binary prints `Next source value: 6`.
Both generated deployments report five committed console writes for `sink` and zero external effects for `source`.
The local runner verifies both worker joins. The federated runner waits for the RTI to confirm shutdown.
