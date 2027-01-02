//! Indexed streaming MCAP. The standard writer retains private vectors
//! and clones its directory at finish. Here the directory is already wire bytes.
use super::*;
use crc32fast::Hasher;
use mcap::records::op;
use std::{
    io::{self, Read, Seek, SeekFrom},
    mem::size_of,
    ops::Range,
};

/// Start a new chunk after the message that reaches this size.
const TARGET: u64 = 16 << 20;
/// Maximum record body accepted by the evidence reader.
const LIMIT: u64 = 128 << 20;
/// Record header plus fixed fields of an uncompressed chunk.
const HEADER: u64 = 9 + 40;
/// ChunkIndex record including the header and an empty channel map.
const DIRECTORY: usize = 9 + 64;
/// Channel ID and MessageIndex file offset.
const MAP_ENTRY: usize = 2 + 8;

/// One active message. Sorting by channel and offset preserves occurrence order.
struct Entry {
    /// One-based MCAP channel ID.
    channel: u16,
    /// Absolute MCAP log time.
    time: u64,
    /// Byte position inside uncompressed records.
    offset: u64,
}

/// Stable channel identity and sequence counter.
struct Channel {
    /// Canonical port name.
    path: Box<str>,
    /// Distinguish input and output at the same path.
    delivery: bool,
    /// Next sequence number.
    count: u64,
}

/// Fixed allocations. No growth or summary clone after reservation.
pub(super) struct Index {
    /// Maximum requested heap allocation.
    limit: usize,
    /// Map manifest order to one-based IDs.
    channels: Vec<Channel>,
    /// Canonical path scratch.
    path: Vec<u8>,
    /// Entries for the open chunk.
    active: Vec<Entry>,
    /// Completed ChunkIndex records.
    directory: Vec<u8>,
}

impl Index {
    /// Reject impossible budgets before creating even the private output.
    pub(super) fn reserve(manifest: &Manifest, limit: usize) -> Result<Self> {
        let streams = &manifest.streams;
        ensure!(
            streams.len() <= usize::from(u16::MAX),
            "too many MCAP channels"
        );
        let longest = streams.iter().map(|s| s.path.len()).max().unwrap_or(0);
        let fixed = longest
            + streams.len() * size_of::<Channel>()
            + streams.iter().map(|s| s.path.len()).sum::<usize>();
        let minimum = fixed + size_of::<Entry>() + DIRECTORY + MAP_ENTRY * streams.len();
        ensure!(
            (minimum..=isize::MAX as usize).contains(&limit),
            "invalid MCAP index_bytes({limit}), minimum {minimum} bytes"
        );
        // Keep at least one complete directory record. Early rollover bounds
        // the active index even with the smallest possible message payload.
        let available = limit - fixed;
        let active_bytes = (available / 4)
            .min(1 << 20)
            .min(available - DIRECTORY - MAP_ENTRY * streams.len());
        let slots = (active_bytes / size_of::<Entry>()).max(1);
        let mut active = Vec::new();
        active.try_reserve_exact(slots)?;
        let mut directory = Vec::new();
        directory.try_reserve_exact(available - slots * size_of::<Entry>())?;
        let mut path = Vec::new();
        path.try_reserve_exact(longest)?;
        path.resize(longest, 0);
        let mut channels = Vec::new();
        channels.try_reserve_exact(streams.len())?;
        for stream in streams {
            channels.push(Channel {
                path: stream.path.as_str().into(),
                delivery: stream.delivery,
                count: 0,
            });
        }
        let index = Self {
            limit,
            channels,
            path,
            active,
            directory,
        };
        ensure!(
            index.reserved() <= limit,
            "MCAP allocation exceeds index_bytes({limit})"
        );
        Ok(index)
    }

    /// Include unused capacity in the high-water report.
    fn reserved(&self) -> usize {
        self.path.capacity()
            + self.channels.capacity() * size_of::<Channel>()
            + self.channels.iter().map(|c| c.path.len()).sum::<usize>()
            + self.active.capacity() * size_of::<Entry>()
            + self.directory.capacity()
    }

    /// Resolve the manifest channel. Format into bounded scratch.
    fn next(&mut self, point: &ObservationPoint) -> Result<(u16, u32)> {
        let mut scratch = io::Cursor::new(self.path.as_mut_slice());
        write!(scratch, "{}", point.port())?;
        let len = scratch.position() as usize;
        let path = &self.path[..len];
        let delivery = matches!(point, ObservationPoint::Delivery(_));
        let (i, channel) = self
            .channels
            .iter_mut()
            .enumerate()
            .find(|(_, c)| c.delivery == delivery && c.path.as_bytes() == path)
            .context("unknown MCAP channel")?;
        let sequence = u32::try_from(channel.count).context("MCAP sequence overflow")?;
        channel.count += 1;
        Ok((u16::try_from(i + 1)?, sequence))
    }
}

/// Length-prefixed MCAP fields and record framing.
trait Wire: Write {
    /// Encode a string or byte array.
    fn field(&mut self, bytes: &[u8]) -> Result<()> {
        self.write_all(&u32::try_from(bytes.len())?.to_le_bytes())?;
        self.write_all(bytes)?;
        Ok(())
    }

    /// Start a record with a known body length.
    fn record(&mut self, op: u8, size: u64) -> Result<()> {
        ensure!(size <= LIMIT, "MCAP record exceeds 128 MiB");
        self.write_all(&[op])?;
        self.write_all(&size.to_le_bytes())?;
        Ok(())
    }
}
impl<T: Write + ?Sized> Wire for T {}

/// Incrementally checksum a section or a chunk body.
struct Output {
    /// Private seekable storage.
    file: BufWriter<File>,
    /// Logical file position, including buffered bytes.
    position: u64,
    cap: u64,
    /// Current checksum.
    crc: Hasher,
}
impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() as u64 > self.cap.saturating_sub(self.position) {
            return Err(io::Error::other(format!(
                "recording exceeds {} byte file limit",
                self.cap
            )));
        }
        let n = self.file.write(bytes)?;
        self.crc.update(&bytes[..n]);
        self.position += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Fixed attachment navigation data.
struct Attachment {
    /// Attachment record position.
    start: u64,
    /// Total record length.
    length: u64,
    /// Byte count including the evidence digest.
    size: u64,
    /// Static evidence kind.
    name: &'static str,
}

impl Output {
    /// Write evidence with its own CRC and BLAKE3 prefix.
    fn attach(&mut self, name: &'static str, bytes: &[u8]) -> Result<Attachment> {
        let start = self.position;
        let size = 32 + bytes.len() as u64;
        let fields = (name.len() + format::MEDIA.len()) as u64;
        self.record(op::ATTACHMENT, 16 + 8 + fields + 8 + size + 4)?;
        let mut previous = std::mem::take(&mut self.crc);
        self.write_all(&[0; 16])?;
        self.field(name.as_bytes())?;
        self.field(format::MEDIA.as_bytes())?;
        self.write_all(&size.to_le_bytes())?;
        self.write_all(&format::digest(name, bytes))?;
        self.write_all(bytes)?;
        previous.combine(&self.crc);
        let crc = std::mem::replace(&mut self.crc, previous).finalize();
        self.write_all(&crc.to_le_bytes())?;
        Ok(Attachment {
            start,
            length: self.position - start,
            size,
            name,
        })
    }

    /// Write schema and channel groups in summary order.
    fn declarations(&mut self, manifest: &Manifest) -> Result<Range<u64>> {
        let start = self.position;
        let mut body = Vec::new();
        for (i, stream) in manifest.streams.iter().enumerate() {
            body.clear();
            body.extend_from_slice(&u16::try_from(i + 1)?.to_le_bytes());
            body.field(format::MESSAGE.as_bytes())?;
            body.field(format::SCHEMA.as_bytes())?;
            body.field(&format::schema(&stream.schema)?)?;
            self.record(op::SCHEMA, body.len() as u64)?;
            self.write_all(&body)?;
        }
        for (i, stream) in manifest.streams.iter().enumerate() {
            body.clear();
            let id = u16::try_from(i + 1)?.to_le_bytes();
            body.extend_from_slice(&id);
            body.extend_from_slice(&id);
            body.field(stream.path.as_bytes())?;
            body.field(format::MESSAGE.as_bytes())?;
            let mut metadata = Vec::new();
            for (key, value) in format::metadata(stream) {
                metadata.field(key.as_bytes())?;
                metadata.field(value.as_bytes())?;
            }
            body.field(&metadata)?;
            self.record(op::CHANNEL, body.len() as u64)?;
            self.write_all(&body)?;
        }
        Ok(start..self.position)
    }

    /// Repeat exact declaration bytes without retaining them through capture.
    fn repeat(&mut self, mut range: Range<u64>) -> Result<()> {
        let mut block = [0; 8192];
        while range.start < range.end {
            let size = (range.end - range.start).min(block.len() as u64) as usize;
            self.file.seek(SeekFrom::Start(range.start))?;
            self.file.get_mut().read_exact(&mut block[..size])?;
            self.file.seek(SeekFrom::Start(self.position))?;
            self.write_all(&block[..size])?;
            range.start += size as u64;
        }
        Ok(())
    }
}

/// Streaming container with one open chunk at most.
pub(super) struct Indexed {
    /// Evidence output.
    out: Output,
    /// Preallocated native indexes.
    index: Index,
    /// Position of the manifest.
    manifest: Attachment,
    /// Declarations to repeat in the summary.
    declarations: Range<u64>,
    /// Origin for MCAP timestamps.
    epoch: u64,
    /// Current chunk start.
    start: u64,
    /// Data checksum before the current chunk.
    before: Hasher,
    buffered: Option<Vec<u8>>,
}

impl Indexed {
    /// Initialize the data section.
    pub(super) fn start(
        file: File,
        manifest: &Manifest,
        index: Index,
        compression: Compression,
        cap: Option<u64>,
    ) -> Result<Self> {
        let mut out = Output {
            file: BufWriter::new(file),
            position: 0,
            cap: cap.unwrap_or(u64::MAX),
            crc: Hasher::new(),
        };
        out.write_all(mcap::MAGIC)?;
        let library = b"boomerang_mcap";
        out.record(op::HEADER, 8 + library.len() as u64)?;
        out.field(b"")?;
        out.field(library)?;
        let attachment = out.attach(format::MANIFEST, &manifest.encode()?)?;
        let declarations = out.declarations(manifest)?;
        if cap.is_some() {
            // Encode the smallest legal termination for these channels. Even an
            // idle execution has one digest per channel and two attachment indexes.
            let completion = Completion {
                graceful: false,
                boundary: manifest.start,
                requests: Vec::new(),
                streams: manifest
                    .streams
                    .iter()
                    .map(|_| boomerang_replay::evidence::Summary {
                        count: 0,
                        horizon: manifest.start,
                        digest: vec![0; 32],
                    })
                    .collect(),
            }
            .encode()?;
            let fields = |name: &str| (name.len() + format::MEDIA.len()) as u64;
            let attachment = 9 + 36 + fields(format::COMPLETION) + 32 + completion.len() as u64;
            let indexes = 2 * (9 + 48) + fields(format::MANIFEST) + fields(format::COMPLETION);
            let summary = declarations.end - declarations.start + indexes + 13 + 29 + 8;
            ensure!(
                out.cap.saturating_sub(out.position) >= attachment + summary,
                "recording limit cannot hold completion and summary"
            );
        }
        Ok(Self {
            out,
            index,
            manifest: attachment,
            declarations,
            epoch: manifest.epoch,
            start: 0,
            before: Hasher::new(),
            buffered: (compression == Compression::Zstd).then(Vec::new),
        })
    }

    /// Physical extent and conservative remaining bytes before queue drain.
    pub(super) fn extent(&self) -> (u64, u64) {
        let pending = self.buffered.as_ref().map_or(0, Vec::len)
            + self.out.file.buffer().len()
            + self.index.directory.len()
            + self.index.active.len() * 16
            + self.index.channels.len() * 25;
        (
            self.out.position,
            pending as u64 + self.declarations.end - self.declarations.start,
        )
    }

    /// Reserved heap bytes remain constant through finish.
    pub(super) fn reserved(&self) -> usize {
        self.index.reserved()
    }

    /// Stream payloads directly. Backfill the chunk header at rollover.
    pub(super) fn write(&mut self, event: Event<'_>) -> Result<()> {
        let (channel, sequence) = self.index.next(event.point)?;
        let time = self
            .epoch
            .checked_add(u64::try_from(event.tag.offset().as_nanos())?)
            .context("MCAP timestamp overflow")?;
        let prefix = event.header();
        let size = 22 + prefix.len() as u64 + event.payload.len() as u64;
        ensure!(40 + 9 + size <= LIMIT, "MCAP message exceeds chunk limit");
        let current = self.buffered.as_ref().map_or_else(
            || self.out.position.saturating_sub(self.start + HEADER),
            |buf| buf.len() as u64,
        );
        if !self.index.active.is_empty() && current + HEADER + size > LIMIT {
            self.flush_chunk()?;
        }
        if self.index.active.is_empty() {
            self.start = self.out.position;
            if self.buffered.is_none() {
                self.before = std::mem::take(&mut self.out.crc);
                self.out.write_all(&[0; HEADER as usize])?;
                self.out.crc.reset();
            }
        }
        let offset = match &self.buffered {
            Some(buf) => buf.len() as u64,
            None => self.out.position - self.start - HEADER,
        };
        self.index.active.push(Entry {
            channel,
            time,
            offset,
        });
        let out: &mut dyn Write = match &mut self.buffered {
            Some(buf) => {
                buf.try_reserve_exact((size + 9) as usize)?;
                buf
            }
            None => &mut self.out,
        };
        out.record(op::MESSAGE, size)?;
        out.write_all(&channel.to_le_bytes())?;
        out.write_all(&sequence.to_le_bytes())?;
        out.write_all(&time.to_le_bytes())?;
        out.write_all(&time.to_le_bytes())?;
        out.write_all(&prefix)?;
        out.write_all(event.payload)?;
        if self.index.active.len() == self.index.active.capacity() || offset + size + 9 >= TARGET {
            self.flush_chunk()?;
        }
        Ok(())
    }

    /// Emit MessageIndex records and reserve the exact final directory bytes.
    fn flush_chunk(&mut self) -> Result<()> {
        let entries = &mut self.index.active;
        if entries.is_empty() {
            return Ok(());
        }
        entries.sort_unstable_by_key(|e| (e.channel, e.offset));
        let groups = || entries.chunk_by(|a, b| a.channel == b.channel);
        let map_size = MAP_ENTRY * groups().count();
        let directory = &mut self.index.directory;
        ensure!(
            directory.capacity() - directory.len() >= DIRECTORY + map_size,
            "MCAP index exhausted at {} bytes, increase Mcap::create(path)?.index_bytes(bytes)",
            self.index.limit
        );
        let first = entries.iter().map(|e| e.time).min().unwrap();
        let last = entries.iter().map(|e| e.time).max().unwrap();
        let out = &mut self.out;
        let mut codec = Compression::None;
        let (size, encoded) = if let Some(raw) = &mut self.buffered {
            let compressed = zstd::bulk::compress(raw, 3)?;
            let stored = if compressed.len() + 4 < raw.len()
                && directory.capacity() - directory.len() >= DIRECTORY + map_size + 4
            {
                codec = Compression::Zstd;
                &compressed
            } else {
                &*raw
            };
            let size = raw.len() as u64;
            let encoded = stored.len() as u64;
            out.record(op::CHUNK, 40 + codec.name().len() as u64 + encoded)?;
            out.write_all(&first.to_le_bytes())?;
            out.write_all(&last.to_le_bytes())?;
            out.write_all(&size.to_le_bytes())?;
            out.write_all(&crc32fast::hash(raw).to_le_bytes())?;
            out.field(codec.name())?;
            out.write_all(&encoded.to_le_bytes())?;
            out.write_all(stored)?;
            raw.clear();
            (size, encoded)
        } else {
            let end = out.position;
            let size = end - self.start - HEADER;
            let chunk = std::mem::replace(&mut out.crc, std::mem::take(&mut self.before));
            out.position = out.file.seek(SeekFrom::Start(self.start))?;
            out.record(op::CHUNK, size + 40)?;
            out.write_all(&first.to_le_bytes())?;
            out.write_all(&last.to_le_bytes())?;
            out.write_all(&size.to_le_bytes())?;
            out.write_all(&chunk.clone().finalize().to_le_bytes())?;
            out.field(b"")?;
            out.write_all(&size.to_le_bytes())?;
            out.crc.combine(&chunk);
            out.position = out.file.seek(SeekFrom::Start(end))?;
            (size, size)
        };
        let end = out.position;
        let length = end - self.start;
        directory.record(
            op::CHUNK_INDEX,
            (DIRECTORY - 9 + map_size + codec.name().len()) as u64,
        )?;
        for field in [first, last, self.start, length] {
            directory.extend_from_slice(&field.to_le_bytes());
        }
        directory.extend_from_slice(&u32::try_from(map_size)?.to_le_bytes());
        for group in groups() {
            let id = group[0].channel.to_le_bytes();
            directory.extend_from_slice(&id);
            directory.extend_from_slice(&out.position.to_le_bytes());
            let bytes = u32::try_from(group.len() * 16)?;
            out.record(op::MESSAGE_INDEX, 6 + u64::from(bytes))?;
            out.write_all(&id)?;
            out.write_all(&bytes.to_le_bytes())?;
            for entry in group {
                out.write_all(&entry.time.to_le_bytes())?;
                out.write_all(&entry.offset.to_le_bytes())?;
            }
        }
        directory.extend_from_slice(&(out.position - end).to_le_bytes());
        directory.field(codec.name())?;
        directory.extend_from_slice(&encoded.to_le_bytes());
        directory.extend_from_slice(&size.to_le_bytes());
        entries.clear();
        Ok(())
    }

    /// Close the evidence section and stream the summary without cloning any index.
    pub(super) fn finish(
        mut self,
        completion: Vec<u8>,
        stop: Option<Vec<u8>>,
        profiles: Option<Vec<u8>>,
    ) -> Result<u64> {
        self.flush_chunk()?;
        let out = &mut self.out;
        let stop = stop
            .map(|bytes| out.attach(format::STORAGE, &bytes))
            .transpose()?;
        let profiles = profiles
            .map(|bytes| out.attach(format::PROFILES, &bytes))
            .transpose()?;
        let completion = out.attach(format::COMPLETION, &completion)?;
        let data_crc = out.crc.clone().finalize();
        out.record(op::DATA_END, 4)?;
        out.write_all(&data_crc.to_le_bytes())?;
        out.crc.reset();
        let summary = out.position;
        out.repeat(self.declarations)?;
        for a in [Some(self.manifest), stop, profiles, Some(completion)]
            .into_iter()
            .flatten()
        {
            out.record(
                op::ATTACHMENT_INDEX,
                48 + (a.name.len() + format::MEDIA.len()) as u64,
            )?;
            for field in [a.start, a.length, 0, 0, a.size] {
                out.write_all(&field.to_le_bytes())?;
            }
            out.field(a.name.as_bytes())?;
            out.field(format::MEDIA.as_bytes())?;
        }
        out.write_all(&self.index.directory)?;
        out.record(op::FOOTER, 20)?;
        out.write_all(&summary.to_le_bytes())?;
        out.write_all(&0u64.to_le_bytes())?;
        let crc = out.crc.clone().finalize();
        out.write_all(&crc.to_le_bytes())?;
        out.write_all(mcap::MAGIC)?;
        out.flush()?;
        Ok(out.position)
    }
}
