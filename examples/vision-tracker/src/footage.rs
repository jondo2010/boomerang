//! Validate a complete camera session before opening the physical detector.
use crate::{
    application::{Display, VisionTrackerApp},
    components::{
        controls::Controls,
        inference::DetectorLoop,
        tracker::{Totals, Tracker},
    },
    Command, Frame, LiveConfig, ScenarioConfig,
};
use anyhow::{ensure, Context, Result};
use boomerang::{
    prelude::Tag,
    replay::{Reader, StreamingRecording},
    runtime::{Run, Terminal},
    CompiledApplication,
};
use std::{any::Any, time::Duration};

/// Check the tracker arithmetic preconditions before deployment.
#[derive(Default)]
struct FrameOrder {
    last_id: u64,
    last_capture: Duration,
}

impl FrameOrder {
    fn check(&mut self, id: u64, captured: Duration) -> Result<()> {
        anyhow::ensure!(
            id > self.last_id,
            "expected frame ID above {}, got {id}",
            self.last_id
        );
        anyhow::ensure!(
            captured >= self.last_capture,
            "capture time regressed at frame {id}"
        );
        self.last_id = id;
        self.last_capture = captured;
        Ok(())
    }
}

#[test]
fn replay_frame_order() {
    for (samples, valid) in [
        ([(1, 2), (3, 2)], true),
        ([(0, 1), (2, 2)], false),
        ([(2, 1), (2, 2)], false),
        ([(2, 1), (1, 2)], false),
        ([(1, 2), (2, 1)], false),
    ] {
        let mut order = FrameOrder::default();
        let actual = samples
            .into_iter()
            .try_for_each(|(id, ms)| order.check(id, Duration::from_millis(ms)));
        assert_eq!(actual.is_ok(), valid, "{samples:?}");
    }
}

#[derive(Default)]
struct Inputs {
    order: FrameOrder,
    frames: u64,
    commands: u64,
    quit: Option<Tag>,
}

impl Inputs {
    fn check(&mut self, path: &str, tag: Tag, value: &dyn Any) -> Result<()> {
        match path {
            "vision/frame" => {
                let frame = value
                    .downcast_ref::<Frame>()
                    .context("expected camera frame")?;
                ensure!(
                    frame.captured <= tag.offset(),
                    "invalid capture offset for frame {} at {tag:?}",
                    frame.id
                );
                let image = &frame.image;
                ensure!(
                    (1..=8192).contains(&image.width)
                        && (1..=8192).contains(&image.height)
                        && image.rgb.len() == (image.width * image.height * 3) as usize,
                    "invalid RGB image in frame {}",
                    frame.id
                );
                self.order.check(frame.id, frame.captured)?;
                self.frames += 1;
            }
            "vision/command" => {
                ensure!(self.quit.is_none(), "command after Quit at {tag:?}");
                if *value
                    .downcast_ref::<Command>()
                    .context("expected control command")?
                    == Command::Quit
                {
                    self.quit = Some(tag);
                }
                self.commands += 1;
            }
            _ => anyhow::bail!("unexpected footage stream {path}"),
        }
        Ok(())
    }
}

pub(crate) struct Footage {
    recording: StreamingRecording<LiveConfig>,
    scenario: ScenarioConfig,
    inputs: Inputs,
}

impl Footage {
    pub(crate) fn open(
        app: &VisionTrackerApp,
        reader: Reader,
        budget_ms: Option<u64>,
    ) -> Result<Self> {
        let mut inputs = Inputs::default();
        let recording = reader.stream_with::<LiveConfig>(app.topology(), |path, tag, value| {
            inputs.check(path, tag, value)
        })?;
        let config = recording.configuration();
        ensure!(
            config.shared_origin_version == LiveConfig::SHARED_ORIGIN_VERSION,
            "Unsupported camera clock. Record the footage again."
        );
        ensure!(
            recording.is_graceful() && inputs.quit.is_some(),
            "Live footage requires Quit and graceful shutdown"
        );
        let mut streams: Vec<_> = recording.streams().collect();
        streams.sort_unstable();
        ensure!(
            streams
                == [
                    ("vision/command", inputs.commands),
                    ("vision/frame", inputs.frames)
                ],
            "expected only vision/command and vision/frame deliveries"
        );
        let mut scenario = config.scenario;
        scenario.validate()?;
        if let Some(ms) = budget_ms {
            let budget = Duration::from_millis(ms);
            ensure!(!budget.is_zero(), "freshness budget must be positive");
            ensure!(
                budget != scenario.freshness_budget,
                "freshness budget matches the source"
            );
            scenario.freshness_budget = budget;
        }
        Ok(Self {
            recording,
            scenario,
            inputs,
        })
    }

    pub(crate) fn compile(
        &self,
        app: &VisionTrackerApp,
        detector: DetectorLoop,
        display: Display,
    ) -> Result<CompiledApplication> {
        app.processing(self.scenario, self.inputs.quit, detector, display)?
            .include_only([app.vision.id(), app.inference.id(), app.display.id()])?
            .replay_from(&self.recording)?
            .compile()
    }

    pub(crate) fn results(&self, run: &Run) -> Result<Totals> {
        ensure!(
            run.terminal == Terminal::Graceful,
            "footage replay ended with {:?}",
            run.terminal
        );
        let tracker = run
            .state::<Tracker>("vision/tracker")
            .context("missing tracker state")?;
        let commands = run
            .state::<Controls>("vision/controls")
            .context("missing controls state")?
            .commands;
        ensure!(
            tracker.frames == self.inputs.frames && commands == self.inputs.commands,
            "incomplete playback: commands {commands}/{}, frames {}/{}",
            self.inputs.commands,
            tracker.frames,
            self.inputs.frames
        );
        Ok(tracker.totals)
    }

    pub(crate) fn describe(&self, cpu: bool) {
        let original = self.recording.configuration();
        println!("Deterministic deliveries: vision/command and vision/frame at recorded tags. Physical inference and optional display preclude full-system determinism.");
        println!("Detector backend: recorded={:?} selected={:?}. Freshness budget: recorded={:?} selected={:?}.",
        original.backend, crate::DetectorBackend::select(cpu), original.scenario.freshness_budget, self.scenario.freshness_budget);
    }

    pub(crate) fn report(&self, totals: Totals) {
        let seconds = self.inputs.quit.unwrap().offset().as_secs_f64();
        let rate = if seconds == 0.0 {
            0.0
        } else {
            totals.replies as f64 / seconds
        };
        println!("Delivered commands={} frames={}. Through Quit: requests={} completed={} stale={} outstanding at Quit={} mode transitions={}",
            self.inputs.commands, self.inputs.frames, totals.requests, totals.replies, totals.stale, totals.requests - totals.replies, totals.transitions);
        println!("Completed replies per elapsed second through Quit: {rate:.2}");
        if totals.replies == 0 {
            println!("Capture-to-reply age: mean=n/a max=n/a");
        } else {
            println!(
                "Capture-to-reply age: mean={:.3} ms max={:.3} ms",
                totals.age_ns as f64 / totals.replies as f64 / 1e6,
                totals.max_age.as_secs_f64() * 1e3
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_future_capture_incomplete_rgb_and_commands_after_quit() -> Result<()> {
        let mut inputs = Inputs::default();
        let tag = Tag::new(Duration::from_millis(30), 0);
        let mut frame = Frame {
            id: 7,
            captured: Duration::from_millis(10),
            image: crate::scene(false).into(),
        };
        assert!(inputs
            .check("vision/frame", Tag::new(Duration::ZERO, 0), &frame)
            .is_err());
        std::sync::Arc::get_mut(&mut frame.image).unwrap().rgb.pop();
        assert!(inputs.check("vision/frame", tag, &frame).is_err());
        inputs.check("vision/command", tag, &Command::Quit)?;
        assert!(inputs
            .check("vision/command", tag, &Command::Delay)
            .is_err());
        Ok(())
    }
}
