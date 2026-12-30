# Inspecting a run

Suppose the receiver in [the microsteps example](logical-time.md) processes two values at offset zero.
How can you tell whether the scheduler ran it twice or both inputs arrived together?

## Inspect the reactor graph

The runner writes a self-contained [Lini](https://lini.rs/) file without starting the scheduler.
Omit `--reaction-graph` to execute the application.
Install the Lini CLI to render the file as an SVG.

```sh
cargo install lini --version 1.2.0 --locked
cargo run -p boomerang --example hierarchy -- --reaction-graph hierarchy.lini
lini --strict --static hierarchy.lini -o hierarchy.svg
```

Triangles mark ports. Hollow triangles mark multiports.
Numbered chevrons show declaration order within a reactor.
Solid lines connect ports. Dashed lines show triggers and effects. Dotted lines show reads without a trigger.
A stack represents a bank of equivalent reactors.

Choose a layout with `--reaction-graph-layout`.

| Layout | Output |
| --- | --- |
| `auto` (default) | Nested frames for small graphs and separate panels for feedback between several roots |
| `expanded` | One nested diagram with the connections in place |
| `panels` | One diagram with separate wiring and reaction panels |
| `split` | A wiring overview and separate files for reactor details, including their modes |

For example, inspect the vision tracker's feedback paths without opening a camera.

```sh
cargo run -p vision-tracker -- --synthetic \
    --reaction-graph vision.lini --reaction-graph-layout split
lini --strict --static vision.lini -o vision.svg
```

The overview lists the aliases for the detail files.
For example, alias `r1` identifies `vision.r1.lini`.
Repeated event symbols refer to the same event within a reactor.

## Follow a reaction

Run the example with reaction tracing. Redirect diagnostics to a separate file.

```sh
cargo run -q -p boomerang --example microsteps -- --fast-forward --trace 2>reactions.log
```

Find the binding for the method `receive` on the instance `main/d`.
Use its reaction index to find the corresponding dispatch records in this run.
Check `tag_offset_ns` and `tag_microstep`.
The two dispatches have the same offset and different microsteps.

| Method | Offset in ns | Microstep | Result |
| --- | ---: | ---: | --- |
| `first` | 0 | 0 | Writes `x` and schedules `repeat`. |
| `receive` | 0 | 0 | Reads `x`. |
| `second` | 0 | 1 | Writes `y`. |
| `receive` | 0 | 1 | Reads `y`. |

Within a run, match each dispatch to its entry and return by Enclave, epoch and sequence.
Use the instance path and method name to compare different builds.
The compiler can assign different indices after a topology change.

## Limit the capture

For longer runs, keep a fixed number of recent records.
The runner writes JSON Lines to standard error at shutdown.

```sh
cargo run -q -p boomerang --example microsteps -- --fast-forward --bounded-trace=128 2>events.jsonl
```

If you have `jq`, extract the dispatch records.

```sh
jq -r 'select(.fields.event=="dispatch") | [.fields.reaction,.fields.tag_offset_ns,.fields.tag_microstep] | @tsv' events.jsonl
tail -n 1 events.jsonl
```

Read the last line before drawing conclusions.
For example, a positive `loss.overwritten_records.value` means that earlier records left the buffer.
A saturated counter gives a lower bound. A missing entry cannot prove that a reaction never ran.

## Monitor a running application

A trace explains a single dispatch. To check whether a scheduler still makes progress, sample its counters instead.
Start the monitor in a terminal.

```sh
cargo run -q -p cargo-boomerang --features monitor -- boomerang monitor --listen 127.0.0.1:9000
```

Open a second terminal. Run the three timers in the `hello` example at native speed.

```sh
cargo run -q -p boomerang --example hello -- \
  --telemetry-endpoint 127.0.0.1:9000 \
  --telemetry-run-id 0123456789abcdef0123456789abcdef
```

Each timer first fires at one second. All three reactors share one scheduler.
Expect one source in the monitor. Watch the reaction count rise as the timers fire.
The scheduler can wait between ticks even when the application is healthy.

The runner sends a UDP snapshot every 100 ms by default.
Use a fresh 32-digit hexadecimal run ID for each subsequent run.
Press `q` to exit the monitor.
A missing snapshot can indicate packet loss. Check the application exit status before diagnosing a stalled scheduler.

## Choose evidence for a regression

A diagnostic trace can lose records. It also omits application data needed for replay.
Boomerang has no built-in recording and replay service for this execution path.
For a repeatable check, supply known inputs and compare the resulting values and full tags.
The `microsteps` receiver checks each value and saves the tag and input name.
The timing test checks those pairs after execution.

```rust,ignore
{{#include ../../boomerang/tests/timing.rs:51:63}}
```

```sh
cargo test -p boomerang --test timing an_immediate_action_clears_the_previous_input
```

For a physical device, capture the data your test needs at the application boundary.
A second call to a physical sender receives a new admission time.
Reusing the bytes alone cannot reproduce the original tag.
