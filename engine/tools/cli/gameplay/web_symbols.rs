//! Only the build machine needs Rust symbol spellings. The host and its PIC
//! modules exchange compact ordinals, scoped to one exact Web SDK.
use crate::Result;
use std::collections::{HashMap, HashSet};
use wasm_encoder::{EntityType, ExportSection, ImportSection, Module, RawSection};
use wasmparser::{Parser, Payload};

/// Verifies that a linked/post-bindgen Web Play host WASM exports every required
/// symbol, returning any missing names in declaration order.
pub(super) fn missing_exports<'a>(wasm: &[u8], required: &'a [&'a str]) -> Result<Vec<&'a str>> {
    let present: HashSet<&str> = super::wasm_exports(wasm)?.into_iter().collect();
    Ok(required
        .iter()
        .copied()
        .filter(|sym| !present.contains(sym))
        .collect())
}

fn bindgen_internal(name: &str) -> bool {
    [
        "__wbindgen",
        "_12wasm_bindgen8describe",
        "WasmDescribe",
        "_7web_sys",
        "_6js_sys",
    ]
    .iter()
    .any(|s| name.contains(s))
        || (name.contains("_12wasm_bindgen") && !name.ends_with("_12wasm_bindgen"))
}

/// Filter the --export-all result before bindgen's dead-code pass. This avoids
/// a second Cargo invocation with a different linker command on every build.
pub(super) fn host(raw: &[u8]) -> Result<(Vec<u8>, Vec<String>)> {
    let mut symbols = Vec::new();
    let bytes = rewrite(raw, None, |item, exports| {
        if item.name.starts_with("_R") {
            if !bindgen_internal(item.name) {
                let ordinal = symbols.len();
                symbols.push(item.name.to_owned());
                exports.export(&format!("@{ordinal:x}"), item.kind.into(), item.index);
            }
        } else if !item.name.starts_with("anon.") {
            // JS entry points, the shared memory/table, and compiler builtins.
            exports.export(item.name, item.kind.into(), item.index);
        }
    })?;
    Ok((bytes, symbols))
}

pub(super) fn side(raw: &[u8], symbols: &[String]) -> Result<Vec<u8>> {
    let mut aliases: HashMap<&str, String> = symbols
        .iter()
        .enumerate()
        .map(|(i, name)| (name.as_str(), format!("@{i:x}")))
        .collect();
    // GOT.func resolves module-local functions before falling back to the host.
    // Give local definitions their own names even if absent from the host SDK.
    for (i, name) in super::wasm_exports(raw)?.into_iter().enumerate() {
        if name.starts_with("_R") {
            aliases.entry(name).or_insert_with(|| format!("@l{i:x}"));
        }
    }
    rewrite(raw, Some(&aliases), |item, exports| {
        let name = aliases.get(item.name).map_or(item.name, String::as_str);
        exports.export(name, item.kind.into(), item.index);
    })
}

fn rewrite(
    raw: &[u8],
    aliases: Option<&HashMap<&str, String>>,
    mut export: impl FnMut(wasmparser::Export<'_>, &mut ExportSection),
) -> Result<Vec<u8>> {
    let mut module = Module::new();
    for payload in Parser::new(0).parse_all(raw) {
        match payload? {
            Payload::ExportSection(reader) => {
                let mut exports = ExportSection::new();
                for item in reader {
                    let item = item?;
                    if item.name.starts_with('@') {
                        return Err("reserved Play export prefix @".into());
                    }
                    export(item, &mut exports);
                }
                module.section(&exports);
            }
            Payload::ImportSection(reader) => {
                let mut imports = ImportSection::new();
                for item in reader.into_imports() {
                    let item = item?;
                    let name = match item.module {
                        "env" | "GOT.func" | "GOT.mem" => aliases
                            .and_then(|map| map.get(item.name))
                            .map_or(item.name, String::as_str),
                        _ => item.name,
                    };
                    imports.import(item.module, name, EntityType::try_from(item.ty)?);
                }
                module.section(&imports);
            }
            Payload::CustomSection(c) if matches!(c.name(), "name" | "producers") => {}
            other => {
                // Keep all indices and code unchanged, including dylink.0 and
                // wasm-bindgen descriptors. Only sections with names change.
                if let Some((id, range)) = other.as_section() {
                    module.section(&RawSection {
                        id,
                        data: &raw[range],
                    });
                }
            }
        }
    }
    Ok(module.finish())
}
