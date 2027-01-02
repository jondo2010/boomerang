# Boomerang Utilities

[![crates.io](https://img.shields.io/crates/v/boomerang_util.svg)](https://crates.io/crates/boomerang_util)
[![MIT/Apache 2.0](https://img.shields.io/badge/license-MIT%2FApache-blue.svg)](../README.md#license)
[![Downloads](https://img.shields.io/crates/d/boomerang_util.svg)](https://crates.io/crates/boomerang_util)
[![CI](https://github.com/jondo2010/boomerang/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/jondo2010/boomerang/actions/workflows/ci.yml)
[![docs](https://docs.rs/boomerang_util/badge.svg)](https://docs.rs/boomerang_util)
[![codecov](https://codecov.io/github/jondo2010/boomerang/graph/badge.svg?token=PYXF8VSNY9)](https://codecov.io/github/jondo2010/boomerang)

Optional application utilities for hosted telemetry, tracing, and local reactor execution.
All features are disabled by default.

Read the crate rustdoc for feature selection and application setup.

## Generated runners

Enable `generated-runner` for local deployments or `federated-runner` for TCP members.
Both features include shared CLI options and diagnostics without the application builder.
Add `runner` explicitly when the package also compiles applications at runtime.

## Hosted runner

Enable `boomerang_util/runner` in a native application. This feature enables hosted execution and tracing.
The [examples](../boomerang/examples) use this dependency only for development.

```rust,no_run
# #[cfg(feature = "runner")]
# mod hosted {
use boomerang::ConfiguredTopology;
use boomerang_util::runner::Runner;
use std::time::Duration;

fn execute(graph: ConfiguredTopology) -> anyhow::Result<()> {
    Runner::from_cli()
        .with_timeout(Duration::from_secs(10))
        .dispatch(graph, |run| {
            println!("Application stopped with {:?}", run.terminal);
            Ok(())
        })
}
# }
```

`Runner::from_cli()` now returns `RunnerCli`. Use this type for flattened Clap options.
Use `dispatch` for a configured topology. Use `run` for a reusable application’s deployment.
Only execution calls the completion callback.
Start external producers inside `dispatch_compiled` to skip them during export.
The `runner::run` CLI helper returns `Result<()>`. Programmatic `Runner::run` still returns `Result<Run>`.

Use `Runner::default()` for native tests and `Runner::logical()` for logical tests.
Neither constructor reads process arguments or environment variables.
Call `run_compiled` if an external producer needs the application to compile before the producer starts.

The CLI uses native pacing by default.

- `--fast-forward` advances logical time without waiting for the clock. Physical inputs and direct effects require native pacing.
- `--timeout 250ms` overrides the application timeout. The scheduler includes work at the timeout tag.
- `--trace` streams reaction bindings, dispatches, entries and returns. Select scheduler decisions with `--trace=boomerang::runtime=debug`.
- `--bounded-trace[=RECORDS]` requires the `bounded-tracing` feature. It retains 64 records by default. Select a positive capacity before execution.
- `--print-debug-info` summarizes the execution policy, timers, reaction ranks and connections. Each section shows up to six entries.
- `--reaction-graph` skips execution and writes Lini to `target/boomerang/diagrams/<application>.lini` under the current directory.
  Supply a file with `--reaction-graph model.lini`. Set `BOOM_REACTION_GRAPH=true` or `1` to export to the default path.
  An explicit path takes precedence. Export ignores execution options.
- `--reaction-graph-layout` selects `auto`, `expanded`, `panels` or `split` at runtime.
  See [Inspecting a run](../book/src/diagnostics.md#inspect-the-reactor-graph) for output names and rendering commands.


## Shared diagnostics

The runtime-compiled runner and [Snake](../examples/snake) use `RunnerOptions` for diagnostics.
The runtime-compiled runner also controls pacing, timeout and graph inspection.
Generated deployments retain their own execution policy.

- Enable `hosted-tracing` for streaming CLI options without the runtime-compiled builder.
- Add `bounded-tracing` for capture at shutdown.
- Add `hosted-telemetry` for UDP configuration and publication.

Call `RunnerOptions::from_cli()` before terminal setup.
Call `start()` for tracing alone.
Use `start_with_telemetry()` to supply the artifact identity and scheduler sources.
Attach each observation handle to its scheduler in source order.
Keep the returned `RunnerDiagnostics` guard until all workers stop.

## Monitor scheduler telemetry

Enable `runner` and `hosted-telemetry` in `boomerang_util`. The examples enable both features.
Start the monitor in one terminal.

```sh
cargo run -p cargo-boomerang --features monitor -- boomerang monitor --listen 127.0.0.1:9000
```

Run the application in a second terminal. Use a new 32-digit hexadecimal ID for each run.

```sh
cargo run -p boomerang --example hello -- \
  --telemetry-endpoint 127.0.0.1:9000 \
  --telemetry-run-id 0123456789abcdef0123456789abcdef
```

CLI values override the corresponding environment variables.

| Option | Environment variable | Requirement |
|---|---|---|
| `--telemetry-endpoint` | `BOOMERANG_TELEMETRY_ENDPOINT` | Set a UDP destination to enable telemetry. |
| `--telemetry-run-id` | `BOOMERANG_TELEMETRY_RUN_ID` | Supply the run ID when you set an endpoint. |
| `--telemetry-period-ms` | `BOOMERANG_TELEMETRY_PERIOD_MS` | Use a positive interval. The default is 100 ms. |

The runner reports one standalone scheduler. It hashes the executable and application ID to identify the artifact.
The exporter attempts a final snapshot at shutdown. UDP delivery is best effort.
Keep native pacing to see progress during execution. Fast-forward runs can finish before the first periodic sample.
If the graph already has an observer, omit the endpoint. The runner rejects a second observer.

## Trace execution

Choose one trace mode. With neither flag, the runner leaves the tracing subscriber unchanged.
Streaming accepts an EnvFilter. Its output queue drops lines under load.
Bounded capture selects the runtime, reaction and coordination targets independently of `RUST_LOG`.
It needs exclusive access to the global subscriber. Start a fresh process for each CLI capture.

The bounded subscriber reserves storage before execution. By default it supports eight concurrent producers.
The runner writes retained records to stderr as JSON Lines after the workers stop.
The last line reports loss and saturation. A saturated count gives a lower bound.
A full ring overwrites the oldest record. Contention or unavailable producer slots can also cause loss.
Abrupt process termination bypasses export. Keep other stderr output separate when a tool parses the records.

Use the run ID, Enclave name and epoch to identify one machine.
Match callback entries and returns by dispatch sequence. Match admission and delivery by event sequence.
A pending event lists prerequisites. A wake can cancel the wait before the thread sleeps.
The transport uses its own coordination identity, member, wire route and tag.
The encoder and input binding map wire routes to local routes. Never infer distributed order from file order.
Missing records can prevent a unique match.

### Generated applications

Enable `boomerang_hosted/bounded-tracing` for native capture. Install the subscriber before you construct the application.
Retain the guard until all workers stop. The native adapter also supports streaming with `boomerang_hosted/diagnostics`.

- Pass `boomerang_hosted::diagnostics()` as the last argument to `GeneratedApplication::with_platform_and_diagnostics` for caller-driven execution.
- Use `generated::run_with_diagnostics(config, boomerang_hosted::diagnostics())` for a closed application.
- Hosted deployments select the sink when you construct the runner. All Enclaves in that deployment share a run ID.

The existing portable constructors use a disabled sink. The default runtime build omits diagnostic storage.

## Choose a runner

`Runner::from_cli().run(deployment)` compiles at startup. It returns the final state or `None` after diagram export.
Enable `generated-runner` for `Runner::from_cli().run_generated::<generated::HostedParts>()`.
Generated deployments use native pacing and reject runtime compilation options before preparation.
Enable `federated-runner` for `Runner::run_federate::<member::HostedParts>(address)`.
Pass `None` to inspect a member without connecting to an RTI.

## Record and replay declared inputs

Enable `recorded-inputs`. Flatten `InputRunnerCli` into the application options.
Declare each delivery on a versioned destination interface. Register its producer and typed stream with `Application::inputs`.
Call `prepare_inputs` before opening devices. Use `session.config()` for effective settings.
Call `session.run(deployment)` with the usual component bindings.
The runner checks accepted deliveries through shutdown. Physical inputs or outputs preclude a full-system determinism guarantee.
See the [minimal round trip](tests/inputs.rs) and [vision tracker](../examples/vision-tracker/src/application.rs).

### Named recording profiles

Use `InputRunnerCli::prepare_profiles` to select a deployment before device setup.
The default profile replaces only its declared producers. An isolated profile uses logical pacing.
Use `--replay FILE --profile NAME` to select it.

Use `--record FILE` to capture the union of the profiles.
The optional `--record-limit` accepts positive integer bytes or a KiB, MiB or GiB suffix.
Use `--compression zstd` to compress individual chunks. The default is `none`.
