//! Platform-independent geometry derivation after decoding, before assigning materials.
//! Registry scans never publish geometry. Preview and Cook share this entry point.
use crate::meta::ModelMeta;
use falx_runtime::{
    fileloader::{
        cooked::MeshAsset,
        hybrid::{ClusterNode, HYBRID_VERSION, HybridGeometry, MAX_CLUSTER_TRIANGLES},
        uid::AssetUid,
    },
    foundation::{
        Error, Result,
        binary::{blake3_256, hex_encode},
        ensure,
    },
};
use std::sync::Arc;

/// A GLB root and the primary Mesh sub-asset can be aliases of one decoded mesh.
pub(crate) fn source_geometry(source: &str, sub_index: usize) -> AssetUid {
    AssetUid::deterministic("geometry", &format!("{source}#{sub_index}"))
}

pub(crate) fn resolve_geometry(
    uid: AssetUid,
    mesh: &mut MeshAsset,
    meta: &ModelMeta,
    read: &dyn Fn(&str) -> Result<Vec<u8>>,
    publish: &mut dyn FnMut(&str, &[u8]) -> Result<()>,
) -> Result<bool> {
    // Hash effective decoded vertex streams (including external buffers), index
    // layout and sections before the importer projects any material overrides.
    if mesh.hybrid.is_some() {
        return Ok(true);
    }
    if !supported(mesh) {
        return Ok(false);
    }
    let mut input = mesh.encode()?;
    input.extend_from_slice(&meta.scale.to_bits().to_le_bytes());
    input.push(meta.generate_tangents as u8);
    let key = hex_encode(&blake3_256(&input));
    drop(input);
    let path = format!(".falx/cache/geometry/{uid}-v{HYBRID_VERSION}-{key}.hybrid");
    if let Ok(bytes) = read(&path)
        && let Some((hash, body)) = bytes.split_at_checked(32)
        && blake3_256(body) == hash
        && let Ok(cached) = MeshAsset::decode(body)
        && cached.hybrid.is_some()
    {
        *mesh = cached;
        return Ok(true);
    }
    derive(mesh)?;
    let body = mesh.encode()?;
    let mut bytes = Vec::with_capacity(body.len() + 32);
    bytes.extend_from_slice(&blake3_256(&body));
    bytes.extend_from_slice(&body);
    publish(&path, &bytes)?;
    Ok(false)
}

fn supported(mesh: &MeshAsset) -> bool {
    if mesh.binding.as_ref().is_some_and(|b| !b.weights.is_empty()) || mesh.morph_targets.is_some()
    {
        return false;
    }
    // Overlapping or disjoint authoring ranges have no unique inverse permutation.
    let mut first = 0;
    for s in &mesh.submeshes {
        if s.first_index != first || !s.index_count.is_multiple_of(3) {
            return false;
        }
        let Some(end) = first.checked_add(s.index_count) else {
            return false;
        };
        first = end;
    }
    first as usize == mesh.indices.len()
}

#[derive(Clone, Copy)]
struct Triangle {
    vertices: [u32; 3],
    original: u32,
    center: [f32; 3],
}

fn partition(
    triangles: &mut [Triangle],
    mesh: &MeshAsset,
    nodes: &mut Vec<ClusterNode>,
    first_index: u32,
    section: u32,
) {
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for tri in triangles.iter() {
        for index in tri.vertices {
            let v = mesh.vertices[index as usize].position;
            for k in 0..3 {
                min[k] = min[k].min(v[k]);
                max[k] = max[k].max(v[k]);
            }
        }
    }
    let at = nodes.len();
    let count = triangles.len() as u32;
    nodes.push(ClusterNode {
        min,
        max,
        section,
        first_index,
        index_count: 0,
        escape: 0,
    });
    if count <= MAX_CLUSTER_TRIANGLES {
        nodes[at].index_count = count * 3;
    } else {
        let axis = (0..3)
            .max_by(|&a, &b| (max[a] - min[a]).total_cmp(&(max[b] - min[b])))
            .unwrap();
        // Balanced at cluster boundaries, deterministic even for degenerate triangles.
        let mid = (count.div_ceil(MAX_CLUSTER_TRIANGLES) / 2 * MAX_CLUSTER_TRIANGLES) as usize;
        triangles.select_nth_unstable_by(mid, |a, b| {
            a.center[axis]
                .total_cmp(&b.center[axis])
                .then(a.original.cmp(&b.original))
        });
        let (left, right) = triangles.split_at_mut(mid);
        partition(left, mesh, nodes, first_index, section);
        partition(right, mesh, nodes, first_index + mid as u32 * 3, section);
    }
    nodes[at].escape = nodes.len() as u32;
}

fn derive(mesh: &mut MeshAsset) -> Result<()> {
    mesh.validate()?;
    ensure(
        mesh.vertices
            .iter()
            .all(|v| v.position.iter().all(|x| x.is_finite())),
        "nonfinite geometry",
    )?;
    let mut nodes = Vec::new();
    let mut original = Vec::with_capacity(mesh.indices.len() / 3);
    let mut remap = vec![u32::MAX; mesh.vertices.len()];
    let mut vertices = Vec::with_capacity(mesh.vertices.len());
    for section in 0..mesh.submeshes.len() {
        let sub = &mesh.submeshes[section];
        let first = sub.first_index;
        let end = first + sub.index_count;
        let mut triangles = Vec::with_capacity(sub.index_count as usize / 3);
        for (i, src) in mesh.indices[first as usize..end as usize]
            .chunks_exact(3)
            .enumerate()
        {
            let mut center = [0.; 3];
            let mut corners = [0; 3];
            for (corner, &index) in corners.iter_mut().zip(src) {
                *corner = index
                    .checked_add_signed(sub.base_vertex)
                    .filter(|&v| (v as usize) < mesh.vertices.len())
                    .ok_or_else(|| Error("invalid section base vertex or index".into()))?;
                for (out, v) in center
                    .iter_mut()
                    .zip(mesh.vertices[*corner as usize].position)
                {
                    *out += v / 3.;
                }
            }
            triangles.push(Triangle {
                vertices: corners,
                original: first / 3 + i as u32,
                center,
            });
        }
        partition(&mut triangles, mesh, &mut nodes, first, section as u32);
        let mut out = first as usize;
        for triangle in triangles {
            original.push(triangle.original);
            for index in triangle.vertices {
                let slot = &mut remap[index as usize];
                if *slot == u32::MAX {
                    *slot = vertices.len() as u32;
                    vertices.push(mesh.vertices[index as usize]);
                }
                mesh.indices[out] = *slot;
                out += 1;
            }
        }
        mesh.submeshes[section].base_vertex = 0;
    }
    // Preserve unreferenced vertices too. Each MeshVertex owns *all* attributes.
    for (index, &mapped) in remap.iter().enumerate() {
        if mapped == u32::MAX {
            vertices.push(mesh.vertices[index]);
        }
    }
    if original.iter().enumerate().all(|(i, &n)| n as usize == i) {
        original = Vec::new();
    }
    mesh.vertices = vertices;
    mesh.hybrid = Some(Arc::new(HybridGeometry { nodes, original }));
    mesh.validate()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        import_gltf::builtin_sphere_mesh,
        mesh_source,
        store::{MemoryWorkspaceStore, WorkspaceStore},
    };
    use falx_runtime::fileloader::uid::builtin_uids;

    #[test]
    fn hybrid_round_trip_keeps_order_attributes_and_sections() {
        let mut source = builtin_sphere_mesh(20, 20);
        for (i, v) in source.vertices.iter_mut().enumerate() {
            v.lightmap_uv[0] = i as f32;
            v.color[1] = i as f32;
        }
        let mut second = source.submeshes[0].clone();
        source.submeshes[0].index_count = 3 * 140;
        second.first_index = 3 * 140;
        second.index_count -= 3 * 140;
        second.slot_id = "second".into();
        second.base_vertex = -1;
        source.submeshes.push(second);
        for i in &mut source.indices[3 * 140..] {
            *i += 1;
        }
        let legacy = MeshAsset::decode(&source.encode().unwrap()).unwrap();
        assert!(legacy.hybrid.is_none());
        let mut mesh = legacy.clone();
        derive(&mut mesh).unwrap();
        let data = mesh.hybrid.as_ref().unwrap();
        assert!(data.nodes[0].escape > 1);
        assert_eq!(
            data.nodes
                .iter()
                .filter(|n| n.index_count != 0)
                .map(|n| n.index_count)
                .sum::<u32>(),
            mesh.indices.len() as u32
        );
        assert_ne!(mesh.indices, legacy.indices);
        let mut decoded = MeshAsset::decode(&mesh.encode().unwrap()).unwrap();
        assert_eq!(decoded, mesh);
        let indices = decoded.ordered_indices();
        for sub in &legacy.submeshes {
            for j in sub.first_index..sub.first_index + sub.index_count {
                let old = legacy.indices[j as usize]
                    .checked_add_signed(sub.base_vertex)
                    .unwrap();
                assert_eq!(
                    legacy.vertices[old as usize],
                    decoded.vertices[indices[j as usize] as usize]
                );
            }
        }
        let mut broken = mesh.encode().unwrap();
        broken.pop();
        assert!(MeshAsset::decode(&broken).is_err());
        Arc::make_mut(decoded.hybrid.as_mut().unwrap()).nodes[0].escape = u32::MAX;
        assert!(decoded.validate().is_err());
        let mut invalid = legacy;
        invalid.indices[0] = u32::MAX;
        assert!(derive(&mut invalid).is_err());
    }

    #[test]
    fn hybrid_import_reimport_and_platform_cook_share_decoded_glb() {
        use crate::import_gltf::build_sample_glb;
        let source = "assets/hybrid.glb";
        let data = build_sample_glb(&[("dense", &builtin_sphere_mesh(18, 20), None)], &[], None);
        verify_model_format(source, data);
    }

    #[test]
    fn hybrid_import_reimport_and_platform_cook_share_decoded_fbx() {
        verify_model_format(
            "assets/hybrid.fbx",
            crate::import_fbx::tests::hybrid_sample().into_bytes(),
        );
    }

    fn verify_model_format(source: &str, data: Vec<u8>) {
        use crate::{cook::cook_record_uncached, meta::CookPlatform, registry::scan_workspace};
        use falx_runtime::fileloader::{cooked::CookedAsset, uid::ResourceKind};
        let data0 = data.clone();
        let mut files = std::collections::BTreeMap::from([(source.to_owned(), data)]);
        let (mut registry, _) = scan_workspace(&mut files).unwrap();
        let store = MemoryWorkspaceStore::from_files(files);
        let record = registry
            .records
            .values()
            .find(|r| r.kind == ResourceKind::Mesh && r.source_file == source)
            .unwrap()
            .clone();
        mesh_source::import_definitions(&store, &registry, source).unwrap();
        let derived = || {
            store
                .snapshot()
                .into_iter()
                .filter(|(p, _)| p.ends_with(".hybrid"))
                .collect::<Vec<_>>()
        };
        let snapshot = derived();
        assert_eq!(snapshot.len(), 1);
        let version = format!("-v{HYBRID_VERSION}-");
        assert!(snapshot[0].0.contains(&version));
        let old = snapshot[0].0.replace(&version, "-v0-");
        store.write_file_atomic(&old, b"obsolete").unwrap();
        store.remove_file(&snapshot[0].0).unwrap();
        mesh_source::import_definitions(&store, &registry, source).unwrap();
        assert_eq!(store.read_file(&old).unwrap(), b"obsolete");
        assert_eq!(store.read_file(&snapshot[0].0).unwrap(), snapshot[0].1);
        store.remove_file(&old).unwrap();
        let path = mesh_source::model_path(record.uid);
        let mut logical = registry.model(record.uid).cloned().unwrap_or_else(|| {
            let outputs = mesh_source::import_definitions(&store, &registry, source).unwrap();
            mesh_source::parse_model(&path, &outputs[&path]).unwrap()
        });
        logical.cluster_rendering = false;
        registry.models.insert(record.uid, logical);
        assert!(
            !mesh_source::import_definitions(&store, &registry, source)
                .unwrap()
                .contains_key(&path)
        );
        let mut expected = None;
        for platform in [CookPlatform::Web, CookPlatform::Pc, CookPlatform::Android] {
            let CookedAsset::Mesh(mesh) = cook_record_uncached(&store, &record, platform).unwrap()
            else {
                panic!("mesh expected")
            };
            assert!(mesh.hybrid.is_some());
            let bytes = mesh.encode().unwrap();
            let mut legacy = mesh.clone();
            legacy.hybrid = None;
            let base = legacy.encode().unwrap().len();
            let twin = mesh.clone();
            assert!(Arc::ptr_eq(
                mesh.hybrid.as_ref().unwrap(),
                twin.hybrid.as_ref().unwrap()
            ));
            println!(
                "HYBRID {source} {platform:?} geometry={base} encoded_addition={} cache_bytes={} nodes={} order_u32={}",
                bytes.len() - base,
                snapshot[0].1.len(),
                mesh.hybrid.as_ref().unwrap().nodes.len(),
                mesh.hybrid.as_ref().unwrap().original.len()
            );
            assert_eq!(&bytes, expected.get_or_insert_with(|| bytes.clone()));
            assert_eq!(snapshot, derived());
            store.remove_file(&snapshot[0].0).unwrap();
        }
        if source.ends_with(".fbx") {
            let next = String::from_utf8(data0)
                .unwrap()
                .replace("0,200,0", "0,280,0");
            store.write_file_atomic(source, next.as_bytes()).unwrap();
            mesh_source::import_definitions(&store, &registry, source).unwrap();
            let second = derived();
            assert_eq!(second.len(), 1);
            assert_ne!(second[0].0, snapshot[0].0);
            let CookedAsset::Mesh(updated) =
                cook_record_uncached(&store, &record, CookPlatform::Pc).unwrap()
            else {
                panic!("mesh expected")
            };
            assert_ne!(updated.encode().unwrap(), expected.unwrap());
            assert_eq!(derived(), second);
        }
    }

    #[test]
    fn hybrid_cache_shared_repaired_and_independent_of_logical_switch() {
        let store = MemoryWorkspaceStore::default();
        let src = builtin_sphere_mesh(12, 16);
        let uid = builtin_uids::default_material();
        let mut model = mesh_source::geometry_model(uid, &src.geometry_info()).unwrap();
        let path = mesh_source::model_path(uid);
        assert!(model.cluster_rendering);
        let text = String::from_utf8(mesh_source::encode_model(&model).unwrap()).unwrap();
        let old = text
            .lines()
            .filter(|l| !l.starts_with("cluster_rendering"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            mesh_source::parse_model(&path, old.as_bytes())
                .unwrap()
                .cluster_rendering
        );
        model.cluster_rendering = false;
        assert!(
            !mesh_source::parse_model(&path, &mesh_source::encode_model(&model).unwrap())
                .unwrap()
                .cluster_rendering
        );
        let mut meta = ModelMeta::default();
        let resolve = |meta: &ModelMeta| {
            let mut mesh = src.clone();
            let hit = resolve_geometry(
                uid,
                &mut mesh,
                meta,
                &|p| store.read_file(p),
                &mut |p, b| store.write_file_atomic(p, b),
            )
            .unwrap();
            (hit, mesh)
        };
        let (hit, first) = resolve(&meta);
        assert!(!hit);
        assert_eq!(resolve(&meta), (true, first.clone()));
        let key = store.snapshot().into_keys().next().unwrap();
        store.write_file_atomic(&key, b"invalid").unwrap();
        assert_eq!(resolve(&meta), (false, first.clone()));
        store.remove_file(&key).unwrap();
        assert_eq!(resolve(&meta), (false, first));
        meta.scale *= 2.;
        assert!(!resolve(&meta).0);
    }
}
