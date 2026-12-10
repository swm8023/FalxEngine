pub mod compress;
pub mod cook;
pub mod ibl;
pub mod import_gltf;
pub mod import_texture;
pub mod meta;
pub mod pak;
pub mod project;
pub mod registry;

use falx_runtime::{
    fileloader::{
        HEADER_SIZE, MAX_ENTRY, PACKAGE_MAGIC, PC_VULKAN_PACKAGE_TARGET, SCENE_ASSETS_VERSION,
        SCENE_MAGIC, SceneData, VERSION,
    },
    foundation::{Result, binary::Writer, ensure},
};

pub fn encode_scene(scene: &SceneData) -> Result<Vec<u8>> {
    scene.validate()?;
    let mut w = Writer::default();
    w.bytes(SCENE_MAGIC);
    w.u32(if scene.assets.is_some() {
        SCENE_ASSETS_VERSION
    } else {
        VERSION
    });
    w.u32(scene.objects.len() as u32);
    for f in scene
        .camera
        .eye
        .into_iter()
        .chain(scene.camera.look_at)
        .chain([scene.camera.fov_y, scene.camera.near, scene.camera.far])
    {
        w.f32(f);
    }
    for o in &scene.objects {
        w.u32(o.id);
        w.u32(o.primitive);
        w.string(&o.name);
        for f in o
            .transform
            .translation
            .into_iter()
            .chain(o.transform.rotation)
            .chain(o.transform.scale)
            .chain(o.color)
        {
            w.f32(f);
        }
    }
    if let Some(assets) = &scene.assets {
        assets.encode(&mut w)?;
    }
    ensure(
        w.0.len() as u64 <= MAX_ENTRY,
        "scene exceeds resource limit",
    )?;
    Ok(w.0)
}
pub fn build_package(scene: &SceneData, target: u32) -> Result<Vec<u8>> {
    ensure(target <= PC_VULKAN_PACKAGE_TARGET, "unknown package target")?;
    let scene = encode_scene(scene)?;
    let mut w = Writer::default();
    w.bytes(PACKAGE_MAGIC);
    w.u32(VERSION);
    w.u32(target);
    w.u32(1);
    w.u32(32);
    w.u32(1);
    w.u32(1);
    w.u64(HEADER_SIZE + 32);
    w.u64(scene.len() as u64);
    w.u32(VERSION);
    w.u32(0);
    w.bytes(&scene);
    Ok(w.0)
}
#[cfg(test)]
mod tests {
    use super::*;
    use falx_runtime::{
        fileloader::{ANDROID_PACKAGE_TARGET, FileLoader},
        filesystem::{MemoryFileSystem, ready},
    };

    #[test]
    fn android_package_roundtrips_and_rejects_other_targets() {
        let scene = SceneData::default();
        let target = ANDROID_PACKAGE_TARGET;
        let bytes = build_package(&scene, target).unwrap();
        let fs = MemoryFileSystem::from_file("game.fpak", bytes.clone());
        let mut loader = ready(FileLoader::open(fs, "game.fpak", target)).unwrap();
        assert_eq!(*ready(loader.scene(1)).unwrap(), scene);
        let fs = MemoryFileSystem::from_file("game.fpak", bytes);
        assert!(ready(FileLoader::open(fs, "game.fpak", 2)).is_err());
        assert!(build_package(&scene, PC_VULKAN_PACKAGE_TARGET + 1).is_err());
    }
    #[test]
    fn package_roundtrip_and_damage_are_checked_before_decode() {
        let scene = SceneData::default();
        let bytes = build_package(&scene, 1).unwrap();
        let fs = MemoryFileSystem::from_file("game.fpak", bytes.clone());
        let mut loader = ready(FileLoader::open(fs, "game.fpak", 1)).unwrap();
        assert_eq!(*ready(loader.scene(1)).unwrap(), scene);
        assert!(
            ready(FileLoader::open(
                MemoryFileSystem::from_file("p", bytes.clone()),
                "p",
                2
            ))
            .is_err()
        );
        for len in [0, 8, 23, 24, 40, bytes.len() - 1] {
            assert!(
                ready(FileLoader::open(
                    MemoryFileSystem::from_file("p", bytes[..len].to_vec()),
                    "p",
                    1
                ))
                .is_err()
            );
        }
        let mut corrupt = bytes.clone();
        corrupt[32..40].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(
            ready(FileLoader::open(
                MemoryFileSystem::from_file("p", corrupt),
                "p",
                1
            ))
            .is_err()
        );
        let mut corrupt = bytes;
        corrupt[56] = 0;
        let mut loader = ready(FileLoader::open(
            MemoryFileSystem::from_file("p", corrupt),
            "p",
            1,
        ))
        .unwrap();
        assert!(ready(loader.scene(1)).is_err());
    }
}
