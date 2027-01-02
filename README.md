# Boomerang 🪃

[![crates.io](https://img.shields.io/crates/v/boomerang.svg)](https://crates.io/crates/boomerang)
[![MIT/Apache 2.0](https://img.shields.io/badge/license-MIT%2FApache-blue.svg)](#license)
[![Downloads](https://img.shields.io/crates/d/boomerang.svg)](https://crates.io/crates/boomerang)
[![CI](https://github.com/jondo2010/boomerang/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/jondo2010/boomerang/actions/workflows/ci.yml)
[![docs](https://docs.rs/boomerang/badge.svg)](https://docs.rs/boomerang)
[![codecov](https://codecov.io/github/jondo2010/boomerang/graph/badge.svg?token=PYXF8VSNY9)](https://codecov.io/github/jondo2010/boomerang)

Boomerang runs deterministic reactive systems in logical time.

Start with the [book](book/src/SUMMARY.md) to build a reactive application.
See the [architecture](docs/architecture.md) for crate responsibilities and execution contracts.
Use the [identity and storage design rules](docs/identity-and-storage.md) when contributing to the workspace.

## Run a runtime-compiled example

Run these commands from the workspace root.

```sh
cargo run -p boomerang --example hello_world
cargo run -p boomerang --example hello -- --fast-forward --trace
cargo run -p boomerang --example hello -- --reaction-graph
```

The [example guide](boomerang/examples/README.md) lists the applications and their CLI options.
Run `cargo test -p boomerang --tests` to check the hosted regression suites.

## Reactor authoring

Use `boomerang` as the only Boomerang dependency for a hosted application.

```toml
[dependencies]
boomerang = { version = "0.3", features = ["hosted"] }
```

Import `boomerang::prelude::*` for declarations, capabilities and topology construction.
Use `boomerang::runtime` for execution errors, terminal status, pacing and storage limits.
The facade forwards the original types. Error downcasts and pattern matching use the same types as the scheduler.

Generated targets can rename the dependency. Disable default features and enable `portable` for the target.
Use `builder` for metadata on the build host. Build scripts can also depend on `boomerang_codegen`.
See the [Arm manifest](tests/authoring/device/Cargo.toml) for separate target and build dependencies.
Specialized deployments use the compiler and platform crates directly for placement, transport and device integration.

Declare public ports separately from instance state. Use ordinary Rust constructors and methods.

```rust
use boomerang::prelude::*;

#[derive(Default, Interface)]
pub struct GainPorts {
    pub input: Input<u32>,
    pub output: Output<u32>,
}

#[derive(Reactor)]
#[reactor(interface = GainPorts, config = u32)]
struct Gain {
    factor: u32,
}

#[reactions]
impl Gain {
    #[init]
    fn with_factor(factor: u32) -> Self {
        Self { factor }
    }

    #[reaction]
    fn scale(&self, x: &u32, mut y: Out<u32>) -> ReactionResult {
        y.set(*x * self.factor)
    }
}

assert_eq!(Gain::with_factor(3).factor, 3);
```

The sole eligible input triggers `scale`. The sole eligible output receives its result.
A second input makes inference ambiguous even if its payload type differs.
Use `#[trigger(input)]` or `#[write(output)]` on a parameter to select a resource explicitly.
Use `Option<&T>` when another trigger can activate the reaction without that input.

Add a `tag: boomerang::Tag` parameter to read the scheduler's logical tag.
Use `tag.offset()` for the elapsed `core::time::Duration` and `tag.microstep()` for the ordered step at that offset.
Use `Tag::ZERO` for the initial instant. A zero-delay action advances the microstep at the same offset.
The prelude and `boomerang::runtime::Tag` expose the same type.

Use `Reactor::configure` for private timers. Timer offsets and periods use nanoseconds.
Use `#[init(fallible)]` for a constructor that returns `Result<Self, boomerang::Error>`.
Metadata collection leaves target state uninitialized. Execution checks every selected implementation before calling the constructors.

Enable `hosted` for local execution. Select `portable` with default features disabled for allocator-free generated callbacks.
The hosted executor selects workers for one local enclave. Set `RunOptions::workers` to restrict parallelism.
The default drivers infer storage for primitives, tuples, fixed arrays and optional values.
Implement [`PortPayload`](tests/authoring/README.md#payload-contracts) for application-specific types.
Run `cargo check` to detect ambiguous bindings, invalid paths, incompatible payloads and missing triggers.

See [Composite reactors and port connections](book/src/composite-reactors.md) for child reactors, forwarding, delays and banks.
See the [working applications](tests/authoring/README.md) for build commands and current limits.

## Select implementations before placement

Use `ApplicationBuilder::immediate` when you know each component at construction time.
Use `ApplicationBuilder::new` to declare a reusable application with statically shaped root interfaces.
Declare a required interface with `contract`. Supply a repeatable default implementation with `component`.
Use `deployment().bind` to select an implementation and move its configuration into one execution.
A named interface can publish a stable identity with `#[interface(contract = "camera", contract_version = 1)]`.
Implementations must agree on the external ports, their declaration order and their payload schemas.

Call `deployment().compile()` for hosted execution.
For generated execution, call `deployment().resolve_with_bounds(bounds)` in the build script.
Use `resolved.instance(&root)?` to get a handle for placement in that graph.
The [deployment example](examples/deployment/README.md) shares one declaration across both paths.

## Hosted recording and replay

Enable the `boomerang` crate’s `replay` feature for recording and exact logical wakeups. The vision-tracker example enables it automatically.
Use `record_delivery` for subsystem inputs and `record_publication` for reference outputs.
Activate the selected streams with `Recording::in_memory().capture(...)`.
In-memory capture clones accepted values. Each clone must retain an immutable snapshot.
Use the `mcap` feature for bounded streaming storage.

```rust,ignore
let capture = Recording::persistent()
    .configuration(&config)
    .capture(&frame)
    .capture(&command)
    .write_to(boomerang::replay::Mcap::create("session.mcap")?);
let run = deployment.record(capture).compile()?.run(options)?;
println!("{}", run.recording_report().unwrap());
```

You can record logical observations in a physical deployment.
Deterministic replay preserves values, tags and order at each selected input.
Any physical input or output prevents a full-system determinism guarantee.
See the [streaming options](boomerang_replay/README.md#streaming-storage) for overload behavior.

For replay, select whole root trees with `include_only`. Attach the reference with `replay_from`.
Each incoming connection requires a complete delivery stream. The recorded tag already includes its upstream delay.
Use `guard_termination` for strict verification of applications that request shutdown.
Compare the selected streams and termination after execution.
See the [vision-tracker example](examples/vision-tracker/README.md#reactor-composition) for live capture and native playback.

For logical replay, use logical pacing without a timeout. Physical actions, deadlines and external effects are outside this profile.
The scalar input provider rejects repeated deliveries at one identical tag and deliveries during shutdown.
Applications must expose other nondeterministic inputs explicitly.

## License

Licensed under either of

 * Apache License, Version 2.0
   ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
 * MIT license
   ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

## Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
