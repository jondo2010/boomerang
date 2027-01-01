//! Typed indexed inputs. All file access after validation runs on storage workers.
use super::directory::Entry;
use super::*;
use boomerang_identity::PortId;
use boomerang_replay::{
    evidence::{Preflight, Validated},
    DeliverySource, HostedPlayback, PayloadCodec, Prefetch, Provenance, Streams,
};
use std::{
    any::{Any, TypeId},
    collections::VecDeque,
    io::{Seek, SeekFrom},
    sync::{Arc, Condvar, Mutex},
    thread::JoinHandle,
};

/// A verified recording with bounded indexed access to input deliveries.
pub struct StreamingRecording<C> {
    profiles: Profiles,
    storage_stop: Option<StoragePressure>,
    evidence: Validated<C>,
    storage: Arc<Storage>,
    slots: Vec<usize>,
}

struct Storage {
    disk: Mutex<Disk>,
    entries: Vec<Entry>,
}

struct Disk {
    file: File,
    cached: Option<u64>,
    chunk: Vec<u8>,
}

impl Reader {
    /// Limit decoded values and queue entries across all delivery channels.
    pub fn buffer_bytes(mut self, limit: usize) -> Self {
        self.buffer_bytes = Some(limit);
        self
    }
    /// Limit navigation metadata, including scratch for validating native indexes.
    pub fn index_bytes(mut self, limit: usize) -> Self {
        self.index_bytes = Some(limit);
        self
    }
    pub(super) fn eager(&self) -> Result<()> {
        ensure!(
            self.buffer_bytes.is_none() && self.index_bytes.is_none(),
            "stream limits require Reader::stream"
        );
        Ok(())
    }

    /// Probe the manifest on this file descriptor. Full validation still precedes playback.
    pub fn configuration_is<C: Facet<'static>>(&mut self) -> Result<bool> {
        self.input.rewind()?;
        let result = (|| {
            let mut magic = [0; 8];
            self.input.read_exact(&mut magic)?;
            ensure!(magic == mcap::MAGIC, "invalid MCAP magic");
            let mut section = Section {
                offset: 8,
                crc: crc32fast::Hasher::new(),
                body: Vec::new(),
                index_limit: 0,
            };
            ensure!(
                section.next(&mut self.input)? == op::HEADER
                    && section.next(&mut self.input)? == op::ATTACHMENT,
                "missing manifest"
            );
            let manifest = Manifest::decode(attachment(&section.body, format::MANIFEST)?)?;
            Ok(manifest.schema == boomerang_codec::schema::<C>()?.into())
        })();
        self.input.rewind()?;
        result
    }

    /// Validate all evidence before constructing a bounded input source.
    pub fn stream<C: Facet<'static>>(
        self,
        app: &impl Declarations,
    ) -> Result<StreamingRecording<C>> {
        self.stream_with(app, |_, _, _| Ok(()))
    }

    /// Inspect borrowed decoded values during preflight. Do not perform application effects here.
    pub fn stream_with<C: Facet<'static>>(
        self,
        app: &impl Declarations,
        mut visit: impl FnMut(&str, Tag, &dyn Any) -> Result<()>,
    ) -> Result<StreamingRecording<C>> {
        self.stream_bound(
            app,
            |_| Ok(()),
            |_, path, tag, value| visit(path, tag, value),
        )
        .map(|(recording, _)| recording)
    }

    /// Bind one validator state per manifest channel, including silent channels.
    /// Return the states in the same order as [StreamingRecording::streams].
    pub fn stream_bound<C: Facet<'static>, S>(
        mut self,
        app: &impl Declarations,
        mut bind: impl FnMut(&str) -> Result<S>,
        mut visit: impl FnMut(&mut S, &str, Tag, &dyn Any) -> Result<()>,
    ) -> Result<(StreamingRecording<C>, Vec<S>)> {
        let limit = self.buffer_bytes.unwrap_or(64 << 20);
        ensure!(limit > 0, "buffer_bytes must be positive");
        let mut directory = Directory::new(self.index_bytes.unwrap_or(16 << 20))?;
        let ((evidence, states, storage_stop, profiles), _) = self.with_digest(|file| {
            Self::validate(
                file,
                |manifest| {
                    let preflight = Preflight::<C>::new(app, manifest)?;
                    let states = manifest
                        .streams
                        .iter()
                        .map(|channel| bind(&channel.path))
                        .collect::<Result<Vec<_>>>()?;
                    Ok((preflight, states))
                },
                |(preflight, states), event| {
                    preflight.push_indexed(event, |index, path, tag, value| {
                        visit(&mut states[index], path, tag, value)
                    })
                },
                Some(&mut directory),
                |(preflight, states), end, parent, change, dependencies, stop, profiles| {
                    Ok((
                        preflight.finish(end, parent, change, dependencies)?,
                        states,
                        stop,
                        profiles,
                    ))
                },
            )
        })?;
        let mut remaining = limit;
        let mut slots = Vec::new();
        for p in &evidence.profiles {
            let required = p.group.saturating_add(1).min(usize::try_from(p.count)?);
            let cost = p
                .peak
                .checked_add(size_of::<Item>())
                .context("queue size overflow")?;
            ensure!(
                required <= remaining / cost,
                "buffer_bytes cannot reserve input and lookahead for {}",
                p.path
            );
            remaining -= required * cost;
            slots.push(required);
        }
        // Each stream has a progress reservation. Divide spare bytes across active streams.
        let extra = remaining / slots.iter().filter(|n| **n != 0).count().max(1);
        for (p, n) in evidence.profiles.iter().zip(&mut slots) {
            if *n != 0 {
                *n = (*n + extra / (p.peak + size_of::<Item>()))
                    .min(usize::try_from(p.count)?.min(256.max(*n)));
            }
        }
        Ok((
            StreamingRecording {
                profiles,
                storage_stop,
                evidence,
                slots,
                storage: Arc::new(Storage {
                    disk: Mutex::new(Disk {
                        file: self.input.into_inner(),
                        cached: None,
                        chunk: Vec::new(),
                    }),
                    entries: directory.entries,
                }),
            },
            states,
        ))
    }
}

impl<C> StreamingRecording<C> {
    /// Reference metadata for the isolated deployment compiler.
    #[doc(hidden)]
    pub fn reference(&self) -> &boomerang_replay::Recording {
        self.evidence.reference()
    }

    /// Bind one publication cursor to the same bounded cache as the deliveries.
    #[doc(hidden)]
    pub fn publication(&self, port: &PortId) -> Result<Box<dyn HostedPlayback>> {
        let path = port.to_canonical_string();
        let i = self
            .evidence
            .profiles
            .iter()
            .position(|p| !p.delivery && p.path == path)
            .context("missing publication evidence")?;
        self.open_cursor(i)
    }
    /// Names and membership of validated profiles. Empty for legacy footage.
    pub fn profiles(&self) -> &Profiles {
        &self.profiles
    }
    /// Return a storage stop only after validation of its graceful cutoff.
    pub fn storage_stop(&self) -> Option<StoragePressure> {
        self.storage_stop
    }
    /// Recorded application configuration.
    pub fn configuration(&self) -> &C {
        self.evidence.configuration()
    }
    /// Original capture environment.
    pub fn provenance(&self) -> &Provenance {
        self.evidence.provenance()
    }
    /// Whether the original application completed graceful shutdown.
    pub fn is_graceful(&self) -> bool {
        self.evidence.is_graceful()
    }
    /// Canonical port paths and validated occurrence counts, including silent streams.
    pub fn streams(&self) -> impl Iterator<Item = (&str, u64)> {
        self.evidence
            .profiles
            .iter()
            .map(|p| (p.path.as_str(), p.count))
    }
}

type Item = (Tag, Box<dyn Any + Send + Sync>);

impl Disk {
    fn load(&mut self, row: &Entry, queue: &Queue) -> Result<bool> {
        self.cached = None;
        self.file.seek(SeekFrom::Start(row.offset))?;
        let mut header = [0; 53];
        let header = &mut header[..49 + row.codec.name().len()];
        self.file.read_exact(header)?;
        let mut h = &header[..];
        ensure!(
            fixed::<1>(&mut h)? == [op::CHUNK]
                && u64::from_le_bytes(fixed(&mut h)?)
                    == row.encoded as u64 + 40 + row.codec.name().len() as u64
                && u64::from_le_bytes(fixed(&mut h)?) == row.first
                && u64::from_le_bytes(fixed(&mut h)?) == row.last
                && u64::from_le_bytes(fixed(&mut h)?) == row.size as u64
                && u32::from_le_bytes(fixed(&mut h)?) == row.crc
                && field(&mut h)? == row.codec.name()
                && u64::from_le_bytes(fixed(&mut h)?) == row.encoded as u64,
            "MCAP chunk header changed after validation"
        );
        self.chunk.clear();
        self.chunk.try_reserve_exact(row.encoded)?;
        self.chunk.resize(row.encoded, 0);
        for block in self.chunk.chunks_mut(256 << 10) {
            if queue.cancelled() {
                return Ok(false);
            }
            self.file.read_exact(block)?;
        }
        if row.codec == Compression::Zstd {
            self.chunk = row.codec.decode(&self.chunk, row.size, row.crc)?;
        } else {
            ensure!(
                crc32fast::hash(&self.chunk) == row.crc,
                "MCAP chunk CRC changed after validation"
            );
        }
        self.cached = Some(row.offset);
        Ok(true)
    }

    fn check_index(&mut self, row: &Entry, queue: &Queue) -> Result<bool> {
        self.file.seek(SeekFrom::Start(row.index))?;
        let mut header = [0; 9];
        self.file.read_exact(&mut header)?;
        ensure!(
            header[0] == op::MESSAGE_INDEX
                && u64::from_le_bytes(header[1..].try_into()?) == row.length as u64,
            "MCAP message index header changed"
        );
        let mut hash = crc32fast::Hasher::new();
        let mut scratch = [0; 8192];
        let mut remaining = row.length;
        while remaining != 0 {
            if queue.cancelled() {
                return Ok(false);
            }
            let n = remaining.min(scratch.len());
            self.file.read_exact(&mut scratch[..n])?;
            hash.update(&scratch[..n]);
            remaining -= n;
        }
        ensure!(
            hash.finalize() == row.index_crc,
            "MCAP message index changed after validation"
        );
        Ok(true)
    }
}

impl<C> DeliverySource for StreamingRecording<C> {
    fn is_indexed(&self) -> bool {
        true
    }

    fn check(&self) -> Result<()> {
        Ok(())
    }
    fn cursor(
        &self,
        owner: &Streams,
        destination: &PortId,
        ty: TypeId,
    ) -> Result<Box<dyn HostedPlayback>> {
        let i = self.evidence.delivery(owner, destination, ty)?;
        self.open_cursor(i)
    }
}
impl<C> StreamingRecording<C> {
    fn open_cursor(&self, i: usize) -> Result<Box<dyn HostedPlayback>> {
        let p = &self.evidence.profiles[i];
        let mut values = VecDeque::new();
        values.try_reserve_exact(self.slots[i])?;
        let queue = Arc::new(Queue {
            state: Mutex::new(State {
                values,
                left: p.count,
                window: p.group.saturating_add(1),
                error: None,
                cancel: false,
            }),
            changed: Condvar::new(),
            path: p.path.clone(),
            capacity: self.slots[i],
        });
        let reader = ChannelReader {
            storage: self.storage.clone(),
            stream: i,
            codec: p.codec,
            position: 0,
            entry: 0,
        };
        Ok(Box::new(Cursor(Arc::new(Worker {
            queue,
            reader: Mutex::new(Some(reader)),
            thread: Mutex::new(None),
        }))))
    }
}

struct ChannelReader {
    storage: Arc<Storage>,
    stream: usize,
    codec: PayloadCodec,
    position: usize,
    entry: usize,
}

impl ChannelReader {
    fn next(&mut self, queue: &Queue) -> Result<Option<Item>> {
        let mut disk = self
            .storage
            .disk
            .lock()
            .map_err(|_| anyhow::anyhow!("storage worker failed"))?;
        while let Some(row) = self.storage.entries.get(self.entry) {
            if row.stream == Some(self.stream) {
                if queue.cancelled() || (self.position == 0 && !disk.check_index(row, queue)?) {
                    return Ok(None);
                }
                if (self.position == 0 || disk.cached != Some(row.offset))
                    && !disk.load(row, queue)?
                {
                    return Ok(None);
                }
                // Reconstruct offsets from the verified chunk. Never trust a reread index offset.
                let mut data = &disk.chunk[self.position..];
                while !data.is_empty() {
                    let [kind] = fixed(&mut data)?;
                    let mut body = long_field(&mut data)?;
                    self.position = row.size - data.len();
                    if kind == op::MESSAGE && u16::from_le_bytes(fixed(&mut body)?) == row.channel {
                        take(&mut body, 21)?;
                        let offset = u64::try_from(u128::from_le_bytes(fixed(&mut body)?))?;
                        let tag = Tag::new(
                            Duration::from_nanos(offset),
                            u64::from_le_bytes(fixed(&mut body)?),
                        );
                        take(&mut body, 8)?;
                        return Ok(Some((tag, (self.codec.transfer)(body)?)));
                    }
                }
            }
            self.entry += 1;
            self.position = 0;
        }
        bail!("missing indexed delivery")
    }
}

struct State {
    values: VecDeque<Item>,
    left: u64,
    window: usize,
    cancel: bool,
    error: Option<String>,
}

impl State {
    fn needed(&self) -> usize {
        self.left.min(self.window as u64) as usize
    }
    fn check(&self) -> Result<()> {
        if let Some(error) = &self.error {
            bail!("{error}")
        }
        Ok(())
    }
}

struct Queue {
    state: Mutex<State>,
    changed: Condvar,
    path: String,
    capacity: usize,
}

impl Queue {
    fn cancelled(&self) -> bool {
        self.state.lock().unwrap().cancel
    }
    fn fill(&self, mut reader: ChannelReader) -> Result<()> {
        loop {
            let mut s = self.state.lock().unwrap();
            while !s.cancel
                && s.error.is_none()
                && s.values.len() as u64 != s.left
                && s.values.len() == self.capacity
            {
                s = self.changed.wait(s).unwrap();
            }
            if s.cancel || s.error.is_some() || s.left == s.values.len() as u64 {
                return Ok(());
            }
            // This worker exclusively owns the vacant slot until it publishes or fails.
            drop(s);
            let Some(item) = reader.next(self)? else {
                ensure!(self.cancelled(), "incomplete indexed stream {}", self.path);
                return Ok(());
            };
            self.state.lock().unwrap().values.push_back(item);
            self.changed.notify_all();
        }
    }
}

struct Worker {
    queue: Arc<Queue>,
    reader: Mutex<Option<ChannelReader>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Prefetch for Worker {
    fn start(&self, wake: Box<dyn Fn() + Send>) -> Result<()> {
        let queue = self.queue.clone();
        if queue.capacity == 0 {
            return Ok(());
        }
        let reader = self
            .reader
            .lock()
            .unwrap()
            .take()
            .context("playback already started")?;
        *self.thread.lock().unwrap() = Some(
            std::thread::Builder::new()
                .name("mcap-prefetch".into())
                .spawn(move || {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        queue.fill(reader)
                    }))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("storage worker panicked")));
                    if let Err(error) = result {
                        queue.state.lock().unwrap().error =
                            Some(format!("prefetch {}: {error:#}", queue.path));
                        queue.changed.notify_all();
                        wake();
                    }
                })?,
        );
        self.ready()
    }

    fn ready(&self) -> Result<()> {
        let q = &self.queue;
        let mut s = q.state.lock().unwrap();
        while s.error.is_none() && !s.cancel && s.values.len() < s.needed() {
            s = q.changed.wait(s).unwrap();
        }
        s.check()?;
        ensure!(!s.cancel, "cancelled prefetch for {}", q.path);
        Ok(())
    }

    fn cancel(&self) {
        self.queue.state.lock().unwrap().cancel = true;
        self.queue.changed.notify_all();
    }

    fn stop(&self) {
        self.cancel();
        if let Some(handle) = self.thread.lock().unwrap().take() {
            let _ = handle.join();
        }
    }
    fn status(&self) -> Result<()> {
        self.queue.state.lock().unwrap().check()
    }
}

struct Cursor(Arc<Worker>);
impl HostedPlayback for Cursor {
    fn prefetch(&self) -> Option<Arc<dyn Prefetch>> {
        Some(self.0.clone())
    }
    fn next_tag(&self) -> Option<Tag> {
        self.0
            .queue
            .state
            .lock()
            .unwrap()
            .values
            .front()
            .map(|v| v.0)
    }
    fn take_boxed(&mut self, tag: Tag) -> Option<Box<dyn Any + Send + Sync>> {
        let q = &self.0.queue;
        let mut s = q.state.lock().unwrap();
        if s.error.is_some() {
            return None;
        }
        if s.values.len() < s.left.min(2) as usize || s.values.front()?.0 != tag {
            s.error = Some(format!(
                "MCAP prefetch underrun at {} tag {tag}: missing delivery or lookahead",
                q.path
            ));
            q.changed.notify_all();
            return None;
        }
        s.left -= 1;
        let item = s.values.pop_front()?;
        q.changed.notify_all();
        Some(item.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use boomerang_identity::ObservationPoint;
    use boomerang_replay::Recording;

    #[test]
    fn sparse_cursors_and_refill_at_the_minimum_budget() -> Result<()> {
        let mut owner = Streams::default();
        owner.root("sensor", ("test.input", 1));
        let input = |path| {
            owner.declare::<u32>(
                ObservationPoint::Delivery(PortId::new(path)?),
                "test/u32",
                PayloadCodec::of::<u32>(),
            )
        };
        let frames = input("sensor/frame")?;
        let commands = input("sensor/command")?;
        let silent = input("sensor/silent")?;
        let mut scenario = Recording::persistent()
            .capture(&frames)
            .capture(&commands)
            .capture(&silent)
            .scenario(&owner)?;
        let tag = |i: u32| Tag::new(Duration::from_millis(u64::from(i / 2)), u64::from(i % 2));
        for i in 0..1024 {
            scenario.deliver(&frames, tag(i), i)?;
        }
        scenario.deliver(&commands, tag(1200), 77)?;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("sparse.mcap");
        Mcap::write(
            &path,
            &RecordingBundle::new(1u32, scenario.finish(tag(1201))?),
        )?;
        let limit = 3 * (size_of::<Item>() + size_of::<u32>());
        let open = |budget| {
            Mcap::open(&path)?
                .buffer_bytes(budget)
                .stream::<u32>(&owner)
        };
        assert!(open(limit - 1).is_err());
        assert!(Mcap::open(&path)?
            .index_bytes(1)
            .stream::<u32>(&owner)
            .is_err());
        assert!(Mcap::open(&path)?
            .buffer_bytes(limit)
            .load::<u32>(&owner)
            .is_err());
        let recording = open(limit)?;
        let start = |port: &PortId| -> Result<_> {
            let cursor = recording.cursor(&owner, port, TypeId::of::<u32>())?;
            let worker = cursor.prefetch().unwrap();
            worker.start(Box::new(|| {}))?;
            Ok((cursor, worker))
        };
        let (mut frames_cursor, control) = start(frames.point().port())?;
        let (mut command, other) = start(commands.point().port())?;
        let (empty, idle) = start(silent.point().port())?;
        assert_eq!(empty.next_tag(), None);
        assert_eq!(command.next_tag(), Some(tag(1200)));
        assert_eq!(
            *command
                .take_boxed(tag(1200))
                .unwrap()
                .downcast::<u32>()
                .unwrap(),
            77
        );
        for i in 0..1024 {
            control.ready()?;
            assert_eq!(frames_cursor.next_tag(), Some(tag(i)));
            assert_eq!(
                *frames_cursor
                    .take_boxed(tag(i))
                    .unwrap()
                    .downcast::<u32>()
                    .unwrap(),
                i
            );
        }
        assert_eq!(frames_cursor.next_tag(), None);
        for worker in [control, other, idle] {
            worker.stop();
            worker.status()?;
        }

        // Hold the file lock after prefill. A native reaction cannot wait for lookahead.
        let (mut cursor, worker) = start(frames.point().port())?;
        let stall = recording.storage.disk.lock().unwrap();
        assert!(cursor.take_boxed(tag(0)).is_some());
        assert!(cursor.take_boxed(tag(1)).is_none());
        drop(stall);
        worker.stop();
        let error = worker.status().unwrap_err().to_string();
        assert!(
            error.contains("underrun") && error.contains("sensor/frame"),
            "{error}"
        );
        // A peer failure must interrupt a logical wait while storage is stalled.
        let (mut waiting, reader) = start(frames.point().port())?;
        let stall = recording.storage.disk.lock().unwrap();
        assert!(waiting.take_boxed(tag(0)).is_some());
        let (tx, rx) = std::sync::mpsc::channel();
        let pending = reader.clone();
        let waiter = std::thread::spawn(move || tx.send(pending.ready()).unwrap());
        reader.cancel();
        let cancelled = rx.recv_timeout(Duration::from_secs(2));
        drop(stall);
        reader.stop();
        waiter.join().unwrap();
        assert!(cancelled?.is_err());
        // Cancellation releases a producer blocked on a full queue.
        let (_, blocked) = start(frames.point().port())?;
        blocked.stop();
        blocked.status()?;
        Ok(())
    }
}
