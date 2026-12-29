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

From the repository root, run the live example.

```sh
cargo run -q -p boomerang --example deployment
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
The first declaration tells other components what they can connect to.

```rust,ignore
{{#include ../../examples/deployment/src/components.rs:2:9}}
```

The `Interface` derive creates typed handles for the public ports.
Here the source publishes a `u32`.
You can connect the output to an `Input<u32>`.
Rust rejects a connection to an `Input<String>`.

The timer belongs to the source.
Put it in the private resources so other components see only the output.

```rust,ignore
{{#include ../../examples/deployment/src/components.rs:11:17}}
```

`Timer::every` starts at logical time zero. The duration sets the interval between ticks.
The default resources give each source instance its own timer.

## Publish a value

The source needs one piece of mutable state, the next integer to send.

```rust,ignore
{{#include ../../examples/deployment/src/components.rs:19:40}}
```

The `#[reactor]` attribute associates the state with its interface and resources.
The field attribute `#[default(1)]` sets the first value to one.
This instance needs no configuration. The runtime uses `Source::default()` before the first reaction.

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
{{#include ../../examples/deployment/src/components.rs:42:70}}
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

Open `examples/deployment/topology.rs`.

```rust,ignore
{{#include ../../examples/deployment/topology.rs}}
```

Each call to `component` gives an instance a name and configuration.
The returned handles identify those instances even if another component uses the same Rust type.
The connection carries each value to the receiver at the source tag.
The compiler orders the receiver after the source at that tag.

## Run the graph and inspect state

The live entry point in `boomerang/examples/deployment.rs` imports both files.
It passes the finished graph to the shared runner.

```rust,ignore
{{#include ../../boomerang/examples/deployment.rs:11:}}
```

`finish()` consumes the builder. The runner compiles the graph and runs it once.
The source handle lets `take_state` move the final source state out of the run.
This explains the last line of the output. The receiver never receives a sixth value.

Try a shorter run.

```sh
cargo run -q -p boomerang --example deployment -- --timeout 500ms
```

The timeout includes the tick at 500 ms. Expect three deliveries and a next value of four.
Restore the original timeout by omitting the flag.

For a second experiment, change `from_millis(250)` to `from_millis(125)` on `Clock::tick`.
Predict the last delivery time before you run the example.
Four intervals now take 500 ms. The number of values stays the same.
Restore the period before you follow the [federation chapter](static-federation.md).
