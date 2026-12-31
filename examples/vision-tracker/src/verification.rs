//! Compare every accepted occurrence before applying any display filtering.
use crate::{
    application::Streams,
    messages::{Command, Frame, Status},
    policy::Phase,
};
use anyhow::{Context, Result};
use boomerang::{prelude::Tag, RecordedEvent, Recording, Stream};

/// Require the scripted termination stimulus before selecting replay providers.
pub fn quit_tag(streams: &Streams, reference: &Recording) -> Result<Tag> {
    reference
        .events(&streams.command)?
        .last()
        .filter(|event| event.value == Command::Quit)
        .map(|event| event.tag)
        .context("missing terminal Quit command")
}

pub fn compare(
    streams: &Streams,
    reference: &Recording,
    actual: &Recording,
    quit: Tag,
) -> Result<()> {
    let Streams {
        command,
        frame,
        request,
        status,
    } = streams;
    if let Err(error) = reference
        .compare(actual)
        .stream(command)?
        .stream(frame)?
        .stream(request)?
        .stream(status)?
        .termination()
        .verify()
    {
        let changes = [
            changed_pixel(reference, actual, frame, |f| Some(f)),
            changed_pixel(reference, actual, request, |f| Some(f)),
            changed_pixel(reference, actual, status, |s| {
                s.observation.as_ref().map(|o| &o.frame)
            }),
        ];
        if let Some((tag, detail)) = changes.into_iter().flatten().min_by_key(|(tag, _)| *tag) {
            anyhow::bail!("{error}. First image difference at {tag} on {detail}");
        }
        return Err(error);
    }

    if let Some(recovery) = recovery(actual.events(status)?) {
        let (degraded, busy) = recovery.degraded;
        let (fresh, frame) = recovery.fresh;
        println!(
            "{} ms  Degraded, busy with frame {busy}",
            degraded.offset().as_millis()
        );
        println!(
            "{} ms  Fresh result for frame {frame}",
            fresh.offset().as_millis()
        );
        println!("{} ms  Tracking", recovery.tracking.offset().as_millis());
    }
    println!("{} ms  Quit", quit.offset().as_millis());
    println!(
        "Replay verified. {} commands, {} frames, {} requests, {} status updates and termination match.",
        actual.events(command)?.len(),
        actual.events(frame)?.len(),
        actual.events(request)?.len(),
        actual.events(status)?.len(),
    );
    Ok(())
}

pub struct Recovery {
    pub degraded: (Tag, u64),
    pub fresh: (Tag, u64),
    pub tracking: Tag,
}

pub fn recovery(status: &[RecordedEvent<Status>]) -> Option<Recovery> {
    let mut updates = status.iter();
    let event = updates.find(|e| e.value.mode == Phase::Degraded && e.value.busy)?;
    let degraded = (event.tag, event.value.submitted);
    // Watchdog updates repeat the previous observation until the next reply arrives.
    let fresh = updates.find_map(|e| {
        let result = e.value.observation.as_ref()?;
        (!result.stale && result.frame.id > event.value.submitted)
            .then_some((e.tag, result.frame.id))
    })?;
    let tracking = updates.find(|e| e.value.mode == Phase::Tracking)?.tag;
    Some(Recovery {
        degraded,
        fresh,
        tracking,
    })
}

// Inspect RGB data only when comparison fails. Keep large buffers out of the error text.
fn changed_pixel<T: 'static>(
    reference: &Recording,
    actual: &Recording,
    stream: &Stream<T>,
    frame: impl Fn(&T) -> Option<&Frame>,
) -> Option<(Tag, String)> {
    reference
        .events(stream)
        .ok()?
        .iter()
        .zip(actual.events(stream).ok()?)
        .find_map(|(left, right)| {
            let (a, b) = (frame(&left.value)?, frame(&right.value)?);
            if left.tag != right.tag || a.id != b.id || a.image.width == 0 {
                return None;
            }
            let width = a.image.width as usize;
            let index = a
                .image
                .rgb
                .chunks(3)
                .zip(b.image.rgb.chunks(3))
                .position(|(x, y)| x != y)?;
            Some((
                left.tag,
                format!(
                    "frame {} at pixel ({}, {})",
                    a.id,
                    index % width,
                    index / width
                ),
            ))
        })
}
