//! Native-only alternate vertex entry. Work on Naga's canonical single-entry module.
//! User WESL, all varyings, material lookups and fragment stages remain unchanged.
use super::*;
use crate::scope::SpecializedStageV2;
use falx_runtime::fileloader::shader_v2::{CLUSTER_ENTRY, cluster_bindings};

pub(super) fn emit(
    root: &Path,
    path: &str,
    role: &str,
    bindings: &[Binding],
    vertex: &SpecializedStageV2,
    target: ShaderTarget,
) -> std::result::Result<Option<StageBlob>, ShaderCompileDiagnostic> {
    if target == ShaderTarget::Web
        || !matches!(
            role,
            "forward_opaque"
                | "gbuffer"
                | "deferred"
                | "shadow_depth"
                | "shadow_mask"
                | "shadow_opaque"
                | "pre_depth_opaque"
                | "pre_depth_mask"
                | "velocity_opaque"
                | "velocity_mask"
        )
        || bindings.iter().any(|b| b.group > 2)
        || !vertex.constants.is_empty()
    {
        return Ok(None);
    }
    let args = &vertex.module.entry_points[0].function.arguments;
    if !vertex.inputs.iter().any(|i| i.location == 7)
        || args.iter().any(|a| {
            !matches!(
                a.binding,
                Some(naga::Binding::Location {
                    location: 0..=7,
                    ..
                })
            )
        })
    {
        return Ok(None);
    }
    let diagnostic = |message: String| ShaderCompileDiagnostic::new(path, 1, 1, message);
    let Some((preamble, tail)) = vertex.wgsl.rsplit_once("@vertex") else {
        return Ok(None);
    };
    let Some((signature, body)) = tail.split_once('{') else {
        return Ok(None);
    };
    let Some((_, result)) = signature.split_once("->") else {
        return Ok(None);
    };
    let mut source = format!(
        "{preamble}
@group(3) @binding(0) var<storage,read> falx_cluster_vertices: array<f32>;
@group(3) @binding(1) var<storage,read> falx_cluster_refs: array<vec4<u32>>;
@vertex fn {CLUSTER_ENTRY}(@builtin(vertex_index) falx_cluster_id:u32) -> {result} {{
    let falx_ref=falx_cluster_refs[falx_cluster_id>>20u];
    let falx_vertex=falx_ref.x+(falx_cluster_id & 0xfffffu)*22u;
"
    );
    // Location 7 is object/material. Location 0..6 match MeshVertex's 88-byte ABI.
    let mut slots = signature.split("@location(").skip(1);
    for a in args {
        let Some(naga::Binding::Location { location, .. }) = a.binding else {
            return Ok(None);
        };
        let Some((loc, arg)) = slots.next().and_then(|p| p.split_once(')')) else {
            return Ok(None);
        };
        if loc.parse::<u32>().ok() != Some(location) {
            return Ok(None);
        }
        let Some((name, _)) = arg.split_once(':') else {
            return Ok(None);
        };
        let name = name.trim();
        if location == 7 {
            source.push_str(&format!("let {name}=falx_ref.yz;\n"));
        } else {
            let (start, n) =
                [(0, 3), (3, 3), (6, 4), (10, 2), (12, 2), (14, 4), (18, 4)][location as usize];
            let components = (start..start + n)
                .map(|i| format!("falx_cluster_vertices[falx_vertex+{i}u]"))
                .collect::<Vec<_>>();
            source.push_str(&format!(
                "let {name}=vec{n}<f32>({});\n",
                components.join(",")
            ));
        }
    }
    source.push_str(body);
    let module =
        naga::front::wgsl::parse_str(&source).map_err(|e| diagnostic(e.emit_to_string(&source)))?;
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .map_err(|e| diagnostic(e.emit_to_string(&source)))?;
    let reflected = crate::scope::reflect_stage_bindings(&module, &info, Stage::Vertex, path)?;
    let mut effective = bindings.to_vec();
    for expected in cluster_bindings() {
        if !reflected.iter().any(|b| {
            b.group == 3
                && b.binding == expected.binding
                && b.kind == expected.kind
                && b.stages == expected.stages
        }) {
            return Err(diagnostic(format!("invalid cluster vertex ABI for {role}")));
        }
        effective.push(expected);
    }
    let stage = SpecializedStageV2 {
        kind: Stage::Vertex,
        entry: CLUSTER_ENTRY.into(),
        module,
        info,
        wgsl: source,
        constants: vec![],
        bindings: reflected,
        inputs: vec![],
        workgroup_size: [1, 1, 1],
        unpruned_metallic_texture: None,
    };
    emit_stage_blob(root, path, role, &effective, &stage, target)
        .map(Some)
        .map_err(|e| diagnostic(e.to_string()))
}

pub(super) fn reference(blob_index: u32) -> CompiledStageRef {
    CompiledStageRef {
        kind: Stage::Vertex,
        entry: CLUSTER_ENTRY.into(),
        blob_index,
        constants: vec![],
        inputs: vec![],
        workgroup_size: [1, 1, 1],
    }
}
