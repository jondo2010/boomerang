# One application, two deployments

Both deployments use the same [reactors](src/components.rs) and [topology](topology.rs).
`Source` sends one integer every 250 ms. `Sink` prints each value and requests graceful shutdown after the fifth.

| Deployment | Where the reactors run | How values travel |
| --- | --- | --- |
| Local | All Enclaves in one process | Shared memory |
| Federated | Separate producer and consumer processes | TCP through the central RTI for cross-process routes |

The [live example](../../boomerang/examples/deployment.rs) calls `topology::assemble` with `TopologyBuilder::new`.
The [build script](build.rs) calls the same function with `TopologyBuilder::with_bounds`.
`Application::from_authored_in(graph, "deployment")` retains the selected implementations and configurations.
The generated binaries resolve the shared components through the `deployment` library.
Use `Application::from_authored(graph)` when the target binary declares the modules at its crate root.
Each deployment assigns the returned handles to explicit Enclaves.
The local host owns both Enclaves. The producer owns Source in the federated deployment. The consumer owns Sink.
The compiler adds TCP and Postcard to the cross-process connection.

## Run the example

Run either command from the workspace root.

**Local**

```sh
cargo run -p deployment --bin local
```

**Federated**

```sh
./examples/deployment/run-federated.sh
```

The [launcher](run-federated.sh) builds the binaries and starts the RTI on an available loopback port.
Once the RTI listens, the launcher starts both members in the same terminal.

## Expected output

Both deployments preserve the logical tag from `Source.output` to `Sink.input`.
Each timestamp shows the logical time in milliseconds followed by the microstep.

```text
sink received 1 at 0 ms:0
sink received 2 at 250 ms:0
sink received 3 at 500 ms:0
sink received 4 at 750 ms:0
sink received 5 at 1000 ms:0
```

Both runs report five committed console writes for `sink` and zero external effects for `source`.
The local runner verifies both worker joins. The federated runner waits for the RTI to confirm shutdown.
