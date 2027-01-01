# Boomerang logical replay

This crate records accepted logical events and compares two executions of the same application.
Application authors use the re-exports in `boomerang` with the `replay` feature.
Enable `persistence` for typed scenario authoring and `mcap` for file storage.
Install the [Cargo plugin](../cargo-boomerang/README.md#replay-tools) with default features.

Inspect a recording from the workspace root. Compare two recordings with the same observation points.

```sh
cargo boomerang replay inspect reference.mcap
cargo boomerang replay compare reference.mcap candidate.mcap
```

Compare two executions or two authored input scenarios.
A match covers only recorded evidence. An input-only recording can establish that the same frames and commands arrived at the same tags.
The vision tracker also records detector replies and tracker decisions, so a comparison can check those streams too.

## Ownership

| Layer | Responsibility |
| --- | --- |
| `boomerang` | Declare typed streams and adapt each playback cursor to a logical source reactor. |
| `boomerang_identity` | Define stable port identities and logical observation points. |
| `boomerang_builder` | Select components, replace incoming connections and compile a fresh static image. |
| `boomerang_runtime` | Schedule reactions and report accepted events with complete logical tags. |
| `boomerang_hosted` | Forward scheduler events and borrow installed values for capture. |
| `boomerang_replay` | Bind streams to image slots, retain typed histories, validate playback and compare evidence. |

This crate depends on stable identities, runtime contracts and TinyMap. It has no dependency on the authoring, compiler or hosted crates.
The application selects which streams to record independently of which components to include during replay.

## Publication and delivery

A camera publishes frame 42 at logical time zero.
A connection delays the frame by 7 ms before the tracker receives it.
Each tag below contains the logical time and microstep.

```text
camera.frame                         tracker.frame
     │                                    │
     ●────────────── 7 ms ────────────────●
 Publication                           Delivery
   (0 ms, 0)                           (7 ms, 0)
```

- `Publication(camera/frame)` observes the value at the producer output.
- `Delivery(tracker/frame)` observes the value at the destination input.

Both observations contain frame 42. They answer different questions.
Publication tells us when the camera produced the frame. Delivery tells us when the tracker received it.
One publication can lead to several deliveries with different tags.

When replay excludes the camera, the replacement source emits frame 42 at `(7 ms, 0)` through a direct connection.
Applying the original delay again moves delivery to `(14 ms, 0)`.
A tracker timer at 10 ms then sees the wrong input.

Each [`ObservationPoint`] pairs a role with a stable [`PortId`].
The authoring layer resolves nested paths and checks the selected implementation's port direction and payload.
The same observation point identifies the stream across compilations, even if its storage slot changes.

## From declarations to a recording

1. [`Streams`] associates each typed [`Stream`] with one application declaration.
   A publication identifies a producer output. A delivery identifies a destination input after its connection delay.
2. [`Capture::resolve`] checks stream ownership and duplicate selections.
   The compiler integration resolves each logical endpoint against the selected topology.
3. [`Resolved::bind`] maps compiler port identities to image slots.
   A sparse `TinySecondaryMap` associates each selected `PortIndex` with all streams that share its slot.
   A dense `TinyMap` holds one history per stream.
4. [`Recorder::capture_port`] clones each selected value before the scheduler overwrites it.
   Each history stores a typed vector of [`RecordedEvent`] values, including microsteps.
   Only the history container erases the payload type.
5. [`Recorder::seal`] checks that completion covers all recorded events and stop requests.
   The resulting [`Recording`] retains logical endpoint identities and discards image indices.
   Recompilation can assign different slots to the same endpoints.

Payload clones must preserve the observed value. Immutable shared data satisfies this requirement.
A clone that shares mutable state can change earlier observations.
Unselected payloads require no serialization or capture support.

## Replay boundary and progress

The builder excludes the original providers before initialization.
For each incoming connection, [`Recording::delivery`] checks the application identity, payload type and completion evidence.
A captured empty history establishes absence. A missing history fails validation.

Each [`Playback`] cursor shares its immutable history and advances independently.
The source reactor handles tag zero at startup and schedules one logical wakeup for the next delivery.
The replacement connection adds no delay because the delivery tag already includes the original delay.
Internal work continues between deliveries and after the cursor reaches the end.

Scalar deliveries require strictly increasing tags and must precede the shutdown boundary or scenario horizon.
Logical playback and strict verification use [`validate_schedule`] to reject physical actions, external effects and deadlines before initialization.
Plain `replay_from` also supports native pacing with physical inputs or effects.
Only recorded deliveries have deterministic values and logical tags. Physical inputs or outputs prevent a full-system determinism guarantee.
Indexed MCAP replay verifies the complete file before execution. Each deployment receives independent cursors.
Logical playback waits for storage between scheduler turns. Native playback fails on missing data or lookahead.
Use an isolated input profile for strict indexed verification.
The monitor checks recorded prerequisites before their dependent deliveries.
It checks application stop requests separately from the effective native cutoff.
Applications must expose other nondeterministic inputs at the replay boundary.
Replay starts from ordinary initialization and restores no private reactor state.

## Verification

[`Comparison::stream`] compares tags, presence, occurrence order and values within each selected stream.
Independent streams can execute in different physical orders at the same tag.
[`Comparison::termination`] compares accepted stop requests and the effective shutdown boundary separately.
A verification limit prevents a missing application stop from extending execution indefinitely.
Reaching that limit fails verification.

[`Comparison::verify`] reports the earliest selected divergence.
It rejects incomplete or aborted executions even when the selected values match.

## Persistent capture

Enable the facade's `persistence` feature. Derive `Facet` and `PortPayload` for each concrete payload.
Add `#[payload(persistent)]`. The default key combines the Cargo package name, relative module path, type name and version.
A build script and its target can share the same module within one package.
For existing recordings, specify the original key explicitly if the previous crate name differs from the package name.
Use `#[payload(key = "app/event/v1")]` to retain identity across renames.
Use separate concrete wrappers or manual keys for generic specializations.

Declare an explicit contract and version on each observed root interface before selecting its observations.
Nested publications use the root contract. Declarations retain functions without calculating schemas.
Use `Recording::persistent().capture(&stream).finish()` to select persistent streams.
Compilation rejects missing or ambiguous bindings. In-memory capture still accepts local payloads.

## Streaming storage

Call `.write_to(Mcap::create(path)?)` instead of `.finish()` on a persistent selection.
Use `.configuration(&value)` to snapshot the initial settings. Without settings, read the file with configuration type `()`.
Use `.with_source_revision(revision)` for optional application provenance.
Named profiles stream the union of their observations. Shared inputs appear once.
An isolated profile compares projected publications through indexed cursors.
Use in-memory capture for the independent candidate history during online verification.

The queue defaults to 64 MiB including the current write. Set `.buffer_bytes(bytes)` before `.write_to(...)`.
Each event must fit the queue with its entry metadata. The codec limits a payload to 64 MiB.
The encoder and writer each use up to one additional event buffer.
The MCAP writer uses an 8 KiB file buffer and retains per-channel state.
The recorder supports at most 4096 stop requests per execution.

Use `.on_overload(policy)` to select the response to storage pressure.

| Policy | Full queue | Permanent failure |
| --- | --- | --- |
| `Overload::FailStop` (default) | Stop execution | Stop execution |
| `Overload::Backpressure` | Wait for capacity | Stop execution |
| `Overload::Continue` | Disable recording | Disable recording |

Backpressure can change physical timing. Preflight errors prevent startup under every policy.
Check `run.recording_report()` for the first failure, per-stream counts and peak queue usage.
Streaming releases payloads after writing. Use typed file readback instead of `run.into_recording()`.
Only successful finalization replaces the destination.

## Author input scenarios

Enable `persistence`. Select declared deliveries with `Recording::persistent().capture(&input)`.
Call `.scenario(&app)?` to validate the selection without a deployment.
Call `scenario.deliver(&input, tag, value)?` for each delivery.
Tags must increase strictly within one input. Independent inputs can share a tag.
A failed delivery invalidates the scenario.

Call `scenario.finish(horizon)?` with a tag after every delivery.
The exclusive horizon covers silent intervals on all selected inputs.
Replay rejects missing inputs. Select a silent input even when it receives no values.

`Recording::scenario_horizon` returns the authored limit. Only executions can supply `Recording::requested_boundary`.
`Deployment::guard_termination` uses the scenario horizon or the execution's requested boundary.
The application must stop by that limit. The guard itself supplies no shutdown evidence.
A guard requires capture. It can limit a full application or a deployment with in-memory input substitution.
You can select the guard before or after the input source. Indexed streaming inputs do not support guards.
Isolated replay selects its own boundary and horizon. It rejects separate root, guard and input selections.
Use hosted compilation for all recording and playback operations.
Physical inputs and effects preclude full-system determinism. Replay preserves each substituted delivery at its recorded tag.

## Persistent evidence

Enable `persistence` to associate a sealed persistent selection with typed configuration through `RecordingBundle::new`.
Call `export()` before creating a destination.
Write the manifest and its channels in stable observation order.
Use `Export::write_evidence` to store events for both scenarios and executions.
Save the returned `FinalEvidence` only after all writes succeed.
Store the optional parent identity separately for executions. Scenarios have no parent.

The adapter protects both canonical metadata records against corruption.
The logical epoch uses nanoseconds.
Each channel digest covers its length-prefixed canonical identity and length-prefixed v1 envelopes in occurrence order.
The prefix is a little-endian 64-bit byte count.
A silent channel still has a digest and a completion horizon.

Create `evidence::Import` with the new application's declarations and the decoded manifest.
Pass events in file order.
Call `Import::finish_evidence` with the decoded `FinalEvidence` and optional parent identity to release the typed bundle.
Pass `None` for scenarios and executions without a parent.
Check optional references through `Recording::contains` with handles from that declaration.

## Compare encoded evidence

Use `evidence::Scan::new(manifest, &[])` for each recording.
Pass every event to `push`.
Call `Scan::finish_evidence` with the same arguments as `Import::finish_evidence`.
Call `expected.differing(&actual)` to check configuration and channel compatibility.
The result lists manifest positions with unequal counts or digests.

If the list contains positions, scan both files again with those positions.
Check that each file has identical bytes across passes.
Call `expected.compare(&actual)` on the final pair.
A match reports counts and execution termination or the scenario horizon. A mismatch reports the earliest logical difference.
Comparison treats payloads as opaque bytes. Use typed import to validate application values.

## Hosted MCAP files

Enable the facade's `mcap` feature. Call `boomerang::replay::Mcap::write(path, &bundle)` after sealing.
Use `RecordingBundle::with_source` to identify the original topology and optional revision.
Each MCAP channel describes one stable observation point.
Each message carries a version byte, logical nanoseconds, microstep, occurrence ordinal and canonical Postcard payload.
The reader checks metadata, stream digests and completion before it releases the history.
These checks detect corruption. They provide no proof of authorship.

Declare the application again before calling `Mcap::open(path)?.load::<Config>(&declaration)`.
The new declaration owns the imported history. Use its stream handles for playback and comparison.
Validate restored settings before binding reactors.
Use `Comparison::stream_with` for typed diagnostics specific to the earliest difference.

See [vision-tracker](../examples/vision-tracker/README.md#record-live-inputs) for camera capture and playback.
