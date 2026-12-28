//! Compose updates and send them to the interactive viewer or scripted history.
use crate::{
    controls::Settings,
    messages::Status,
    worker::{OpenDevice, Worker},
};
use boomerang::prelude::*;
use std::{
    sync::mpsc::{self, Receiver, SyncSender},
    time::Duration,
};

pub type DisplaySink = Box<dyn FnMut(Update) -> anyhow::Result<()> + Send>;

#[derive(Default, Interface)]
pub struct DisplayPorts {
    pub update: Output<Update>,
    pub settings: Input<Settings>,
    pub status: Input<Status>,
}

#[derive(Clone)]
pub struct Update {
    pub at: Duration,
    pub status: Status,
    settings: Settings,
}

impl Update {
    fn changed_since(&self, previous: Option<&Self>) -> bool {
        previous.is_none_or(|last| {
            last.status.mode != self.status.mode
                || last.status.visible != self.status.visible
                || last.settings != self.settings
        })
    }

    pub fn print(&self) {
        let status = &self.status;
        eprintln!(
            "{:>6} ms | {:?} | person={} visible={} busy={} frame={} skipped={} delay={}ms\r",
            self.at.as_millis(),
            status.mode,
            self.settings.person,
            status.visible,
            status.busy,
            status.submitted,
            status.skipped,
            self.settings.delay.as_millis()
        );
    }
}

impl PortPayload for Update {
    const KEY: SchemaKey = SchemaKey::new("vision-tracker/update/v1");
}

#[derive(Default, Reactor)]
#[reactor(interface = DisplayPorts)]
pub struct Visualization {
    settings: Settings,
}

#[reactions]
impl Visualization {
    #[init]
    fn new(_: ()) -> Self {
        Self::default()
    }

    #[reaction]
    fn configure(&mut self, #[trigger(settings)] settings: &Settings) {
        self.settings = *settings;
    }

    #[reaction]
    fn show(
        &self,
        #[trigger(status)] status: &Status,
        tag: Tag,
        mut update: Out<Update>,
    ) -> ReactionResult {
        update.set(Update {
            at: tag.offset(),
            status: status.clone(),
            settings: self.settings,
        })
    }
}

#[derive(Default, Interface)]
pub struct SinkPorts {
    pub update: Input<Update>,
}

/// Replace the last accepted update only after a successful nonblocking send.
struct UpdateQueue {
    queue: SyncSender<Update>,
    _worker: Worker,
    previous: Option<Update>,
}

impl UpdateQueue {
    fn new(
        capacity: usize,
        stop: impl FnOnce() + Send + 'static,
        consume: impl FnOnce(Receiver<Update>) + Send + 'static,
    ) -> Self {
        let (queue, updates) = mpsc::sync_channel(capacity);
        Self {
            queue,
            _worker: Worker::start(stop, move || consume(updates)),
            previous: None,
        }
    }

    fn publish(&mut self, update: &Update, refresh: bool) -> DirectOutcome {
        if (refresh || update.changed_since(self.previous.as_ref()))
            && self.queue.try_send(update.clone()).is_ok()
        {
            self.previous = Some(update.clone());
            DirectOutcome::Committed
        } else {
            DirectOutcome::Unchanged
        }
    }
}

#[derive(Reactor)]
#[reactor(interface = SinkPorts, config = OpenDevice<DisplaySink>)]
pub struct Viewer(UpdateQueue);

#[reactions]
impl Viewer {
    #[init(fallible)]
    fn new(open: OpenDevice<DisplaySink>) -> Result<Self, Error> {
        let device = open().map_err(|error| {
            eprintln!("Cannot open viewer: {error:#}");
            "viewer initialization failed"
        })?;
        Ok(Self(UpdateQueue::new(1, device.stop, move |updates| {
            display(updates, device.operation)
        })))
    }

    #[effect]
    #[reaction]
    fn publish(&mut self, update: &Update) -> DirectOutcome {
        let refresh = self.0.previous.as_ref().is_none_or(|last| {
            update.at.saturating_sub(last.at) >= Duration::from_millis(50)
                || last.status.observation.as_ref().map(|o| o.frame.id)
                    != update.status.observation.as_ref().map(|o| o.frame.id)
        });
        self.0.publish(update, refresh)
    }
}

#[derive(Reactor)]
#[reactor(interface = SinkPorts)]
pub struct Terminal(UpdateQueue);

#[reactions]
impl Terminal {
    #[init]
    fn new(_: ()) -> Self {
        Self(UpdateQueue::new(
            32,
            || {},
            |updates| {
                for update in updates {
                    update.print();
                }
            },
        ))
    }

    #[effect]
    #[reaction]
    fn publish(&mut self, update: &Update) -> DirectOutcome {
        self.0.publish(update, false)
    }
}

#[derive(Reactor)]
#[reactor(interface = SinkPorts)]
pub struct History(pub Vec<Update>);

#[reactions]
impl History {
    #[init]
    fn new(_: ()) -> Self {
        Self(Vec::new())
    }

    #[reaction]
    fn record(&mut self, update: &Update) {
        if update.changed_since(self.0.last()) {
            self.0.push(update.clone());
        }
    }
}

fn display(updates: Receiver<Update>, sink: DisplaySink) {
    let mut display = Some(sink);
    let mut previous = None;
    for update in updates {
        let current = (update.status.mode, update.settings.delay);
        if previous != Some(current) {
            eprintln!(
                "{:?} | delay={}ms frame={} skipped={}\r",
                update.status.mode,
                update.settings.delay.as_millis(),
                update.status.submitted,
                update.status.skipped
            );
            previous = Some(current);
        }
        if let Some(sink) = &mut display {
            if let Err(err) = sink(update) {
                eprintln!("Viewer disconnected ({err})\r");
                display = None;
            }
        }
    }
}
