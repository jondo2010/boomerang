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
