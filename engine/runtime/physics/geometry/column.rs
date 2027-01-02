//! The derived column belongs only to the map codec. It must never be
//! captured as an authored component or written back to scene TOML.
use super::*;
use crate::{
    fileloader::world_format::{
        column_install::{ColumnAdapter, PreparedColumn, source_values},
        columns::{ColumnSchema, Encoding, pack_variable, variable_rows},
    },
    foundation::{
        Error, Result,
        binary::{Reader, Writer},
        ensure,
    },
};

/// 可选的独立碰撞网格。留空时从同一实体的模型 LOD 0 生成。
#[derive(Component, FalxComponent, Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[falx(key = "falx.collision_source", addable, column_with = SOURCE,
    label = "碰撞网格来源", category = "物理", icon = "box", order = 64)]
#[serde(default)]
pub struct CollisionSource {
    /// 指向导入的几何资源，可供多个不可见的碰撞体共用。
    #[falx(kind = "asset:Mesh", label = "几何资源", order = 10)]
    pub mesh: Option<AssetUid>,
    /// 每个子网格单独生成一个凸包，保留部件之间的间隙。
    #[falx(label = "按子网格组合凸包", order = 20)]
    pub split_submeshes: bool,
}

const SOURCE: ColumnAdapter = ColumnAdapter {
    schema: ColumnSchema::new(Encoding::Fixed {
        width: 17,
        validate: |bytes, _| ensure(bytes[16] <= 1, "invalid collision split flag"),
    }),
    encode: |rows| {
        let mut out = Writer::default();
        for source in source_values::<CollisionSource>(rows)? {
            out.bytes(source.mesh.unwrap_or_default().as_bytes());
            out.bool(source.split_submeshes);
        }
        Ok(out.0)
    },
    prepare: |column, count| {
        let mut input = Reader::new(&column.data);
        let mut sources = Vec::with_capacity(count);
        for _ in 0..count {
            let uid = AssetUid(input.fixed()?);
            sources.push(CollisionSource {
                mesh: (!uid.is_nil()).then_some(uid),
                split_submeshes: input.bool()?,
            });
        }
        input.done()?;
        Ok(PreparedColumn::values(sources))
    },
};

#[doc(hidden)]
#[derive(Component, FalxComponent, Serialize, Deserialize)]
#[falx(key = "falx.cooked_collision", column_with = COLLISION)]
pub struct CookedCollision {}

/// A batch owns one payload per distinct mesh. A four-byte row always
/// references a previous row in this batch, so decoding needs no World state.
pub fn encode_batch<'a>(meshes: impl Iterator<Item = &'a CollisionMesh>) -> Result<Vec<u8>> {
    let mut table = HashMap::new();
    let mut rows = Vec::new();
    for mesh in meshes {
        let index = rows.len() as u32;
        rows.push(match table.entry((mesh.uid(), mesh.version())) {
            std::collections::hash_map::Entry::Occupied(e) => u32::to_le_bytes(*e.get()).to_vec(),
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(index);
                mesh.encode()?
            }
        });
    }
    pack_variable(&rows.iter().map(Vec::as_slice).collect::<Vec<_>>())
}

const COLLISION: ColumnAdapter = ColumnAdapter {
    schema: ColumnSchema::new(Encoding::Variable(|row, _| {
        if row.len() != 4 {
            CollisionMesh::decode(row)?;
        }
        Ok(())
    })),
    encode: |_| {
        Err(Error(
            "collision columns require a geometry projection".into(),
        ))
    },
    prepare: |column, count| {
        let mut values: Vec<CollisionMesh> = Vec::with_capacity(count);
        for row in variable_rows(&column.data, count)? {
            let mesh = if let Ok(bytes) = row.try_into() {
                let index = u32::from_le_bytes(bytes);
                values
                    .get(index as usize)
                    .cloned()
                    .ok_or_else(|| Error(format!("invalid collision mesh reference {index}")))?
            } else {
                CollisionMesh::decode(row)?
            };
            values.push(mesh);
        }
        Ok(PreparedColumn::values(values))
    },
};
