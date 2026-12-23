# Physical clocks

A timer fires at a logical offset of 100 ms. The operating system starts the reaction at 103 ms.
Which time does the reaction see?

A `Tag` parameter still reports 100 ms.
The tag identifies the model event. The host clock determines when the reaction can start.
This distinction lets you test model timing without assertions about the speed of the host.

## Read a logical tag

A tag consists of an offset from logical startup and a microstep.
At equal offsets, the scheduler processes smaller microsteps first.
A positive delay advances the offset and resets the microstep to zero.
A zero delay advances the microstep at the same offset.

```rust,ignore
use boomerang::prelude::Tag;
use std::time::Duration;

let tag = Tag::new(Duration::from_millis(100), 2);
let same_time = tag.checked_delay(Duration::ZERO).unwrap();
assert_eq!(same_time, Tag::new(Duration::from_millis(100), 3));

let later = tag.checked_delay(Duration::from_millis(50)).unwrap();
assert_eq!(later, Tag::new(Duration::from_millis(150), 0));
```

This calculation describes a scheduled action. A connected port can trigger a downstream reaction at the original tag.

## Choose a pacing policy

The live runner uses native pacing by default.
The host measures elapsed time from a monotonic origin for this execution.
Changes to the system calendar clock do not change this elapsed time.

With native pacing, the scheduler waits if the next release lies in the future.
If the host is late, the scheduler can run successive events without a pause.
A delay between tags does not guarantee the same interval between device writes.

For a purely logical model, use `--fast-forward` to skip the physical waits.
Compare these two runs from the workspace root.

```sh
cargo run -p boomerang --example slowing_clock
cargo run -p boomerang --example slowing_clock -- --fast-forward
```

Both runs print `Next logical offset: 1500000000 ns`.
Only the first run waits for the host clock to reach each release.
The live runner rejects fast-forward for physical actions and [direct device effects](./output-outcomes.md).

## Calculate the next action tag

The `slowing_clock` example declares a logical action with a minimum delay of 100 ms.
The delay arguments to `Logical::new`, `Physical::new` and `Schedule::after` use nanoseconds.

```rust,ignore
{{#include ../../boomerang/examples/slowing_clock.rs:11:23}}
```

The startup reaction calls `a.now(())`. This request adds no extra delay.
The minimum still applies. The tick reaction schedules the next event before it increases `interval`.

```rust,ignore
{{#include ../../boomerang/examples/slowing_clock.rs:41:53}}
```

Both `interval` and `expected` start at `STEP`.
Add the minimum and the extra delay to the current offset to predict the next offset.

| Current offset | Extra delay | Minimum delay | Next offset |
| ---: | ---: | ---: | ---: |
| 0 ms | 0 ms | 100 ms | 100 ms |
| 100 ms | 100 ms | 100 ms | 300 ms |
| 300 ms | 200 ms | 100 ms | 600 ms |
| 600 ms | 300 ms | 100 ms | 1,000 ms |
| 1,000 ms | 400 ms | 100 ms | 1,500 ms |

The example sets a one-second timeout. The reaction at exactly one second still runs.
It computes the next offset of 1,500 ms. The timeout prevents delivery at that offset.

## Compare physical actions and external input

Run the physical version with reaction tracing.

```sh
cargo run -p boomerang --example slowing_clock_physical -- --trace
```

This example uses `Physical::new(STEP)`. It also changes the order of the arithmetic.
The tick reaction increments `interval` **before** it calls `after`.

```rust,ignore
{{#include ../../boomerang/examples/slowing_clock_physical.rs:49:57}}
```

The first tick occurs at 100 ms. The next request adds 200 ms to the 100 ms minimum.
Its target offset is 400 ms.
The assertion checks the difference between logical offsets. It does not measure time between callback starts.

The origin of a delay depends on who submitted the request.

- A reaction that schedules this physical action uses its invocation tag as the origin.
- An [external producer](./external-inputs.md) sends a value without a tag.
  The scheduler samples the host clock during admission. It adds the action's minimum delay to the sample.

For example, a sample at 105 ms with a 10 ms minimum gives an initial offset of 115 ms.
The scheduler advances this tag if necessary to preserve execution order.
It cannot insert a new input into a tag that already finished.
