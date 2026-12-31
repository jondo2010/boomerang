//! Replay the deliveries entering the scripted processing subsystem.
use super::scripted;
use crate::application::{Application, Streams};
use anyhow::Result;
use boomerang::{Capture, Deployment, Recording};

pub fn capture(streams: &Streams) -> Capture {
    Recording::in_memory()
        .capture(&streams.command)
        .capture(&streams.frame)
        .capture(&streams.request)
        .capture(&streams.status)
}

pub fn select<'a>(app: &'a Application, reference: &'a Recording) -> Result<Deployment<'a>> {
    scripted::processing(app)?
        .include_only([app.vision.id(), app.inference.id(), app.display.id()])?
        .replay_from(reference)?
        .guard_termination(reference)
}
