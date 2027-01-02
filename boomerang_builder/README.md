# Boomerang topology compiler

[![crates.io](https://img.shields.io/crates/v/boomerang_builder.svg)](https://crates.io/crates/boomerang_builder)
[![MIT/Apache 2.0](https://img.shields.io/badge/license-MIT%2FApache-blue.svg)](../README.md#license)
[![Downloads](https://img.shields.io/crates/d/boomerang_builder.svg)](https://crates.io/crates/boomerang_builder)
[![CI](https://github.com/jondo2010/boomerang/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/jondo2010/boomerang/actions/workflows/ci.yml)
[![docs](https://docs.rs/boomerang_builder/badge.svg)](https://docs.rs/boomerang_builder)
[![codecov](https://codecov.io/github/jondo2010/boomerang/graph/badge.svg?token=PYXF8VSNY9)](https://codecov.io/github/jondo2010/boomerang)

Use `boomerang::prelude::*` to declare reactors and connect components.
The same Rust module works in a hosted application and a Cargo build script.
The facade supplies `ApplicationBuilder` and the typed handles for each component.

`boomerang_builder` resolves those declarations on the host.
The `authoring` module checks resource bindings and records the selected implementations.
The `compiler` module validates the topology and its placement.
It produces the schedules and route metadata for each Enclave.
Portable targets use the generated bindings without a dependency on this crate.

## Author a reactor with the builder alone

The [authoring example](examples/authoring.rs) declares a threshold detector.
Its reaction reads a `u32` from the `reading` input and writes a `bool` to the `alarm` output.

```sh
cargo run -p boomerang_builder --example authoring
```

`ReactorBuilder` issues typed handles for the input and output.
The reaction uses these handles to declare its trigger and arguments.
Resolution produces a `ConfiguredComponent`.
`TopologyDraft::install` selects its implementation and binds the handles to one instance.
`TopologyDraft::finish` returns an `AuthoredApplication`.
Importers can still supply a `ReactorDeclaration` directly.
The application’s `compile_host()` method returns a `LocalProgram`.
The example prints the compiled callback layout without starting a scheduler or executing the reaction.

## Declare port and child banks

`ReactorBuilder` returns a bank of typed handles for each declaration.
Use a positive width. Select individual handles with a zero-based index.

```rust
use boomerang_builder::authoring::ReactorBuilder;

let mut reactor = ReactorBuilder::new("FilterPorts", "Filter")?;
let samples = reactor.input_bank::<u32>("samples", "u32", 4)?;
let results = reactor.output_bank::<bool>("results", "bool", 4)?;
reactor.reaction("process")
    .trigger_bank(&samples)
    .read_bank(&samples)
    .write_bank(&results)
    .finish()?;
let component = reactor.resolve_with_bounds(Default::default())?;
# Ok::<(), boomerang_builder::compiler::DeclarationError>(())
```

Any input member activates the reaction. Each bank occupies one callback argument.
Absent inputs retain their positions. Use `instance.input(&samples[2])` to bind one installed endpoint.

Use `parent.child("sensor")` for a scalar child.
Use `parent.child_bank("workers", 4)` for a child bank.
Both declarations provide a `ChildHandle` for each child.
Pass the handle to `tree.insert_child(&root, &workers[i], component, None, ())`.
The tree checks the parent definition before insertion.
Install every declared child before calling `TopologyDraft::install_tree`.
If a child is missing, add it to the tree and retry the installation.

Use `ReactorDeclaration` for imports that already contain indexed names.
