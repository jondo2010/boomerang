use crate::{components::display::DisplaySink, messages::Update, policy::Phase, worker::Device};
use anyhow::Result;
use re_sdk::RecordingStreamBuilder;
use re_sdk_types::archetypes::{Boxes2D, Clear, Image, Scalars, TextLog};
use std::{
    io::Write,
    process::{Command, Stdio},
    time::Duration,
};

pub fn open() -> Result<Device<DisplaySink>> {
    let rec = RecordingStreamBuilder::new("vision_tracker").buffered()?;
    let stream = rec.binary_stream();
    let mut child = Command::new("rerun")
        .args(["--bind", "127.0.0.1", "-"])
        .stdin(Stdio::piped())
        .spawn()?;
    let mut pipe = child.stdin.take().unwrap();
    let mut last = None;
    let sink = move |update: Update| -> Result<()> {
        let status = update.status;
        rec.reset_time();
        rec.set_duration_secs("elapsed", update.at.as_secs_f64());
        let scalar = |name: &str, value: f64| rec.log(name, &Scalars::new([value]));
        scalar(
            "mode",
            match status.mode {
                Phase::Idle => 0.,
                Phase::Tracking => 1.,
                Phase::Degraded => 2.,
            },
        )?;
        scalar("skipped_frames", status.skipped as f64)?;
        scalar("person_visible", f64::from(status.visible))?;
        if let Some(age) = status.fresh_age {
            scalar("observation_age_ms", age.as_secs_f64() * 1000.)?;
        }
        if let Some(obs) = status.observation.filter(|obs| last != Some(obs.frame.id)) {
            last = Some(obs.frame.id);
            scalar("latency_ms", obs.latency.as_secs_f64() * 1000.)?;
            rec.set_time_sequence("frame", obs.frame.id as i64);
            let image = &obs.frame.image;
            rec.log(
                "camera",
                &Image::from_rgb24(image.rgb.clone(), [image.width, image.height]),
            )?;
            let detections = &obs.detections;
            let state = if obs.stale {
                "expired"
            } else if detections.is_empty() {
                "empty"
            } else {
                "detected"
            };
            rec.log("result", &TextLog::new(state))?;
            if detections.is_empty() {
                rec.log("camera/boxes", &Clear::flat())?;
            } else {
                rec.log(
                    "camera/boxes",
                    &Boxes2D::from_mins_and_sizes(
                        detections.iter().map(|d| d.min),
                        detections.iter().map(|d| d.size),
                    )
                    .with_labels(
                        detections
                            .iter()
                            .map(|d| format!("{} {:.0}%", d.class.label(), d.confidence * 100.)),
                    )
                    .with_show_labels(true),
                )?;
            }
        }
        stream.flush(Duration::from_secs(1))?;
        if let Some(bytes) = stream.read() {
            pipe.write_all(&bytes)?;
        }
        Ok(())
    };
    Ok(Device {
        operation: Box::new(sink),
        stop: Box::new(move || {
            // Release a writer blocked on the viewer pipe before joining it.
            let _ = child.kill();
            let _ = child.wait();
        }),
    })
}
