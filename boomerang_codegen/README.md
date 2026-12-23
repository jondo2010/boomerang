# boomerang_codegen

Compile explicit Boomerang deployments into Rust scheduler tables and typed payload bindings.
A **generated application** lets the caller supply a clock, advance one turn at a time and submit typed inputs.
A **generated runner** provides `run(config)` for a closed application. It drives the same runtime owner to termination.
Use `render::authored_schedule` for the [runner example](../tests/authoring/generated/build.rs).
The [live application](../tests/authoring/live) binds the same declarations at runtime.

See the [crate documentation](https://docs.rs/boomerang_codegen) for the API contract and Cargo integration.
The [deployment build script](../examples/deployment/build.rs) uses the same
[components](../examples/deployment/src/components.rs) and [topology](../examples/deployment/topology.rs)
as the [hosted example](../boomerang/examples/deployment.rs).
The [standalone fixture](tests/fixtures/runtime) checks generated bindings and native input.
