# Hosted parallel fanout

This example ports the fanout and join from [ThreadingMultiport](../../boomerang/examples/threading_multiport.rs).
One Source sends three samples to a Fanout composite that owns four Computation instances.
Each Computation updates its own checksum state and publishes a result.
The Destination sums all four results at each logical tag and requests graceful shutdown after the third sample.

All reactors share one Enclave.
The four Computation reactions have independent state and share a compiler dependency level.
The Destination depends on their results and prints the sum after the runtime publishes those results.

## Run

Run both commands from the repository root with the default development profile.

```sh
cargo run -p parallel-fanout -- 1
cargo run -p parallel-fanout -- 4
```

Both commands use the same compiled topology.
The argument sets the worker limit. It defaults to four.
With one worker, the Enclave thread runs every reaction.
With four workers, the pool can run all four Computation bodies at the same tag.
The Destination's console output runs on the Enclave thread.
Both limits produce the same checksums and logical tags.

## Code structure

| File | Responsibility |
| --- | --- |
| `src/components.rs` | Declare Source, Fanout, its Computation bank and Destination. |
| `topology.rs` | Connect the three public interfaces. |
| `build.rs` | Place all instances in one Enclave and enable lane inference. |
| `src/main.rs` | Prepare the generated parts and pass the worker limit to the hosted runner. |

The build script enables `PortableOptions::infer_parallel_lanes`.
The compiler finds four eligible lanes in this graph and supplies the command journal size.
`add_prepared_parallel_enclave` uses those capacities and caps the requested worker limit at four.
The scheduler checks readiness and publishes accepted results in dispatch order.

## Verify

```sh
cargo test -p parallel-fanout
```

The executable test checks the trace for worker limits one and four.
The overlap test holds the first sample's Computation bodies at a bounded rendezvous.
It succeeds when all four bodies arrive before any body returns.
