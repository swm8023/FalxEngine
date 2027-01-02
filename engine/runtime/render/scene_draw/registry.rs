//! Per-frame `RendererListSystem` bridging Setup filtering, RenderGraph registration,
//! post-cull parallel list compilation, and Execute lookup.

use super::draw::CompiledRendererList;
use super::filter::{MatchedDrawList, RendererListFilter};
use super::parallel::{ParallelRunner, ParallelSync};
use crate::foundation::Result;
use crate::render::graph::{RenderGraph, RendererListTag, RgHandle};

/// Minimum total matched draws across alive lists before `build_alive_lists` fans out
/// across the persistent native worker pool.
pub const PARALLEL_DRAW_BUILD_THRESHOLD: usize = 512;

/// Minimum number of alive lists required alongside `PARALLEL_DRAW_BUILD_THRESHOLD`.
pub const PARALLEL_LIST_BUILD_THRESHOLD: usize = 2;

/// Setup-phase registration result returned to built-in features and `FeatureExtensions`.
#[derive(Clone, Debug)]
pub struct RegisteredRendererList {
    pub handle: RgHandle<RendererListTag>,
    pub list_id: u16,
    pub draw_count: usize,
    pub has_transmissive: bool,
    pub planar_indices: Vec<u16>,
}

impl RegisteredRendererList {
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.draw_count == 0
    }
}

struct RendererListEntry {
    filter: RendererListFilter,
    matched: MatchedDrawList,
    compiled: Option<CompiledRendererList>,
}

/// Manages all `RendererList` instances registered within a single RenderGraph view build.
#[derive(Default)]
pub struct RendererListSystem {
    entries: Vec<Option<RendererListEntry>>,
    registered_count: usize,
    compiled_count: usize,
}

impl RendererListSystem {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a matched filter result both in `self` and in `graph`, returning a handle ready
    /// for `PassBuilder::use_renderer_list`.
    pub fn register_list<E>(
        &mut self,
        graph: &mut RenderGraph<'_, E>,
        name: &str,
        filter: RendererListFilter,
        matched: MatchedDrawList,
    ) -> RegisteredRendererList {
        let draw_count = matched.len();
        let has_transmissive = matched.has_transmissive;
        let planar_indices = matched.planar_indices.clone();
        let handle = graph.register_renderer_list(name, draw_count as u32);
        let list_id = handle.index();
        let slot = list_id as usize;
        if self.entries.len() <= slot {
            self.entries.resize_with(slot + 1, || None);
        }
        self.entries[slot] = Some(RendererListEntry {
            filter,
            matched,
            compiled: None,
        });
        self.registered_count += 1;
        RegisteredRendererList {
            handle,
            list_id,
            draw_count,
            has_transmissive,
            planar_indices,
        }
    }

    /// Returns the deduplicated, strictly ascending list of `object_index`es referenced by the
    /// surviving `alive_list_ids`. Culled and empty lists are completely ignored.
    pub fn alive_unique_objects(&self, alive_list_ids: &[u16]) -> Vec<u32> {
        let mut objects = Vec::new();
        for &id in alive_list_ids {
            if let Some(entry) = self.entries.get(id as usize).and_then(Option::as_ref) {
                objects.extend(entry.matched.refs.iter().map(|r| r.object_index));
            }
        }
        objects.sort_unstable();
        objects.dedup();
        objects
    }

    /// Builds `CompiledRendererList` strictly for `alive_list_ids`, parallelized across the
    /// persistent native worker pool only when `alive_list_ids.len() >= PARALLEL_LIST_BUILD_THRESHOLD`
    /// and total matched draws `>= PARALLEL_DRAW_BUILD_THRESHOLD`.
    pub fn build_alive_lists<F>(
        &mut self,
        runner: &ParallelRunner,
        alive_list_ids: &[u16],
        build_one: F,
    ) -> Result<()>
    where
        F: Fn(u16, &RendererListFilter, &MatchedDrawList) -> Result<CompiledRendererList>
            + ParallelSync,
    {
        if alive_list_ids.is_empty() {
            return Ok(());
        }
        let total_draws: usize = alive_list_ids
            .iter()
            .filter_map(|&id| self.entries.get(id as usize).and_then(Option::as_ref))
            .map(|entry| entry.matched.len())
            .sum();
        let threshold = if total_draws >= PARALLEL_DRAW_BUILD_THRESHOLD {
            PARALLEL_LIST_BUILD_THRESHOLD
        } else {
            usize::MAX
        };
        let entries_ref = &self.entries;
        let built: Vec<(u16, Option<Result<CompiledRendererList>>)> =
            runner.map_indexed(alive_list_ids, threshold, |_, &id| {
                let res = entries_ref
                    .get(id as usize)
                    .and_then(Option::as_ref)
                    .map(|entry| build_one(id, &entry.filter, &entry.matched));
                (id, res)
            });

        for (id, maybe_result) in built {
            let Some(result) = maybe_result else {
                continue;
            };
            let compiled = result?;
            if let Some(entry) = self.entries[id as usize].as_mut() {
                entry.compiled = Some(compiled);
                self.compiled_count += 1;
            }
        }
        Ok(())
    }

    pub(crate) fn take_matching(&mut self, filter: &RendererListFilter) -> Option<MatchedDrawList> {
        let entry = self
            .entries
            .iter_mut()
            .flatten()
            .find(|e| e.filter == *filter && !e.matched.is_empty())?;
        Some(std::mem::take(&mut entry.matched))
    }

    pub(crate) fn transfer_compiled(&mut self, prior: &mut Self, alive: &[u16]) {
        for &id in alive {
            let idx = id as usize;
            let entry = self.entries[idx].as_mut().unwrap();
            entry.compiled = prior.entries[idx].as_mut().unwrap().compiled.take();
            self.compiled_count += usize::from(entry.compiled.is_some());
        }
    }

    pub fn compiled_mut(&mut self, list_id: u16) -> Option<&mut CompiledRendererList> {
        self.entries
            .get_mut(list_id as usize)
            .and_then(Option::as_mut)
            .and_then(|e| e.compiled.as_mut())
    }

    pub fn compiled(&self, list_id: u16) -> Option<&CompiledRendererList> {
        self.entries
            .get(list_id as usize)
            .and_then(Option::as_ref)
            .and_then(|e| e.compiled.as_ref())
    }

    pub fn filter(&self, list_id: u16) -> Option<&RendererListFilter> {
        self.entries
            .get(list_id as usize)
            .and_then(Option::as_ref)
            .map(|e| &e.filter)
    }

    pub fn matched(&self, list_id: u16) -> Option<&MatchedDrawList> {
        self.entries
            .get(list_id as usize)
            .and_then(Option::as_ref)
            .map(|e| &e.matched)
    }

    /// Total number of registered lists during Setup (including culled/empty lists).
    pub fn registered_count(&self) -> usize {
        self.registered_count
    }

    /// Number of lists actually compiled post-cull (useful for verifying zero work on culled passes).
    pub fn compiled_count(&self) -> usize {
        self.compiled_count
    }
}
