# Move a receiver to another process

In the [runtime-compiled example](application-lifecycle.md#compare-three-runs), one scheduler ran both reactors.
Now give each reactor a scheduler. Then move the receiver to a second process.
Keep the reactor declarations and the connection unchanged.

## Run two schedulers on one host

```sh
cargo run -q -p deployment --bin generated
```

The five deliveries still span one second. The program now prints a report for each **Enclave**.
An Enclave groups the reactors that share one scheduler.

```text
explicit/host/sink: Graceful (5 committed effects)
explicit/host/source: Graceful (0 committed effects)
```

The source writes a port five times. Why does its report show zero committed effects?
A port publication stays inside the application.
The sink writes to the terminal, so it reports five [external effects](output-outcomes.md).

Both Enclaves belong to one **Federate** named `host`.
A Federate is a participant in the deployment.
In this example, one process runs the participant with a worker for each Enclave.
The workers exchange values in memory.

## Change the placement

Open `examples/deployment/build.rs`.
The build script calls the same `components::assemble` function as the runtime-compiled example.
It supplies explicit storage bounds to `resolve_with_bounds`.
`resolved.instance` gives the build script a placement handle for each component.

```rust,ignore
{{#include ../../examples/deployment/build.rs:23:48}}
```

Read the two calls to `place` side by side.
The first call passes `host` twice. The second passes `producer` and `consumer`.
Both configurations keep the source and sink in separate Enclaves.
Only the second requires the value to cross a Federate boundary.

The next lines compile both configurations from one application.

```rust,ignore
{{#include ../../examples/deployment/build.rs:50:57}}
```

The name `deployment` tells generated code where to find the component types.
The build script writes Rust files to Cargo's `OUT_DIR`.
The `generated` binary includes `local.rs`. The member binary includes the producer and consumer definitions.
A separate executable includes the coordination tables for the central runtime infrastructure (RTI).

## Inspect the generated members

Run the binaries without network addresses to inspect the compiled placement.

```sh
cargo run -q -p deployment --bin federated -- producer
cargo run -q -p deployment --bin federated -- consumer
cargo run -q -p deployment --bin rti
```

Look for `explicit/producer/source` and `explicit/consumer/sink`.
The RTI reports `members=2 routes=1`.
The coordination and mapping fingerprints must agree across all three reports.
If they differ, rebuild all participants from the same graph and placement.
A fingerprint checks compatibility. It does not authenticate a peer.

## Run the federation

Use a trusted loopback network for this example. The example has no transport security.

```sh
./examples/deployment/run-federated.sh
```

The script starts the RTI on an available port.
It waits for the listening address before it starts the two members.
Each member uses `FederateRunner` to connect to that address.
Membership is static. An extra member cannot join a running application.

Follow the second value through the route.

1. The source publishes 2 at `250 ms:0`.
2. The producer sends the encoded value and its tag to the RTI.
3. The RTI forwards the payload to the consumer over TCP.
4. The consumer waits for authority to execute the tag.
5. The sink prints `sink received 2 at 250 ms:0`.

The RTI uses the declared delays and member progress to determine safe execution limits.
A quiet socket alone gives no guarantee that an earlier event cannot arrive.
A transport failure fails the run.

The sink requests shutdown after value five.
The participants agree on an exclusive stop tag.
Each member checks that the RTI acknowledged shutdown.
Look for two graceful reports and `RTI stopped`.

Compare the five delivery lines with the runtime-compiled example.
The logical tags match even if network traffic changes the elapsed time.
