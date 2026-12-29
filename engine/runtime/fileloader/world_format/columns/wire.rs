//! The existing 48-byte map envelope wraps a v8 body. Integers and IEEE
//! floats are little-endian. The first u32 is the body-relative payload start.
//! The directory contains owner, UID, Cell ID, nine f32s, name, dependencies,
//! shared blocks, then batches (row count, column count, u32 IDs, columns).
//!
//! A shared block prefixes its entry with the component key and row count.
//! Every entry is a length-prefixed UTF-8 key and four u32s (component version,
//! encoding, payload-relative offset, byte length). Only the directory end and
//! nonempty payload starts are padded to 8 bytes. Padding is zero. Row fields
//! are packed, and an empty payload uses offset zero.
use super::*;
use crate::{
    fileloader::world_format::cell_codec::{framed_version, payload_version},
    foundation::binary::{Reader, Writer},
};

const ALIGN: usize = 8;

impl Encoding {
    fn tag(self) -> u32 {
        match self {
            Self::Fixed { .. } => 1,
            Self::Marker => 2,
            Self::Variable(_) => 3,
            Self::LocalRef => 4,
            Self::SharedIndex(_) => 5,
            Self::DependencyIndex => 6,
        }
    }
}

fn aligned(len: usize) -> usize {
    len.next_multiple_of(ALIGN)
}

fn count(len: usize) -> Result<u32> {
    u32::try_from(len).map_err(|_| Error("Cell count overflow".into()))
}

fn write_entry(
    directory: &mut Writer,
    payload: &mut Writer,
    key: &str,
    version: u32,
    encoding: Encoding,
    data: &[u8],
) -> Result<()> {
    let start = if data.is_empty() {
        0
    } else {
        aligned(payload.0.len())
    };
    ensure(
        start as u64 + data.len() as u64 <= MAX_COOKED_ENTRY,
        "oversize column payload",
    )?;
    directory.string(key);
    directory.u32(version);
    directory.u32(encoding.tag());
    directory.u32(count(start)?);
    directory.u32(count(data.len())?);
    if !data.is_empty() {
        payload.0.resize(start, 0);
        payload.bytes(data);
    }
    Ok(())
}

impl<'a> CellColumns<'a> {
    pub fn encode(&self, registry: &Registry) -> Result<Vec<u8>> {
        self.write(registry)
            .map_err(|e| Error(format!("Cell {}: {e}", self.uid)))
    }

    fn write(&self, registry: &Registry) -> Result<Vec<u8>> {
        self.check(registry, &mut ())?;
        let mut w = Writer::default();
        let mut payload = Writer::default();
        w.u32(0);
        w.bytes(self.owner.as_bytes());
        w.bytes(self.uid.as_bytes());
        w.u32(self.cell_id.0);
        self.local_offset.translation.write(&mut w);
        self.local_offset.rotation.write(&mut w);
        self.local_offset.scale.write(&mut w);
        ensure(
            self.name.len() as u64 <= MAX_COOKED_ENTRY,
            "oversize Cell name",
        )?;
        w.string(&self.name);
        w.u32(count(self.dependencies.len())?);
        for dep in &self.dependencies {
            w.bytes(dep.uid.as_bytes());
            w.bytes(&dep.digest);
            w.u32(dep.kind as u32);
            w.u64(dep.estimated_bytes);
        }
        w.u32(count(self.shared.len())?);
        for block in &self.shared {
            let (desc, schema) = resolve(registry, block.component)?;
            w.string(desc.key);
            w.u32(block.rows);
            let table = schema.table(block.key)?;
            write_entry(
                &mut w,
                &mut payload,
                table.key,
                desc.version,
                table.encoding,
                &block.data,
            )?;
        }
        w.u32(count(self.batches.len())?);
        for batch in &self.batches {
            w.u32(count(batch.ids.len())?);
            w.u32(count(batch.columns.len())?);
            for id in &batch.ids {
                w.u32(*id);
            }
            for column in &batch.columns {
                let (desc, schema) = resolve(registry, column.key)?;
                write_entry(
                    &mut w,
                    &mut payload,
                    desc.key,
                    desc.version,
                    schema.encoding,
                    &column.data,
                )?;
            }
        }
        let start = aligned(w.0.len());
        ensure(
            start as u64 + payload.0.len() as u64 <= MAX_COOKED_ENTRY,
            "oversize Cell",
        )?;
        w.0[..4].copy_from_slice(&count(start)?.to_le_bytes());
        w.0.resize(start, 0);
        w.bytes(&payload.0);
        framed_version(CELL_ASSET_MAGIC, VERSION, w)
    }

    /// Decode an uncompressed file. The caller supplies a source label so that
    /// even an invalid envelope can be diagnosed before the UID is available.
    pub fn decode(file: &str, bytes: &'a [u8], registry: &Registry) -> Result<Self> {
        Self::decode_with_tables(file, bytes, registry, &mut ())
    }

    pub(crate) fn decode_with_tables(
        file: &str,
        bytes: &'a [u8],
        registry: &Registry,
        output: &mut dyn std::any::Any,
    ) -> Result<Self> {
        Self::read(bytes, registry, output).map_err(|e| Error(format!("Cell {file}: {e}")))
    }

    fn read(bytes: &'a [u8], registry: &Registry, output: &mut dyn std::any::Any) -> Result<Self> {
        let body = payload_version(CELL_ASSET_MAGIC, VERSION, bytes)?;
        let start = Reader::new(body).u32()? as usize;
        ensure(
            start >= 4 && start <= body.len() && start.is_multiple_of(ALIGN),
            "invalid Cell directory range or alignment",
        )?;
        let mut r = Reader::new(&body[4..start]);
        let mut payload = Payload {
            data: &body[start..],
            spans: Vec::new(),
        };
        let owner = AssetUid(r.fixed()?);
        let uid = AssetUid(r.fixed()?);
        let cell_id = CellId(r.u32()?);
        let local_offset = Transform {
            translation: FixedRow::read(&mut r)?,
            rotation: FixedRow::read(&mut r)?,
            scale: FixedRow::read(&mut r)?,
        };
        let name = r.string(r.remaining())?;
        let mut dependencies = Vec::new();
        for i in 0..read_count(&mut r, 60, "dependency")? {
            dependencies.push(Dependency {
                uid: AssetUid(r.fixed()?),
                digest: r.fixed()?,
                kind: ResourceKind::from_u32(r.u32()?)
                    .map_err(|e| Error(format!("dependency {i}: {e}")))?,
                estimated_bytes: r.u64()?,
            });
        }
        let mut shared = Vec::new();
        for i in 0..read_count(&mut r, 28, "shared block")? {
            let block = payload
                .shared(&mut r, registry)
                .map_err(|e| Error(format!("shared block {i}: {e}")))?;
            shared.push(block);
        }
        let mut batches = Vec::new();
        let mut remaining = MAX_SCENE_ENTITIES;
        for i in 0..read_count(&mut r, 12, "batch")? {
            let batch = payload
                .batch(&mut r, registry, i, remaining)
                .map_err(|e| Error(format!("batch {i}: {e}")))?;
            remaining -= batch.ids.len();
            batches.push(batch);
        }
        ensure(
            r.remaining() < ALIGN && r.bytes(r.remaining())?.iter().all(|&b| b == 0),
            "invalid directory padding",
        )?;
        // Never run validators over aliased input. Check lengths before gaps
        // so a short entry is attributed to the column that declared it.
        payload.check_overlaps()?;
        let cell = Self {
            owner,
            uid,
            cell_id,
            local_offset,
            name,
            dependencies,
            shared,
            batches,
        };
        cell.check(registry, output)?;
        payload.check_padding()?;
        Ok(cell)
    }
}

// Reject impossible counts before reserving storage or looping. Each directory
// record consumes at least its fixed fields, even when a length is corrupt.
fn read_count(r: &mut Reader<'_>, minimum: usize, what: &str) -> Result<usize> {
    let n = r.u32()? as usize;
    if n > r.remaining() / minimum {
        return Err(Error(format!("invalid {what} count")));
    }
    Ok(n)
}

fn read_key<'a>(r: &mut Reader<'a>) -> Result<&'a str> {
    let len = r.u32()? as usize;
    ensure((1..=MAX_KEY).contains(&len), "invalid key length")?;
    std::str::from_utf8(r.bytes(len)?).map_err(|_| Error("invalid UTF-8 key".into()))
}

struct Payload<'a> {
    data: &'a [u8],
    spans: Vec<Span>,
}

struct Span {
    start: usize,
    end: usize,
    owner: Owner,
    key: &'static str,
}

enum Owner {
    Batch(usize),
    Shared(&'static str),
}

impl Span {
    fn label(&self) -> String {
        match self.owner {
            Owner::Batch(i) => format!("batch {i} column {}", self.key),
            Owner::Shared(component) => format!("shared {component}.{}", self.key),
        }
    }
}

impl<'a> Payload<'a> {
    fn shared(&mut self, r: &mut Reader<'_>, registry: &Registry) -> Result<SharedBlock<'a>> {
        let component = read_key(r)?;
        let (desc, schema) = resolve(registry, component)?;
        let rows = r.u32()?;
        let key = read_key(r)?;
        let table = schema
            .table(key)
            .map_err(|e| Error(format!("{component}: {e}")))?;
        let data = self
            .entry(
                r,
                Owner::Shared(desc.key),
                table.key,
                desc.version,
                table.encoding,
            )
            .map_err(|e| Error(format!("{component}.{key}: {e}")))?;
        Ok(SharedBlock {
            component: desc.key,
            key: table.key,
            rows,
            data: Cow::Borrowed(data),
        })
    }

    fn batch(
        &mut self,
        r: &mut Reader<'_>,
        registry: &Registry,
        batch: usize,
        remaining: usize,
    ) -> Result<Batch<'a>> {
        let n = read_count(r, 4, "row")?;
        ensure(n > 0 && n <= remaining, "invalid row count")?;
        let count = read_count(r, 20, "column")?;
        let ids = (0..n).map(|_| r.u32()).collect::<Result<_>>()?;
        let mut columns = Vec::new();
        let mut seen = HashSet::new();
        for i in 0..count {
            let key = read_key(r).map_err(|e| Error(format!("column {i}: {e}")))?;
            let (desc, schema) =
                resolve(registry, key).map_err(|e| Error(format!("column {i}: {e}")))?;
            if !seen.insert(desc.key) {
                return Err(Error(format!("duplicate column {key}")));
            }
            let data = self
                .entry(
                    r,
                    Owner::Batch(batch),
                    desc.key,
                    desc.version,
                    schema.encoding,
                )
                .map_err(|e| Error(format!("column {key}: {e}")))?;
            columns.push(Column::new(desc.key, data));
        }
        Ok(Batch { ids, columns })
    }

    fn entry(
        &mut self,
        r: &mut Reader<'_>,
        owner: Owner,
        key: &'static str,
        version: u32,
        encoding: Encoding,
    ) -> Result<&'a [u8]> {
        ensure(r.u32()? == version, "unsupported column version")?;
        ensure(r.u32()? == encoding.tag(), "wrong column encoding")?;
        let start = r.u32()? as usize;
        let len = r.u32()? as usize;
        if len == 0 {
            ensure(start == 0, "invalid empty column offset or length")?;
            return Ok(&[]);
        }
        ensure(start.is_multiple_of(ALIGN), "misaligned column offset")?;
        let end = start
            .checked_add(len)
            .filter(|&end| end <= self.data.len())
            .ok_or_else(|| Error("column range out of bounds".into()))?;
        self.spans.push(Span {
            start,
            end,
            owner,
            key,
        });
        Ok(&self.data[start..end])
    }

    fn check_overlaps(&mut self) -> Result<()> {
        self.spans.sort_unstable_by_key(|s| s.start);
        for pair in self.spans.windows(2) {
            if pair[0].end > pair[1].start {
                return Err(Error(format!(
                    "overlapping payload ranges for {} and {}",
                    pair[0].label(),
                    pair[1].label()
                )));
            }
        }
        Ok(())
    }

    fn check_padding(self) -> Result<()> {
        let mut end = 0;
        for span in self.spans {
            if span.start != aligned(end) || self.data[end..span.start].iter().any(|&b| b != 0) {
                return Err(Error(format!(
                    "{}: invalid alignment padding",
                    span.label()
                )));
            }
            end = span.end;
        }
        ensure(end == self.data.len(), "unexpected trailing column data")
    }
}
