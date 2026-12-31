# Cargo tools for Boomerang

Build application packages with ordinary Cargo commands.
Use `cargo boomerang resources` for linked resource inspection.
Enable the `monitor` feature for `cargo boomerang monitor`.

## Compare recordings

Install the plugin from the repository root.

```sh
cargo install --path cargo-boomerang
```

The default installation includes `compare`.
Add `--no-default-features` to omit comparison and its MCAP dependency.
Add `--features monitor` to either installation for live telemetry.

Run the comparison from any directory.

```sh
cargo boomerang compare reference.mcap candidate.mcap
```

The reference supplies expected evidence. The candidate supplies actual evidence.
The plugin reads both files without a Cargo project or application code.
Compare two recorded executions or two authored input scenarios.
The command rejects a mixed pair with exit status 2.
A scenario contains only input deliveries. Its exclusive horizon marks the end of authored coverage.

| Exit | Result |
| --- | --- |
| 0 | Standard output lists occurrence counts for all observations, including silent streams, and the matching termination or scenario horizon. |
| 1 | Standard error identifies the earliest logical difference across streams, stop requests, termination or scenario horizons. |
| 2 | Standard error explains invalid arguments, file errors, or incomplete, corrupt, changed or incompatible evidence. |

Both recordings must use the same encoded configuration, observation points, contracts and schemas.
The comparison ignores build provenance, parent identity and physical timestamps.
It compares encoded payloads at logical tags, including microsteps.
A horizon mismatch counts as a difference at the earlier horizon.
Payload diagnostics use zero-based occurrence numbers and byte offsets.
Use typed replay to validate decoded values and application rules.
Integrity checks do not authenticate recordings.

The first pass retains metadata, stream summaries and current records.
If stream contents differ, the plugin reads both files again.
It keeps both histories of each differing stream in memory.
Large differences in camera streams can require substantial memory.

## Resources

Run this command from an application package:

```sh
cargo boomerang resources --release > resource-manifest.json
```

The command selects the current package or the workspace's single default package.
It selects `default-run` or the package's only binary.
Use `--package` and `--bin` when selection is ambiguous.

The command builds through Cargo.
Cargo configuration supplies the default target and target directory.
`--target`, `--profile`, `--release`, and feature flags control the build.
The command reads the executable path from Cargo build messages.
It does not execute the application.

Declare board memory regions in the application's `Cargo.toml`:

```toml
[package.metadata.boomerang.resources]
flash = ["0x10000000:0x400000"]
ram = ["0x20000000:0x80000", "0x20080000:0x1000", "0x20081000:0x1000"]
```

These RP2350 example values must match the application's linker memory map.
Repeated `--flash START:SIZE` values replace the package's flash defaults.
Repeated `--ram START:SIZE` values replace the RAM defaults.
Addresses and sizes accept decimal and hexadecimal integers.

Inspect an existing artifact without a build:

```sh
cargo boomerang resources --artifact firmware.elf --manifest-path Cargo.toml
```

`--manifest-path` selects package defaults in this mode.
Without it, this mode uses only explicit region flags.

The inspector supports linked ELF and hosted Mach-O artifacts.
It checks target layout budgets without target execution.
Explicit regions also enable ELF flash and RAM checks.
Absent regions leave physical memory totals unspecified.
Total stack bounds remain unproven.

JSON goes to standard output.
Cargo progress and inspection diagnostics go to standard error.
Exit status `0` means all requested checks pass.
Exit status `1` identifies failed budget or memory checks; JSON retains the details.
Exit status `2` identifies invalid options, configuration, artifacts, or build failures.
