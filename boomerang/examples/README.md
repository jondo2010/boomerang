# Live Boomerang examples

Start with [hello_world](hello_world.rs). Its startup reaction prints a greeting. Its shutdown reaction prints a second message.

```sh
cargo run -p boomerang --example hello_world
cargo run -p boomerang --example hello -- --help
cargo run -p boomerang --example hello -- --fast-forward --timeout 1500ms --trace
cargo run -p boomerang --example hello -- --fast-forward --timeout 1500ms --bounded-trace=128 2>hello.jsonl
cargo run -p boomerang --example gain -- --reaction-graph gain.lini
```

[Hello](hello.rs) runs three instances of the same reactor.
With a 1500 ms timeout, each timer fires at 1 s. Each action arrives at 1.2 s.
Match the reaction index to the component path and method in the binding log.
Independent reactions can print in different orders at the same tag.

## Choose an example

| Topic | Examples |
| --- | --- |
| Startup and shutdown | [hello_world](hello_world.rs), [hello](hello.rs), [starve](starve.rs) |
| Ports and children | [gain](gain.rs), [hierarchy](hierarchy.rs), [multiple_contained](multiple_contained.rs), [connection_helpers](connection_helpers.rs) |
| Logical time | [count](count.rs), [timer_is_present](timer_is_present.rs), [slowing_clock](slowing_clock.rs), [microsteps](microsteps.rs), [microsteps_multiple_actions](microsteps_multiple_actions.rs) |
| Actions and delays | [action_is_present](action_is_present.rs), [action_values](action_values.rs), [action_delay](action_delay.rs), [after](after.rs), [generic_after](generic_after.rs), [delay_int](delay_int.rs) |
| Ordering and feedback | [determinism](determinism.rs), [cycle](cycle.rs), [enclave_cycle](enclave_cycle.rs) |
| Port banks | [port_bank_reaction](port_bank_reaction.rs), [connection_to_self_multiport](connection_to_self_multiport.rs), [fully_connected_addressable](fully_connected_addressable.rs), [multiport_fully_connected](multiport_fully_connected.rs), [threading_multiport](threading_multiport.rs) |
| Modes | [modal_basic](modal_basic.rs), [modal_count_3_modes](modal_count_3_modes.rs), [modal_structural_syntax](modal_structural_syntax.rs), [modal_mixed_reactions](modal_mixed_reactions.rs), [modal_nested_reactions](modal_nested_reactions.rs), [modal_multiport_bank](modal_multiport_bank.rs), [modal_cycle_breaker](modal_cycle_breaker.rs) |
| Mode transitions | [modal_startup_shutdown](modal_startup_shutdown.rs), [modal_reset_reactions](modal_reset_reactions.rs), [modal_timers](modal_timers.rs), [modal_actions](modal_actions.rs), [modal_delayed_connections](modal_delayed_connections.rs) |
| Physical inputs | [input_initialization](input_initialization.rs), [async_callback](async_callback.rs), [physical_action_with_keepalive](physical_action_with_keepalive.rs), [slowing_clock_physical](slowing_clock_physical.rs), [modal_physical_actions](modal_physical_actions.rs) |
| External effects | [output_outcomes](output_outcomes.rs), [deployment](deployment.rs) |

## Run and inspect

The [shared runner](../../boomerang_util/README.md#hosted-runner) uses native pacing by default.
Keep native pacing for physical inputs and external effects. Use `--fast-forward` for purely logical applications.

- `--timeout 2s` overrides the example's timeout. Work at the timeout tag still runs.
- `--telemetry-endpoint IP:PORT` sends snapshots to the [telemetry monitor](../../boomerang_util/README.md#monitor-scheduler-telemetry). Supply `--telemetry-run-id` with 32 hexadecimal digits.
- `--trace` streams reaction events to stderr. Use `--trace=boomerang::runtime=debug` for scheduler decisions.
- `--bounded-trace` retains the newest 64 records. Use `--bounded-trace=256` to select another capacity.
  The runner writes JSON Lines to stderr at shutdown. Check the last line for capture losses.
  Select only one trace mode. Omit both flags to leave tracing off.
- `--reaction-graph` skips execution and writes a Lini file under `target/boomerang/diagrams`. Supply a path to select another file. See the [diagram layouts](../../book/src/diagnostics.md#inspect-the-reactor-graph).
- `--print-debug-info` shows pacing, timeout, topology counts and callback capacity.
  Each section lists up to six timers, reactions or connections. The last line reports any omitted entries.
  Reactions appear in dispatch rank order. The level indicates dependencies. Use `--trace` to see which reactions actually run.

## Regression suites

Run `cargo test -p boomerang --tests` for all five suites.
The wiring suite defines its own reactors. The other suites reuse selected examples.

| Suite | Behaviour |
| --- | --- |
| [timing](../tests/timing.rs) | Timer presence, microsteps, logical delays and inclusive shutdown |
| [wiring](../tests/wiring.rs) | Child ports, feedback, parallel joins and bank addressing |
| [modes](../tests/modes.rs) | Activation, transition order, history and reset |
| [inputs](../tests/inputs.rs) | Initial values, worker replies, physical clocks and cancellation |
| [effects](../tests/effects.rs) | Driver outcomes, rejected capabilities and final state |

For example, run `cargo test -p boomerang --test wiring` to check connections.
The [paired execution tests](../../tests/authoring/README.md) also check shared live and generated behaviour.
