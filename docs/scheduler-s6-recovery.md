# S6 plan for optional host services

Start this work after the full scheduler integration merges into `main`.
The services below remain independent of ordinary input, direct effects and scheduler telemetry.

## Service contracts

- **Clock control.** The simulator chooses communication times. Share the clock domain and execution epoch with affected adapters.
  Advance monotonically. Preserve intermediate events and their deadlines.
  Wake registered waiters on failure. Test concurrent registration and advancement for missed wakeups.
  Clock reads and deadline checks must avoid steady-state allocation and queued tick histories.
- **Timestamped input.** Validate identity, epoch, acquisition time, sequence, capacity and destination before admission.
  Publish a coherent batch atomically before its progress report.
  An exclusive frontier rules out earlier samples from that source. Apply it only to causal dependants.
  Accept repeated frontiers. Reject contradictory progress according to the source policy.
  A new admission cutoff must preserve work that the scheduler already accepted.
- **Passive observation.** Distinguish completion through one tag from completion through every microstep at one physical time.
  Account for modes, delays, lifecycle work, in-flight messages, source progress and unresolved effects for the selected boundary.
  A request cannot close admission or block unrelated work.
  Wait outside reactions. Return evidence or an explicit terminal result.
  Cancellation must preserve accepted work, installed cutoffs and committed effects.

For example, advance from 10 ms to 20 ms with events due at 12 ms and 15 ms.
Both events retain their tags. Clock advancement alone grants no authority and proves no input progress or output completion.
The initial driver does not negotiate a safe step automatically.

## Acceptance checks

Exercise clock control alone, timestamped input on a native clock, passive observation with ordinary input and the combined profile.
Check deferred effect acknowledgments without observers.
Use two Enclaves with different timer periods and independent output boundaries.
Observe an empty interval without creating application events.
Verify that disabled services add no required state or dependencies to the target.
Reject unsupported combinations. Validate distributed cosimulation separately.

## Recovery inventory

Use revision `4e488f5db6063d1e2e57b1a2dae12e52e99c188a` for the original behavior.
Inspect each file with `git show 4e488f5d:<path>`.
Port the relevant cases onto the current execution APIs.
Keep ordinary physical actions, direct effect outcomes and scheduler telemetry available independently.

| Contract | Files at the reference revision |
| --- | --- |
| Timestamped observations, required progress and manual time | `examples/physical-input/{Cargo.toml,README.md,build.rs,src/components.rs,src/lib.rs,src/main.rs,tests/run.rs}` and the workspace member in `Cargo.toml` |
| Reused source identities, atomic batches and initial tag | `boomerang_codegen/tests/fixtures/native/{Cargo.toml,Cargo.lock,build.rs,declaration.rs,nested.rs,nested_payload.rs,src/main.rs}` |
| Source feature selection and process execution | `boomerang_codegen/tests/{cargo_contracts.rs,run-applications.sh,application_support/mod.rs}` |
| Clock domains, manual and external clock control, input ordering and progress | `boomerang_runtime/tests/compiled_execution/{physical_clock.rs,physical_input.rs}` |
| Passive observation, checkpoint recovery, mode changes and time | `boomerang_runtime/src/sched/compiled/tests/output/{mod.rs,harness.rs,checkpoint.rs,modal.rs,time.rs}` |

The native fixture also checks ordinary input and export diagnostics. Preserve those checks when restoring source admission.
The physical input example combines a timestamped value of 42 with manual time at 11 ms.
Restore the walkthrough in `book/src/external-inputs.md` after both services pass.
Document service ownership in `docs/architecture.md`.
