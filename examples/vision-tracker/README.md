# Vision tracker

This example shows how Boomerang keeps a camera application responsive when object detection falls behind.
The tracker reports whether a person is in view. Rerun displays each result with the frame that produced it.

Step into view to increase the maximum sampling rate from 2 Hz to 30 Hz.
Press `d` to add 150 ms of inference delay.
In Rerun, watch the tracker reduce its sampling rate and discard stale detections.

[Try the scripted scenario](#try-it-without-hardware) or [run with a live camera](#run-with-a-live-camera).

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
| [Logical actions](src/components/commands.rs) | The script schedules scene changes and delays at precise logical times. The [tests](src/tests.rs) reproduce a late reply without a camera, GPU or viewer. |

## Try it without hardware

Run these commands from the workspace root. Start with the scripted scenario.

```sh
cargo run -p vision-tracker -- --scripted --fast-forward
```

The script introduces a person at 100 ms. At 750 ms, it adds 450 ms of latency to new requests.
Watch the `frame` and `busy` fields in the terminal.

| Logical time | What to look for |
| ---: | --- |
| 840 ms | The watchdog triggers Degraded. The detector is still busy with frame 23. |
| 1150 ms | The script removes the delay for new requests. The output still shows `busy=true frame=23`. |
| 1250 ms | Frame 38 has a fresh result. The tracker skipped frames 24 through 37. |
| 1650 ms | The third fresh result restores Tracking. |

The person leaves at 2300 ms. The tracker returns to Idle before the script stops at 3700 ms.
The script uses logical time, so `--fast-forward` skips the wait between events.

Check deterministic replay with the same scenario.

```sh
cargo run -p vision-tracker -- --scripted --fast-forward --check-replay
```

The first run records command and frame deliveries in memory.
A fresh deployment replaces the script and camera with those deliveries at their original logical times and microsteps.
The tracker and simulated detector recompute requests and status.
The check compares each stream in order and verifies that Quit triggers the same shutdown.
A mismatch returns a nonzero exit code. The check requires logical time and rejects timeouts and graph export.

For interactive control, run the synthetic camera.

```sh
cargo run -p vision-tracker -- --synthetic
```

Press `p` to toggle the simulated person. Press `d` to toggle the delay. Press `q` to quit.

## Run with a live camera

The tracker uses Rerun SDK 0.47.0. Install the matching viewer once.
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

Frames pass to a local viewer through a pipe. The application saves no recordings.
The tracker closes its camera and viewer processes on shutdown.

```sh
cargo run --profile examples -p vision-tracker --features live -- --cpu
cargo run --profile examples -p vision-tracker --features live -- --delay-ms 150
```

The CPU option selects Burn Flex. The delay option starts with the specified latency active.
A slow backend can keep the tracker in Degraded without additional delay.

### Live smoke test

1. Start outside the camera view. Check for Idle on the `elapsed` timeline.
2. Step into view. Check the person label, confidence and box on the `frame` timeline.
3. Press `d`. Check that the mode changes to Degraded before the delayed result arrives.
4. Check that an expired result clears the boxes. The result log distinguishes `expired` from a fresh `empty` detection.
5. Press `d` again. Check for Tracking after three consecutive fresh replies.
6. Leave the scene. Confirm that fresh negative observations restore Idle after one second.
7. Close the viewer during inference. The tracker continues with visualization disabled.
8. Press `q` or Ctrl-C in the terminal. Verify that the camera indicator turns off.

The mode plot uses 0 for Idle, 1 for Tracking and 2 for Degraded.
Other plots show capture-to-result latency, skipped frame count, target visibility and age of the last fresh observation.
A target indication expires 100 ms after capture.
Visualization drops updates if the viewer falls behind. Each displayed image retains its own result on the frame timeline.

## Reactor composition

Start with [application.rs](src/application.rs). It declares five roles and connects their ports once.
[interfaces.rs](src/interfaces.rs) defines the ports for each role. [messages.rs](src/messages.rs) defines the values they exchange.
The [VisionTracker composite](src/components/vision.rs) connects [Controls](src/components/controls.rs), [Tracker](src/components/tracker.rs) and [Visualization](src/components/display.rs).
Each child keeps its internal interface with its implementation.

[main.rs](src/main.rs) selects a deployment. Each deployment binds concrete implementations to the same application.

| Interface | [Live](src/deployments/live.rs) | [Synthetic](src/deployments/synthetic.rs) | [Scripted](src/deployments/scripted.rs) | [Replay](src/deployments/replay.rs) |
| --- | --- | --- | --- | --- |
| CommandPorts | Keyboard | Keyboard | Script | Recorded commands |
| CameraPorts | Camera | SyntheticCamera | SyntheticCamera | Recorded frames |
| VisionPorts | VisionTracker | VisionTracker | VisionTracker | VisionTracker |
| InferencePorts | Detector | SyntheticDetector | SimulatedInference | SimulatedInference |
| DisplayPorts | Viewer | Terminal | History | History |

For example, compare the scripted and replay deployments. Both use the same processing components.
Replay excludes the script and camera. Boomerang supplies recorded deliveries at the two input ports of the vision composite.
The [hosted execution code](src/execution.rs) compiles each deployment before it runs.
[Verification](src/verification.rs) compares the complete selected streams and termination. The [scenario tests](src/tests.rs) check the expected recovery times.

To replace the camera, implement `CameraPorts` in a new reactor. Bind that reactor to `app.camera` in the deployment.
The connections and tracker code stay the same.

Both cameras emit RGB frames. Only `SyntheticCamera` uses the scene settings.
Pressing `p` toggles a white rectangle in the [synthetic scene](src/synthetic.rs).
Both simulated detectors inspect the captured image and report the rectangle as a person.
The tracker decides whether a person is present solely from the detections in the reply.

`Detector` and `SyntheticDetector` share the `ThreadedDetector` reactor implementation.
Both exercise the bounded queue and physical replies. The scripted detector schedules replies in logical time.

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

The live and synthetic runs use monotonic elapsed time. The script uses logical tag offsets.
Use `--help` for standard runner options. Scheduler telemetry excludes camera data and detections.
Graph export skips execution, camera access and model loading.

```sh
cargo test -p vision-tracker
cargo run -p vision-tracker -- --scripted --reaction-graph
```
