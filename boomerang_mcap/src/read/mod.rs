//! Sequential validation of the v1 writer profile.
use crate::{format, Compression, Mcap};
mod directory;
mod stream;
use anyhow::{bail, ensure, Context, Result};
use boomerang_replay::streaming::{Profiles, StoragePressure};
use boomerang_replay::{
    evidence::{
        Completion, DependencyEvidence, Encoded, Event, FinalEvidence, Import, Inspect, Inspection,
        Manifest, OverrideEvidence, Scan, ScenarioCompletion,
    },
    Declarations, RecordingBundle,
};
use boomerang_runtime::time::Tag;
use directory::Directory;
use facet::Facet;
use mcap::records::op;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{BufReader, Read},
    path::Path,
    time::Duration,
};
pub use stream::StreamingRecording;

/// An open file. Only a successful load establishes complete recording evidence.
pub struct Reader {
    /// Open input for sequential validation.
    input: BufReader<File>,
    buffer_bytes: Option<usize>,
    index_bytes: Option<usize>,
    /// Retain the supplied name only when the subscriber requests metadata.
    #[cfg(feature = "hosted-tracing")]
    path: Option<std::path::PathBuf>,
}

/// Validated recording metadata and identity of its container.
pub struct FileInspection {
    /// Declared profile names and their selected paths.
    pub profiles: Profiles,
    /// Validated external stop cause at the execution boundary.
    pub storage_stop: Option<StoragePressure>,
    /// File length in bytes.
    pub bytes: u64,
    /// BLAKE3 digest of the validated bytes.
    pub digest: [u8; 32],
    /// Logical evidence independent of MCAP.
    pub recording: Inspection,
}

impl Mcap {
    /// Validate the whole recording and optionally list occurrences at one canonical port path.
    pub fn inspect(path: impl AsRef<Path>, stream: Option<&str>) -> Result<FileInspection> {
        let path = path.as_ref();
        Self::open(path)
            .and_then(|mut reader| {
                let ((recording, storage_stop, profiles), digest) = reader.with_digest(|file| {
                    Reader::validate(
                        file,
                        |manifest| Inspect::new(manifest, stream),
                        Inspect::push,
                        None,
                        |inspect, end, parent, change, dependencies, stop, profiles| {
                            Ok((
                                inspect.finish(end, parent, change, dependencies)?,
                                stop,
                                profiles,
                            ))
                        },
                    )
                })?;
                let bytes = reader.input.get_ref().metadata()?.len();
                Ok(FileInspection {
                    profiles,
                    storage_stop,
                    bytes,
                    digest,
                    recording,
                })
            })
            .with_context(|| format!("cannot inspect recording {}", path.display()))
    }

    /// Open a recording for sequential validation.
    pub fn open(path: impl AsRef<Path>) -> Result<Reader> {
        let path = path.as_ref();
        Ok(Reader {
            input: BufReader::new(File::open(path)?),
            index_bytes: None,
            buffer_bytes: None,
            #[cfg(feature = "hosted-tracing")]
            path: tracing::enabled!(target: "boomerang::replay", tracing::Level::INFO)
                .then(|| path.to_owned()),
        })
    }
}

/// Allow one 64 MiB canonical payload plus chunk overhead.
const LIMIT: usize = 128 * 1024 * 1024;

/// Borrow a field only after checking the enclosing record.
fn take<'a>(bytes: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (field, rest) = bytes.split_at_checked(n).context("truncated MCAP field")?;
    *bytes = rest;
    Ok(field)
}

fn fixed<const N: usize>(bytes: &mut &[u8]) -> Result<[u8; N]> {
    Ok(take(bytes, N)?.try_into()?)
}

fn field<'a>(bytes: &mut &'a [u8]) -> Result<&'a [u8]> {
    let n = u32::from_le_bytes(fixed(bytes)?);
    take(bytes, n.try_into()?)
}

fn long_field<'a>(bytes: &mut &'a [u8]) -> Result<&'a [u8]> {
    let n = u64::from_le_bytes(fixed(bytes)?);
    take(bytes, n.try_into()?)
}

fn attachment_name(mut body: &[u8]) -> Result<&str> {
    let _times = fixed::<16>(&mut body)?;
    Ok(std::str::from_utf8(field(&mut body)?)?)
}

fn attachment<'a>(mut body: &'a [u8], name: &str) -> Result<&'a [u8]> {
    let raw = body;
    ensure!(
        fixed::<16>(&mut body)? == [0; 16]
            && field(&mut body)? == name.as_bytes()
            && field(&mut body)? == format::MEDIA.as_bytes(),
        "incompatible evidence attachment, expected {name}"
    );
    let mut data = long_field(&mut body)?;
    let crc = u32::from_le_bytes(fixed(&mut body)?);
    ensure!(
        body.is_empty() && crc == crc32fast::hash(&raw[..raw.len() - 4]),
        "corrupt attachment CRC"
    );
    let digest = fixed::<32>(&mut data)?;
    ensure!(
        digest == format::digest(name, data),
        "corrupt {name} digest"
    );
    Ok(data)
}

/// Data section declarations and content hashes for checking summary copies.
#[derive(Default)]
struct Catalog {
    schemas: BTreeMap<u16, blake3::Hash>,
    channels: BTreeMap<u16, (usize, u64)>,
    copies: BTreeMap<(u8, u16), blake3::Hash>,
    selected: BTreeSet<usize>,
}

impl Catalog {
    /// Check a declaration or pass one validated envelope to the evidence consumer.
    fn record(
        &mut self,
        opcode: u8,
        mut body: &[u8],
        manifest: &Manifest,
        push: &mut impl FnMut(Event<'_>) -> Result<()>,
    ) -> Result<()> {
        let raw = body;
        let id = u16::from_le_bytes(fixed(&mut body)?);
        if opcode == op::MESSAGE {
            let (index, count) = self.channels.get_mut(&id).context("unknown MCAP channel")?;
            *count += 1;
            let index = *index;
            let point = manifest.streams[index].point()?;
            let _sequence = fixed::<4>(&mut body)?;
            let log = u64::from_le_bytes(fixed(&mut body)?);
            let publish = u64::from_le_bytes(fixed(&mut body)?);
            ensure!(
                fixed::<1>(&mut body)? == [1],
                "incompatible envelope version"
            );
            let offset = u64::try_from(u128::from_le_bytes(fixed(&mut body)?))?;
            ensure!(
                manifest.epoch.checked_add(offset) == Some(log) && publish == log,
                "corrupt event timestamp"
            );
            let tag = Tag::new(
                Duration::from_nanos(offset),
                u64::from_le_bytes(fixed(&mut body)?),
            );
            let ordinal = u64::from_le_bytes(fixed(&mut body)?);
            return push(Event {
                point: &point,
                tag,
                ordinal,
                payload: body,
            });
        }
        ensure!(
            self.copies
                .insert((opcode, id), blake3::hash(raw))
                .is_none(),
            "duplicate MCAP declaration"
        );
        match opcode {
            op::SCHEMA => {
                ensure!(
                    id != 0
                        && self.schemas.len() < manifest.streams.len()
                        && field(&mut body)? == format::MESSAGE.as_bytes()
                        && field(&mut body)? == format::SCHEMA.as_bytes(),
                    "incompatible MCAP schema"
                );
                self.schemas.insert(id, blake3::hash(field(&mut body)?));
            }
            op::CHANNEL => {
                let schema = u16::from_le_bytes(fixed(&mut body)?);
                let path = field(&mut body)?;
                ensure!(
                    field(&mut body)? == format::MESSAGE.as_bytes(),
                    "incompatible message encoding"
                );
                let mut fields = field(&mut body)?;
                let mut metadata = BTreeMap::new();
                while !fields.is_empty() {
                    ensure!(
                        metadata.len() < 8
                            && metadata
                                .insert(
                                    std::str::from_utf8(field(&mut fields)?)?.to_owned(),
                                    std::str::from_utf8(field(&mut fields)?)?.to_owned()
                                )
                                .is_none(),
                        "corrupt channel metadata"
                    );
                }
                let index = manifest
                    .streams
                    .iter()
                    .position(|s| s.path.as_bytes() == path && format::metadata(s) == metadata)
                    .context("incompatible MCAP channel")?;
                ensure!(self.selected.insert(index), "duplicate stream declaration");
                let expected = format::schema(&manifest.streams[index].schema)?;
                ensure!(
                    self.schemas.get(&schema) == Some(&blake3::hash(&expected)),
                    "incompatible payload schema"
                );
                self.channels.insert(id, (index, 0));
            }
            _ => bail!("unexpected MCAP data record"),
        }
        ensure!(body.is_empty(), "trailing MCAP declaration bytes");
        Ok(())
    }
}

/// Decode each chunk once. Directory validation retains records until all indexes arrive.
struct Chunk {
    first: u64,
    last: u64,
    codec: Compression,
    encoded: usize,
    crc: u32,
    records: Vec<u8>,
}

fn decode_chunk(mut body: &[u8]) -> Result<Chunk> {
    let first = u64::from_le_bytes(fixed(&mut body)?);
    let last = u64::from_le_bytes(fixed(&mut body)?);
    let size = usize::try_from(u64::from_le_bytes(fixed(&mut body)?))?;
    let crc = u32::from_le_bytes(fixed(&mut body)?);
    let codec = Compression::parse(field(&mut body)?)?;
    let data = long_field(&mut body)?;
    ensure!(body.is_empty(), "trailing bytes in MCAP chunk");
    let records = codec.decode(data, size, crc)?;
    Ok(Chunk {
        first,
        last,
        codec,
        encoded: data.len(),
        crc,
        records,
    })
}

/// Track physical offsets and CRCs independently of optional message indexes.
struct Section {
    offset: u64,
    crc: crc32fast::Hasher,
    body: Vec<u8>,
    index_limit: usize,
}

impl Section {
    fn next(&mut self, reader: &mut impl Read) -> Result<u8> {
        let mut header = [0; 9];
        reader.read_exact(&mut header)?;
        let opcode = header[0];
        let len = usize::try_from(u64::from_le_bytes(header[1..].try_into()?))?;
        ensure!(len <= LIMIT, "MCAP record exceeds 128 MiB");
        if matches!(
            opcode,
            op::MESSAGE_INDEX
                | op::CHUNK_INDEX
                | op::ATTACHMENT_INDEX
                | op::STATISTICS
                | op::SUMMARY_OFFSET
        ) {
            ensure!(
                len <= self.index_limit,
                "MCAP navigation record exceeds index_bytes scratch"
            );
        }
        if self.body.capacity() < len {
            self.body = Vec::new();
            self.body.try_reserve_exact(len)?;
        }
        self.body.resize(len, 0);
        reader.read_exact(&mut self.body)?;
        self.offset = self
            .offset
            .checked_add(u64::try_from(len + 9)?)
            .context("file offset overflow")?;
        match opcode {
            op::DATA_END => {
                ensure!(
                    len == 4 && self.body == self.crc.clone().finalize().to_le_bytes(),
                    "corrupt data section CRC"
                );
                self.crc.reset();
            }
            op::FOOTER => {
                ensure!(len == 20, "invalid footer length");
                self.crc.update(&header);
                self.crc.update(&self.body[..16]);
                ensure!(
                    self.body[16..] == self.crc.clone().finalize().to_le_bytes(),
                    "corrupt summary CRC"
                );
            }
            _ => {
                self.crc.update(&header);
                self.crc.update(&self.body);
            }
        }
        Ok(opcode)
    }
}

/// Hash only bytes consumed by the validator.
struct DigestReader<'a> {
    input: &'a mut BufReader<File>,
    hash: blake3::Hasher,
}

impl Read for DigestReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let count = self.input.read(buf)?;
        self.hash.update(&buf[..count]);
        Ok(count)
    }
}

impl Reader {
    /// Validate the container and import its complete histories under the current declaration.
    pub fn load<C: Facet<'static>>(
        mut self,
        app: &impl Declarations,
    ) -> Result<RecordingBundle<C>> {
        self.eager()?;
        let bundle =
            Self::import(&mut self.input, app).context("invalid MCAP recording evidence")?;
        #[cfg(feature = "hosted-tracing")]
        self.trace_load(&bundle);
        Ok(bundle)
    }

    /// Load evidence and return the BLAKE3 digest of the entire validated file.
    pub fn load_with_digest<C: Facet<'static>>(
        mut self,
        app: &impl Declarations,
    ) -> Result<(RecordingBundle<C>, [u8; 32])> {
        self.eager()?;
        let (bundle, digest) = self
            .with_digest(|file| Self::import(file, app))
            .context("invalid MCAP recording evidence")?;
        #[cfg(feature = "hosted-tracing")]
        self.trace_load(&bundle);
        Ok((bundle, digest))
    }

    /// Inspect the validated file descriptor even if the path now refers to another file.
    #[cfg(feature = "hosted-tracing")]
    fn trace_load<C>(&self, bundle: &RecordingBundle<C>) {
        if let Some(path) = &self.path {
            bundle.trace_summary(
                "read",
                path,
                self.input.get_ref().metadata().ok().map(|m| m.len()),
            );
        }
    }

    /// Collect encoded evidence and the digest of the same validated bytes.
    pub(crate) fn scan(mut self, retain: &[usize]) -> Result<(Encoded, [u8; 32])> {
        self.with_digest(|file| {
            Self::validate(
                file,
                |manifest| Scan::new(manifest, retain),
                Scan::push,
                None,
                |scan, end, parent, _, dependencies, stop, _| {
                    let mut result = scan.finish_with_dependencies(end, parent, dependencies)?;
                    result.storage_stop = stop;
                    Ok(result)
                },
            )
        })
        .context("invalid MCAP recording evidence")
    }

    /// Hash the entire file while the validator consumes it through EOF.
    fn with_digest<T>(
        &mut self,
        validate: impl FnOnce(&mut DigestReader<'_>) -> Result<T>,
    ) -> Result<(T, [u8; 32])> {
        let mut file = DigestReader {
            input: &mut self.input,
            hash: blake3::Hasher::new(),
        };
        let evidence = validate(&mut file)?;
        Ok((evidence, *file.hash.finalize().as_bytes()))
    }

    /// Restore typed histories and retain optional lineage.
    fn import<C: Facet<'static>>(
        file: &mut impl Read,
        app: &impl Declarations,
    ) -> Result<RecordingBundle<C>> {
        Self::validate(
            file,
            |manifest| Import::<C>::new(app, manifest),
            Import::push,
            None,
            |import, end, parent, change, dependencies, stop, profiles| {
                import
                    .with_storage_evidence(stop, profiles)
                    .with_override_evidence(change)
                    .finish_with_dependencies(end, parent, dependencies)
            },
        )
    }

    /// Share container checks across typed and encoded consumers.
    fn validate<S, T>(
        file: &mut impl Read,
        start: impl FnOnce(&Manifest) -> Result<S>,
        mut push: impl FnMut(&mut S, Event<'_>) -> Result<()>,
        mut directory: Option<&mut Directory>,
        finish: impl FnOnce(
            S,
            FinalEvidence,
            Option<[u8; 32]>,
            Option<OverrideEvidence>,
            Option<DependencyEvidence>,
            Option<StoragePressure>,
            Profiles,
        ) -> Result<T>,
    ) -> Result<T> {
        let mut magic = [0; 8];
        file.read_exact(&mut magic)?;
        ensure!(magic == mcap::MAGIC, "invalid MCAP magic");
        let mut section = Section {
            offset: 8,
            crc: crc32fast::Hasher::new(),
            body: Vec::new(),
            index_limit: directory.as_ref().map_or(LIMIT, |d| d.scratch),
        };
        section.crc.update(&magic);
        ensure!(section.next(file)? == op::HEADER, "missing MCAP header");
        let mut header = section.body.as_slice();
        ensure!(field(&mut header)?.is_empty(), "unsupported MCAP profile");
        let _library = std::str::from_utf8(field(&mut header)?)?;
        ensure!(
            header.is_empty() && section.next(file)? == op::ATTACHMENT,
            "missing manifest"
        );
        if let Some(d) = &mut directory {
            d.attachment(&section)?;
        }
        let manifest = Manifest::decode(attachment(&section.body, format::MANIFEST)?)?;
        // Channel schemas pass through format::schema. Configuration has no MCAP channel.
        serde_json::from_slice::<serde_json::Value>(&manifest.schema.description)
            .context("invalid configuration schema JSON")?;
        let mut state = start(&manifest)?;
        let mut emit = |event: Event<'_>| push(&mut state, event);
        let mut catalog = Catalog::default();
        let mut opcode = section.next(file)?;
        let mut parent = None;
        if opcode == op::ATTACHMENT && attachment_name(&section.body)? == format::PARENT {
            if let Some(d) = &mut directory {
                d.attachment(&section)?;
            }
            let bytes = attachment(&section.body, format::PARENT)?;
            parent = Some(bytes.try_into().context("invalid parent digest length")?);
            opcode = section.next(file)?;
        }
        let mut change = None;
        if opcode == op::ATTACHMENT && attachment_name(&section.body)? == format::OVERRIDE {
            if let Some(d) = &mut directory {
                d.attachment(&section)?;
            }
            let evidence = OverrideEvidence::decode(attachment(&section.body, format::OVERRIDE)?)?;
            ensure!(
                evidence.schema.encoding == 1,
                "incompatible override encoding"
            );
            serde_json::from_slice::<serde_json::Value>(&evidence.schema.description)
                .context("invalid override schema JSON")?;
            change = Some(evidence);
            opcode = section.next(file)?;
        }
        let mut dependencies = None;
        let mut storage = None;
        let mut profiles = Vec::new();
        let completion = loop {
            if let Some(d) = &mut directory {
                if opcode != op::CHUNK {
                    d.data(opcode, &section, &catalog)?;
                }
            }
            let body = &section.body;
            match opcode {
                op::ATTACHMENT => {
                    let name = attachment_name(body)?;
                    if name == format::STORAGE {
                        let bytes = attachment(body, name)?;
                        ensure!(bytes.len() == 65, "invalid storage evidence");
                        storage = Some(bytes.to_vec());
                        opcode = section.next(file)?;
                        ensure!(
                            opcode == op::ATTACHMENT
                                && matches!(
                                    attachment_name(&section.body)?,
                                    format::DEPENDENCIES | format::PROFILES | format::COMPLETION
                                ),
                            "invalid storage evidence order"
                        );
                        continue;
                    }
                    if matches!(name, format::DEPENDENCIES | format::PROFILES) {
                        let bytes = attachment(body, name)?;
                        dependencies = Some(if name == format::PROFILES {
                            let (membership, graph): (Profiles, DependencyEvidence) =
                                boomerang_codec::decode(bytes)?;
                            boomerang_replay::streaming::check_profiles(&membership, &manifest)?;
                            profiles = membership;
                            graph
                        } else {
                            DependencyEvidence::decode(bytes)?
                        });
                        opcode = section.next(file)?;
                        ensure!(
                            opcode == op::ATTACHMENT
                                && attachment_name(&section.body)? == format::COMPLETION,
                            "dependency evidence requires one execution completion"
                        );
                        continue;
                    }
                    break match name {
                        format::COMPLETION => {
                            FinalEvidence::Execution(Completion::decode(attachment(body, name)?)?)
                        }
                        format::SCENARIO => FinalEvidence::Scenario(ScenarioCompletion::decode(
                            attachment(body, name)?,
                        )?),
                        _ => bail!("unexpected completion attachment"),
                    };
                }
                op::DATA_END => bail!("incomplete recording: missing completion"),
                op::CHUNK => {
                    let chunk = decode_chunk(body)?;
                    let mut data = chunk.records.as_slice();
                    while !data.is_empty() {
                        let [kind] = fixed(&mut data)?;
                        catalog.record(kind, long_field(&mut data)?, &manifest, &mut emit)?;
                    }
                    if let Some(d) = &mut directory {
                        d.chunk(section.offset - body.len() as u64 - 9, chunk)?;
                    }
                }
                op::MESSAGE_INDEX => (),
                _ => catalog.record(opcode, body, &manifest, &mut emit)?,
            }
            opcode = section.next(file)?;
        };
        ensure!(
            section.next(file)? == op::DATA_END,
            "completion must end the data section"
        );
        ensure!(
            catalog.channels.len() == manifest.streams.len(),
            "missing MCAP channel"
        );
        let summary = section.offset;
        let mut offsets = None;
        loop {
            let position = section.offset;
            let opcode = section.next(file)?;
            let mut body = section.body.as_slice();
            if let Some(d) = &mut directory {
                d.check_summary(opcode, position, body, &catalog)?;
            }
            match opcode {
                op::SCHEMA | op::CHANNEL => {
                    let digest = blake3::hash(body);
                    let id = u16::from_le_bytes(fixed(&mut body)?);
                    ensure!(
                        catalog.copies.remove(&(opcode, id)) == Some(digest),
                        "inconsistent summary declaration"
                    );
                }
                op::SUMMARY_OFFSET => {
                    offsets.get_or_insert(position);
                }
                op::CHUNK_INDEX | op::STATISTICS | op::ATTACHMENT_INDEX => (),
                op::FOOTER => {
                    ensure!(
                        u64::from_le_bytes(fixed(&mut body)?) == summary
                            && u64::from_le_bytes(fixed(&mut body)?) == offsets.unwrap_or(0),
                        "invalid summary offsets"
                    );
                    break;
                }
                _ => bail!("unexpected summary record"),
            }
        }
        file.read_exact(&mut magic)?;
        ensure!(
            magic == mcap::MAGIC && file.read(&mut [0])? == 0,
            "invalid MCAP end magic or trailing bytes"
        );
        ensure!(
            change.is_none() || matches!(completion, FinalEvidence::Execution(_)),
            "scenario cannot have an override"
        );
        if let Some(d) = directory {
            ensure!(catalog.copies.is_empty(), "missing summary declaration");
            d.finish()?;
        }
        let stop = storage
            .map(|bytes| -> Result<_> {
                let FinalEvidence::Execution(end) = &completion else {
                    bail!("storage stop requires execution");
                };
                let reason = match bytes[0] {
                    1 => StoragePressure::FileLimit,
                    2 => StoragePressure::FreeSpace,
                    _ => bail!("unknown storage stop"),
                };
                ensure!(
                    end.graceful
                        && bytes
                            == format::storage(
                                reason,
                                blake3::hash(&manifest.encode()?),
                                &end.encode()?
                            ),
                    "invalid storage stop evidence"
                );
                Ok(reason)
            })
            .transpose()?;
        finish(
            state,
            completion,
            parent,
            change,
            dependencies,
            stop,
            profiles,
        )
    }
}
