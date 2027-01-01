# Pico 2W GPIO example

This standalone Embassy application targets the Arm cores of the RP2350 on a Pico 2W.
The startup and linker pattern follows [embassy-pico2w-template](https://github.com/Nivirx/embassy-pico2w-template).
The example uses secure image metadata without the template's wireless dependencies.

The Source sends an initial high level at startup. It changes the level every second.
The Sink makes six updates on GP14 and requests graceful shutdown.
GP25 goes high after application cleanup completes.
The same reactor declarations and state factories supply both placements.
The board executors remain active after the deployment ends.

Connect GP14 (physical pin 19) to an external LED through a suitable series resistor.
Connect the LED cathode to GND.
GP25 is an internal status signal with no Pico 2W header pin.
The Pico 2W onboard LED connects to the wireless chip.

The default build places both reactors in one Enclave on core0.
The `dual` feature places Source on core0 and Sink on core1.
The compiler turns their connection into a route in the dual build.
The route shares Boolean values through a fixed payload lease pool.
Both Enclaves share one clock origin and stop decision.

## Code structure

| File | Responsibility |
| --- | --- |
| `src/components.rs` | Declare Source and Sink once for metadata compilation and payload emission. |
| `topology.rs` | Place the reactors and connect Source to Sink. |
| `build.rs` | Track inputs, generate the application, and set linker options. |
| `src/main.rs` | Select the board pins, shared factories, and execution placement. |
| `src/single.rs` | Start the generated application on the core0 executor. |
| `src/dual.rs` | Supply static route backing and start the generated Sink task on core1. |

The hosted [deployment example](../deployment/README.md) shares its topology with the runtime-compiled test.
Each build script uses the same `boomerang::prelude` declarations as its executable.
The build host supplies a GPIO signature for type checks.
Only the board factory binds an actual output pin after preflight.
Pico uses `include!` to load `boomerang.rs` from Cargo’s `OUT_DIR`. The hosted executable includes `local.rs`.
The Pico runtime selects its executor and static storage.
`boomerang_embassy` owns the dual startup barrier, shared ingress handles, and coordinator protocol.
The example owns the RP2350 stack, executor launch, and GPIO.

## Build

Install the Rust Arm target:

```sh
rustup target add thumbv8m.main-none-eabihf
```

Run these commands from `examples/pico`:

```sh
cargo build --release
```

For both cores, use:

```sh
cargo build --release --features dual
```

## Resource manifest

An ordinary Cargo build produces firmware without a resource audit.
Use the Cargo resource command to build and inspect the firmware.
Install it once from the repository root:

```sh
cargo install --path cargo-boomerang --locked
```

Run this command from `examples/pico`:

```sh
cargo boomerang resources --release > resource-manifest.json
```

To run the tool from repository sources, use this command from the repository root:

```sh
cargo run -p cargo-boomerang -- boomerang resources \
  --manifest-path examples/pico/Cargo.toml \
  --target thumbv8m.main-none-eabihf \
  --release
```

Cargo does not load this example's `.cargo/config.toml` from the repository root.
The explicit target selects the RP2350 Arm build in this case.

The command builds the selected firmware through Cargo.
It obtains the executable path from Cargo build messages.
It extracts target layouts without executing firmware.
It checks declared state, payload, and scratch budgets.
The package metadata declares flash and RAM regions that match `memory.x`.
The command uses these regions for linked memory checks.

The command also accepts `--target`, `--profile`, `--package`, and `--bin`.

Flash bytes include `.data` initializers.
RAM bytes include `.bss` and linked reservations.
The command returns a nonzero status when a check fails.
The JSON file retains the failed check details.

For an existing ELF, use explicit inspection mode:

```sh
cargo boomerang resources --artifact target/thumbv8m.main-none-eabihf/release/pico \
  --manifest-path Cargo.toml > resource-manifest.json
```

This mode skips the build.
`--manifest-path` selects package region defaults for this mode.
Explicit `--flash START:SIZE` and `--ram START:SIZE` flags replace the corresponding defaults.

The metadata occupies a non-loadable ELF section.
The exported `firmware.bin` excludes this section.
The generic resource manifest supports one generated application type.
For the routed deployment, use the linked memory check with Python 3.11 or newer.

```sh
cargo build --release --features dual --locked
python3 check_linked_memory.py target/thumbv8m.main-none-eabihf/release/pico
```

The linked RAM total includes both executor allocations and the reserved core1 stack.
The dual check covers linked memory placement. Per-Enclave state, payload, and scratch budgets remain unmeasured.
Neither check proves total stack bounds.

## Interactive emulator

Install `cargo-binutils` and the Rust LLVM tools:

```sh
cargo install cargo-binutils --locked
rustup component add llvm-tools-preview
```

Install `rp2350-emu-tui` separately with its compatible ROM files and emulator model.
This repository does not install, patch, or download the emulator or ROMs.
A stock published model has not been verified with this firmware.
The published `rp2350-emu-tui` 0.1.3 frontend halts core1 after reset.
The `dual` example needs a frontend that allows both cores to boot.
Verify model compatibility before you interpret emulator output.

The model must derive TICKS from the reference clock.
The model must pace the cycles it actually executes.
Earlier models produced timer intervals shorter than their configured durations.

Convert the firmware with the standard Cargo tool:

```sh
cargo objcopy --release -- -O binary firmware.bin
rp2350-emu-tui firmware.bin
```

For the second scenario, use:

```sh
cargo objcopy --release --features dual -- -O binary firmware.bin
rp2350-emu-tui firmware.bin
```

In either build, observe GP14. It starts high and changes level five times at 1 s intervals.
GP25 goes high after graceful shutdown. The final GPIO output mask is `0x02000000`.
The dual coordinator can take an additional timer interval to settle shutdown.
Host execution and display updates can make the observed wall interval longer.
Emulation does not establish board behavior or physical timing guarantees.

The Pico CI workflow checks the single-core resource manifest and the dual-core linked memory ranges.
It checks the dual-core ELF for Rust allocator symbols.
The standalone package has its own workspace, so repository workspace tests do not build it.
CI does not require an emulator or hardware.

## Explicit hardware execution

Connect a supported debug probe before this optional command:

```sh
probe-rs run --chip RP235x target/thumbv8m.main-none-eabihf/release/pico
```

Build with `--features dual` first to select the second scenario.
No automatic build or emulator command accesses hardware.
The 64 KiB core1 stack allocation is an example choice, without a proven static bound.
Hardware execution, GPIO voltage measurements, and physical timing qualification remain separate checks.
