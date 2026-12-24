# Portable single-Enclave scheduler

This crate supplies the scheduler state machine and platform boundary for one Enclave.
It uses `no_std` without `alloc` and has no production dependency on the legacy runtime.
Default features are empty; deferred external operations require an explicit feature and a concrete storage policy.

## Terms used below

The Boomerang glossary explains how reactors, reactions, invocations, bindings, and callbacks relate.
See [From reaction to execution](https://jondo2010.github.io/boomerang/glossary.html#from-reaction-to-execution).
The driver's [`Bindings`](execution::driver::Bindings) adapter supplies callback access, command storage, and resource release.

**Admission:** the process that accepts external input into scheduler responsibility.
For native input, the producer first reserves bounded capacity.
It then samples the input timestamp.
Publication transfers the input payload to the execution.
The reservation already counts as an obligation, so a progress proof cannot ignore input whose timestamp remains unknown.

**Deferred external operation:** an operation outside scheduler state whose outcome is tracked separately from callback return.
For example, a reaction submits a device command whose driver confirms acceptance through a separate acknowledgment.
The callback returns without waiting for that acknowledgment.
An acknowledgment can also arrive before callback return; the ledger retains it until the submission report arrives.
Deferred describes outcome reporting, rather than a requirement to postpone device submission.

## From the reactor model to scheduler state

A reactor instance groups application state, reactions, ports, actions, and modal scopes.
An Enclave is the local execution partition for one or more such instances.
One machine owns scheduler bookkeeping for that partition; bindings own the concrete reactor state and payload values.
The checked image connects their typed identities without placing application objects inside the scheduler.

| Application concept | Local scheduler representation | Effect on execution |
| --- | --- | --- |
| Reactor instance | A `ReactorIndex`, compiled declarations, and a canonical reactor row. | Groups active mode, computational finality, and direct external outcomes; its application state remains in bindings. |
| Reaction | Compiled triggers, dependencies, local policy, and a readiness row. | An eligible ready reaction produces one invocation ticket; bindings run its body or declared deadline handler. |
| Port | A typed current-tag value and compiled trigger relationships. | An accepted port command replaces the value and marks dependent reactions ready at the same tag. |
| Logical action | A declared action and a queued event with a logical tag. | A scheduling command creates a later delivery after its minimum and requested delay. Zero delay advances a microstep. |
| Physical action | A native input destination with a reservation and capture sample. | Admission assigns a valid logical tag before the event can trigger reactions. |
| Timer | A timer action, startup entry, and optional period. | Delivery schedules recurrence from the previous timer tag rather than from callback return or wall-clock delay. |
| Mode and scope | Active reactor mode, scope flags, and a modal continuation. | Scope eligibility enables reactions; history retains dormant work, while reset cancels and rebuilds declared work. |
| External device operation | An immediate outcome or a deferred operation record owned by a reactor. | Completion retains commitment, failure, or unknown evidence independently of logical port publication. |
| Execution tag | A logical offset and microstep. | Orders events and same-time computation without equating each microstep with physical time advancement. |

Consider an action that triggers a reaction which publishes a port.
The machine delivers the action event into its current-tag value row and follows the compiled action triggers.
Selection issues the reaction ticket only after its scope and ordering rules permit it.
The binding executes the body and stages a port command in the invocation report.
After validation, the machine applies that command and follows the compiled port triggers at the same tag.
A later reaction reads the published value through its binding; tag cleanup eventually returns retained handles for release.

Scheduling an action follows a different path from publishing a port.
The command creates a queued delivery at a checked future tag instead of directly propagating a current-tag port value.
Calling a physical device is a third operation: the binding performs it and reports its external outcome separately.
These distinctions explain why the scheduler has an event queue, current-tag value rows, and an effect ledger.

## Execution model

Compiled topology and local policy tables describe the work that the scheduler can execute.
They do not contain mutable scheduler state or application values.
[`Prepared`](execution::setup::Prepared) checks those declarations against the execution profile and binding kinds.
[`Machine`](sched::machine::Machine) then validates concrete storage and owns the mutable scheduling state.

The machine orders logical events by elapsed offset and microstep.
It delivers same-tag events, selects ready reactions by dependency order and priority, and issues one accountable invocation ticket.
Bindings execute the selected callback outside machine mutation and admission gates.
They return its actual outcome and a bounded command journal to that same machine.
The machine validates the journal before it transfers any command and applies accepted commands through later accounting units.

### Turns and driver steps

A **machine turn** is one call to [`Machine::advance`](sched::machine::Machine::advance).
Each turn processes at most the declared work quota.
An accounting unit advances one scheduler operation, such as inspecting one row or moving one queued event.
Cursors record where unfinished scans and transitions resume during the next turn.
Several turns can process the same logical tag.
A turn can finish without executing a reaction or advancing model time.

A turn can return before quota exhaustion with an invocation ticket, a payload handle, a wait, or termination evidence.
`Continue` asks the caller for another turn.
`Pending` returns the prerequisites for further work.
`Terminal` reports the retained execution result.
The quota limits scheduler bookkeeping; callback duration remains outside that quota.

A **driver step** wraps one machine turn and handles its result through platform bindings:

1. The driver captures wake evidence before it checks prerequisites.
2. It imports required failure and clock evidence.
3. The machine executes one bounded turn.
4. The driver handles the returned transition after machine mutation ends.
5. For an eligible invocation ticket, the binding executes at most one callback.
6. The driver returns the actual callback report to the machine.

The callback uses either the ticket just dispatched or a ticket retained during an earlier physical-release wait.
Later turns apply accepted commands and update progress evidence.
The outer loop repeats steps while its execution budget permits.
If a step returns `Pending`, the caller follows the wake-registration protocol before a platform wait.

## The platform boundary

[`Driver`](execution::driver::Driver) connects machine transitions to a clock, callback bindings, and retained wake evidence.
A custom loop can use the same public machine operations.
Dispatch transfers an invocation ticket; completion or cancellation returns it.
A payload release transition transfers a move-only handle back to its binding.
Dropping that handle alone does not remove the concrete value from its payload pool.
A pending transition identifies the prerequisites that the platform must recheck before waiting.
The driver supplies no threads or blocking wait mechanism.

The driver step is generic over the implementations that supply its resources and platform operations:

| Type or interface | Responsibility |
| --- | --- |
| `C: Clock` | Supplies the selected clock; `NoClock` represents a logical execution that needs no physical samples. |
| `S: SchedulerStorage` | Supplies canonical state, event storage, and command storage, with inline or caller-owned backing. |
| `E: EffectPolicy<Permits = P>` | Selects effect accounting and the permit type carried by invocation tickets. |
| `G: AdmissionGate` | Serializes input admission with finality publication. |
| `F: FailureSignal` | Retains failure and wake evidence for prerequisite checks and wait registration. |
| `Bindings<P>` | Connects selected callbacks and resource handoffs to concrete application code and platform resources. |

Rust selects these adapter implementations through generic type parameters.
The same stepping algorithm therefore serves different storage, clock, admission, notification, and effect implementations.
The `Permits = P` constraint connects the machine's effect policy to the driver's ticket type and callback bindings.
`Bindings::invoke` is also generic over scheduler storage and effect policy.
It reads inputs through machine views and uses the binding's own concrete reactor state.
Compiled images still supply the reactor topology and scheduling declarations.

## Application ownership

The binding strategy determines where the schedule and reactor factories come from.
The runner determines who advances the application.

| Interface | Binding strategy | Control |
| --- | --- | --- |
| Live application | The host compiles or reuses a schedule and binds reactor factories at runtime. | The hosted runner services native inputs and advances the application. |
| Generated application | The build emits typed bindings and storage constructors. | The caller advances the application or selects a platform runner. |
| Generated runner | The build emits a closed application with a configuration type. | The generated `run(config)` function creates the application and drives it to termination. |

A closed application receives its configuration before startup. It needs no external input service during execution.
Scalar and batch describe the number of callbacks the execution policy can dispatch in one turn.

[`ApplicationResources`](execution::application::ApplicationResources) holds the validated machine and admission gate.
The runtime checks their identity again before it invokes the binding factory.
[`ApplicationInstance`](execution::application::ApplicationInstance) owns the machine, gate, bindings, failure signal and execution policy.
Its schedule can borrow host data or reference static tables.
A turn returns pending work to the runner. Only the runner waits for native time or external input.

## Generated resource reports

Host tooling owns resource budgets and reports.
`Compilation::with_resource_manifest("crate::Application")` selects target layout metadata.
The application defines that alias with its concrete clock and signal types.
Application construction uses the same alias.
`CargoBuild::compile_portable` retains ELF measurements in a non-loadable information section.
The metadata adds no firmware flash or RAM use.

The runtime exposes no resource-report feature or reporting API.

After the final link, `cargo boomerang resources` extracts measurements without target execution.
It checks declared state, payload, and scratch budgets.
Explicit board regions also check ELF flash load addresses and virtual RAM allocations.
Flash accounting includes `.data` initializers.
RAM accounting includes zero-filled storage and linked reservations.

The command emits JSON even when a budget check fails.
It returns a nonzero exit status for failed checks.
Without board regions, physical memory bounds remain unchecked.

Scratch bytes include owner workspace and explicit invocation temporaries.
These measurements do not establish total stack bounds.
Callback call depth, interrupts, and executor stack use require separate evidence.
See the [Pico example](../examples/pico/README.md) for the post-link command.

## Admission, progress, and external effects

[`AdmissionGate`](sched::admission::AdmissionGate) supplies the platform serialization hook.
Import [`AdmissionExt`](sched::admission::AdmissionExt) to use `gate.reserve(action)`, `gate.publish(reservation, input)`, and `gate.cancel(reservation)`.
The blanket implementation keeps the native admission protocol common to all gate adapters.
Timestamp sampling occurs outside these methods, after successful reservation and before publication.

Native producers reserve ingress capacity before sampling a capture timestamp.
Reservation, publication, and computational finality share one admission gate.
That gate prevents new input from entering an interval after the machine proves it complete.
A progress scan accounts for queued work, active invocations, compiled dependants, outstanding reservations, and future physical input.
A passive completion query reads the resulting evidence; it does not create that evidence or change admission policy.

An external effect is an operation outside scheduler state.
Its application binding defines an acceptance boundary, such as device command acceptance.
Callback return, command submission, commitment, and physical application are separate facts.
Immediate outcomes return with the invocation report.
The optional deferred ledger retains operation identities and acknowledgments until their outcomes resolve.
Completion combines computational finality with applicable effects for the requested reactor scope.
Known commitments survive failure; neither failure nor cancellation implies physical rollback or automatic replay.

## Connection to cosimulation

In the wider architecture, a simulator driver chooses communication times and exchanges inputs and observed results with compiled reactors.
Its simulation clock, timestamped-source admission, and output-observation services are independently selected capabilities.
This crate supplies their local scheduling foundation; it does not implement those coordination services or negotiate simulator step sizes.

The internal concepts provide different parts of that integration contract:

- Tags retain intervening timers and delayed actions even when a selected clock advances across several event times.
- Clock samples release physically constrained callbacks and support start-deadline checks; clock advancement alone does not prove input exclusion or completion.
- Admission records retain accepted input obligations before completion can use an apparently empty queue.
- Compiled affected-reactor projections identify which inputs and reactions constrain each reactor's finality.
- A tag bound describes one microstep boundary; a whole-time bound covers every microstep at that communication time.
- Reactor-scoped completion combines established finality with that reactor's applicable external outcomes.

An output port value is logical data, not proof that a device accepted an operation or that no more input can affect that time.
An observer reads established evidence; it does not authorize additional execution or install a new admission cutoff.
A simulation service waits outside reactions and still needs the applicable source-progress and effect-completion conditions.
Ordinary native input and device accounting remain usable when no simulator or observer participates.

## Maintainer map

- [`execution`] defines setup, invocation ownership, timing, failure notification, and the driver loop.
- [`sched::machine`] coordinates bounded state transitions under one mutation owner.
- [`sched::admission`] serializes native input with [`sched::progress`] publication.
- [`sched::modes`] retains reset and history semantics over the records in [`sched::work`].
- [`sched::effects`] accounts for external outcomes; [`sched::lifecycle`] defines local drain and termination stages.
- [`storage`] supplies fixed typed domains, generational identities, payload pools, and concrete scheduler storage.
- [`time`] separates executable tags, proof bounds, and execution-scoped physical samples.

This crate supplies independent local execution.
Generated storage, platform workers, multi-Enclave coordination, distributed execution, and observer services belong to their integration layers.
