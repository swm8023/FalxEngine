use super::Result;
use falx_build::volume::GameplayProfiles;
use falx_runtime::volume::{TypeKey, ValueKind};
use std::{collections::BTreeMap, fmt::Write};

/// Rust resolves the type, version and each SourceField in the same compilation
/// as the behavior. Missing/renamed fields cannot silently turn into defaults.
pub(super) fn generate(profiles: &GameplayProfiles, modules: &[(&str, &str)]) -> Result<String> {
    if profiles.profiles.is_empty() {
        return Ok("pub fn volume_export() -> falx_runtime::gameplay::volume::VolumeExport { Default::default() }\n".into());
    }
    let mut paths = modules
        .iter()
        .enumerate()
        .map(|(i, (_, file))| (*file, format!("behavior_{i}")))
        .collect::<BTreeMap<_, _>>();
    let mut code = String::new();
    let mut body = String::new();
    for (name, (path, definition)) in &profiles.profiles {
        let next = paths.len();
        let module = paths.entry(path.as_str()).or_insert_with(|| {
            let module = format!("profile_{next}");
            writeln!(code, "#[path={path:?}] mod {module};").unwrap();
            module
        });
        let ty = format!("{module}::{name}");
        let TypeKey::Native(key) = &definition.key else {
            return Err("expected native gameplay profile".into());
        };
        writeln!(
            body,
            "const _: () = falx_runtime::gameplay::volume::check_identity::<{ty}>({key:?}, {});",
            definition.version
        )?;
        for field in &definition.fields {
            let accessor = field.key.to_ascii_uppercase();
            let value = match field.kind() {
                ValueKind::Float => "f32",
                ValueKind::Int => "i32",
                ValueKind::Bool => "bool",
                ValueKind::Vec2 => "[f32; 2]",
                ValueKind::Vec3 => "[f32; 3]",
                ValueKind::Vec4 => "[f32; 4]",
                ValueKind::Color => "falx_runtime::volume::LinearColor",
                ValueKind::Angle => "falx_runtime::volume::Angle",
                ValueKind::Quaternion => "falx_runtime::foundation::math::Quat",
                ValueKind::Enum => "String",
                ValueKind::Resource => "falx_runtime::fileloader::uid::AssetUid",
            };
            writeln!(
                body,
                "let _: &falx_runtime::binding::SourceField<{ty}, {value}> = &{ty}::{accessor};"
            )?;
        }
        writeln!(body, "export.register::<{ty}>();")?;
    }
    writeln!(
        code,
        "pub fn volume_export() -> falx_runtime::gameplay::volume::VolumeExport {{"
    )?;
    writeln!(
        code,
        "let mut export = falx_runtime::gameplay::volume::VolumeExport::new(include_bytes!(\"volumes.json\"));"
    )?;
    writeln!(code, "{body}export\n}}")?;
    Ok(code)
}
