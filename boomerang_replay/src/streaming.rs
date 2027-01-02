//! Bounded recording into hosted storage.
use super::*;
use evidence::{Channel, Completion, Event, Manifest, Progress, Representation};
use std::{
    collections::LinkedList,
    sync::{
        atomic::{AtomicBool, Ordering},
        Condvar, Mutex,
    },
    thread::JoinHandle,
};

/// Storage adapter prepared without opening the output.
pub struct Destination {
    /// Operator-visible location.
    name: String,
    /// The recorder alone can open a destination and obtain its publication capability.
    open: Box<Open>,
}
/// Open private storage before reactor initialization.
type Open = dyn FnOnce(&Manifest) -> Result<Box<dyn Writer>> + Send + Sync;
impl Destination {
    /// Defer creation of the private writer until execution starts.
    pub fn new(
        name: String,
        open: impl FnOnce(&Manifest) -> Result<Box<dyn Writer>> + Send + Sync + 'static,
    ) -> Self {
        Self {
            name,
            open: Box::new(open),
        }
    }
}
/// Reason for an early, orderly recording stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoragePressure {
    /// The final file approaches its configured byte cap.
    FileLimit,
    /// The destination volume approaches its free space floor.
    FreeSpace,
}

/// Profile names and sorted canonical observation paths. Channel contracts define schema revisions.
pub type Profiles = Vec<(String, Vec<String>)>;

/// Require an unambiguous union that covers the manifest.
pub fn check_profiles(profiles: &Profiles, manifest: &Manifest) -> Result<()> {
    use std::collections::BTreeSet;
    let mut names = BTreeSet::new();
    let mut all = BTreeSet::new();
    for (name, paths) in profiles {
        anyhow::ensure!(
            !name.is_empty()
                && names.insert(name)
                && !paths.is_empty()
                && paths.windows(2).all(|pair| pair[0] < pair[1]),
            "invalid replay profile {name}"
        );
        all.extend(paths.iter());
    }
    anyhow::ensure!(
        !profiles.is_empty()
            && all.len() == manifest.streams.len()
            && manifest.streams.iter().all(|s| all.remove(&s.path)),
        "profile membership does not match recorded streams"
    );
    Ok(())
}

/// A private recording. Drop discards uncommitted output.
pub trait Writer: Send {
    /// Write one validated occurrence.
    fn write(&mut self, event: Event<'_>) -> Result<()>;
    /// Index capacity reserved through publication, including summary construction.
    fn peak_index_bytes(&self) -> usize {
        0
    }
    /// Return the configured hard file limit, if any.
    fn file_limit(&self) -> Option<u64> {
        None
    }
    /// Request an orderly stop while allowing admitted work to drain.
    fn pressure(&mut self, _queue_bytes: usize) -> Result<Option<StoragePressure>> {
        Ok(None)
    }
    /// Bind profile membership to the resolved implementation graph.
    fn profiles(&mut self, _: Profiles, _: evidence::DependencyEvidence) -> Result<()> {
        anyhow::bail!("storage adapter does not support replay profiles")
    }
    /// Include the storage stop acknowledged by the scheduler.
    fn storage_stop(&mut self, _reason: StoragePressure) -> Result<()> {
        anyhow::bail!("writer cannot persist a storage stop")
    }
    /// Commit complete evidence and return the file size.
    fn publish(self: Box<Self>, completion: &Completion) -> Result<u64>;
}

/// Behavior when storage cannot keep up with accepted deliveries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Overload {
    /// Stop the application on the first recording failure.
    #[default]
    FailStop,
    /// Wait for capacity. Permanent errors stop the application.
    Backpressure,
    /// Report failure and disable recording without stopping the application.
    Continue,
}

/// Outcome of a streaming execution, without retained payloads.
#[derive(Debug, Default)]
pub struct RecordingReport {
    /// Requested storage location.
    pub destination: String,
    /// Successful writes before publication or failure.
    pub written: BTreeMap<ObservationPoint, u64>,
    /// Selected file byte cap.
    pub file_limit: Option<u64>,
    /// External shutdown requested by storage and accepted by the owner.
    pub storage_stop: Option<StoragePressure>,
    /// Bytes published, zero on failure.
    pub bytes: u64,
    /// Execution outcome including its shutdown reason.
    pub terminal: Option<Terminal>,
    /// Common terminal tag if available.
    pub boundary: Option<Tag>,
    /// First failure. No destination replacement occurred.
    pub failure: Option<String>,
    /// Largest outstanding charge including the in-flight event.
    pub peak_queued_bytes: usize,
    /// Storage index capacity reserved through publication, independent of the queue.
    pub peak_index_bytes: usize,
}
impl std::fmt::Display for RecordingReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(error) = &self.failure {
            return write!(f, "Recording failed for {}. {error}", self.destination);
        }
        writeln!(
            f,
            "Recording complete at {} ({} bytes)",
            self.destination, self.bytes
        )?;
        if let Some(cap) = self.file_limit {
            writeln!(f, "  File limit {cap} bytes")?;
        }
        if let Some(reason) = self.storage_stop {
            writeln!(f, "  Storage stop {reason:?}")?;
        }
        for (point, count) in &self.written {
            writeln!(f, "  {point}  {count}")?;
        }
        if let (Some(terminal), Some(tag)) = (self.terminal, self.boundary) {
            write!(f, "  {terminal:?} at {tag}")?;
        }
        Ok(())
    }
}

/// Options retained only until the deployment resolves the selected streams.
#[derive(Default)]
pub(crate) struct Options {
    /// Named selections that share this capture.
    profiles: Profiles,
    /// Deferred adapter.
    destination: Option<Destination>,
    /// Initial application settings.
    config: Option<Result<(Representation, Vec<u8>)>>,
    /// Application build identity.
    revision: Option<Result<String>>,
    /// Maximum retained queue bytes.
    limit: Option<usize>,
    /// Response to storage failure.
    policy: Overload,
}
impl PersistentCapture {
    /// Persist declared profiles and the implementation graph with the execution.
    pub fn profiles(mut self, profiles: Profiles) -> Self {
        self.options().profiles = profiles;
        self
    }
    /// Configure the streaming destination before selection completes.
    fn options(&mut self) -> &mut Options {
        self.0.options.get_or_insert_with(Default::default)
    }
    /// Snapshot initial application settings for streaming storage.
    pub fn configuration<C: facet::Facet<'static>>(mut self, value: &C) -> Self {
        self.options().config = Some(configuration(value));
        self
    }
    /// Record the application revision if available.
    pub fn with_source_revision(mut self, revision: Option<&str>) -> Self {
        self.options().revision = revision.map(|value| {
            ensure!(
                value.len() <= 64 << 20,
                "revision exceeds recording metadata limit"
            );
            Ok(value.to_owned())
        });
        self
    }
    /// Bound outstanding bytes, including the in-flight write. Defaults to 64 MiB.
    pub fn buffer_bytes(mut self, bytes: usize) -> Self {
        self.options().limit = Some(bytes);
        self
    }
    /// Select the response to storage pressure. Defaults to fail-stop.
    pub fn on_overload(mut self, policy: Overload) -> Self {
        self.options().policy = policy;
        self
    }
    /// Stream selected occurrences instead of retaining their histories.
    pub fn write_to(mut self, destination: impl Into<Destination>) -> Capture {
        self.options().destination = Some(destination.into());
        self.0
    }
}
/// Encode configuration once, before opening storage.
fn configuration<C: facet::Facet<'static>>(value: &C) -> Result<(Representation, Vec<u8>)> {
    Ok((
        boomerang_codec::schema::<C>()?.into(),
        boomerang_codec::encode_bounded(value, 64 << 20)?,
    ))
}
/// A deferred destination with all stream contracts resolved.
pub(crate) struct Prepared {
    /// Capture membership.
    profiles: Profiles,
    /// Output selected by the application.
    destination: Destination,
    /// Stable channel order.
    manifest: Manifest,
    /// Outstanding byte limit.
    limit: usize,
    /// Failure policy.
    policy: Overload,
}
impl Options {
    /// Check all storage requirements before the runner initializes any worker.
    pub(crate) fn prepare(self, recording: &Recording) -> Result<Prepared> {
        let destination = self.destination.context(
            "streaming options require write_to(); use RecordingBundle for memory output",
        )?;
        let limit = self.limit.unwrap_or(64 << 20);
        ensure!(limit > ENTRY, "recording buffer must exceed {ENTRY} bytes");
        let (schema, configuration) = self.config.unwrap_or_else(|| configuration(&()))?;
        let bindings = recording.bindings.as_ref().context("missing codecs")?;
        let streams = recording
            .index
            .iter()
            .map(|(p, &i)| Channel::new(p, *bindings.get(i).context("missing codec")?))
            .collect::<Result<Vec<_>>>()?;
        let mut provenance = Provenance::current();
        provenance.revision = self.revision.transpose()?;
        provenance.topology = recording
            .dependencies
            .as_ref()
            .map(|d| d.application.to_string());
        let manifest = Manifest {
            version: 1,
            clock: "logical".into(),
            start: Tag::ZERO.into(),
            epoch: 0,
            provenance,
            schema,
            configuration,
            streams,
        };
        if !self.profiles.is_empty() {
            check_profiles(&self.profiles, &manifest)?;
        }
        Ok(Prepared {
            profiles: self.profiles,
            destination,
            manifest,
            policy: self.policy,
            limit,
        })
    }
}

/// One canonical payload. Use a fixed index instead of copying port names.
struct Item(StreamIndex, Tag, Vec<u8>);
/// Include both links and alignment of each queue node.
const ENTRY: usize = std::mem::size_of::<Item>() + 2 * std::mem::size_of::<usize>();
/// Outstanding capacity includes the entry removed by the writer until it completes.
#[derive(Default)]
struct Queue {
    /// FIFO of accepted occurrences.
    items: LinkedList<Item>,
    /// Charged bytes.
    used: usize,
    /// Maximum observed charge.
    peak: usize,
    /// Producer reached shutdown or aborted.
    closed: bool,
    /// First permanent failure.
    failure: Option<String>,
}
/// Coordination shared with the single writer thread.
struct Shared {
    /// Queue and terminal flags.
    queue: Mutex<Queue>,
    /// Wake on insertion, release, failure or shutdown.
    changed: Condvar,
    /// Scheduler interrupt for a blocked native run.
    wake: Box<dyn Fn() + Send + Sync>,
    /// Storage failure handling.
    policy: Overload,
}
impl Shared {
    /// Latch the first error before waking the execution owner.
    fn fail(&self, error: String) {
        let mut q = self.queue.lock().unwrap();
        if q.failure.is_some() {
            return;
        }
        q.failure = Some(error.clone());
        q.items.clear();
        drop(q);
        self.changed.notify_all();
        if self.policy == Overload::Continue {
            eprintln!("Recording failed. {error}");
        } else {
            (self.wake)();
        }
    }
    /// Reserve bytes before transferring ownership.
    fn push(&self, item: Item, limit: usize) -> Result<()> {
        let charge = ENTRY + item.2.capacity();
        ensure!(charge <= limit, "recording event exceeds buffer capacity");
        let mut q = self.queue.lock().unwrap();
        while charge > limit - q.used && q.failure.is_none() {
            ensure!(
                self.policy == Overload::Backpressure,
                "recording queue full"
            );
            q = self.changed.wait(q).unwrap();
        }
        ensure!(q.failure.is_none(), "recording writer failed");
        q.used += charge;
        q.peak = q.peak.max(q.used);
        q.items.push_back(item);
        self.changed.notify_one();
        Ok(())
    }
    /// Drain pending writes after normal shutdown. Discard the queue after failure.
    fn drain(
        &self,
        output: &mut Output,
        limit: usize,
        mut control: Option<impl FnOnce(Arc<AtomicBool>)>,
    ) -> Result<()> {
        loop {
            let mut q = self.queue.lock().unwrap();
            while q.failure.is_none() && !q.closed && q.items.is_empty() {
                q = self.changed.wait(q).unwrap();
            }
            if q.failure.is_some() {
                return Ok(());
            }
            let Some(Item(i, tag, bytes)) = q.items.pop_front() else {
                return Ok(());
            };
            drop(q);
            let (point, progress, count) = output.channels.get_mut(&i).unwrap();
            let event = Event {
                point,
                tag,
                ordinal: progress.ordinal(tag),
                payload: &bytes,
            };
            progress.accept(event)?;
            output
                .writer
                .write(event)
                .with_context(|| format!("write {point} at {tag}"))?;
            *count += 1;
            if control.is_some() {
                if let Some(reason) = output.writer.pressure(limit)? {
                    let ack = Arc::new(AtomicBool::new(false));
                    output.stop = Some((reason, ack.clone()));
                    control.take().unwrap()(ack);
                }
            }
            let charge = ENTRY + bytes.capacity();
            drop(bytes);
            self.queue.lock().unwrap().used -= charge;
            self.changed.notify_one();
        }
    }
}
/// Only the writer owns the container and incremental channel digests.
struct Output {
    /// A request during final drain cannot change the termination reason.
    stop: Option<(StoragePressure, Arc<AtomicBool>)>,
    /// Private storage until publication.
    writer: Box<dyn Writer>,
    /// Channel identity, progress and successful writes.
    channels: BTreeMap<StreamIndex, (ObservationPoint, Progress, u64)>,
}

/// Streaming producer owned by a single recording.
pub(crate) struct Active {
    /// Retain the manifest only for the optional dependency attachment.
    profiles: Option<(Profiles, Manifest)>,
    /// Shared queue, failure and policy.
    shared: Arc<Shared>,
    /// Writer joined before returning from execution.
    thread: Option<JoinHandle<Output>>,
    /// Count before encoding or admission.
    accepted: BTreeMap<StreamIndex, u64>,
    /// Output location.
    name: String,
    /// Outstanding allocation budget.
    limit: usize,
}
impl Active {
    /// Stop accepting evidence if the bounded completion ledger fills.
    pub(crate) fn stop_overflow(&self, tag: Tag) {
        self.shared
            .fail(format!("recording exceeds 4096 stop requests at {tag}"));
    }

    /// Snapshot only selected values and latch every pre-admission failure.
    pub(crate) fn capture(
        &mut self,
        i: StreamIndex,
        tag: Tag,
        value: &dyn Any,
        recording: &Recording,
    ) -> Result<()> {
        if self.shared.queue.lock().unwrap().failure.is_none() {
            let result = (|| -> Result<()> {
                let count = self.accepted.entry(i).or_default();
                *count = count.checked_add(1).context("recording count overflow")?;
                let codec = recording.bindings.as_ref().unwrap().get(i).unwrap().codec;
                let payload = (codec.encode_bounded)(value, self.limit - ENTRY)?;
                self.shared.push(Item(i, tag, payload), self.limit)
            })();
            if let Err(error) = result {
                let point = recording
                    .index
                    .iter()
                    .find(|(_, index)| **index == i)
                    .unwrap()
                    .0;
                self.shared.fail(format!("{point} at {tag}: {error:#}"));
            }
        }
        if self.shared.policy != Overload::Continue {
            if let Some(error) = &self.shared.queue.lock().unwrap().failure {
                anyhow::bail!("{error}")
            }
        }
        Ok(())
    }
    /// Release the worker even when execution fails before its terminal event.
    fn join(&mut self) -> Result<Output> {
        self.shared.queue.lock().unwrap().closed = true;
        self.shared.changed.notify_all();
        self.thread
            .take()
            .context("writer already stopped")?
            .join()
            .map_err(|_| anyhow::anyhow!("recording writer panicked"))
    }
}
impl Drop for Active {
    fn drop(&mut self) {
        if self.thread.is_some() {
            let _ = self.join();
        }
    }
}

/// Retrieve the original cause even when the scheduler discards its bindings.
pub struct Failure(Arc<Shared>);
impl Failure {
    /// First failure that requires execution to stop.
    pub fn error(&self) -> Option<String> {
        if self.0.policy == Overload::Continue {
            None
        } else {
            self.0.queue.lock().unwrap().failure.clone()
        }
    }
}
impl Recorder {
    /// Start private storage before reactor initialization.
    pub fn start_streaming(&mut self, wake: impl Fn() + Send + Sync + 'static) -> Result<Failure> {
        self.start_inner(None::<fn(Arc<AtomicBool>)>, wake)
    }
    /// Start a writer with separate graceful and fatal controls.
    pub fn start_controlled(
        &mut self,
        control: impl FnOnce(Arc<AtomicBool>) + Send + 'static,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Failure> {
        self.start_inner(Some(control), wake)
    }
    /// Prepare the bounded writer before starting the worker.
    fn start_inner(
        &mut self,
        control: Option<impl FnOnce(Arc<AtomicBool>) + Send + 'static>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Failure> {
        let Prepared {
            profiles,
            destination,
            manifest,
            limit,
            policy,
        } = *self.prepared.take().context("no streaming destination")?;
        let name = destination.name;
        let channels = self
            .recording
            .index
            .iter()
            .zip(&manifest.streams)
            .map(|((p, &i), c)| Ok((i, (p.clone(), Progress::new(c)?, 0))))
            .collect::<Result<_>>()?;
        let mut output = Output {
            stop: None,
            writer: (destination.open)(&manifest)?,
            channels,
        };
        let shared = Arc::new(Shared {
            queue: Mutex::default(),
            changed: Condvar::new(),
            wake: Box::new(wake),
            policy,
        });
        let worker = shared.clone();
        let thread = std::thread::Builder::new()
            .name("recording".into())
            .spawn(move || {
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    worker.drain(&mut output, limit, control)
                })) {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => worker.fail(format!("{error:#}")),
                    Err(_) => worker.fail("recording writer panicked".into()),
                }
                output
            })?;
        self.active = Some(Box::new(Active {
            profiles: (!profiles.is_empty()).then_some((profiles, manifest)),
            shared: shared.clone(),
            thread: Some(thread),
            accepted: Default::default(),
            name,
            limit,
        }));
        Ok(Failure(shared))
    }
    /// Whether this execution selected streaming storage.
    pub fn is_streaming(&self) -> bool {
        self.prepared.is_some() || self.active.is_some()
    }
    /// Drain, reconcile and publish only complete execution evidence.
    pub fn finish_streaming(mut self) -> Result<RecordingReport> {
        let mut active = self.active.take().context("streaming not started")?;
        let Output {
            stop,
            mut writer,
            mut channels,
        } = active.join()?;
        let q = active.shared.queue.lock().unwrap();
        let mut report = RecordingReport {
            destination: active.name.clone(),
            storage_stop: stop
                .and_then(|(reason, ack)| ack.load(Ordering::Acquire).then_some(reason)),
            file_limit: writer.file_limit(),
            peak_queued_bytes: q.peak,
            peak_index_bytes: writer.peak_index_bytes(),
            failure: q.failure.clone(),
            written: channels
                .values()
                .map(|(point, _, n)| (point.clone(), *n))
                .collect(),
            terminal: self.recording.execution().map(|(terminal, _, _)| terminal),
            boundary: self.recording.execution().map(|(_, tag, _)| tag),
            bytes: 0,
        };
        drop(q);
        if let Some(error) = &report.failure {
            ensure!(active.shared.policy == Overload::Continue, "{error}");
            return Ok(report);
        }
        let publish = || -> Result<u64> {
            let history = self.seal()?;
            let boundary = history.complete_boundary()?;
            let mut end = Completion::new(&history, boundary)?;
            for (point, i) in &history.index {
                let (_, progress, n) = channels.remove(i).context("missing recording channel")?;
                ensure!(
                    n == active.accepted.get(i).copied().unwrap_or_default(),
                    "incomplete capture at {point}"
                );
                end.streams.push(progress.summary(point, boundary)?);
            }
            if let Some(reason) = report.storage_stop {
                ensure!(end.graceful, "storage stop requires graceful shutdown");
                writer.storage_stop(reason)?;
            }
            if let Some((profiles, manifest)) = active.profiles.take() {
                let graph = history
                    .dependencies()
                    .context("missing profile dependency graph")?;
                writer.profiles(
                    profiles,
                    evidence::DependencyEvidence::from_history(graph, &history, &manifest, &end)?,
                )?;
            }
            writer.publish(&end)
        };
        match publish() {
            Ok(bytes) => report.bytes = bytes,
            Err(error) if active.shared.policy == Overload::Continue => {
                active.shared.fail(format!("{error:#}"));
                report.failure = Some(format!("{error:#}"));
            }
            Err(error) => return Err(error),
        }
        Ok(report)
    }
}
