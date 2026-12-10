pub mod compress;
pub mod cook;
pub mod ibl;
pub mod import_gltf;
pub mod import_texture;
pub mod meta;
pub mod pak;
pub mod project;
pub mod registry;

#[cfg(test)]
mod tests {
    use falx_runtime::{
        fileloader::{
            ANDROID_PACKAGE_TARGET, DX12_PACKAGE_TARGET, PC_VULKAN_PACKAGE_TARGET,
            WEB_PACKAGE_TARGET,
            cooked::SceneAsset,
            mount::{PakMount, PakV3Input, PakV3Writer},
            uid::{AssetUid, PackagePath, ResourceKind},
        },
        filesystem::{MemoryFileSystem, ready},
    };

    #[test]
    fn pak_v3_roundtrip_target_check_and_corruption_detection() {
        let uid = AssetUid::deterministic("test", "/assets/scenes/main");
        let path = PackagePath::parse("/assets/scenes/main").unwrap();
        let payload = SceneAsset::default().encode().unwrap();
        let bytes = PakV3Writer::write(
            ANDROID_PACKAGE_TARGET,
            &[(path, uid)],
            &[PakV3Input {
                uid,
                kind: ResourceKind::Scene,
                payload,
                dependencies: Vec::new(),
            }],
        )
        .unwrap();

        let fs = MemoryFileSystem::from_file("game.fpak", bytes.clone());
        let mount = ready(PakMount::open(fs, "game.fpak", ANDROID_PACKAGE_TARGET)).unwrap();
        assert_eq!(mount.entries().len(), 1);

        // Wrong target rejected.
        for wrong in [
            WEB_PACKAGE_TARGET,
            DX12_PACKAGE_TARGET,
            PC_VULKAN_PACKAGE_TARGET,
        ] {
            let fs = MemoryFileSystem::from_file("game.fpak", bytes.clone());
            assert!(ready(PakMount::open(fs, "game.fpak", wrong)).is_err());
        }

        // Truncated packages rejected before decode.
        for len in [0, 8, 20, 31, bytes.len() - 1] {
            let fs = MemoryFileSystem::from_file("game.fpak", bytes[..len].to_vec());
            assert!(ready(PakMount::open(fs, "game.fpak", ANDROID_PACKAGE_TARGET)).is_err());
        }

        // Corrupted magic rejected.
        let mut bad = bytes.clone();
        bad[0] = b'X';
        assert!(
            ready(PakMount::open(
                MemoryFileSystem::from_file("game.fpak", bad),
                "game.fpak",
                ANDROID_PACKAGE_TARGET,
            ))
            .is_err()
        );
    }
}
