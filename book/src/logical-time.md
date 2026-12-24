# Logical time and microsteps

The [first application](quickstart.md) delivered each value at the tag of the timer that produced it.
What if a reactor needs to send two values in sequence without waiting for time to pass?

## Order two events at the same offset

Run the `microsteps` example.

```sh
cargo run -q -p boomerang --example microsteps -- --fast-forward
```

```text
X is present at Tag { offset: 0ns, microstep: 0 }
Y is present at Tag { offset: 0ns, microstep: 1 }
Application stopped with Idle
```

A **tag** is a pair. The scheduler compares offsets first.
For equal offsets, the smaller microstep comes first.
Both lines describe logical time zero, but they describe different instants.

Open `boomerang/examples/microsteps.rs`.
The parent owns a child named `d`, a one-shot timer called `start`, and a logical action called `repeat`.
The timer fires at `Tag::ZERO`.

```rust,ignore
{{#include ../../boomerang/examples/microsteps.rs:34:43}}
```

The first reaction stages two commands.

1. `x.set(1)?` writes to the child's input at the current tag.
2. `repeat.now(())?` schedules a logical action with zero delay. Its delivery advances the microstep.

The scheduler finishes the work at microstep zero before it delivers `repeat`.
The second reaction then writes to `d.y`.
The runtime never calls `second` recursively from `first`.

## Read the inputs that are present

The child uses one reaction for both inputs.

```rust,ignore
{{#include ../../boomerang/examples/microsteps.rs:68:79}}
```

Either input can trigger the reaction. Each parameter uses `Option<&u32>` because the other input can be absent.
At microstep one, `x` is absent even though the offset is still zero.
Port presence lasts for a tag. Store the value in reactor state if you need it at a later tag.

Predict what happens if you write both ports in the first reaction.
Both inputs are present at one tag. The receiver runs once with two `Some` values.
The example deliberately rejects that case.
Use an immediate connection to deliver related values together.
Use an action to separate successive events.

## Count the last tick

A periodic timer can also start at zero.
Try the `count` example with two execution limits.

```sh
cargo run -q -p boomerang --example count -- --fast-forward
cargo run -q -p boomerang --example count -- --fast-forward --timeout 2500ms
```

The default timeout is three seconds.
The one-second timer fires at 0, 1, 2 and 3 seconds.
The first run prints `Final count: 4` because the timeout includes the last tick.
The second run ends between ticks. It prints `Final count: 3`.

Fast-forward skips physical waits. It preserves the logical tags.
See [physical clocks](hosted-physical-clocks.md) for how delays and host time interact.
