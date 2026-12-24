# Deployment integration tests

This package compiles the [example entry points](../../examples/deployment/src/bin) against a four-Enclave [topology](build.rs).
It reuses the example's Source and Sink reactors. A second source sends a single marker at 500 ms.
The audit Enclave receives both the marker and a copy of each Source value.

| Command | Federated deployment |
| --- | --- |
| `cargo test -p deployment-tests` | All three routes cross process boundaries. |
| `cargo test -p deployment-tests --features mixed` | Sink runs with Source. The two audit routes still use TCP. |
| `cargo test -p deployment-tests --features delayed` | The marker reaches audit at 750 ms alongside value 4. |
| `cargo test -p deployment-tests --all-features` | Sink runs with Source and the marker has a 250 ms delay. |

Each command also checks the same topology in one process.
The [distributed tests](tests/distributed.rs) replace individual peers to control progress, shutdown, and failures.

With both receivers remote, Sink initiates shutdown while Audit still waits for its first input.
The producer fills the remaining receiver capacity during stop preparation. The receiver drains all accepted values in order.
In a separate run, the producer withholds completion. The first excess value exhausts the receiver's lease pool.
The receiver reports the capacity error and cleans up without committing effects. The RTI releases the waiting producer.

## Feedback

Run `cargo test -p deployment-tests --test feedback` to compare local and network feedback.
The [test](tests/feedback.rs) runs the RTI and both generated Federates on separate threads over loopback TCP.
One relay pair spans both Federates. Another pair runs in separate Enclaves within the left Federate.
Each relay sends its next value with a 25 ms delay. The relays request shutdown at 75 ms and receive their last values at 100 ms.

A local observer receives copies from one relay with a 200 ms delay.
Its pending deliveries extend the shared stop boundary beyond the last network exchange.
With `--features delayed`, the relays request a further 50 ms of logical time after that boundary.
