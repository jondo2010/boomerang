# Your first application

In this chapter you will connect a periodic source to a receiver.
The source owns a counter. The receiver decides when to stop.
Neither reactor needs a reference to the other.

```lini
{
  {{#include ../../boomerang_builder/src/compiler/diagram/orbit.style}}
  fill: --paper; gap: 96;
}
|signal#source| "source.output"
|processor#sink| "sink.input"
source -> sink "u32"
```

## Run the application

From the repository root, run the runtime-compiled example.

```sh
cargo run -q -p deployment --bin runtime
```

```text
sink received 1 at 0 ms:0
sink received 2 at 250 ms:0
sink received 3 at 500 ms:0
sink received 4 at 750 ms:0
sink received 5 at 1000 ms:0
Next source value: 6
```

Why does the application take one second to send five values at 250 ms intervals?
The first tick occurs at time zero. Only four intervals separate the five ticks.
In `250 ms:0`, the number after the colon is the microstep.
It stays at zero throughout this example.

## Give the source an interface

Open `examples/deployment/src/components.rs`.
The source declares its public output and its private timer alongside its state.

```rust,ignore
{{#include ../../examples/deployment/src/components.rs:2:20}}
```

The `#[interface]` attribute declares the output. You can connect it to an `Input<u32>`.
Rust rejects a connection to an `Input<String>`.

The `#[resources]` attribute gives each source its own timer.
`Timer::every` starts at logical time zero. The duration sets the interval between ticks.
The field attribute `#[default(1)]` sets the first value to one.

## Publish a value

```rust,ignore
{{#include ../../examples/deployment/src/components.rs:22:34}}
```

The `tick` trigger names the timer.
The `Out<u32>` parameter gives the reaction permission to write the only output.
The parameter name is independent of the binding.
If you add a second output, use `#[write(output)]` on the parameter to select this one.

`output.set(self.next)?` stages the value for publication.
If staging fails, `?` returns the error before the increment.
After the fifth successful write, the counter holds six.
The guard prevents further writes while shutdown proceeds.

## Receive the value

```rust,ignore
{{#include ../../examples/deployment/src/components.rs:36:61}}
```

The receiver has only one input. The macro infers the trigger from the borrowed `&u32`.
The runtime supplies the current tag and the capability to request shutdown.
The receiver does not schedule a second timer.

Printing changes the outside world.
The `#[effect]` annotation declares this operation.
The receiver returns `DirectOutcome::Committed` after it prints the value.
A bare `#[effect]` method that returns `()` opts out of delivery confirmation. Both forms require physical pacing.
See [external output outcomes](output-outcomes.md) for operations that can fail.

## Connect the instances

Find `assemble` in the same file.

```rust,ignore
{{#include ../../examples/deployment/src/components.rs:63:}}
```

Each call to `component` gives an instance a name and configuration.
The returned handles identify those instances even if another component uses the same Rust type.
The connection carries each value to the receiver at the source tag.
The compiler orders the receiver after the source at that tag.

## Run the graph and inspect state

The entry point in `examples/deployment/src/bin/runtime.rs` uses the shared topology and components.
The runner compiles the selected deployment at startup.

```rust,ignore
{{#include ../../examples/deployment/src/bin/runtime.rs:1:12}}
```

`finish()` consumes the builder. The resulting application can supply several deployments.
`run.state` reads the final state of the source by name.
This explains the last line of the output. The receiver never receives a sixth value.

Try a shorter run.

```sh
cargo run -q -p deployment --bin runtime -- --timeout 500ms
```

The timeout includes the tick at 500 ms. Expect three deliveries and a next value of four.
Restore the original timeout by omitting the flag.

For a second experiment, change `from_millis(250)` to `from_millis(125)` in the source timer declaration.
Predict the last delivery time before you run the example.
Four intervals now take 500 ms. The number of values stays the same.
Restore the period before you follow [application build, deployment, and execution](application-lifecycle.md).
