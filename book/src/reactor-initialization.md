# Reactor initialization

Suppose two counters share the same Rust type. One starts at 41 and the other starts at 0.
Each needs its own initial value before either counter processes an event.

Use a configuration value for each instance.
Use `#[init]` to turn that value into state.
Use `#[reaction(startup)]` for work that belongs to logical time.

## Start with fixed values

Use field defaults when all instances start with the same values.
This counter starts at one. Its first tick arrives after 50 microseconds.
Later ticks arrive every 10 milliseconds.

```rust,ignore
use boomerang::prelude::*;
use core::time::Duration;

#[derive(Resources)]
struct Clock {
    #[default(Timer::after_every(Duration::from_micros(50), Duration::from_millis(10)))]
    tick: Timer,
}

#[derive(Reactor)]
#[reactor(resources = Clock)]
struct Counter {
    #[default(1)]
    next: u32,
    last: Option<u32>,
}

#[reactions]
impl Counter {
    #[reaction(tick)]
    fn increment(&mut self) {
        self.last = Some(self.next);
        self.next += 1;
    }
}
```

The first `#[default(expr)]` on a struct tells the derive to implement `Default`.
Each call to `default()` evaluates the supplied Rust expressions.
Other fields use their type's default, so `last` starts as `None`.
Omit a separate `Default` implementation or derive on that struct.
If all fields use their type's default, use `#[derive(Default, Reactor)]`.

With unit configuration `()`, `#[reactions]` uses `Default` when you omit `#[init]`.
An explicit `#[init]` takes precedence. It can use `..Self::default()` to fill the remaining fields.

If you implement `Initialize` yourself, put `#[init(manual)]` directly below `#[reactions]` on the inherent impl.
This prevents a second implementation when the state also implements `Default`.
For generic states, the reaction impl needs bounds that prove `Self: Default` for automatic initialization.
Hosted registration also requires `Self: Send`.

Use `Timer::every(Duration::from_secs(1))` for a first tick at startup.
Both duration constructors accept seconds, milliseconds, microseconds and nanoseconds through `Duration`.
They panic if either value exceeds `u64::MAX` nanoseconds.
The constructors `Timer::periodic` and `Timer::with_offset` accept raw nanoseconds.

## Give each instance its own state

This complete example uses the `hosted` feature of `boomerang` and the `anyhow` crate.
Both counters increment once at startup.

To try it in a separate Cargo project, create a binary crate next to your `boomerang` checkout.
Add these entries under `[dependencies]` in its `Cargo.toml`.

```toml
boomerang = { path = "../boomerang/boomerang", features = ["hosted"] }
anyhow = "1"
```

Replace `src/main.rs` with the following program. Run `cargo run` in the new crate.
A successful run exits without printing a message.

```rust,ignore
use boomerang::prelude::*;

#[derive(Reactor)]
#[reactor(config = u32)]
struct Counter(u32);

#[reactions]
impl Counter {
    #[init]
    fn new(initial: u32) -> Self {
        Self(initial)
    }

    #[reaction(startup)]
    fn increment(&mut self) {
        self.0 += 1;
    }
}

fn main() -> anyhow::Result<()> {
    let mut app = ApplicationBuilder::immediate("counters")?;
    app.component::<Counter>("first", 41)?;
    app.component::<Counter>("second", 0)?;

    let run = app.finish()?.run_logical(None)?;
    assert_eq!(run.state::<Counter>("first").unwrap().0, 42);
    assert_eq!(run.state::<Counter>("second").unwrap().0, 1);
    Ok(())
}
```

The two calls to `component` register distinct instances.
The builder uses each name as the instance path.
The same path selects the state in the completed run.

Follow the value 41 through the program.

1. The builder uses the configuration to determine the interface and private resources.
   A custom `Reactor::configure` borrows the configuration.
2. The executor validates the application before it calls the initializers.
   The initializer takes ownership of 41 and returns `Counter(41)`.
3. After all initializers succeed, the scheduler dispatches startup reactions.
   The first counter changes its value to 42.
4. No events remain. The run ends and returns the state of both instances.

An initializer runs outside logical time.
A startup reaction can read a tag, write a port or schedule an action.
For example, put the first publication of a sensor value in a startup reaction.

## Report a failure before startup

Try passing `u32::MAX` to the first counter.
The startup increment then exceeds the range of `u32`.
Replace `new` with this fallible initializer to reject that configuration before either reaction runs.

```rust,ignore
#[init(fallible)]
fn new(initial: u32) -> Result<Self, Error> {
    if initial == u32::MAX {
        return Err("counter needs room for the startup increment");
    }
    Ok(Self(initial))
}
```

The prelude defines `Error` as `&'static str`.
For a runtime-compiled application, `run_logical` returns an error.
The `?` operator in `main` propagates that error before the assertions.

Keep resources that need cleanup in the state that owns them.
If a later initializer fails, Rust drops the states that the executor already constructed.
A worker guard can use `Drop` to cancel the worker and wait for it to exit.
An initializer must return before the scheduler can dispatch reactions.
Waiting for a reaction inside the initializer prevents startup.

## Give a reactor its own physical sender

A reactor that owns a device can also own the worker that reads it.
Declare a local `Physical<T>` action for the samples.
Add a `PhysicalSender<T>` parameter after the configuration argument in `#[init]`.

The following example comes from `tests/deployment/src/physical.rs`.
The test saves the sender so that simulated hardware can submit samples after startup.

```rust,ignore
{{#include ../../tests/deployment/src/physical.rs:2:37}}
```

The builder resolves `#[sender(sample)]` against the resources of each `Device` instance.
It checks that the action and sender have the same payload type.
The `#[trigger(sample)]` parameter gives the reaction access to the submitted value.
Request each action once. Clone the sender for additional producers.

In a runtime-compiled application, move the sender into the worker thread.
The camera in `examples/vision-tracker/src/components/camera.rs` uses this pattern to signal that a frame is ready.
Its worker guard interrupts blocked device reads before it joins the thread in `Drop`.

Generated native applications use the same initializer.
The build script must also [bind the platform transport](./external-inputs.md#bind-a-generated-sender).
For a required sample at startup, use the separate input path below.

## Supply a physical input during initialization

A driver can already have a sample when the application starts.
The runner for a runtime-compiled application accepts one required sample through `ConfiguredTopology::initial_input`.
Run the example from the workspace root with native pacing.

```sh
cargo run -p boomerang --example input_initialization
```

The example prints `Initial samples: [42]`.
The sample passes through a physical action with a minimum delay of one millisecond.
The delay argument uses nanoseconds.

```rust,ignore
{{#include ../../boomerang/examples/input_initialization.rs:12:28}}
```

The configuration type `Setup` gives the initializer two ways to obtain state.
The following excerpt comes from `boomerang/examples/input_initialization.rs`.
The `supplied` flag selects between existing state and a fresh sample.

```rust,ignore
{{#include ../../boomerang/examples/input_initialization.rs:62:76}}
```

The example passes `false` for `supplied`.
The configuration carries the sender into the initializer.
The graph binds the receiver to the action named `sample` on the instance named `main`.
The sender and the physical action both carry `u32`.
The example uses an atomic counter and a timestamp to check when the initializer runs.

```rust,ignore
{{#include ../../boomerang/examples/input_initialization.rs:30:59}}
```

The initializer uses `try_send` on a channel with capacity one.
The executor checks the receiver after all initializers succeed.
If no sample is available, the run fails before startup.
The executor admits the sample before the first reaction.
The minimum delay places delivery after startup, so `receive` sees `started == true`.

The `Supplied` branch still calls `new`.
That branch returns the existing state with its value of 7.
It skips the input binding because it needs no sample.

For a stream of later samples, see [External inputs](./external-inputs.md).

## Recreate configuration in a generated application

A build script needs the resource layout, even when only the target can open a device.
Keep layout decisions in `configure`. Open the device in the target initializer.

For a root configuration that requires a constructor, pass a named factory to `component_with`.
For example, a module named `edges` can expose a source and a function that returns its configuration.

```rust,ignore
let source = app.component_with::<edges::Source>(
    "source",
    config_factory!(crate::edges::burst),
)?;
```

The build script calls `burst` to describe the source.
The generated application calls the factory again on the target.
Both calls must describe the same interface and resources.
Keep the factory deterministic. Avoid opening devices or starting threads in the factory.
The [federation chapter](./static-federation.md) shows how to share component declarations across builds.
