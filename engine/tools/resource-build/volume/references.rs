//! Stable references for editor migration previews. Deliberately does not
//! compile, so callers can still find usages after a field was removed.
use super::*;
use crate::project::SceneToml;
use falx_runtime::{
    binding::{TargetKey, VolumeBinding},
    volume::TypeKey,
};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct FieldReference {
    pub asset: AssetUid,
    pub path: String,
    pub group: String,
    pub field: Option<String>,
    pub entity: Option<u32>,
    pub declaration: Option<usize>,
    pub target: Option<TargetKey>,
}

/// Pass None to find uses of a whole definition. Includes disabled values,
/// accepted automatic mappings and manual rules. Each source is listed once
/// per usage, irrespective of how many times its Level was placed.
pub fn affected_references(
    registry: &AssetRegistry,
    key: &TypeKey,
    field: Option<&str>,
    mut read: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<Vec<FieldReference>> {
    let mut result = Vec::new();
    let native = native_registry(registry);
    let mut groups = BTreeSet::new();
    for (name, ty, _) in &native.groups {
        if ty == key {
            groups.insert(name.clone());
        }
    }
    for asset in registry
        .records
        .values()
        .filter(|a| a.kind == ResourceKind::VolumeProfile)
    {
        let path = &asset.source_file;
        let VolumeSource::Profile(profile) = parse_source(path, &read(path)?)? else {
            return Err(Error(format!("{path}: expected VolumeProfile")));
        };
        for group in profile.groups {
            if &group.type_key != key {
                continue;
            }
            groups.insert(group.id.clone());
            if field.is_none_or(|f| group.fields.iter().any(|v| v.key == f)) {
                result.push(FieldReference {
                    asset: asset.uid,
                    path: path.clone(),
                    group: group.id,
                    field: field.map(str::to_owned),
                    entity: None,
                    declaration: None,
                    target: None,
                });
            }
        }
    }
    for asset in registry
        .records
        .values()
        .filter(|a| a.kind == ResourceKind::Scene)
    {
        let path = &asset.source_file;
        let scene = SceneToml::parse(path, &read(path)?)?;
        for row in &scene.entities {
            let Some(binding) = row.read::<VolumeBinding>()? else {
                continue;
            };
            for (i, d) in binding.declarations.iter().enumerate() {
                if !groups.contains(&d.group) {
                    continue;
                }
                let mut add = |source: Option<&str>, target: Option<&TargetKey>| {
                    if field.is_none() || source == field {
                        result.push(FieldReference {
                            asset: asset.uid,
                            path: path.clone(),
                            group: d.group.clone(),
                            field: source.map(str::to_owned),
                            entity: Some(row.id),
                            declaration: Some(i),
                            target: target.cloned(),
                        });
                    }
                };
                if d.accepted.is_empty() && d.rules.is_empty() {
                    add(None, None);
                }
                for target in &d.accepted {
                    add(Some(&target.field), Some(target));
                }
                for rule in &d.rules {
                    add(Some(&rule.source), Some(&rule.target));
                }
            }
        }
    }
    Ok(result)
}
