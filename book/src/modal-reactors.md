# Modal reactors

A controller can respond to the same pulse in two different ways.
The first pulse starts work. The second pulse stops it.
A *mode* selects the reactions that can run at a given logical tag.
A group of sibling modes has one active member at a time.

## Route two pulses

Run the two-mode example from the workspace root.

```sh
cargo run -p boomerang --example modal_basic -- --fast-forward
```

The program records mode A at 1 ns and mode B at 2 ns.
Both reactions have the same trigger. Why does each reaction run only once?

Start with the declarations from `boomerang/examples/modal_basic.rs`.

```rust,ignore
{{#include ../../boomerang/examples/modal_basic.rs:2:33}}
```

`Modes<State>` declares a group of mutually exclusive modes.
The default variant selects A at startup.
`Mode::name` gives each variant a stable name in the declaration.
The action `pulse` belongs to the reactor as a whole.
It remains available in both modes.

The startup reaction schedules two pulses.
Each call to `after` measures a delay in nanoseconds from the current tag.
Both calls use the same starting point.

```rust,ignore
{{#include ../../boomerang/examples/modal_basic.rs:35:77}}
```

The `#[mode]` attribute restricts each pulse reaction to its mode.
The `#[reset(State::B)]` parameter gives `mode_a` permission to enter B.
The call to `next.request()` requests that transition.
Omit the call to leave the mode unchanged.

A tag has a logical time and a microstep.
A transition request at `(t, m)` leaves the current mode active through that tag.
Immediate entry work in the target mode can run at `(t, m + 1)`.
A change of mode does not deliver the same pulse again.

| Tag | Active mode | What happens |
| --- | --- | --- |
| (0 ns, 0) | A | Startup schedules both pulses. |
| (1 ns, 0) | A | The first pulse records A and requests B. |
| (2 ns, 0) | B | The second pulse records B. The reaction requests A and shutdown. |

Try removing `next.request()` from `mode_a`. Return `Ok(())` instead.
Both pulses now select A. The trace contains two entries for A.
The application stops when it runs out of work.

## Pause a timer or restart it

Suppose a controller leaves a mode while a timer still has four nanoseconds to run.
A *history* transition preserves that remaining delay.
A *reset* transition restarts the timer with its declared delay.

The example in `boomerang/examples/modal_timers.rs` starts in `Active`.
The attribute on `tick` puts the timer inside that mode.
The unscoped action `pulse` can still trigger a return from `Inactive`.

```rust,ignore
{{#include ../../boomerang/examples/modal_timers.rs:22:38}}
```

The timer starts at 0 ns with a delay of 5 ns.
The first pulse leaves `Active` at 1 ns.
The second pulse arrives at 2 ns.
These reactions choose how to return.

```rust,ignore
{{#include ../../boomerang/examples/modal_timers.rs:80:97}}
```

Both reactions listen for the second pulse.
The configuration selects which one calls `request()`.

| Entry into `Active` at 2 ns | Delay after entry | Timer fires at |
| --- | --- | --- |
| `#[history(State::Active)]` | 5 ns minus 1 ns already elapsed | 6 ns |
| `#[reset(State::Active)]` | Full 5 ns | 7 ns |

Run the history case.

```sh
cargo run -p boomerang --example modal_timers -- --fast-forward
```

Change `Entry::History` to `Entry::Reset` in `main`.
Run the command again to compare the timer tags.

The same distinction applies to pending logical actions and delayed logical connections inside a mode.
History preserves their remaining delays and microstep order.
Reset discards pending logical work in the target subtree.
It also restores the initial mode selections of child reactors in that subtree.

A physical action follows physical time even while its mode is inactive.
If its event arrives at an inactive tag, the scoped reaction does not run.
History does not replay that event.
Use a logical action when work must pause with the mode.

## Reset state explicitly

A reset transition changes the schedule. The reactor keeps its Rust state.
Use a reset reaction to restore selected fields.

```rust,ignore
{{#include ../../boomerang/examples/modal_reset_reactions.rs:66:73}}
```

The example initializes `value` to 42.
On entry into `Active`, this reaction clears `value` and increments `count`.
Only the fields that the reaction assigns change on reset.

```sh
cargo run -p boomerang --example modal_reset_reactions -- --fast-forward
```

Look for `Reset count: 1, value: 0` at shutdown.

## Choose a lifecycle reaction

A child reactor inside a mode has state even if its mode never becomes active.
[Initialization](./reactor-initialization.md) constructs that state before logical execution.
Mode activation determines which lifecycle reactions run.

| Trigger in a mode | When it runs |
| --- | --- |
| `#[reaction(startup)]` | Once, when the mode first becomes active. |
| `#[reaction(reset)]` | On each explicit reset entry, including a first entry by reset. Initial selection alone does not trigger it. |
| `#[reaction(shutdown)]` | At graceful shutdown if the mode was active at least once, even if it is now inactive. |

Run `cargo run -p boomerang --example modal_startup_shutdown -- --fast-forward`.
The controller enters `Active` twice.
Its startup reaction runs once.
The `Unreachable` mode receives neither startup nor shutdown.
