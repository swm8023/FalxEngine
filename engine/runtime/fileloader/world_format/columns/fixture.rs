//! Small runtime-only fixtures use the registered writers. The project
//! partitioner depends on this crate and cannot be a dev dependency here.
use super::*;
use crate::{
    fileloader::{
        ecs_asset::Record,
        world_format::{
            CellAsset,
            cell_codec::{Purpose, ResolvedInput},
        },
    },
    foundation::binary::sha256,
    scene::components::{
        LodSpec, MeshRenderer,
        columns::{FileColumn, FileWriter, layout},
    },
};
use std::collections::BTreeMap;

struct File<'a> {
    purpose: Purpose,
    inputs: &'a BTreeMap<u32, ResolvedInput>,
    deps: BTreeMap<AssetUid, ResourceKind>,
    blocks: BTreeMap<&'static str, Vec<Vec<u8>>>,
}

impl FileWriter for File<'_> {
    fn dependency(&self, uid: AssetUid) -> Result<u32> {
        Ok(self.deps.keys().position(|&k| k == uid).unwrap() as u32)
    }
    fn intern(&mut self, key: &'static str, row: Vec<u8>) -> Result<u32> {
        let table = self.blocks.entry(key).or_default();
        if let Some(i) = table.iter().position(|v| *v == row) {
            return Ok(i as u32);
        }
        table.push(row);
        Ok(table.len() as u32 - 1)
    }
    fn input(&self, id: u32) -> Option<&ResolvedInput> {
        self.inputs.get(&id)
    }
    fn purpose(&self) -> Purpose {
        self.purpose
    }
}

pub(crate) fn encode(
    owner: AssetUid,
    uid: AssetUid,
    source: &CellAsset,
    inputs: &BTreeMap<u32, ResolvedInput>,
    purpose: Purpose,
) -> Result<Vec<u8>> {
    let registry = scene_registry()?;
    let mut file = File {
        purpose,
        inputs,
        deps: BTreeMap::new(),
        blocks: BTreeMap::new(),
    };
    for input in inputs.values() {
        let Some(model) = &input.model else { continue };
        let m = &model.definition;
        for level in &m.levels {
            file.deps.insert(level.geometry, ResourceKind::Mesh);
        }
        for material in m
            .slots
            .iter()
            .chain(m.levels.iter().flat_map(|l| &l.exceptions))
            .filter_map(|s| s.default_material)
            .chain(input.overrides.iter().map(|o| o.material))
        {
            file.deps.insert(material, ResourceKind::Material);
        }
    }
    let mut batches = vec![];
    for row in &source.entities {
        let mut direct: Record = row.clone();
        direct.components.remove(Hierarchy::KEY);
        direct.components.remove(MeshRenderer::KEY);
        direct.components.remove(LodSpec::KEY);
        if !direct
            .components
            .contains_key(crate::scene::Visibility::KEY)
        {
            direct.put(crate::scene::Visibility(true));
        }
        let mut batch = Batch::from_records(&registry, &[&direct])?;
        batch.columns.push(Column::new(
            Hierarchy::KEY,
            Hierarchy::encode(&[row], &mut file)?,
        ));
        if row.components.contains_key(MeshRenderer::KEY) {
            batch.columns.push(Column::new(
                MeshRenderer::KEY,
                MeshRenderer::encode(&[row], &mut file)?,
            ));
        }
        if inputs.contains_key(&row.id)
            && layout(row, file.input(row.id), purpose)?.emits(LodSpec::KEY)
        {
            batch.columns.push(Column::new(
                LodSpec::KEY,
                LodSpec::encode(&[row], &mut file)?,
            ));
        }
        batches.push(batch);
    }
    let mut shared = vec![];
    for (key, rows) in file.blocks {
        let component = match key {
            "models" | "overrides" => MeshRenderer::KEY,
            "rules" | "groups" => LodSpec::KEY,
            _ => unreachable!(),
        };
        let data = if key == "groups" {
            rows.concat()
        } else {
            pack_variable(&rows.iter().map(Vec::as_slice).collect::<Vec<_>>())?
        };
        shared.push(SharedBlock {
            component,
            key,
            rows: rows.len() as u32,
            data: data.into(),
        });
    }
    CellColumns {
        owner,
        uid,
        cell_id: source.cell_id,
        local_offset: source.local_offset,
        name: source.name.clone(),
        dependencies: file
            .deps
            .into_iter()
            .map(|(uid, kind)| Dependency {
                uid,
                kind,
                digest: sha256(uid.as_bytes()),
                estimated_bytes: 64,
            })
            .collect(),
        shared,
        batches,
    }
    .encode(&registry)
}
