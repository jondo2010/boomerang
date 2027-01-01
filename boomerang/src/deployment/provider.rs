//! Replace one cut destination with a finite logical source.
use crate::{builder::compiler::TopologyOutput, prelude::*};
use boomerang_replay::HostedPlayback;
use std::marker::PhantomData;

/// A finite source owns at most one pending logical wakeup.
#[derive(Reactor)]
#[interface(out: Output<T>)]
#[resources(wake: Logical<()>)]
#[reactor(config = Box<dyn HostedPlayback>)]
struct RecordedInput<T: PortPayload> {
    /// Complete, strictly ordered delivery history.
    events: Box<dyn HostedPlayback>,
    /// The declaration supplies the port type. The cursor owns the transfer operation.
    marker: PhantomData<fn() -> T>,
}

#[reactions]
impl<T: PortPayload> RecordedInput<T> {
    /// Start from the beginning for each deployment.
    #[init]
    fn new(events: Box<dyn HostedPlayback>) -> Self {
        Self {
            events,
            marker: PhantomData,
        }
    }

    /// Startup delivers tag zero directly. Exhaustion leaves other sources free to run.
    #[reaction(startup, wake)]
    fn deliver(&mut self, tag: Tag, mut out: Out<T>, wake: Schedule<()>) -> ReactionResult {
        if self.events.next_tag() == Some(tag) {
            out.set_boxed(
                self.events
                    .take_boxed(tag)
                    .ok_or("recorded delivery unavailable")?,
            )?;
        }
        if let Some(next) = self.events.next_tag() {
            wake.wake_at(next)?;
        }
        Ok(())
    }
}

/// Stable identity of the sole delivery reaction declared by RecordedInput.
pub(super) fn delivery_reaction(
    name: &str,
) -> anyhow::Result<crate::builder::compiler::ReactionId> {
    use crate::builder::compiler::{ReactionId, ReactorDeclaration};
    let source = ReactorDeclaration::instance_id(name)?;
    Ok(ReactionId::from_path(source.path().append_name("deliver")?))
}

/// Bind a validated logical cursor to a typed source reactor.
pub(crate) fn install<T: PortPayload>(
    app: &mut crate::TopologyBuilder,
    name: &str,
    events: Box<dyn HostedPlayback>,
) -> anyhow::Result<TopologyOutput<T>> {
    // The default macro name is identical for every specialization of RecordedInput<T>.
    if !app.is_registered::<RecordedInput<T>>() {
        app.register::<RecordedInput<T>>(std::any::type_name::<RecordedInput<T>>())?;
    }
    Ok(app.component::<RecordedInput<T>>(name, events)?.ports.out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RecordedEvent;
    use boomerang_replay::Playback;
    use std::{sync::Arc, time::Duration};

    #[derive(Default, Reactor)]
    #[interface(input: Input<u32>)]
    struct Sink(Vec<(Tag, u32)>);

    #[reactions]
    impl Sink {
        #[reaction]
        fn receive(&mut self, input: &u32, tag: Tag) {
            self.0.push((tag, *input));
        }
    }

    #[test]
    fn preserves_startup_and_sparse_microsteps() -> anyhow::Result<()> {
        let late = Tag::new(Duration::from_secs(9), 7);
        let expected = [(Tag::ZERO, 1), (Tag::new(Duration::ZERO, 3), 2), (late, 3)];
        let mut app = ApplicationBuilder::immediate("provider")?;
        let output = install::<u32>(
            &mut app,
            "source",
            Box::new(Playback::<u32>::new(Arc::new(
                expected
                    .map(|(tag, value)| RecordedEvent { tag, value })
                    .to_vec(),
            ))?),
        )?;
        let sink = app.component::<Sink>("sink", ())?;
        let silent = install::<u32>(
            &mut app,
            "silent",
            Box::new(Playback::<u32>::new(Arc::new(vec![]))?),
        )?;
        let other = app.component::<Sink>("other", ())?;
        app.connections([
            connect(&output, &sink.ports.input),
            connect(&silent, &other.ports.input),
        ])?;
        let run = app.finish()?.run_logical(None)?;
        assert_eq!(run.state::<Sink>("sink").unwrap().0, expected);
        assert!(run.state::<Sink>("other").unwrap().0.is_empty());
        Ok(())
    }
}
