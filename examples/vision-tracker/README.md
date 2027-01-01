# Vision tracker

This example shows how Boomerang keeps a camera application responsive when object detection falls behind.
The tracker reports whether a person is in view. Rerun displays each result with the frame that produced it.

Step into view to increase the maximum sampling rate from 2 Hz to 30 Hz.
Press `d` to add 150 ms of inference delay.
In Rerun, watch the tracker reduce its sampling rate and discard stale detections.

[Run with a live camera](#run-with-a-live-camera) · [Record inputs](#record-live-inputs) · [Replay footage](#replay-camera-footage-offline) · [Try the hardware-free demo](#interactive-synthetic-camera)

## Why use Boomerang?

At 30 frames per second, a camera delivers four or five new frames during a 150 ms inference request.
If the detector processes every frame in order, the queue grows.
The application can still report a person long after they leave.

Boomerang lets one reactor respond independently to new frames, timer ticks and detector replies.
The [Tracker reactor](src/components/tracker.rs) uses the same request state to decide when to sample and whether a reply is still useful.
A worker thread runs the YOLOX-Nano detector.
Meanwhile, the scheduler continues to process camera notifications, keyboard commands and timers.
The tracker keeps only the newest pending frame and allows one inference request at a time.

The [tracking policy](src/policy.rs) gives each result a **100 ms freshness budget** from frame capture.
A watchdog checks the age of the outstanding frame every 10 ms.
If the watchdog finds an overdue frame, the tracker enters Degraded while the detector is still busy.
The late reply frees the tracker to submit the next sample. The tracker discards the stale detections.

| Tracker mode | Maximum sampling rate | When the mode changes |
| --- | ---: | --- |
| Idle | 2 Hz | A fresh person detection starts Tracking. |
| Tracking | 30 Hz | Fresh results that show no person for one second restore Idle. |
| Degraded | 5 Hz | Recovery takes three consecutive fresh results. The tracker selects Tracking if the third shows a person. Otherwise it returns to Idle. |

These rates control inference requests. Camera capture continues in every mode.
A missing frame or an expired result cannot confirm that a person left.
The same tracker runs against real devices and simulated inputs, so tests can reproduce these timing decisions without hardware.

## Boomerang features in this example

| Feature | How the tracker uses it |
| --- | --- |
| [Composite reactors and typed ports](src/components/vision.rs) | `VisionTracker` connects controls, tracking and visualization. Live and simulated devices use the same ports. |
| [Modes and timers](src/components/tracker.rs) | Each mode activates its own sampling timer. Capture, replies and the watchdog remain active across transitions. |
| [Physical actions](src/components/camera.rs) | The camera worker signals frame availability through a typed sender from `#[sender(ready)]`. The keyboard and detector use physical actions too. |
| [Direct effects](src/components/inference.rs) | The detector reports `DirectOutcome::Committed` when its queue accepts a request. A separate physical action delivers the result or a model error. |

## Run with a live camera

Live tracking, recording and footage replay open Rerun by default. Use `--headless` to skip the viewer.
For visualization, install the viewer that matches Rerun SDK 0.47.0.
Check that `rerun --version` works in the same terminal.

```sh
cargo install rerun-cli --version 0.47.0 --locked
cargo run --profile examples -p vision-tracker --features live
```

The [`examples` profile](../../Cargo.toml) inherits the release settings and uses ThinLTO to speed up rebuilds.
Cargo builds its dependencies separately the first time. The standard `--release` profile keeps full LTO.

The [`live` feature](Cargo.toml) adds camera capture, Burn inference and Rerun output to the same executable.
The tracker uses `re_sdk` and `re_sdk_types` to send data to the external viewer.
Cargo resolves the pinned YOLOX Git dependency for the workspace even when the feature is off.
Default builds skip compilation of the live dependencies.

The first live run downloads the YOLOX-Nano COCO weights to `~/.cache/yolox-burn/yolox_nano.pth`.
The worker uses WGPU by default. The application warms up the model before it measures inference latency.

Allow camera access for the terminal when macOS requests permission.
Check **System Settings → Privacy & Security → Camera** if access fails.
The application requests 640×480 at the highest supported frame rate on camera index 0.
If that fails, it requests the highest available frame rate.

Frames pass to a local viewer through a pipe. The application saves frames to disk only with `--record`.
The tracker closes its camera and viewer processes on shutdown.

```sh
cargo run --profile examples -p vision-tracker --features live -- --cpu
cargo run --profile examples -p vision-tracker --features live -- --delay-ms 150
```

The CPU option selects Burn Flex. The delay option starts with the specified latency active.
A slow backend can keep the tracker in Degraded without additional delay.

### Record live inputs

```sh
cargo run --profile examples -p vision-tracker --features live -- --record incident.mcap --record-limit 2GiB --compression zstd
```

One capture supports both replay profiles. The file contains RGB deliveries, commands, detector replies and logical reference outputs.
The optional file limit includes all indexes and the footer. Zstandard level 3 compresses chunks losslessly.
The writer requests graceful shutdown before it reaches the limit or the 512 MiB free-space floor.
The reserve includes queued data and a drain allowance. A failed drain leaves the previous file intact.
A validated storage stop replaces the need for Quit. The recorder never inserts a keyboard command.

Press `d` to toggle the detector delay. Press `q` to quit. Wait for the recording report before opening the file.
You can combine `--record` with `--headless`, `--cpu` and `--delay-ms`.
At 640×480 and 30 delivered frames per second, RGB pixels alone require about 1.54 GiB per minute.
Queue overflow or a storage failure stops the run with an error. The recorder replaces an existing destination only after successful finalization.

```sh
cargo boomerang replay inspect incident.mcap --verbose
cargo boomerang replay inspect incident.mcap --stream vision/frame --json
cargo boomerang replay inspect incident.mcap --stream vision/command
```

Inspection displays metadata. To read the pixels and commands, use `Mcap::open(path)?.load::<vision_tracker::LiveConfig>(app.topology())?` with `vision_tracker::declare()?`.
The file preserves the exact frames and commands delivered to the vision subsystem, including their logical tags.
The camera can replace a pending frame before delivery. A gap in source frame IDs alone does not indicate recording loss.

### Replay camera footage offline

Use a complete shared-clock recording. Older shared-clock files with only frames and commands support footage playback.
Record a new session for tracker verification.

```sh
cargo run --profile examples -p vision-tracker --features live -- --replay incident.mcap
cargo run --profile examples -p vision-tracker --features live -- --replay incident.mcap --cpu
cargo run --profile examples -p vision-tracker --features live -- --replay incident.mcap --headless
cargo run --profile examples -p vision-tracker --features live -- --replay incident.mcap --freshness-budget-ms 200
```

The tracker validates the file before it loads Burn. It restores the recorded settings, including the initial delay.
Burn uses WGPU by default. Select `--cpu` for Flex.
Playback runs without a camera or keyboard. Add `--headless` to skip Rerun.
The tracker reports both the recorded and selected backends and freshness budgets.

Playback preserves the original silence before the first input.
It delivers commands and RGB frames in order at each input, with their original logical tags and microsteps.
The detector receives the requests that this execution generates. Physical replies can change subsequent requests, mode transitions and stale decisions.
Only the recorded inputs replay deterministically. Any physical input or output prevents a full-system determinism guarantee.
Footage playback requires native speed. Use `--record` only with a live camera.
The tracker stops with an error if storage cannot supply a required delivery in time.

The report counts requests, completed replies, stale replies and mode transitions through the exact Quit tag, before display filtering.
The scheduler can drain additional work before shutdown. The runner checks every frame delivery, including frames after Quit.
An outstanding request at Quit has no completed reply. The tracker checks delivery of all recorded inputs separately.
Capture-to-reply age includes the wait for submission, inference and physical admission up to the reply tag.
A reply is stale only when its age exceeds the freshness budget.
The rate divides completed replies by elapsed seconds from execution start through Quit.
With zero replies, the rate is zero and both age statistics show `n/a`. A zero-length session reports a zero rate.

### Reproduce a tracker incident

```sh
cargo run -p vision-tracker -- --replay incident.mcap --profile tracker
```

This profile needs no live feature, camera, keyboard, model or viewer.
The runtime supplies the recorded replies and verifies the requests and settings that led to them.
It compares status, watchdog decisions, reply decisions and effective modes at their original logical tags.
A policy decision can precede a mode change by a microstep. Shutdown can prevent that change.
The tracker uses the logical tag offset and original capture offset for both age decisions.
Verification covers only the isolated vision subsystem. The physical camera and detector remain outside this guarantee.

### Live smoke test

1. Start outside the camera view. Check for Idle on the `elapsed` timeline.
2. Step into view. Check the person label, confidence and box on the `frame` timeline.
3. Press `d`. Check that the mode changes to Degraded before the delayed result arrives.
4. Check that an expired result clears the boxes. The result log distinguishes `expired` from a fresh `empty` detection.
5. Press `d` again. Check for Tracking after three consecutive fresh replies.
6. Leave the scene. Confirm that fresh negative observations restore Idle after one second.
7. Close the viewer during inference. The tracker continues with visualization disabled.
8. Press `q` or Ctrl-C in the terminal. Verify that the camera indicator turns off.

The state timeline shows `Idle`, `Tracking` and `Degraded` alongside person visibility.
Other plots show capture-to-result latency, skipped frame count and age of the last fresh observation.
A target indication expires 100 ms after capture.
Visualization drops updates if the viewer falls behind. Each displayed image retains its own result on the frame timeline.

## Interactive synthetic camera

For interactive control, run the synthetic camera.

```sh
cargo run -p vision-tracker -- --synthetic
```

Press `p` to toggle the simulated person. Press `d` to toggle the delay. Press `q` to quit.

## Reactor composition

Start with [application.rs](src/application.rs). It uses `ApplicationBuilder::new` to connect five roles once.
[interfaces.rs](src/interfaces.rs) defines the ports for each role. [messages.rs](src/messages.rs) defines the values they exchange.
The [VisionTracker composite](src/components/vision.rs) connects [Controls](src/components/controls.rs), [Tracker](src/components/tracker.rs) and [Visualization](src/components/display.rs).
Each child keeps its internal interface with its implementation.

[The tracker](src/lib.rs) selects the inputs and display for one deployment.
All four configurations use the same tracker.

| Role | Live camera | Footage replay | Tracker replay | Synthetic demo |
| --- | --- | --- | --- | --- |
| Commands | Keyboard | Recorded commands | Recorded commands | Keyboard |
| Frames | Camera | Recorded frames | Recorded frames | SyntheticCamera |
| Inference | Burn | Burn | Recorded replies | Rectangle detection |
| Display | Viewer or Headless | Viewer or Headless | None | Terminal |

One recording contains the streams required by both [replay profiles](src/application.rs).
The utility runner validates the recording before device startup.
The scheduler delivers each selected input at its recorded tag.
Footage replay sends new requests to Burn. Tracker replay checks each request before it delivers the corresponding recorded reply.

Use [Cargo replay tools](../../cargo-boomerang/README.md#replay-tools) to compare two recordings.

```sh
cargo boomerang replay compare reference.mcap candidate.mcap
```

Comparison checks the recorded streams and termination in two compatible files.
This includes detector replies and tracker decisions when both files contain incident evidence.

The [camera reactor](src/components/camera.rs) opens the device during initialization.
Its capture thread replaces the latest frame. Only the first pending frame needs a notification.
Each device reactor owns its [worker](src/worker.rs). The worker handles blocking operations outside the scheduler.
Dropping the run releases blocked calls before each worker joins.

The `live` feature enables the [device adapters](src/live/mod.rs).
The [capture adapter](src/live/capture.rs) runs the same executable with `--camera-source`.
This lets the camera reactor stop capture even if the driver blocks a read.
The [detector](src/live/detector.rs) maps the model's 80 contiguous COCO indices to [object classes](src/messages.rs).
The tracking policy checks `ObjectClass::Person`. The [viewer](src/live/viewer.rs) reads the label from the same class.

The tracker reserves its inference slot when it emits a request.
If the inference queue rejects the request, the run stops.
The viewer uses a separate bounded queue. A full viewer queue drops the update so inference can continue.
A Rust panic aborts the process under both the `examples` and `release` profiles.

## Tests and diagnostics

The camera samples the scheduler clock when the frame header arrives, before the RGB payload.
A replacement frame keeps its original capture offset.
The tracker uses logical tag offsets for freshness decisions in every deployment.
The native scheduler paces camera footage against the same monotonic origin.
Use `--help` for standard runner options. Scheduler telemetry excludes camera data and detections.
Graph export skips execution, camera access and model loading.

```sh
cargo test -p vision-tracker
cargo run -p vision-tracker -- --synthetic --reaction-graph
```

For a repeatable storage check, use a new output path. The ignored test uses a simulated detector.
It repeats one 640×480 image at 30 Hz. It reports file size, elapsed time and peak queue use.

```sh
TRACKER_CAPTURE=sample.mcap TRACKER_SECONDS=60 TRACKER_LIMIT=536870912 TRACKER_ZSTD=1 \
  cargo test -p vision-tracker qualify_incident_capture -- --ignored --nocapture
```

Omit `TRACKER_ZSTD` to measure raw storage. Set `TRACKER_SAMPLE` to a compatible recording to repeat its first frame.
The default image is uniform gray. Repeated images compress well. Use real camera footage to estimate field storage requirements.
