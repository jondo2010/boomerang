//! Bind native navigation to the exact bytes accepted during preflight.
use super::*;

#[derive(Clone, Copy, Default)]
pub(super) struct Entry {
    pub offset: u64,
    pub size: usize,
    pub encoded: usize,
    pub codec: Compression,
    pub crc: u32,
    pub stream: Option<usize>,
    pub channel: u16,
    pub index: u64,
    pub length: usize,
    pub index_crc: u32,
    pub first: u64,
    pub last: u64,
    pub mapped: bool,
}

pub(super) struct Directory {
    pub entries: Vec<Entry>,
    pub scratch: usize,
    pub chunk: Vec<u8>,
    start: usize,
    remaining: usize,
    checked: usize,
    attachments: [Option<(u64, u64, blake3::Hash, u64)>; 6],
    attachment_count: usize,
    groups: [Option<(u8, u64, u64)>; 5],
    offsets: bool,
    chunks: u32,
}

fn number(bytes: &mut &[u8]) -> Result<u64> {
    Ok(u64::from_le_bytes(fixed(bytes)?))
}

impl Directory {
    pub fn new(limit: usize) -> Result<Self> {
        let limit = limit
            .checked_sub(size_of::<Self>())
            .context("index_bytes cannot hold summary metadata")?;
        let scratch = (limit / 2).min(2 << 20);
        let capacity = (limit - scratch) / size_of::<Entry>();
        ensure!(
            capacity > 0,
            "index_bytes cannot hold a chunk directory entry"
        );
        let mut entries = Vec::new();
        entries.try_reserve_exact(capacity)?;
        Ok(Self {
            entries,
            scratch,
            chunk: Vec::new(),
            start: 0,
            remaining: 0,
            checked: 0,
            attachments: [None; 6],
            attachment_count: 0,
            groups: [None; 5],
            offsets: false,
            chunks: 0,
        })
    }

    fn add(&mut self, entry: Entry) -> Result<()> {
        ensure!(
            self.entries.len() < self.entries.capacity(),
            "MCAP directory exhausted, increase index_bytes"
        );
        self.entries.push(entry);
        Ok(())
    }

    pub fn data(&mut self, op: u8, section: &Section, catalog: &Catalog) -> Result<()> {
        let mut body = section.body.as_slice();
        let offset = section.offset - body.len() as u64 - 9;
        if op == op::MESSAGE_INDEX {
            ensure!(self.remaining != 0, "unexpected MCAP message index");
            let id = u16::from_le_bytes(fixed(&mut body)?);
            let mut list = field(&mut body)?;
            ensure!(
                body.is_empty() && !list.is_empty(),
                "invalid message index length"
            );
            let mut row = self.entries[self.start];
            ensure!(
                !self.entries[self.start..]
                    .iter()
                    .any(|r| r.stream.is_some() && r.channel == id),
                "duplicate message index"
            );
            // Scan actual record boundaries. Offsets into arbitrary payload bytes never qualify.
            let records = self.chunk.as_slice();
            let mut data = records;
            while !data.is_empty() {
                let position = (records.len() - data.len()) as u64;
                let [kind] = fixed(&mut data)?;
                let mut msg = long_field(&mut data)?;
                if kind == op::MESSAGE && u16::from_le_bytes(fixed(&mut msg)?) == id {
                    take(&mut msg, 4)?;
                    ensure!(
                        number(&mut list)? == number(&mut msg)? && number(&mut list)? == position,
                        "inconsistent MCAP message index for channel {id}"
                    );
                    self.remaining = self
                        .remaining
                        .checked_sub(1)
                        .context("extra message index")?;
                }
            }
            ensure!(list.is_empty(), "extra MCAP message index entries");
            row.stream = Some(
                catalog
                    .channels
                    .get(&id)
                    .context("unknown indexed channel")?
                    .0,
            );
            row.channel = id;
            row.index = offset;
            row.length = section.body.len();
            row.index_crc = crc32fast::hash(&section.body);
            if self.entries[self.start].stream.is_none() {
                self.entries[self.start] = row;
            } else {
                self.add(row)?;
            }
            return Ok(());
        }
        ensure!(self.remaining == 0, "missing MCAP message indexes");
        ensure!(op != op::MESSAGE, "streaming requires indexed MCAP chunks");
        if op == op::ATTACHMENT {
            self.attachment(section)?;
        }
        Ok(())
    }

    pub fn chunk(&mut self, offset: u64, chunk: Chunk) -> Result<()> {
        ensure!(self.remaining == 0, "missing MCAP message indexes");
        self.chunks += 1;
        self.start = self.entries.len();
        let Chunk {
            first,
            last,
            codec,
            encoded,
            crc,
            records,
        } = chunk;
        let size = records.len();
        self.chunk = records;
        let mut data = self.chunk.as_slice();
        let mut range = (u64::MAX, 0);
        while !data.is_empty() {
            let [kind] = fixed(&mut data)?;
            let mut record = long_field(&mut data)?;
            if kind == op::MESSAGE {
                take(&mut record, 6)?;
                let log = number(&mut record)?;
                range = (range.0.min(log), range.1.max(log));
                self.remaining += 1;
            }
        }
        ensure!(
            if self.remaining == 0 {
                (first, last) == (0, 0)
            } else {
                range == (first, last)
            },
            "incorrect MCAP chunk time range"
        );
        self.add(Entry {
            offset,
            size,
            encoded,
            codec,
            crc,
            first,
            last,
            ..Default::default()
        })
    }

    pub fn summary(&mut self, mut body: &[u8]) -> Result<()> {
        let start = self.checked;
        let row = *self.entries.get(start).context("extra MCAP chunk index")?;
        let size = row.size as u64;
        ensure!(
            number(&mut body)? == row.first
                && number(&mut body)? == row.last
                && number(&mut body)? == row.offset
                && number(&mut body)? == row.encoded as u64 + 49 + row.codec.name().len() as u64,
            "inconsistent MCAP chunk index"
        );
        let mut total = 0;
        while let Some(entry) = self
            .entries
            .get(self.checked)
            .filter(|e| e.offset == row.offset)
        {
            if entry.stream.is_some() {
                total += entry.length as u64 + 9;
            }
            self.checked += 1;
        }
        let rows = &mut self.entries[start..self.checked];
        let mut map = field(&mut body)?;
        while !map.is_empty() {
            let id = u16::from_le_bytes(fixed(&mut map)?);
            let offset = number(&mut map)?;
            let entry = rows
                .iter_mut()
                .find(|e| e.stream.is_some() && e.channel == id && e.index == offset && !e.mapped)
                .context("invalid MCAP channel index offset")?;
            entry.mapped = true;
        }
        ensure!(
            rows.iter().all(|e| e.mapped || e.stream.is_none())
                && number(&mut body)? == total
                && field(&mut body)? == row.codec.name()
                && number(&mut body)? == row.encoded as u64
                && number(&mut body)? == size
                && body.is_empty(),
            "incomplete MCAP chunk directory"
        );
        Ok(())
    }

    pub fn attachment(&mut self, section: &Section) -> Result<()> {
        let mut bytes = section.body.as_slice();
        take(&mut bytes, 16)?;
        let name = blake3::hash(field(&mut bytes)?);
        field(&mut bytes)?;
        let size = number(&mut bytes)?;
        let length = section.body.len() as u64 + 9;
        let slot = self
            .attachments
            .get_mut(self.attachment_count)
            .context("too many evidence attachments")?;
        *slot = Some((section.offset - length, length, name, size));
        self.attachment_count += 1;
        Ok(())
    }

    pub fn check_summary(
        &mut self,
        kind: u8,
        start: u64,
        mut body: &[u8],
        catalog: &Catalog,
    ) -> Result<()> {
        if kind == op::FOOTER {
            return Ok(());
        }
        if kind == op::SUMMARY_OFFSET {
            self.offsets = true;
            let [code] = fixed(&mut body)?;
            let offset = number(&mut body)?;
            let length = number(&mut body)?;
            let group = self
                .groups
                .iter_mut()
                .find(|g| **g == Some((code, offset, length)))
                .context("inconsistent MCAP summary group offset")?;
            ensure!(body.is_empty(), "trailing summary offset bytes");
            *group = None;
            return Ok(());
        }
        ensure!(!self.offsets, "summary record after offsets");
        let group = self
            .groups
            .iter_mut()
            .find(|g| g.is_none_or(|(k, _, _)| k == kind))
            .context("unknown summary group")?;
        let (_, first, len) = group.get_or_insert((kind, start, 0));
        ensure!(
            *first + *len == start && (kind != op::STATISTICS || *len == 0),
            "duplicate MCAP summary group"
        );
        *len += body.len() as u64 + 9;
        match kind {
            op::CHUNK_INDEX => self.summary(body)?,
            op::ATTACHMENT_INDEX => {
                let position = number(&mut body)?;
                let length = number(&mut body)?;
                ensure!(
                    fixed::<16>(&mut body)? == [0; 16],
                    "invalid attachment index times"
                );
                let size = number(&mut body)?;
                let name = blake3::hash(field(&mut body)?);
                ensure!(
                    field(&mut body)? == format::MEDIA.as_bytes() && body.is_empty(),
                    "invalid attachment index media"
                );
                let slot = self
                    .attachments
                    .iter_mut()
                    .find(|a| **a == Some((position, length, name, size)))
                    .context("inconsistent MCAP attachment index")?;
                *slot = None;
            }
            op::STATISTICS => {
                let total = catalog.channels.values().map(|c| c.1).sum::<u64>();
                let mut values = self.entries.iter().filter(|e| e.stream.is_some());
                let min = values.clone().map(|r| r.first).min().unwrap_or_default();
                let max = values.by_ref().map(|r| r.last).max().unwrap_or_default();
                ensure!(
                    number(&mut body)? == total
                        && u16::from_le_bytes(fixed(&mut body)?) as usize == catalog.schemas.len()
                        && u32::from_le_bytes(fixed(&mut body)?) as usize == catalog.channels.len()
                        && u32::from_le_bytes(fixed(&mut body)?) as usize == self.attachment_count
                        && u32::from_le_bytes(fixed(&mut body)?) == 0
                        && u32::from_le_bytes(fixed(&mut body)?) == self.chunks
                        && number(&mut body)? == min
                        && number(&mut body)? == max,
                    "inconsistent MCAP statistics"
                );
                let mut counts = field(&mut body)?;
                for (&id, &(_, count)) in &catalog.channels {
                    if count != 0 {
                        ensure!(
                            u16::from_le_bytes(fixed(&mut counts)?) == id
                                && number(&mut counts)? == count,
                            "incorrect channel statistics"
                        );
                    }
                }
                ensure!(
                    body.is_empty() && counts.is_empty(),
                    "extra channel statistics"
                );
            }
            _ => (),
        }
        Ok(())
    }

    pub fn finish(&self) -> Result<()> {
        ensure!(
            !self.offsets || self.groups.iter().all(Option::is_none),
            "missing summary offset"
        );
        ensure!(
            self.attachments.iter().all(Option::is_none),
            "missing attachment index"
        );
        ensure!(
            self.checked == self.entries.len(),
            "missing MCAP chunk indexes"
        );
        Ok(())
    }
}
