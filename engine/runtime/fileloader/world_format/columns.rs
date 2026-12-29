//! Independent v8 Cell codec. All columns are required. A stable registry key
//! and version identify the component's entire schema, including shared blocks.
//! Entity references are nonzero persistent IDs scoped to this file. Table and
//! dependency indices are zero-based. Neither encoding nor decoding needs a World.
use super::{CELL_ASSET_MAGIC, CellId, Transform};
use crate::fileloader::{
    cooked::{MAX_COOKED_ENTRY, MAX_SCENE_ENTITIES},
    ecs_asset::{Descriptor, FalxComponent, Registry},
    uid::{AssetUid, ResourceKind},
};
use crate::foundation::{Error, Result, ensure};
use crate::scene::components::{Hierarchy, HierarchyOrder, columns as scene_columns};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

#[cfg(test)]
pub(crate) mod fixture;
mod rows;
mod wire;
pub use rows::{FixedRow, pack_fixed, pack_variable, variable_rows};

pub const VERSION: u32 = 8;
const MAX_KEY: usize = 1024;

/// Called once per bounded row, after the column's shape has been checked.
pub type ValidateRow = fn(&[u8], &mut References<'_>) -> Result<()>;

#[derive(Clone, Copy, serde::Serialize)]
pub enum Encoding {
    Fixed {
        width: usize,
        #[serde(skip)]
        validate: ValidateRow,
    },
    Marker,
    Variable(#[serde(skip)] ValidateRow),
    LocalRef,
    SharedIndex(&'static str),
    DependencyIndex,
}

#[derive(Clone, Copy, serde::Serialize)]
pub struct SharedSchema {
    /// Stable name scoped to the owning component.
    pub key: &'static str,
    pub encoding: Encoding,
}

#[derive(Clone, Copy, serde::Serialize)]
pub struct ColumnSchema {
    pub encoding: Encoding,
    pub shared: &'static [SharedSchema],
}

impl ColumnSchema {
    pub const fn new(encoding: Encoding) -> Self {
        Self {
            encoding,
            shared: &[],
        }
    }

    fn table(self, key: &str) -> Result<&'static SharedSchema> {
        self.shared
            .iter()
            .find(|s| s.key == key)
            .ok_or_else(|| Error(format!("unregistered shared block {key}")))
    }

    pub(crate) fn validate(self, key: &str, version: u32) -> Result<()> {
        ensure(
            (1..=MAX_KEY).contains(&key.len()) && version > 0,
            "invalid column key/version",
        )?;
        let mut seen = HashSet::new();
        for table in self.shared {
            ensure(
                (1..=MAX_KEY).contains(&table.key.len()) && seen.insert(table.key),
                "invalid or duplicate shared block key",
            )?;
            ensure(
                !matches!(table.encoding, Encoding::Marker | Encoding::SharedIndex(_)),
                "shared block requires independent row data",
            )?;
        }
        if let Encoding::SharedIndex(name) = self.encoding {
            self.table(name)?;
        }
        for encoding in std::iter::once(self.encoding).chain(self.shared.iter().map(|s| s.encoding))
        {
            if let Encoding::Fixed { width, .. } = encoding {
                ensure(
                    width > 0 && width as u64 <= MAX_COOKED_ENTRY,
                    "invalid fixed row width",
                )?;
            }
        }
        Ok(())
    }
}

impl Registry {
    /// File-local encoders need a schema for the reader even when they
    /// cannot use the context-free ColumnAdapter (shared indices, links).
    pub fn register_schema<T: FalxComponent>(&mut self, schema: ColumnSchema) -> Result<()> {
        ensure(T::COLUMN.is_none(), "component already declares a column")?;
        schema.validate(T::KEY, T::VERSION)?;
        self.register::<T>()?;
        self.0
            .get_mut(T::KEY)
            .ok_or_else(|| Error(format!("transient component {}", T::KEY)))?
            .column = Some(schema);
        Ok(())
    }
}

/// Shared starting point for a scene writer and its independent file reader.
/// Modules add their own registrations to the returned registry.
pub fn scene_registry() -> Result<Registry> {
    let mut registry = scene_columns::direct_registry()?;
    scene_columns::register_file_columns(&mut registry)?;
    Ok(registry)
}

fn resolve<'r>(registry: &'r Registry, key: &str) -> Result<(&'r Descriptor, ColumnSchema)> {
    let descriptor = registry.get(key)?;
    let schema = descriptor
        .column
        .ok_or_else(|| Error(format!("missing column schema for {key}")))?;
    Ok((descriptor, schema))
}

/// Cook can supply owned bytes. Decoding borrows the payload and interns keys
/// through the registry, so a caller can prepare typed columns before releasing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column<'a> {
    pub key: &'static str,
    pub data: Cow<'a, [u8]>,
}

impl<'a> Column<'a> {
    pub fn new(key: &'static str, data: impl Into<Cow<'a, [u8]>>) -> Self {
        Self {
            key,
            data: data.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedBlock<'a> {
    pub component: &'static str,
    pub key: &'static str,
    pub rows: u32,
    pub data: Cow<'a, [u8]>,
}

/// Digest of the dependency's build version, independent of the local index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Dependency {
    pub uid: AssetUid,
    pub digest: [u8; 32],
    pub kind: ResourceKind,
    pub estimated_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch<'a> {
    pub ids: Vec<u32>,
    pub columns: Vec<Column<'a>>,
}

impl Batch<'_> {
    /// Logical payload only, excluding directory entries and inter-column alignment.
    pub fn payload_bytes(&self) -> usize {
        self.ids.len() * 4 + self.columns.iter().map(|c| c.data.len()).sum::<usize>()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CellColumns<'a> {
    pub owner: AssetUid,
    pub uid: AssetUid,
    pub cell_id: CellId,
    pub local_offset: Transform,
    pub name: String,
    pub dependencies: Vec<Dependency>,
    pub shared: Vec<SharedBlock<'a>>,
    pub batches: Vec<Batch<'a>>,
}

struct Table {
    rows: u32,
    used: bool,
}

type Tables = HashMap<(&'static str, &'static str), Table>;

/// File-only lookups for component validators. A custom row may contain several
/// references, each of which must be checked against its own index space.
pub struct References<'a> {
    ids: &'a HashSet<u32>,
    dependencies: &'a [Dependency],
    component: &'static str,
    tables: Option<&'a mut Tables>,
    shared_output: Option<&'a mut dyn std::any::Any>,
}

impl References<'_> {
    pub fn entity(&self, id: u32) -> Result<()> {
        if !self.ids.contains(&id) {
            return Err(Error(format!("unknown local entity {id}")));
        }
        Ok(())
    }

    pub(crate) fn dependencies(&self) -> &[Dependency] {
        self.dependencies
    }

    /// A shared block validator can move its typed result into the loader's
    /// output. Encoding and directory inspection use no such output.
    pub(crate) fn shared_output<T: 'static>(&mut self) -> Option<&mut T> {
        self.shared_output.as_deref_mut()?.downcast_mut()
    }

    pub fn dependency(&self, index: u32) -> Result<&Dependency> {
        self.dependencies
            .get(index as usize)
            .ok_or_else(|| Error(format!("invalid dependency index {index}")))
    }

    pub fn shared(&mut self, key: &'static str, index: u32) -> Result<()> {
        let table = self
            .tables
            .as_mut()
            .and_then(|tables| tables.get_mut(&(self.component, key)))
            .ok_or_else(|| Error(format!("missing shared block {key}")))?;
        if index >= table.rows {
            return Err(Error(format!("index {index} outside shared block {key}")));
        }
        table.used = true;
        Ok(())
    }
}

impl Encoding {
    fn check(self, data: &[u8], count: usize, refs: &mut References<'_>) -> Result<()> {
        fn check_rows<T>(
            rows: impl Iterator<Item = T>,
            mut check: impl FnMut(T) -> Result<()>,
        ) -> Result<()> {
            for (i, row) in rows.enumerate() {
                check(row).map_err(|e| Error(format!("row {i}: {e}")))?;
            }
            Ok(())
        }
        let indices = || {
            let (words, tail) = data.as_chunks::<4>();
            ensure(
                tail.is_empty() && words.len() == count,
                "invalid index column length",
            )?;
            Ok::<_, Error>(words.iter().copied().map(u32::from_le_bytes))
        };
        match self {
            Self::Marker => ensure(data.is_empty(), "marker column must be empty"),
            Self::Fixed { width, validate } => {
                ensure(
                    width > 0 && width.checked_mul(count) == Some(data.len()),
                    "invalid column length",
                )?;
                check_rows(data.chunks_exact(width), |row| validate(row, refs))
            }
            Self::Variable(validate) => {
                check_rows(variable_rows(data, count)?, |row| validate(row, refs))
            }
            Self::LocalRef => check_rows(indices()?, |id| refs.entity(id)),
            Self::SharedIndex(key) => check_rows(indices()?, |i| refs.shared(key, i)),
            Self::DependencyIndex => check_rows(indices()?, |i| refs.dependency(i).map(|_| ())),
        }
    }
}

/// Source traversal and the same links in destination-batch order. Cameras
/// use the former, relationship installation uses the latter.
pub(crate) struct HierarchyBatches {
    pub order: Vec<u32>,
    pub links: Vec<Vec<Hierarchy>>,
}

impl CellColumns<'_> {
    /// Scene files carry (parent persistent ID or zero, sibling order).
    /// Resolve the forest across *all* batches, including forward references,
    /// before substituting any placement's Entity IDs.
    pub fn hierarchy(&self) -> Result<Vec<(u32, Hierarchy)>> {
        let HierarchyBatches { order, links } = self.hierarchy_batches()?;
        let ids = self.batches.iter().flat_map(|b| b.ids.iter().copied());
        let mut rows: HashMap<_, _> = ids.zip(links.into_iter().flatten()).collect();
        Ok(order
            .into_iter()
            .map(|id| (id, rows.remove(&id).unwrap()))
            .collect())
    }

    pub(crate) fn hierarchy_batches(&self) -> Result<HierarchyBatches> {
        let mut order = HierarchyOrder::default();
        let mut batches = Vec::with_capacity(self.batches.len());
        for (i, batch) in self.batches.iter().enumerate() {
            let column = batch
                .columns
                .iter()
                .find(|c| c.key == Hierarchy::KEY)
                .ok_or_else(|| Error(format!("Cell {} batch {i}: missing hierarchy", self.uid)))?;
            let mut links = crate::foundation::binary::Reader::new(&column.data);
            let mut rows = Vec::with_capacity(batch.ids.len());
            for &id in &batch.ids {
                let [parent, sibling] = <[u32; 2]>::read(&mut links)?;
                let h = Hierarchy {
                    parent: (parent != 0).then_some(parent),
                    order: sibling,
                };
                order.add(id, u32::MAX, &h)?;
                rows.push(h);
            }
            links.done()?;
            batches.push(rows);
        }
        Ok(HierarchyBatches {
            order: order.finish()?,
            links: batches,
        })
    }

    fn check(&self, registry: &Registry, output: &mut dyn std::any::Any) -> Result<()> {
        ensure(
            !self.owner.is_nil() && !self.uid.is_nil(),
            "invalid Cell owner or UID",
        )?;
        ensure(self.local_offset.valid(), "invalid Cell local offset")?;
        let mut dependencies = HashSet::new();
        for (i, item) in self.dependencies.iter().enumerate() {
            if item.uid.is_nil() || !dependencies.insert(item.uid) {
                return Err(Error(format!("invalid or duplicate dependency {i}")));
            }
        }

        // Build the complete identity set before checking any forward references.
        let mut ids = HashSet::new();
        for (i, batch) in self.batches.iter().enumerate() {
            if batch.ids.is_empty() || batch.ids.len() > MAX_SCENE_ENTITIES - ids.len() {
                return Err(Error(format!("batch {i}: invalid row count")));
            }
            for &id in &batch.ids {
                if id == 0 || !ids.insert(id) {
                    return Err(Error(format!(
                        "batch {i}: invalid or duplicate entity {id}"
                    )));
                }
            }
        }
        let mut tables = Tables::new();
        for block in &self.shared {
            let component = block.component;
            let key = block.key;
            let rows = block.rows;
            let mut refs = References {
                ids: &ids,
                dependencies: &self.dependencies,
                component,
                tables: None,
                shared_output: Some(output),
            };
            let context = |e: Error| Error(format!("shared {component}.{key}: {e}"));
            let (_, schema) = resolve(registry, component).map_err(context)?;
            let table = schema.table(key).map_err(context)?;
            ensure(rows > 0, "empty shared block").map_err(context)?;
            let state = Table { rows, used: false };
            ensure(
                tables.insert((component, key), state).is_none(),
                "duplicate shared block",
            )
            .map_err(context)?;
            table
                .encoding
                .check(&block.data, rows as usize, &mut refs)
                .map_err(context)?;
        }
        for (i, batch) in self.batches.iter().enumerate() {
            let mut keys = HashSet::new();
            for column in &batch.columns {
                let key = column.key;
                let context = |e: Error| Error(format!("batch {i} column {key}: {e}"));
                ensure(keys.insert(key), "duplicate column key").map_err(context)?;
                let (_, schema) = resolve(registry, key).map_err(context)?;
                let mut refs = References {
                    ids: &ids,
                    dependencies: &self.dependencies,
                    component: key,
                    tables: Some(&mut tables),
                    shared_output: None,
                };
                schema
                    .encoding
                    .check(&column.data, batch.ids.len(), &mut refs)
                    .map_err(context)?;
            }
        }
        for ((owner, name), table) in tables {
            if !table.used {
                return Err(Error(format!("unused shared block {owner}.{name}")));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod cell_columns;
