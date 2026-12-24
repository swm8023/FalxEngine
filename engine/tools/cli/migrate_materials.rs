//! One-time idempotent 1.0 -> 2.0 `.material.toml` migration tool (`falx migrate-materials`).

use crate::Result;
use falx_build::{
    material_v2::{MaterialTomlV2, convert_v1_material_toml_to_v2, is_v2_material_toml},
    project::MaterialToml,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MigrationReport {
    pub scanned: usize,
    pub migrated: usize,
    pub already_v2: usize,
    pub migrated_paths: Vec<String>,
    pub legacy_shaders: Vec<String>,
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        if entry.file_type()?.is_dir() {
            collect_files(&path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

/// Migrates all 1.0 `.material.toml` files under `<project_dir>/assets/` to 2.0 `.material.toml`
/// (`schema_version = 2`). Already-v2 files are skipped untouched (100% idempotent).
/// Also reports any legacy 1.0 `.shader.toml` files (containing `[passes.` or `[properties.`)
/// that need manual upgrade to single-file 2.0 `.wesl`.
pub fn migrate_project_materials(project_dir: &Path, dry_run: bool) -> Result<MigrationReport> {
    if !project_dir.is_dir() {
        return Err(format!("project directory not found: {}", project_dir.display()).into());
    }
    let assets_dir = project_dir.join("assets");
    let mut files = Vec::new();
    collect_files(&assets_dir, &mut files)?;
    files.sort();

    let mut report = MigrationReport::default();
    for path in files {
        let rel = path
            .strip_prefix(project_dir)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let lower = rel.to_ascii_lowercase();
        if lower.ends_with(".shader.toml") {
            let text = fs::read_to_string(&path)?;
            if text.contains("[passes.") || text.contains("[properties.") {
                report.legacy_shaders.push(rel);
            }
            continue;
        }
        if !lower.ends_with(".material.toml") {
            continue;
        }
        report.scanned += 1;
        let bytes = fs::read(&path)?;
        if is_v2_material_toml(&bytes) {
            // Validate existing v2 material and skip untouched.
            MaterialTomlV2::parse(&rel, &bytes)?;
            report.already_v2 += 1;
            continue;
        }
        let v1 = MaterialToml::parse(&rel, &bytes)?;
        let v2 = convert_v1_material_toml_to_v2(&v1);
        let out_bytes = v2.to_toml_bytes()?;
        // Roundtrip validate before writing.
        MaterialTomlV2::parse(&rel, &out_bytes)?;
        if !dry_run {
            fs::write(&path, &out_bytes)?;
        }
        report.migrated += 1;
        report.migrated_paths.push(rel);
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use falx_runtime::fileloader::uid::AssetUid;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn migrate_materials_is_idempotent_and_flags_legacy_shaders() {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("falx-migrate-test-{}-{stamp}", std::process::id()));
        fs::create_dir_all(dir.join("assets/materials")).unwrap();
        fs::create_dir_all(dir.join("assets/shaders")).unwrap();

        let mat_uid = AssetUid::deterministic("test", "/assets/materials/brick");
        let tex_uid = AssetUid::deterministic("test", "/assets/textures/brick_albedo");
        fs::write(
            dir.join("assets/materials/brick.material.toml"),
            format!(
                "uid = \"{mat_uid}\"\nbase_color = [0.8, 0.4, 0.3, 1.0]\nroughness = 0.65\nclearcoat = 0.5\nalpha_mode = \"mask\"\nbase_color_texture = \"{tex_uid}\"\n"
            ),
        )
        .unwrap();
        fs::write(
            dir.join("assets/shaders/old.shader.toml"),
            "name = \"Old\"\nsource = \"old.wesl\"\n[passes.forward]\nrole = \"forward_opaque\"\nvertex = \"vs\"\nfragment = \"fs\"\n",
        )
        .unwrap();

        // Dry run does not mutate disk
        let dry = migrate_project_materials(&dir, true).unwrap();
        assert_eq!(dry.scanned, 1);
        assert_eq!(dry.migrated, 1);
        assert_eq!(dry.already_v2, 0);
        assert_eq!(dry.legacy_shaders, vec!["assets/shaders/old.shader.toml"]);
        assert!(!is_v2_material_toml(
            &fs::read(dir.join("assets/materials/brick.material.toml")).unwrap()
        ));

        // First real run converts 1.0 -> 2.0
        let first = migrate_project_materials(&dir, false).unwrap();
        assert_eq!(first.migrated, 1);
        let migrated_bytes = fs::read(dir.join("assets/materials/brick.material.toml")).unwrap();
        assert!(is_v2_material_toml(&migrated_bytes));
        let parsed = MaterialTomlV2::parse("assets/materials/brick.material.toml", &migrated_bytes).unwrap();
        assert_eq!(parsed.uid, mat_uid);
        assert_eq!(parsed.textures.get("base_color_map"), Some(&Some(tex_uid)));

        // Second run is a complete no-op (idempotent!)
        let second = migrate_project_materials(&dir, false).unwrap();
        assert_eq!(second.scanned, 1);
        assert_eq!(second.migrated, 0);
        assert_eq!(second.already_v2, 1);
        assert_eq!(
            fs::read(dir.join("assets/materials/brick.material.toml")).unwrap(),
            migrated_bytes
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
