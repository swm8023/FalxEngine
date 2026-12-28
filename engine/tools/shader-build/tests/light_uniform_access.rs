//! Dynamic indexing through a by-value View made Naga spill entire light tables
//! to function storage in the per-pixel loop. Check the actual Vulkan fragments.
use falx_runtime::{
    fileloader::{shader::Stage, shader_v2::StageBlobPayload},
    render::features::MAX_PUNCTUAL_LIGHTS,
};
use falx_shader_build::{ShaderCompileRequestV2, ShaderTarget, compile_single_shader_v2};
use std::{collections::HashSet, path::Path};

fn check_light_storage(words: &[u32], role: &str) {
    // View contains two MAX_PUNCTUAL_LIGHTS arrays. Match their types together
    // so unrelated arrays of the same length and small planar tables are allowed.
    let mut lengths = Vec::new();
    let mut arrays = Vec::new();
    let mut protected = Vec::new();
    let mut values = HashSet::new();
    let mut rest = &words[5..];
    while let Some(&head) = rest.first() {
        let (inst, tail) = rest.split_at((head >> 16) as usize);
        rest = tail;
        match (head & 0xffff, &inst[1..]) {
            // OpConstant, OpTypeArray, OpTypeStruct
            (43, [_, id, n]) if *n as usize == MAX_PUNCTUAL_LIGHTS => lengths.push(*id),
            (28, [id, _, n]) if lengths.contains(n) => arrays.push(*id),
            (30, [id, fields @ ..]) => {
                let tables: Vec<_> =
                    fields.iter().copied().filter(|t| arrays.contains(t)).collect();
                if tables.len() >= 2 {
                    protected.push(*id);
                    protected.extend(tables);
                }
            }
            // OpFunctionParameter, OpFunctionCall, OpLoad and OpCompositeExtract.
            // Only an OpStore of the whole value is a spill. Passing View to a
            // helper or zero-initializing an unrelated array of this type is fine.
            (55 | 57 | 61 | 81, [ty, id, ..]) if protected.contains(ty) => {
                values.insert(*id);
            }
            (62, [_, src, ..]) => assert!(
                !values.contains(src),
                "{role}: whole View or light table copy, index the uniform directly"
            ),
            _ => {}
        }
    }
    assert!(!protected.is_empty(), "{role}: missing View light table types");
}

fn check_fragments(path: &str, role: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let req = ShaderCompileRequestV2::default_only(path);
    let shader =
        compile_single_shader_v2(&root, &Default::default(), &req, ShaderTarget::Vulkan).unwrap();
    let mut variants = shader.entry.variants.iter().filter(|v| v.role == role).peekable();
    assert!(variants.peek().is_some(), "missing {role}");
    for variant in variants {
        let fs = variant.stages.iter().find(|s| s.kind == Stage::Fragment).unwrap();
        let StageBlobPayload::Spirv(words) = &shader.blobs[fs.blob_index as usize].payload else {
            panic!("expected SPIR-V for {role}");
        };
        check_light_storage(words, role);
    }
}

#[test]
fn standard_lit_forward_keeps_light_tables_in_uniform_storage() {
    check_fragments("engine/surface/lit.shader.toml", "forward_opaque");
}

#[test]
fn deferred_keeps_light_tables_in_uniform_storage() {
    check_fragments("engine/system/deferred-lighting.shader.toml", "tiled_lighting");
}
