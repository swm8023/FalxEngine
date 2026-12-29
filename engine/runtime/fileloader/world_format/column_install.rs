//! Bridge between registered v8 columns and the ECS batch writer.
//! Only Cook reads source records. Preparation owns typed values and does not
//! register components or retain IDs, layouts or pointers from a World.

use super::{
    CellId,
    columns::{Batch, CellColumns, Column, ColumnSchema, Encoding, FixedRow, pack_fixed},
};
use crate::{
    ecs::{
        ColumnBatch, ColumnBatchError, ColumnBatchStats, Component, EcsWorld, Entity,
        world::WorldId,
    },
    fileloader::{
        ecs_asset::{ComponentFields, Descriptor, FalxComponent, PersistentId, Record, Registry},
        uid::AssetUid,
    },
    foundation::{Error, Result, Transform, ensure},
};
use std::collections::HashMap;

/// One registration per component, independent of the number of rows. Custom
/// adapters receive a bounded, validated column and the batch's row count.
#[derive(Clone, Copy)]
pub struct ColumnAdapter {
    pub schema: ColumnSchema,
    pub encode: fn(&[&Record]) -> Result<Vec<u8>>,
    pub prepare: fn(&Column<'_>, usize) -> Result<PreparedColumn>,
}

impl ColumnAdapter {
    pub const fn fixed<T: ComponentFields + FixedRow>() -> Self
    where
        T::Component: From<T>,
    {
        Self {
            schema: ColumnSchema::new(Encoding::fixed::<T>()),
            encode: |rows| pack_fixed(&source_values::<T>(rows)?),
            prepare: |column, _| {
                Ok(PreparedColumn::values(
                    column.read_fixed_into::<T, T::Component>()?,
                ))
            },
        }
    }

    pub const fn marker<T: FalxComponent + Copy + Default>() -> Self {
        Self {
            schema: ColumnSchema::new(Encoding::Marker),
            encode: |rows| {
                for row in rows {
                    row.require::<T::Fields>()?;
                }
                Ok(Vec::new())
            },
            prepare: |_, _| {
                Ok(PreparedColumn::new(|batch, _| {
                    batch.push_marker::<T>();
                    Ok(())
                }))
            },
        }
    }
}

/// Decode defaults, field constraints and source versions using the same
/// reflection path as editing. Only used on the build side.
pub fn source_values<T: ComponentFields>(rows: &[&Record]) -> Result<Vec<T>> {
    let mut values = Vec::with_capacity(rows.len());
    for row in rows {
        let value = row
            .require::<T>()
            .map_err(|e| Error(format!("entity {}: {e}", row.id)))?;
        values.push(value);
    }
    Ok(values)
}

impl Descriptor {
    fn adapter(&self) -> Result<ColumnAdapter> {
        self.column_adapter
            .ok_or_else(|| Error(format!("missing column adapter for {}", self.key)))
    }

    /// Cook this component for rows in their final file order.
    pub fn encode_column(&self, rows: &[&Record]) -> Result<Column<'static>> {
        let bytes = (self.adapter()?.encode)(rows)
            .map_err(|e| Error(format!("column {}: {e}", self.key)))?;
        Ok(Column::new(self.key, bytes))
    }
}

impl Batch<'static> {
    /// Cook a group that already has a single component set. Never silently
    /// omit a component or substitute a default for a missing column.
    pub fn from_records(registry: &Registry, rows: &[&Record]) -> Result<Self> {
        let first = rows.first().ok_or_else(|| Error("empty batch".into()))?;
        for row in &rows[1..] {
            if !row.components.keys().eq(first.components.keys()) {
                return Err(Error(format!("entity {}: different column set", row.id)));
            }
        }
        let mut columns = Vec::with_capacity(first.components.len());
        for key in first.components.keys() {
            columns.push(registry.get(key)?.encode_column(rows)?);
        }
        Ok(Self {
            ids: rows.iter().map(|row| row.id).collect(),
            columns,
        })
    }
}

/// Resolves references only within this file and this reservation. All IDs,
/// including forward targets in later batches, are available before the first write.
pub struct LocalEntities {
    ids: HashMap<u32, Entity>,
    lookups: usize,
}

impl LocalEntities {
    pub fn resolve(&mut self, id: u32) -> Result<Entity> {
        self.lookups += 1;
        self.ids
            .get(&id)
            .copied()
            .ok_or_else(|| Error(format!("unknown local entity {id}")))
    }
}

type Install = dyn FnOnce(&mut ColumnBatch, &mut LocalEntities) -> Result<()> + Send + Sync;

/// Consuming a column transfers its values to ColumnBatch exactly once.
/// Dropping it before installation releases any owned values normally.
pub struct PreparedColumn(Box<Install>);

impl PreparedColumn {
    pub fn new(
        install: impl FnOnce(&mut ColumnBatch, &mut LocalEntities) -> Result<()> + Send + Sync + 'static,
    ) -> Self {
        Self(Box::new(install))
    }

    pub fn values<T: Component>(values: Vec<T>) -> Self {
        Self::new(move |batch, _| {
            batch.push(values);
            Ok(())
        })
    }

    /// A validated LocalRef column contains one little-endian file ID per row.
    pub fn local_refs<T: Component>(column: &Column<'_>, make: fn(Entity) -> T) -> Result<Self> {
        let (words, tail) = column.data.as_chunks::<4>();
        ensure(tail.is_empty(), "invalid local reference length")?;
        let targets: Vec<_> = words.iter().copied().map(u32::from_le_bytes).collect();
        Ok(Self::new(move |batch, entities| {
            let mut values = Vec::with_capacity(targets.len());
            for id in targets {
                values.push(make(entities.resolve(id)?));
            }
            batch.push(values);
            Ok(())
        }))
    }
}

struct PreparedBatch {
    ids: Vec<PersistentId>,
    columns: Vec<(&'static str, PreparedColumn)>,
}

/// Owned, World-independent work for a single placement. The input file and
/// registry can be released before the receiving World is chosen.
pub struct PreparedCell {
    pub owner: AssetUid,
    pub uid: AssetUid,
    pub cell_id: CellId,
    pub local_offset: Transform,
    batches: Vec<PreparedBatch>,
}

impl PreparedCell {
    pub fn decode(file: &str, bytes: &[u8], registry: &Registry) -> Result<Self> {
        let cell = CellColumns::decode(file, bytes, registry)?;
        if !cell.shared.is_empty() || !cell.dependencies.is_empty() {
            return Err(Error(format!(
                "Cell {file} requires shared data or dependency resolution"
            )));
        }
        Self::from_columns(file, cell, registry)
    }

    /// A module can consume its file-local columns first, then let the
    /// ordinary adapters prepare the remaining columns without another decode.
    pub(crate) fn from_columns(
        file: &str,
        cell: CellColumns<'_>,
        registry: &Registry,
    ) -> Result<Self> {
        let mut batches = Vec::with_capacity(cell.batches.len());
        for (i, mut batch) in cell.batches.into_iter().enumerate() {
            // ECS caches ordered bundles. Directory permutations of the same
            // component set must use the same order and required constructors.
            batch.columns.sort_unstable_by_key(|c| c.key);
            let mut columns = Vec::with_capacity(batch.columns.len());
            for column in batch.columns {
                let key = column.key;
                let prepared = registry
                    .get(key)
                    .and_then(Descriptor::adapter)
                    .and_then(|codec| (codec.prepare)(&column, batch.ids.len()))
                    .map_err(|e| Error(format!("Cell {file} batch {i} column {key}: {e}")))?;
                columns.push((key, prepared));
            }
            batches.push(PreparedBatch {
                ids: batch.ids.into_iter().map(PersistentId).collect(),
                columns,
            });
        }
        Ok(Self {
            owner: cell.owner,
            uid: cell.uid,
            cell_id: cell.cell_id,
            local_offset: cell.local_offset,
            batches,
        })
    }

    pub fn source_ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.batches
            .iter()
            .flat_map(|b| b.ids.iter().map(|id| id.0))
    }

    /// One reservation covers the complete file. Dropping it on any error
    /// despawns completed rows and invalidates the unused suffix.
    pub fn install(self, world: &mut EcsWorld) -> Result<InstalledColumns> {
        self.install_with(world, |_, _, ids| Ok(ColumnBatch::new(ids.len())))
    }

    /// Late-bound columns contribute to the same final bundle and reservation.
    pub(crate) fn install_with(
        self,
        world: &mut EcsWorld,
        mut start: impl FnMut(&[PersistentId], &mut LocalEntities, &[Entity]) -> Result<ColumnBatch>,
    ) -> Result<InstalledColumns> {
        let uid = self.uid;
        let context = |e: ColumnBatchError| Error(format!("Cell {uid}: {e}"));
        let world_id = world.id();
        let rows = self.batches.iter().map(|b| b.ids.len()).sum();
        let mut reservation = world.reserve_column_entities(rows).map_err(context)?;
        let mut ids = HashMap::with_capacity(rows);
        ids.extend(
            self.source_ids()
                .zip(reservation.entities().iter().copied()),
        );
        let mut entities = LocalEntities { ids, lookups: 0 };
        let mut stats = Vec::with_capacity(self.batches.len());
        let mut cursor = 0;
        for (i, batch) in self.batches.into_iter().enumerate() {
            let end = cursor + batch.ids.len();
            let mut values = start(
                &batch.ids,
                &mut entities,
                &reservation.entities()[cursor..end],
            )
            .map_err(|e| Error(format!("Cell {uid} batch {i}: {e}")))?;
            values.push(batch.ids);
            for (key, column) in batch.columns {
                column.0(&mut values, &mut entities)
                    .map_err(|e| Error(format!("Cell {uid} batch {i} column {key}: {e}")))?;
            }
            cursor = end;
            stats.push(
                reservation
                    .spawn_next(values)
                    .map_err(|e| Error(format!("Cell {uid} batch {i}: {e}")))?,
            );
        }
        Ok(InstalledColumns {
            world_id,
            entities: reservation.finish().map_err(context)?,
            by_id: entities.ids,
            reference_lookups: entities.lookups,
            stats,
        })
    }
}

/// The successful placement owns only the entities returned by its reservation.
#[must_use = "retain the placement to unload its entities"]
#[derive(Debug)]
pub struct InstalledColumns {
    world_id: WorldId,
    entities: Vec<Entity>,
    by_id: HashMap<u32, Entity>,
    pub reference_lookups: usize,
    pub stats: Vec<ColumnBatchStats>,
}

impl InstalledColumns {
    pub fn entity(&self, id: u32) -> Option<Entity> {
        self.by_id.get(&id).copied()
    }

    /// Transfer ownership to the active file without rebuilding its local map.
    pub fn into_parts(self) -> (Vec<Entity>, HashMap<u32, Entity>) {
        (self.entities, self.by_id)
    }

    pub(crate) fn check_world(&self, world: &EcsWorld) -> Result<()> {
        ensure(
            world.id() == self.world_id,
            "different column placement World",
        )
    }

    pub fn entities(&self) -> &[Entity] {
        &self.entities
    }

    pub fn unload(&mut self, world: &mut EcsWorld) -> Result<()> {
        self.check_world(world)?;
        for entity in std::mem::take(&mut self.entities).into_iter().rev() {
            let _ = world.try_despawn(entity);
        }
        self.by_id = HashMap::new();
        Ok(())
    }
}
