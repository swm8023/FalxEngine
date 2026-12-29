use super::{CommandQueueRunner, CommandScope, World};
use crate::ecs::{
    archetype::ArchetypeId,
    bundle::{BundleId, BundleInfo, BundleSpawner},
    change_detection::{MaybeLocation, Tick},
    component::{Component, ComponentId, StorageType},
    entity::Entity,
    storage::{Column, SparseSets, Table, TableRow},
};
use crate::foundation::{collections::HashMap, ptr::OwningPtr};
use alloc::{boxed::Box, vec, vec::IntoIter, vec::Vec};
use core::mem;
use nonmax::NonMaxU32;

/// Final, typed values in explicit bundle order. Build without a World, then call
/// [`World::spawn_column_batch`] or [`ColumnReservation::spawn_next`].
///
/// | Source | Installation |
/// | --- | --- |
/// | Drop-free table column | One move into reserved capacity, including for components with hooks |
/// | Drop-free table marker | Tick range only |
/// | Owning table column | Move each value once, including zero-sized values with Drop |
/// | Sparse column | Insert into the component's sparse set for each entity |
/// | Implicit requirement | Run the cached constructor in bundle order for each entity |
///
/// Constructor precedence follows input order. Add/insert hooks and observers run
/// on each complete row, as with [`World::spawn_batch`]. Structural commands
/// (including inverse relationships) wait for [`ColumnReservation::finish`].
pub struct ColumnBatch {
    rows: usize,
    columns: Vec<Box<dyn Source>>,
}

impl ColumnBatch {
    pub fn new(rows: usize) -> Self {
        Self {
            rows,
            columns: Vec::new(),
        }
    }

    /// Pass an owned column of exactly the batch's row count. Checked before writing.
    pub fn push<T: Component>(&mut self, values: Vec<T>) {
        self.columns.push(Box::new(values.into_iter()));
    }

    /// Supply a zero-sized marker without allocating a payload. For markers with
    /// destructors or per-instance construction use `push` with actual values.
    pub fn push_marker<T: Component + Copy + Default>(&mut self) {
        const { assert!(size_of::<T>() == 0) };
        self.push(vec![T::default(); self.rows]);
    }

    fn prepare(self, world: &mut World) -> Result<PreparedBatch, ColumnBatchError> {
        let mut ids = Vec::with_capacity(self.columns.len());
        for (index, source) in self.columns.iter().enumerate() {
            let actual = source.rows();
            if actual != self.rows {
                return Err(ColumnBatchError::Length {
                    index,
                    expected: self.rows,
                    actual,
                });
            }
            let id = source.register(world);
            if ids.contains(&id) {
                return Err(ColumnBatchError::Duplicate { index, id });
            }
            ids.push(id);
        }
        // The world's ordered dynamic bundle cache includes the transitive required
        // components. Its spawn edge reuses the final archetype and table.
        let bundle = world.register_dynamic_bundle(&ids).id();
        let info = world.bundles.get(bundle).unwrap();
        let mut layout_preparations = 0;
        let modes = world.column_layouts.entry(bundle).or_insert_with(|| {
            layout_preparations = 1;
            info.iter_contributed_components()
                .enumerate()
                .map(|(index, id)| {
                    let component = world.components.get_info(id).unwrap();
                    let storage = component.storage_type();
                    let mode = if index >= ids.len() {
                        ColumnWrite::Required
                    } else if storage == StorageType::SparseSet {
                        ColumnWrite::Sparse
                    } else if component.drop().is_some() {
                        ColumnWrite::Owned
                    } else if component.layout().size() == 0 {
                        ColumnWrite::Marker
                    } else {
                        ColumnWrite::Bulk
                    };
                    (storage, mode)
                })
                .collect()
        });
        let columns = info
            .iter_contributed_components()
            .zip(modes.iter())
            .map(|(component_id, &(storage, mode))| ColumnStats {
                component_id,
                storage,
                mode,
                writes: 0,
            })
            .collect();
        Ok(PreparedBatch {
            batch: self,
            bundle,
            columns,
            layout_preparations,
        })
    }
}

// Bundle IDs are world-local and include explicit order. Never cache addresses,
// row counts, or observer flags (observers can change between spawns).
pub(super) type ColumnLayouts = HashMap<BundleId, Box<[(StorageType, ColumnWrite)]>>;

struct PreparedBatch {
    batch: ColumnBatch,
    bundle: BundleId,
    columns: Vec<ColumnStats>,
    layout_preparations: usize,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ColumnBatchError {
    #[error("column {index} has {actual} rows, expected {expected}")]
    Length {
        index: usize,
        expected: usize,
        actual: usize,
    },
    #[error("column {index} repeats component {id:?}")]
    Duplicate { index: usize, id: ComponentId },
    #[error("cannot reserve {0} entity IDs")]
    Capacity(usize),
    #[error("batch needs {rows} rows with {remaining} left in the reservation")]
    Reservation { rows: usize, remaining: usize },
    #[error("cannot finish with {remaining} unfilled rows")]
    Incomplete { remaining: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnWrite {
    Bulk,
    Marker,
    Owned,
    Sparse,
    Required,
}

#[derive(Debug)]
pub struct ColumnStats {
    pub component_id: ComponentId,
    pub storage: StorageType,
    pub mode: ColumnWrite,
    /// Payload moves or constructor calls. A marker has no payload.
    pub writes: usize,
}

#[derive(Debug)]
pub struct ColumnBatchStats {
    pub reserved_rows: usize,
    /// One on a cache miss for this world's ordered bundle, zero on reuse.
    pub layout_preparations: usize,
    /// Additional row slots allocated in the table, including spare capacity.
    pub table_capacity_growth: usize,
    /// Initial layout, before structural commands from callbacks.
    pub archetype_id: ArchetypeId,
    /// Explicit columns followed by implicit requirements.
    pub columns: Vec<ColumnStats>,
}

#[derive(Debug)]
pub struct SpawnedColumnBatch {
    pub entities: Vec<Entity>,
    pub stats: ColumnBatchStats,
}

/// # Safety
/// Registration and writes must use the same concrete type. Transfer exactly
/// `rows()` values, either all at once or once per call to `move_one`.
unsafe trait Source: Send + Sync {
    fn rows(&self) -> usize;
    fn register(&self, world: &mut World) -> ComponentId;
    /// The destination must be reserved for this source's drop-free table type.
    unsafe fn move_range(
        self: Box<Self>,
        dst: &mut Column,
        start: usize,
        tick: Tick,
        caller: MaybeLocation,
    );
    fn move_one(&mut self, write: &mut dyn FnMut(OwningPtr<'_>));
}

// SAFETY: registration and both moves use T. IntoIter owns and drops just the
// suffix that has not yet been transferred to storage.
unsafe impl<T: Component> Source for IntoIter<T> {
    fn rows(&self) -> usize {
        self.len()
    }

    fn register(&self, world: &mut World) -> ComponentId {
        world.register_component::<T>()
    }

    unsafe fn move_range(
        self: Box<Self>,
        dst: &mut Column,
        start: usize,
        tick: Tick,
        caller: MaybeLocation,
    ) {
        // SAFETY: the registration and reserved range are guaranteed by the caller.
        unsafe { dst.initialize_range(start, *self, tick, caller) };
    }

    fn move_one(&mut self, write: &mut dyn FnMut(OwningPtr<'_>)) {
        OwningPtr::make(self.next().expect("validated column length"), write);
    }
}

impl World {
    /// Spawn a single batch and flush its structural commands before returning.
    #[track_caller]
    pub fn spawn_column_batch(
        &mut self,
        batch: ColumnBatch,
    ) -> Result<SpawnedColumnBatch, ColumnBatchError> {
        let prepared = batch.prepare(self)?;
        let mut reservation = self.reserve_column_entities(prepared.batch.rows)?;
        let stats = reservation.write(prepared, MaybeLocation::caller());
        Ok(SpawnedColumnBatch {
            entities: reservation.finish()?,
            stats,
        })
    }

    /// Reserve unspawned IDs for remapping references across one or more batches.
    /// The reservation exclusively borrows this World until finished or dropped.
    pub fn reserve_column_entities(
        &mut self,
        rows: usize,
    ) -> Result<ColumnReservation<'_>, ColumnBatchError> {
        let allocated = self.entity_allocator.inner.total_entity_indices();
        if rows >= (u32::MAX - allocated) as usize {
            return Err(ColumnBatchError::Capacity(rows));
        }
        // Allocate the output first. Dropping a partially consumed alloc_many leaks IDs.
        let mut entities = Vec::new();
        entities
            .try_reserve_exact(rows)
            .map_err(|_| ColumnBatchError::Capacity(rows))?;
        entities.extend(self.entity_allocator.alloc_many(rows as u32));
        let command_start = self.command_queue.get_mut().len();
        Ok(ColumnReservation {
            world: self,
            entities,
            published: 0,
            command_start: Some(command_start),
        })
    }
}

/// Holds the IDs until `finish`. Dropping an unfinished reservation invalidates unused
/// IDs, discards pending batch commands and despawns complete rows in reverse order.
/// User code must handle its own external side effects (resources, I/O, etc.). After
/// success the caller owns rollback/unload of the returned entities via normal despawn.
#[must_use]
pub struct ColumnReservation<'w> {
    world: &'w mut World,
    entities: Vec<Entity>,
    published: usize,
    command_start: Option<usize>,
}

impl ColumnReservation<'_> {
    /// All reserved IDs in row order, including those in later batches.
    pub fn entities(&self) -> &[Entity] {
        &self.entities
    }

    /// Install the next contiguous group of IDs. No structural commands run yet.
    #[track_caller]
    pub fn spawn_next(&mut self, batch: ColumnBatch) -> Result<ColumnBatchStats, ColumnBatchError> {
        let remaining = self.entities.len() - self.published;
        if batch.rows > remaining {
            return Err(ColumnBatchError::Reservation {
                rows: batch.rows,
                remaining,
            });
        }
        let prepared = batch.prepare(self.world)?;
        Ok(self.write(prepared, MaybeLocation::caller()))
    }

    /// Only a completely filled reservation can be committed.
    pub fn finish(mut self) -> Result<Vec<Entity>, ColumnBatchError> {
        if self.published != self.entities.len() {
            return Err(ColumnBatchError::Incomplete {
                remaining: self.entities.len() - self.published,
            });
        }
        self.command_start = None;
        self.world.flush();
        Ok(mem::take(&mut self.entities))
    }

    fn write(&mut self, prepared: PreparedBatch, caller: MaybeLocation) -> ColumnBatchStats {
        let PreparedBatch {
            batch,
            bundle,
            columns,
            layout_preparations,
        } = prepared;
        let world = &mut *self.world;
        let tick = world.change_tick();
        // SAFETY: prepare returned this world's bundle for exactly these columns.
        let archetype_id = unsafe { BundleSpawner::prepare(world, bundle) };
        let archetype = &mut world.archetypes[archetype_id];
        let table_id = archetype.table_id();
        let table = &mut world.storages.tables[table_id];
        let capacity = table.capacity();
        archetype.reserve(batch.rows);
        table.reserve(batch.rows);
        let end = self.published + batch.rows;
        let ids = &self.entities[self.published..end];
        if let Some(max) = ids.iter().map(|id| id.index()).max() {
            world.entities.ensure_index_index_is_valid(max);
            for id in archetype.sparse_set_components() {
                world
                    .storages
                    .sparse_sets
                    .get_mut(id)
                    .unwrap()
                    .reserve(batch.rows, max);
            }
        }

        let mut stats = ColumnBatchStats {
            reserved_rows: batch.rows,
            layout_preparations,
            table_capacity_growth: table.capacity() - capacity,
            archetype_id,
            columns,
        };
        let mut items = Vec::new();
        let start = table.entity_count() as usize;
        for (index, source) in batch.columns.into_iter().enumerate() {
            let column = &mut stats.columns[index];
            if matches!(column.mode, ColumnWrite::Bulk | ColumnWrite::Marker) {
                let dst = table.get_column_mut(column.component_id).unwrap();
                // SAFETY: validated lengths, unique same-world IDs in source order, and
                // no Drop. Only the spare tail is written. No structural changes are
                // possible until the last row and no references survive this call.
                unsafe { source.move_range(dst, start, tick, caller) };
                column.writes = usize::from(column.mode == ColumnWrite::Bulk && batch.rows != 0);
            } else {
                items.push((index, source));
            }
        }

        let notify = archetype.has_add_hook()
            || archetype.has_insert_hook()
            || archetype.has_add_observer()
            || archetype.has_insert_observer();
        for &entity in ids {
            let table = &mut world.storages.tables[table_id];
            let row = TableRow::new(NonMaxU32::new(table.entity_count()).unwrap());
            let mut pending = PendingRow {
                table,
                sparse: &mut world.storages.sparse_sets,
                entity,
                row,
                columns: &mut stats.columns,
                written: 0,
            };
            for (index, source) in &mut items {
                let column = &mut pending.columns[*index];
                source.move_one(&mut |value| {
                    // SAFETY: this is the registered source for this component, with
                    // a fresh entity and a reserved, uninitialized destination.
                    unsafe {
                        BundleInfo::initialize_component(
                            pending.table,
                            pending.sparse,
                            tick,
                            row,
                            entity,
                            column.component_id,
                            column.storage,
                            value,
                            caller,
                        );
                    }
                });
                pending.written = *index + 1;
                column.writes += 1;
            }
            let info = world.bundles.get(bundle).unwrap();
            for (index, constructor) in info.required_constructors().iter().enumerate() {
                // SAFETY: requirements exclude explicit IDs and follow the same order
                // as the implicit suffix of this bundle. A panic precedes the write.
                unsafe {
                    constructor.initialize(pending.table, pending.sparse, tick, row, entity, caller)
                };
                pending.written = info.explicit_components().len() + index + 1;
                pending.columns[pending.written - 1].writes += 1;
            }
            // SAFETY: all payloads and ticks are now initialized. Capacity for all
            // metadata was reserved before any moves. Publish without running user code.
            unsafe {
                pending.table.publish_reserved(entity);
                let location = world.archetypes[archetype_id].allocate(entity, row);
                world.entities.set_location(entity.index(), Some(location));
                world
                    .entities
                    .mark_spawned_or_despawned(entity.index(), caller, tick);
            }
            pending.written = 0;
            drop(pending);
            self.published += 1;
            if notify {
                let cell = world.as_unsafe_world_cell();
                // SAFETY: only immutable metadata is borrowed. The row is complete and
                // DeferredWorld cannot reallocate storage or expose the spare tail.
                unsafe {
                    BundleSpawner::notify(
                        cell,
                        &cell.archetypes()[archetype_id],
                        cell.bundles().get(bundle).unwrap(),
                        entity,
                        caller,
                    );
                }
            }
        }
        stats
    }
}

// An incomplete row never contributes to table length, archetype or entity metadata.
// Bulk spans require no destruction. Roll back only successfully moved items.
struct PendingRow<'a> {
    table: &'a mut Table,
    sparse: &'a mut SparseSets,
    entity: Entity,
    row: TableRow,
    columns: &'a mut [ColumnStats],
    written: usize,
}

impl Drop for PendingRow<'_> {
    fn drop(&mut self) {
        for column in self.columns[..self.written].iter().rev() {
            if matches!(column.mode, ColumnWrite::Bulk | ColumnWrite::Marker) {
                continue;
            }
            match column.storage {
                StorageType::Table => {
                    let dst = self.table.get_column_mut(column.component_id).unwrap();
                    // SAFETY: this is the last initialized value of this item column.
                    unsafe { dst.drop_last_component(self.row.index()) };
                }
                StorageType::SparseSet => {
                    self.sparse
                        .get_mut(column.component_id)
                        .unwrap()
                        .remove(self.entity);
                }
            }
        }
    }
}

impl Drop for ColumnReservation<'_> {
    fn drop(&mut self) {
        if let Some(start) = self.command_start {
            // SAFETY: start was the previous queue length. We have exclusive access,
            // and only appends through DeferredWorld were possible before finish.
            let queue = self.world.command_queue.get_mut();
            unsafe { drop(CommandQueueRunner::new(queue, |queue| queue, start)) };
        }
        if self.entities.is_empty() {
            return;
        }
        for &entity in &self.entities[self.published..] {
            // SAFETY: this suffix has no published locations. Invalidate copies of
            // the reserved IDs retained by the remapping code before reuse.
            let freed = unsafe { self.world.entities.mark_free(entity.index(), 1) };
            self.world.entity_allocator.free(freed);
        }
        // Despawn flushes removal hooks. Leave older commands for the caller.
        let guard = CommandScope::new(self.world);
        for &entity in self.entities[..self.published].iter().rev() {
            let _ = guard.world.try_despawn(entity);
        }
    }
}
