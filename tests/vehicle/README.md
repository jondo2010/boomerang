# Independent vehicle applications

Run the TCP test from the workspace root.

```sh
cargo test -p vehicle
```

The controller sends command `42` at startup. The sensor receives it at 1 ms and requests graceful shutdown.
The test also checks rejection of a sensor built for a 2 ms delay and peer shutdown after a sensor failure.

The [topology crate](vehicle-topology/src/lib.rs) reads both reactor declarations to define routes and placement.
Each application compiles the deployment in its own build script.
The controller and sensor share [native execution and shutdown checks](vehicle-member/src/lib.rs).

| Package | Build script | Generated file | Entry point |
| --- | --- | --- | --- |
| Controller | [build.rs](vehicle-controller/build.rs) | `controller.rs` | [main.rs](vehicle-controller/src/main.rs) |
| Sensor | [build.rs](vehicle-sensor/build.rs) | `sensor.rs` | [main.rs](vehicle-sensor/src/main.rs) |
| RTI | [build.rs](vehicle-rti/build.rs) | `rti.rs` | [main.rs](vehicle-rti/src/main.rs) |

The [test package](Cargo.toml) builds the same entry points in one Cargo invocation.
Its [build script](build.rs) also generates the incompatible sensor.

The test suite checks each role’s target dependencies. To verify compatibility between separate builds, run the following commands.

```sh
cargo build -p vehicle-controller
cargo build -p vehicle-sensor
cargo build -p vehicle-rti
VEHICLE_BIN_DIR="$PWD/target/debug" cargo test -p vehicle --test vehicle
```

By default, both members use the Cargo target. For a heterogeneous deployment, set
`NATIVE_VEHICLE_HOST_TARGET` and `NATIVE_VEHICLE_SENSOR_TARGET` identically across all three builds.

Run `cargo test -p vehicle-topology -p vehicle-rti` to check target selection and RTI capacity.
The target test generates code for x86-64 and AArch64. Execution uses the build host.
