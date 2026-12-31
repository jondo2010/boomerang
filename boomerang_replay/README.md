# Boomerang in-memory replay

This crate records accepted logical events and compares two executions of the same application.
Application authors use the re-exports in `boomerang` with the `replay` feature.
Run the vision-tracker example from the workspace root.

```sh
cargo run -p vision-tracker -- --scripted --fast-forward --check-replay
```

The first execution records camera frames, commands and reference observations.
The second execution supplies the recorded deliveries to a fresh tracker deployment.
The scheduler recomputes timers, logical actions and inference results.
The example compares observations before display filtering.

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

Scalar deliveries require strictly increasing tags and must precede the shutdown boundary.
[`validate_schedule`] rejects physical actions, external effects and deadlines before initialization.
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
