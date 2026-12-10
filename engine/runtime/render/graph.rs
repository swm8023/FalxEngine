use crate::foundation::{Error, Result};
use std::collections::VecDeque;

#[derive(Clone, Copy)]
pub(crate) struct ResourceId(usize);

struct Resource {
    name: &'static str,
    imported: bool,
}

struct Pass<T> {
    name: &'static str,
    reads: Vec<ResourceId>,
    writes: Vec<ResourceId>,
    work: T,
}

pub(crate) struct RenderGraph<T> {
    resources: Vec<Resource>,
    passes: Vec<Pass<T>>,
}

impl<T> Default for RenderGraph<T> {
    fn default() -> Self {
        Self {
            resources: Vec::new(),
            passes: Vec::new(),
        }
    }
}

impl<T> RenderGraph<T> {
    fn resource(&mut self, name: &'static str, imported: bool) -> ResourceId {
        let id = ResourceId(self.resources.len());
        self.resources.push(Resource { name, imported });
        id
    }

    pub(crate) fn transient(&mut self, name: &'static str) -> ResourceId {
        self.resource(name, false)
    }

    pub(crate) fn import(&mut self, name: &'static str) -> ResourceId {
        self.resource(name, true)
    }

    pub(crate) fn add_pass(
        &mut self,
        name: &'static str,
        reads: &[ResourceId],
        writes: &[ResourceId],
        work: T,
    ) {
        self.passes.push(Pass {
            name,
            reads: reads.to_vec(),
            writes: writes.to_vec(),
            work,
        });
    }

    pub(crate) fn compile(self) -> Result<Vec<T>> {
        let mut producers = vec![None; self.resources.len()];
        for (index, pass) in self.passes.iter().enumerate() {
            for &ResourceId(resource) in &pass.writes {
                let producer = producers
                    .get_mut(resource)
                    .ok_or_else(|| Error(format!("invalid resource in pass {}", pass.name)))?;
                if producer.replace(index).is_some() {
                    return Err(Error(format!(
                        "multiple writers for render resource {}",
                        self.resources[resource].name
                    )));
                }
            }
        }

        let mut dependencies = vec![0; self.passes.len()];
        let mut consumers = vec![Vec::new(); self.passes.len()];
        for (index, pass) in self.passes.iter().enumerate() {
            for &ResourceId(resource) in &pass.reads {
                let resource_info = self
                    .resources
                    .get(resource)
                    .ok_or_else(|| Error(format!("invalid resource in pass {}", pass.name)))?;
                if let Some(producer) = producers[resource] {
                    dependencies[index] += 1;
                    consumers[producer].push(index);
                } else if !resource_info.imported {
                    return Err(Error(format!(
                        "pass {} reads {} without a producer",
                        pass.name, resource_info.name
                    )));
                }
            }
        }

        let mut ready: VecDeque<_> = dependencies
            .iter()
            .enumerate()
            .filter_map(|(index, &count)| (count == 0).then_some(index))
            .collect();
        let mut order = Vec::with_capacity(self.passes.len());
        while let Some(next) = ready.pop_front() {
            order.push(next);
            for &consumer in &consumers[next] {
                dependencies[consumer] -= 1;
                if dependencies[consumer] == 0 {
                    ready.push_back(consumer);
                }
            }
        }
        if order.len() != self.passes.len() {
            return Err(Error("render graph dependency cycle".into()));
        }
        let mut work: Vec<_> = self
            .passes
            .into_iter()
            .map(|pass| Some(pass.work))
            .collect();
        Ok(order
            .into_iter()
            .map(|index| work[index].take().expect("unique pass in graph order"))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_passes_by_resource_dependency() {
        let mut graph = RenderGraph::default();
        let scene = graph.transient("scene color");
        let output = graph.import("output");
        graph.add_pass("tone map", &[scene], &[output], 1);
        graph.add_pass("geometry", &[], &[scene], 0);

        assert_eq!(graph.compile().unwrap(), [0, 1]);
    }

    #[test]
    fn rejects_missing_producers_and_cycles() {
        let mut missing = RenderGraph::default();
        let input = missing.transient("input");
        missing.add_pass("consumer", &[input], &[], ());
        assert!(missing.compile().unwrap_err().0.contains("input"));

        let mut cycle = RenderGraph::default();
        let a = cycle.transient("a");
        let b = cycle.transient("b");
        cycle.add_pass("a", &[b], &[a], ());
        cycle.add_pass("b", &[a], &[b], ());
        assert!(cycle.compile().unwrap_err().0.contains("cycle"));
    }
}
