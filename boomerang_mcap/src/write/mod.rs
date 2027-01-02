//! MCAP export for sealed histories and streaming executions.
use crate::{format, Compression, Mcap};
use anyhow::{ensure, Context, Result};
use boomerang_identity::ObservationPoint;
use boomerang_replay::{
    evidence::{Completion, Event, FinalEvidence, Manifest},
    streaming::{Destination, Writer},
    RecordingBundle,
};
use facet::Facet;
use mcap::records::{AttachmentHeader, MessageHeader};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};
use tempfile::{NamedTempFile, TempPath};

mod indexed;
mod limits;
use indexed::Indexed;

/// Deferred streaming output with a separate native index budget.
pub struct McapDestination {
    /// Absolute path for atomic publication.
    path: PathBuf,
    /// Heap capacity available for the channel map and native indexes.
    limit: usize,
    compression: Compression,
    limits: limits::Limits,
}

impl McapDestination {
    /// Limit the complete file size, including attachments and the summary.
    pub fn file_bytes(mut self, bytes: u64) -> Self {
        self.limits.cap = Some(bytes);
        self
    }

    /// Request orderly shutdown before the destination reaches this free space floor.
    pub fn free_space_floor(mut self, bytes: u64) -> Self {
        self.limits.floor = bytes;
        self
    }

    /// Select the codec for streaming writes.
    pub fn compression(mut self, compression: Compression) -> Self {
        self.compression = compression;
        self
    }

    /// Reserve up to this many index bytes. The default is 16 MiB.
    pub fn index_bytes(mut self, bytes: usize) -> Self {
        self.limit = bytes;
        self
    }
}

impl From<McapDestination> for Destination {
    fn from(options: McapDestination) -> Self {
        let destination = options.path;
        Destination::new(destination.display().to_string(), move |manifest| {
            let index = indexed::Index::reserve(manifest, options.limit)?;
            let directory = destination
                .parent()
                .context("missing MCAP destination directory")?;
            let mut limits = options.limits;
            limits.start(directory)?;
            let (file, temporary) = NamedTempFile::new_in(directory)?.into_parts();
            let container = Indexed::start(file, manifest, index, options.compression, limits.cap)?;
            Ok(Box::new(Staged {
                manifest: blake3::hash(&manifest.encode()?),
                profiles: None,
                stop: None,
                container,
                limits,
                temporary,
                destination,
            }))
        })
    }
}

impl Mcap {
    /// Select a streaming destination. Execution replaces the file only after successful completion.
    pub fn create(path: impl AsRef<Path>) -> Result<McapDestination> {
        let path = path.as_ref();
        ensure!(
            path.file_name().is_some() && !path.is_dir(),
            "expected an MCAP file path"
        );
        Ok(McapDestination {
            path: std::path::absolute(path)?,
            limit: 16 << 20,
            compression: Compression::None,
            limits: Default::default(),
        })
    }

    /// Create or replace a recording. Success requires a finalized summary and flushed output.
    pub fn write<C: Facet<'static>>(
        path: impl AsRef<Path>,
        bundle: &RecordingBundle<C>,
    ) -> Result<()> {
        let path = path.as_ref();
        let export = bundle.export()?;
        let stop = bundle
            .storage_stop()
            .map(|reason| -> Result<_> { Ok((reason, blake3::hash(&export.manifest().encode()?))) })
            .transpose()?;
        let mut container = Container::start(
            export.manifest(),
            || File::create(path),
            bundle.parent_digest(),
            bundle
                .override_evidence()
                .map(|change| change.encode())
                .transpose()?,
        )?;
        let (completion, dependencies) =
            export.write_with_dependencies(|event| container.write(event))?;
        if let Some((reason, manifest)) = stop {
            let FinalEvidence::Execution(end) = &completion else {
                anyhow::bail!("storage stop requires execution");
            };
            container.attach(
                format::STORAGE,
                format::storage(reason, manifest, &end.encode()?),
            )?;
        }
        if let Some(evidence) = dependencies {
            if bundle.profiles().is_empty() {
                container.attach(format::DEPENDENCIES, evidence.encode()?)?;
            } else {
                container.attach(
                    format::PROFILES,
                    boomerang_codec::encode_bounded(
                        &(bundle.profiles().clone(), evidence),
                        64 << 20,
                    )?,
                )?;
            }
        }
        match completion {
            FinalEvidence::Execution(end) => container.attach(format::COMPLETION, end.encode()?)?,
            FinalEvidence::Scenario(end) => container.attach(format::SCENARIO, end.encode()?)?,
        }
        let _file = container.finish()?;
        #[cfg(feature = "hosted-tracing")]
        if tracing::enabled!(target: "boomerang::replay", tracing::Level::INFO) {
            bundle.trace_summary("flushed", path, _file.metadata().ok().map(|m| m.len()));
        }
        Ok(())
    }
}

/// Dropping an unfinished execution closes the writer before removing its temporary file.
struct Staged {
    limits: limits::Limits,
    manifest: blake3::Hash,
    profiles: Option<Vec<u8>>,
    stop: Option<boomerang_replay::streaming::StoragePressure>,
    container: Indexed,
    temporary: TempPath,
    destination: PathBuf,
}

impl Writer for Staged {
    fn write(&mut self, event: Event<'_>) -> Result<()> {
        self.container.write(event)
    }

    fn file_limit(&self) -> Option<u64> {
        self.limits.cap
    }

    fn pressure(
        &mut self,
        queue_bytes: usize,
    ) -> Result<Option<boomerang_replay::streaming::StoragePressure>> {
        let (extent, pending) = self.container.extent();
        self.limits.pressure(
            self.destination
                .parent()
                .context("missing recording directory")?,
            extent,
            pending,
            queue_bytes,
        )
    }

    fn peak_index_bytes(&self) -> usize {
        self.container.reserved()
    }

    fn profiles(
        &mut self,
        profiles: boomerang_replay::streaming::Profiles,
        graph: boomerang_replay::evidence::DependencyEvidence,
    ) -> Result<()> {
        self.profiles = Some(boomerang_codec::encode_bounded(
            &(profiles, graph),
            64 << 20,
        )?);
        Ok(())
    }
    fn storage_stop(&mut self, reason: boomerang_replay::streaming::StoragePressure) -> Result<()> {
        self.stop = Some(reason);
        Ok(())
    }
    fn publish(self: Box<Self>, completion: &Completion) -> Result<u64> {
        let completion = completion.encode()?;
        let stop = self
            .stop
            .map(|reason| format::storage(reason, self.manifest, &completion));
        let bytes = self.container.finish(completion, stop, self.profiles)?;
        self.temporary
            .persist(&self.destination)
            .map_err(|error| error.error)
            .with_context(|| format!("cannot publish {}", self.destination.display()))?;
        Ok(bytes)
    }
}

/// Sealed export uses the standard MCAP writer.
struct Container {
    writer: mcap::Writer<BufWriter<File>>,
    channels: BTreeMap<ObservationPoint, (u16, u64)>,
    epoch: u64,
    buffer: Vec<u8>,
}

impl Container {
    fn start(
        manifest: &Manifest,
        create: impl FnOnce() -> std::io::Result<File>,
        parent: Option<[u8; 32]>,
        change: Option<Vec<u8>>,
    ) -> Result<Self> {
        // MCAP increments its u16 allocator after assigning each ID.
        ensure!(
            manifest.streams.len() < usize::from(u16::MAX),
            "too many MCAP channels"
        );
        let bytes = manifest.encode()?;
        let mut container = Self {
            writer: mcap::WriteOptions::new()
                .compression(None)
                .use_chunks(true)
                .create(BufWriter::with_capacity(8192, create()?))?,
            channels: BTreeMap::new(),
            epoch: manifest.epoch,
            buffer: Vec::new(),
        };
        container.attach(format::MANIFEST, bytes)?;
        if let Some(parent) = parent {
            container.attach(format::PARENT, parent.to_vec())?;
        }
        if let Some(change) = change {
            container.attach(format::OVERRIDE, change)?;
        }
        for stream in &manifest.streams {
            let schema = container.writer.add_schema(
                format::MESSAGE,
                format::SCHEMA,
                &format::schema(&stream.schema)?,
            )?;
            let id = container.writer.add_channel(
                schema,
                &stream.path,
                format::MESSAGE,
                &format::metadata(stream),
            )?;
            container.channels.insert(stream.point()?, (id, 0));
        }
        Ok(container)
    }

    fn write(&mut self, event: Event<'_>) -> Result<()> {
        let (id, count) = self
            .channels
            .get_mut(event.point)
            .context("missing MCAP channel")?;
        let offset =
            u64::try_from(event.tag.offset().as_nanos()).context("MCAP offset exceeds u64")?;
        let log_time = self
            .epoch
            .checked_add(offset)
            .context("MCAP timestamp overflow")?;
        let header = MessageHeader {
            channel_id: *id,
            sequence: u32::try_from(*count).context("MCAP sequence overflow")?,
            log_time,
            publish_time: log_time,
        };
        let prefix = event.header();
        self.buffer.clear();
        self.buffer
            .try_reserve_exact(prefix.len() + event.payload.len())?;
        self.buffer.extend_from_slice(&prefix);
        self.buffer.extend_from_slice(event.payload);
        self.writer.write_to_known_channel(&header, &self.buffer)?;
        *count += 1;
        Ok(())
    }

    fn attach(&mut self, name: &str, bytes: Vec<u8>) -> Result<()> {
        let digest = format::digest(name, &bytes);
        self.writer.start_attachment(
            u64::try_from(digest.len() + bytes.len())?,
            AttachmentHeader {
                name: name.into(),
                media_type: format::MEDIA.into(),
                log_time: 0,
                create_time: 0,
            },
        )?;
        self.writer.put_attachment_bytes(&digest)?;
        self.writer.put_attachment_bytes(&bytes)?;
        self.writer.finish_attachment()?;
        Ok(())
    }

    fn finish(mut self) -> Result<File> {
        self.writer.finish()?;
        let mut output = self.writer.into_inner();
        output.flush()?;
        Ok(output.into_inner()?)
    }
}
