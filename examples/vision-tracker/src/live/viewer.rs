use crate::{components::display::DisplaySink, messages::Update, policy::Phase, worker::Device};
use anyhow::Result;
use re_sdk::{
    blueprint::{
        components::PanelState, Blueprint, BlueprintPanel, Horizontal, SelectionPanel,
        Spatial2DView, StateTimelineView, TextLogView, TimePanel, TimeSeriesView, Vertical,
    },
    RecordingStreamBuilder,
};
use re_sdk_types::archetypes::{Boxes2D, Clear, Image, Scalars, StateChange, TextLog};
use std::{
    io::Write,
    process::{Command, Stdio},
    time::Duration,
};

fn blueprint() -> Blueprint {
    let camera = Vertical::new([
        Spatial2DView::new("Camera and detections")
            .with_origin("/camera")
            .with_contents(["+ /camera/**"])
            .into(),
        TextLogView::new("Detection results")
            .with_origin("/result")
            .with_contents(["+ /result"])
            .into(),
    ])
    .with_row_shares([4.0, 1.0]);

    let metrics = Vertical::new([
        StateTimelineView::new("Mode and visibility")
            .with_origin("/")
            .with_contents(["+ /mode", "+ /person_visible"])
            .into(),
        TimeSeriesView::new("Latency and observation age (ms)")
            .with_origin("/")
            .with_contents(["+ /latency_ms", "+ /observation_age_ms"])
            .into(),
        TimeSeriesView::new("Skipped frames")
            .with_origin("/skipped_frames")
            .with_contents(["+ /skipped_frames"])
            .into(),
    ]);

    let layout = Horizontal::new([camera.into(), metrics.into()]).with_column_shares([3.0, 2.0]);
    Blueprint::new(layout)
        .with_auto_layout(false)
        .with_auto_views(false)
        .with_blueprint_panel(BlueprintPanel::from_state(PanelState::Collapsed))
        .with_selection_panel(SelectionPanel::from_state(PanelState::Collapsed))
        .with_time_panel(
            TimePanel::new()
                .with_timeline("elapsed")
                .with_state(PanelState::Collapsed),
        )
}

pub fn open() -> Result<Device<DisplaySink>> {
    let rec = RecordingStreamBuilder::new("vision_tracker").buffered()?;
    let stream = rec.binary_stream();
    blueprint().send(&rec, Default::default())?;
    let mut child = Command::new("rerun")
        .args(["--bind", "127.0.0.1", "-"])
        .stdin(Stdio::piped())
        .spawn()?;
    let mut pipe = child.stdin.take().unwrap();
    let mut last = None;
    let mut last_mode = None;
    let mut last_visible = None;
    let sink = move |update: Update| -> Result<()> {
        let status = update.status;
        rec.reset_time();
        rec.set_duration_secs("elapsed", update.at.as_secs_f64());
        let scalar = |name: &str, value: f64| rec.log(name, &Scalars::new([value]));
        if last_mode != Some(status.mode) {
            let mode = match status.mode {
                Phase::Idle => "Idle",
                Phase::Tracking => "Tracking",
                Phase::Degraded => "Degraded",
            };
            rec.log("mode", &StateChange::single(mode))?;
            last_mode = Some(status.mode);
        }
        if last_visible != Some(status.visible) {
            let visibility = if status.visible {
                "Visible"
            } else {
                "Not visible"
            };
            rec.log("person_visible", &StateChange::single(visibility))?;
            last_visible = Some(status.visible);
        }
        scalar("skipped_frames", status.skipped as f64)?;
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
