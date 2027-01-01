//! Incremental export from sealed replay evidence.
use crate::{format, Mcap};
use anyhow::{Context, Result};
use boomerang_replay::{evidence::FinalEvidence, RecordingBundle};
use facet::Facet;
use mcap::{records::MessageHeader, Attachment, Writer};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufWriter, Write},
    path::Path,
};

/// Append a protected attachment outside message chunks.
fn attach(writer: &mut Writer<BufWriter<File>>, name: &str, bytes: Vec<u8>) -> Result<()> {
    let mut data = format::digest(name, &bytes).to_vec();
    data.extend_from_slice(&bytes);
    writer.attach(&Attachment {
        name: name.into(),
        media_type: format::MEDIA.into(),
        log_time: 0,
        create_time: 0,
        data: data.into(),
    })?;
    Ok(())
}

impl Mcap {
    /// Create or replace a recording. Success requires a finalized summary and flushed output.
    pub fn write<C: Facet<'static>>(
        path: impl AsRef<Path>,
        bundle: &RecordingBundle<C>,
    ) -> Result<()> {
        let path = path.as_ref();
        let export = bundle.export()?;
        let manifest = export.manifest();
        let epoch = manifest.epoch;
        // MCAP 0.25 increments its u16 allocator after assigning each ID.
        anyhow::ensure!(
            manifest.streams.len() < usize::from(u16::MAX),
            "too many MCAP channels"
        );
        let bytes = manifest.encode()?;
        let mut writer = mcap::WriteOptions::new()
            .compression(None)
            .create(BufWriter::new(File::create(path)?))?;
        attach(&mut writer, format::MANIFEST, bytes)?;
        if let Some(parent) = bundle.parent_digest() {
            attach(&mut writer, format::PARENT, parent.to_vec())?;
        }
        if let Some(change) = bundle.override_evidence() {
            attach(&mut writer, format::OVERRIDE, change.encode()?)?;
        }
        let mut channels = BTreeMap::new();
        for stream in &manifest.streams {
            let schema = writer.add_schema(
                format::MESSAGE,
                format::SCHEMA,
                &format::schema(&stream.schema)?,
            )?;
            let id = writer.add_channel(
                schema,
                &stream.path,
                format::MESSAGE,
                &format::metadata(stream),
            )?;
            channels.insert(stream.point()?, (id, 0u64));
        }
        let mut buffer = Vec::new();
        let (completion, dependencies) = export.write_with_dependencies(|event| {
            let (id, count) = channels
                .get_mut(event.point)
                .context("missing MCAP channel")?;
            let offset =
                u64::try_from(event.tag.offset().as_nanos()).context("MCAP offset exceeds u64")?;
            let log_time = epoch
                .checked_add(offset)
                .context("MCAP timestamp overflow")?;
            let header = MessageHeader {
                channel_id: *id,
                sequence: u32::try_from(*count).context("MCAP sequence overflow")?,
                log_time,
                publish_time: log_time,
            };
            buffer.clear();
            buffer.extend_from_slice(&event.header());
            buffer.extend_from_slice(event.payload);
            writer.write_to_known_channel(&header, &buffer)?;
            *count += 1;
            Ok(())
        })?;
        if let Some(evidence) = dependencies {
            attach(&mut writer, format::DEPENDENCIES, evidence.encode()?)?;
        }
        match completion {
            FinalEvidence::Execution(end) => {
                attach(&mut writer, format::COMPLETION, end.encode()?)?
            }
            FinalEvidence::Scenario(end) => attach(&mut writer, format::SCENARIO, end.encode()?)?,
        }
        writer.finish()?;
        let mut output = writer.into_inner();
        output.flush()?;
        #[cfg(feature = "hosted-tracing")]
        if tracing::enabled!(target: "boomerang::replay", tracing::Level::INFO) {
            bundle.trace_summary(
                "flushed",
                path,
                output.get_ref().metadata().ok().map(|m| m.len()),
            );
        }
        Ok(())
    }
}
