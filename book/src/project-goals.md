# Project goals and status

Boomerang separates the behavior of an application from the placement of its components.
The goal is to keep the same reactor code as you move from a development machine to a deployed system.

## Choose an execution path

See [application build, deployment, and execution](application-lifecycle.md) for the four choices that describe a run.

| If you need to… | Start with | What you supply |
| --- | --- | --- |
| Inspect final reactor state in a Rust test | [Runtime-compiled execution](reactor-initialization.md) | A graph and a configuration for each instance |
| Drive generated code from a platform loop | `boomerang_codegen/tests/fixtures/runtime/tests/public_application.rs` | A clock, a wake signal and a caller that handles each step |
| Run a complete generated logical application | `tests/authoring/generated/src/main.rs` | A build-time schedule, fixed storage and target configuration |
| Run several schedulers in one process or across TCP | [Static federation](static-federation.md) | An explicit placement and a coordinator for each participant |

The host can construct graphs dynamically.
A generated target can run a fixed schedule without an allocator or the Rust standard library.
The Pico example in `examples/pico` shows how to separate build dependencies from target dependencies.
A portable schedule alone gives no guarantee about memory use inside application code.

## Know what a run establishes

For a logical test, compare output values and full tags.
Physical input adds a dependency on when the host admits each sample.
Independent callbacks can finish in different orders.
A successful laptop test cannot establish a deadline bound on a device.

The current hosted federation uses fixed membership.
It stops on transport failure. It has no automatic rejoin or distributed clock synchronization.
The [cosimulation example](output-outcomes.md#drive-a-simulation-from-the-host) uses manual time and passive output observation.
Independent timestamped source progress remains future work.
[Diagnostics](diagnostics.md) help you investigate a run, but cannot reconstruct all inputs.

Boomerang makes no hard real-time, fault isolation or safety certification claims.
