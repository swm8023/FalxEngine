use crate::foundation::{Error, Result, binary::sha256, ensure};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{collections::BTreeMap, fmt};

pub const MAX_PACKAGE_PATH: usize = 512;

/// 128-bit stable asset identifier stored inside TOML/.meta authoring files and `.fpak` v3 indices.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct AssetUid(pub [u8; 16]);

impl AssetUid {
    pub const NIL: Self = Self([0; 16]);

    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }

    pub fn is_nil(&self) -> bool {
        self.0 == [0; 16]
    }

    /// Deterministically derives an RFC-4122 v5-like UUID from a namespace and logical name.
    pub fn deterministic(namespace: &str, name: &str) -> Self {
        let mut input = Vec::with_capacity(namespace.len() + name.len() + 1);
        input.extend_from_slice(namespace.as_bytes());
        input.push(0);
        input.extend_from_slice(name.as_bytes());
        let digest = sha256(&input);
        let mut bytes = [0_u8; 16];
        bytes.copy_from_slice(&digest[..16]);
        bytes[6] = (bytes[6] & 0x0f) | 0x50;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        Self(bytes)
    }

    /// Generates an RFC-4122 v4-like UUID from caller-provided entropy.
    pub fn generate(seed: u64, counter: u64) -> Self {
        let mut input = [0_u8; 24];
        input[..8].copy_from_slice(&seed.to_le_bytes());
        input[8..16].copy_from_slice(&counter.to_le_bytes());
        input[16..24].copy_from_slice(b"FLXUID04");
        let digest = sha256(&input);
        let mut bytes = [0_u8; 16];
        bytes.copy_from_slice(&digest[..16]);
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        Self(bytes)
    }

    pub fn parse(s: &str) -> Result<Self> {
        let raw = s.as_bytes();
        ensure(
            raw.len() == 36
                && raw[8] == b'-'
                && raw[13] == b'-'
                && raw[18] == b'-'
                && raw[23] == b'-',
            "invalid AssetUid format",
        )?;
        let hex_digit = |b: u8| -> Result<u8> {
            match b {
                b'0'..=b'9' => Ok(b - b'0'),
                b'a'..=b'f' => Ok(b - b'a' + 10),
                b'A'..=b'F' => Ok(b - b'A' + 10),
                _ => Err(Error("invalid hex digit in AssetUid".into())),
            }
        };
        let mut out = [0_u8; 16];
        let mut byte_idx = 0;
        let mut i = 0;
        while i < 36 {
            if matches!(i, 8 | 13 | 18 | 23) {
                i += 1;
                continue;
            }
            let hi = hex_digit(raw[i])?;
            let lo = hex_digit(raw[i + 1])?;
            out[byte_idx] = (hi << 4) | lo;
            byte_idx += 1;
            i += 2;
        }
        Ok(Self(out))
    }

    pub fn to_canonical(&self) -> String {
        format!("{self}")
    }
}

impl fmt::Display for AssetUid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = &self.0;
        write!(
            f,
            "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            b[0],
            b[1],
            b[2],
            b[3],
            b[4],
            b[5],
            b[6],
            b[7],
            b[8],
            b[9],
            b[10],
            b[11],
            b[12],
            b[13],
            b[14],
            b[15]
        )
    }
}

impl fmt::Debug for AssetUid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AssetUid({self})")
    }
}

impl Serialize for AssetUid {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_canonical())
    }
}

impl<'de> Deserialize<'de> for AssetUid {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        AssetUid::parse(&s).map_err(serde::de::Error::custom)
    }
}

/// Well-known deterministic UIDs for built-in `/engine/...` assets.
pub mod builtin_uids {
    use super::super::shader_v2::ShaderDomain;
    use super::AssetUid;

    use std::sync::LazyLock;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct BuiltinShaderInfo {
        pub path: &'static str,
        pub uid: AssetUid,
        pub domain: ShaderDomain,
    }

    // Define the lookup and the public getters from the same list. Streaming
    // checks membership for each dependency, including every non-builtin UID.
    macro_rules! builtins {
        (
            shaders { $($s_name:ident => $s_path:literal : $s_domain:ident),+ $(,)? }
            other { $($o_name:ident => $o_path:literal),+ $(,)? }
        ) => {
            struct Builtins {
                $($s_name: AssetUid,)+
                $($o_name: AssetUid,)+
            }

            static IDS: LazyLock<Builtins> = LazyLock::new(|| Builtins {
                $($s_name: AssetUid::deterministic("falx.engine", $s_path),)+
                $($o_name: AssetUid::deterministic("falx.engine", $o_path),)+
            });

            static ALL_SHADERS: LazyLock<Vec<BuiltinShaderInfo>> = LazyLock::new(|| {
                let ids = &*IDS;
                vec![
                    $(BuiltinShaderInfo {
                        path: $s_path,
                        uid: ids.$s_name,
                        domain: ShaderDomain::$s_domain,
                    }),+
                ]
            });

            $(pub fn $s_name() -> AssetUid { IDS.$s_name })+
            $(pub fn $o_name() -> AssetUid { IDS.$o_name })+

            pub fn all_shaders() -> &'static [BuiltinShaderInfo] {
                ALL_SHADERS.as_slice()
            }

            pub fn shader_info(uid: AssetUid) -> Option<BuiltinShaderInfo> {
                all_shaders().iter().copied().find(|info| info.uid == uid)
            }

            pub fn is_builtin(uid: AssetUid) -> bool {
                let ids = &*IDS;
                $(uid == ids.$s_name)||+ || $(uid == ids.$o_name)||+
            }
        };
    }

    builtins! {
        shaders {
            // Surface shaders
            lit_shader => "/engine/shaders/lit" : Surface,
            unlit_shader => "/engine/shaders/unlit" : Surface,
            // System / pipeline shaders
            deferred_lighting_shader => "/engine/shaders/deferred-lighting" : System,
            shadow_shader => "/engine/shaders/shadow" : System,
            velocity_shader => "/engine/shaders/velocity" : System,
            skinning_shader => "/engine/shaders/skinning" : Compute,
            light_tiles_shader => "/engine/shaders/light_tiles" : Compute,
            instance_cull_shader => "/engine/shaders/instance_cull" : Compute,
            select_lod_shader => "/engine/shaders/select_lod" : Compute,
            hiz_shader => "/engine/shaders/hiz" : Compute,
            hiz_test_shader => "/engine/shaders/hiz_test" : Compute,
            cluster_cull_shader => "/engine/shaders/cluster_cull" : Compute,
            skybox_shader => "/engine/shaders/skybox" : Skybox,
            sky_atmosphere_shader => "/engine/shaders/sky-atmosphere" : PostProcess,
            post_snapshot_shader => "/engine/shaders/post-snapshot" : PostProcess,
            post_ao_shader => "/engine/shaders/post-ao" : PostProcess,
            post_ssr_shader => "/engine/shaders/post-ssr" : PostProcess,
            post_debug_velocity_shader => "/engine/shaders/post-debug-velocity" : System,
            post_atmosphere_shader => "/engine/shaders/post-atmosphere" : PostProcess,
            post_taa_shader => "/engine/shaders/post-taa" : PostProcess,
            post_exposure_shader => "/engine/shaders/post-exposure" : PostProcess,
            post_dof_shader => "/engine/shaders/post-dof" : PostProcess,
            post_motion_blur_shader => "/engine/shaders/post-motion-blur" : PostProcess,
            post_bloom_shader => "/engine/shaders/post-bloom" : PostProcess,
            post_local_exposure_shader => "/engine/shaders/post-local-exposure" : PostProcess,
            post_color_shader => "/engine/shaders/post-color" : PostProcess,
            tone_map_shader => "/engine/shaders/tone-map" : PostProcess,
            ui_shader => "/engine/shaders/ui" : Ui,
            // Internal verification / debug shaders
            primitive_shader => "/engine/shaders/primitive" : System,
            texture_check_shader => "/engine/shaders/texture-check" : System,
            compute_check_shader => "/engine/shaders/compute-check" : Compute,
        }
        other {
            default_material => "/engine/materials/default",
            default_unlit_material => "/engine/materials/default_unlit",
            cube_mesh => "/engine/meshes/cube",
            plane_mesh => "/engine/meshes/plane",
            sphere_mesh => "/engine/meshes/sphere",
        }
    }
}

/// Validated logical package path: `/assets/arts/hero` or `/assets/arts/hero.body` or `/engine/...`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PackagePath(String);

impl PackagePath {
    pub fn parse(raw: &str) -> Result<Self> {
        ensure(
            !raw.is_empty() && raw.len() <= MAX_PACKAGE_PATH,
            "invalid package path length",
        )?;
        ensure(
            raw.starts_with("/assets/")
                || raw.starts_with("/gameplay/")
                || raw.starts_with("/engine/"),
            "package path must start with /assets/, /gameplay/, or /engine/",
        )?;
        ensure(
            !raw.contains(['\\', ':', '\0', ' ', '\t', '\r', '\n']),
            "package path contains illegal characters",
        )?;
        let rest = &raw[1..];
        let segments: Vec<&str> = rest.split('/').collect();
        ensure(segments.len() >= 2, "package path missing asset name")?;
        for (idx, seg) in segments.iter().enumerate() {
            ensure(
                !seg.is_empty() && *seg != "." && *seg != "..",
                "invalid package path segment",
            )?;
            let is_last = idx + 1 == segments.len();
            if !is_last {
                ensure(
                    !seg.contains('.'),
                    "directory segments in package path must not contain dots",
                )?;
            } else if let Some((main, sub)) = seg.split_once('.') {
                ensure(
                    !main.is_empty() && !sub.is_empty() && !sub.contains('.'),
                    "invalid sub-asset syntax in package path",
                )?;
            }
        }
        Ok(Self(raw.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_engine(&self) -> bool {
        self.0.starts_with("/engine/")
    }

    pub fn is_assets(&self) -> bool {
        self.0.starts_with("/assets/")
    }

    pub fn is_behaviors(&self) -> bool {
        self.0.starts_with("/gameplay/")
    }

    pub fn main_path(&self) -> &str {
        match self.0.rsplit_once('/') {
            Some((prefix, last)) => match last.split_once('.') {
                Some((main, _)) => &self.0[..prefix.len() + 1 + main.len()],
                None => &self.0,
            },
            None => &self.0,
        }
    }

    pub fn sub_name(&self) -> Option<&str> {
        let (_, last) = self.0.rsplit_once('/')?;
        let (_, sub) = last.split_once('.')?;
        Some(sub)
    }

    pub fn with_sub(&self, sub: &str) -> Result<Self> {
        ensure(
            self.sub_name().is_none(),
            "cannot append sub-asset to existing sub-asset path",
        )?;
        Self::parse(&format!("{}.{sub}", self.0))
    }
}

impl fmt::Display for PackagePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Independent typed runtime resource kinds stored in `.falx/cache/` and `.fpak` v3.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(u32)]
pub enum ResourceKind {
    Scene = 1,
    Mesh = 2,
    Texture = 3,
    Ibl = 4,
    Material = 5,
    ShaderLibrary = 6,
    AnimationClip = 7,
    UiLayout = 8,
    Behavior = 9,
    Font = 10,
    WorldManifest = 11,
    Cell = 12,
    AnimationGraph = 13,
    VolumeType = 14,
    VolumeProfile = 15,
}

impl ResourceKind {
    pub fn from_u32(v: u32) -> Result<Self> {
        match v {
            1 => Ok(Self::Scene),
            2 => Ok(Self::Mesh),
            3 => Ok(Self::Texture),
            4 => Ok(Self::Ibl),
            5 => Ok(Self::Material),
            6 => Ok(Self::ShaderLibrary),
            7 => Ok(Self::AnimationClip),
            8 => Ok(Self::UiLayout),
            9 => Ok(Self::Behavior),
            10 => Ok(Self::Font),
            11 => Ok(Self::WorldManifest),
            12 => Ok(Self::Cell),
            13 => Ok(Self::AnimationGraph),
            14 => Ok(Self::VolumeType),
            15 => Ok(Self::VolumeProfile),
            _ => Err(Error(format!("unknown resource kind {v}"))),
        }
    }

    pub fn is_volume(self) -> bool {
        matches!(self, Self::VolumeType | Self::VolumeProfile)
    }
}

/// Bidirectional index between logical `PackagePath` and stable `AssetUid`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetIndex {
    pub path_to_uid: BTreeMap<String, AssetUid>,
    pub uid_to_path: BTreeMap<AssetUid, String>,
    pub uid_to_kind: BTreeMap<AssetUid, ResourceKind>,
}

impl AssetIndex {
    pub fn insert(&mut self, path: PackagePath, uid: AssetUid, kind: ResourceKind) -> Result<()> {
        ensure(!uid.is_nil(), "AssetUid must not be nil")?;
        if let Some(existing) = self.path_to_uid.get(path.as_str()) {
            ensure(
                *existing == uid,
                &format!("package path collision at {path}"),
            )?;
        }
        if let Some(old_path) = self.uid_to_path.insert(uid, path.as_str().to_owned())
            && old_path != path.as_str()
        {
            self.path_to_uid.remove(&old_path);
        }
        self.path_to_uid.insert(path.as_str().to_owned(), uid);
        self.uid_to_kind.insert(uid, kind);
        Ok(())
    }

    pub fn resolve_path(&self, path: &str) -> Option<AssetUid> {
        self.path_to_uid.get(path).copied()
    }

    pub fn resolve_uid(&self, uid: AssetUid) -> Option<&str> {
        self.uid_to_path.get(&uid).map(String::as_str)
    }

    pub fn kind(&self, uid: AssetUid) -> Option<ResourceKind> {
        self.uid_to_kind.get(&uid).copied()
    }

    pub fn remove_uid(&mut self, uid: AssetUid) {
        if let Some(path) = self.uid_to_path.remove(&uid) {
            self.path_to_uid.remove(&path);
        }
        self.uid_to_kind.remove(&uid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uid_roundtrip_and_deterministic_generation() {
        let a = AssetUid::deterministic("falx.test", "/assets/arts/hero");
        let b = AssetUid::deterministic("falx.test", "/assets/arts/hero");
        let c = AssetUid::deterministic("falx.test", "/assets/arts/hero.body");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(!a.is_nil());
        let parsed = AssetUid::parse(&a.to_canonical()).unwrap();
        assert_eq!(parsed, a);
        assert!(AssetUid::parse("not-a-uuid").is_err());
    }

    #[test]
    fn package_path_validates_roots_and_dot_subassets() {
        let main = PackagePath::parse("/assets/arts/hero").unwrap();
        assert!(main.is_assets());
        assert_eq!(main.main_path(), "/assets/arts/hero");
        assert_eq!(main.sub_name(), None);

        let sub = main.with_sub("body").unwrap();
        assert_eq!(sub.as_str(), "/assets/arts/hero.body");
        assert_eq!(sub.main_path(), "/assets/arts/hero");
        assert_eq!(sub.sub_name(), Some("body"));

        assert!(
            PackagePath::parse("/engine/shaders/lit")
                .unwrap()
                .is_engine()
        );
        assert!(
            PackagePath::parse("/gameplay/main_mode")
                .unwrap()
                .is_behaviors()
        );
        assert!(PackagePath::parse("assets/arts/hero").is_err());
        assert!(PackagePath::parse("/assets/a.b/hero").is_err());
        assert!(PackagePath::parse("/assets/arts/hero.a.b").is_err());
        assert!(PackagePath::parse("/assets/../secret").is_err());
        assert!(sub.with_sub("nested").is_err());
    }

    #[test]
    fn asset_index_detects_path_collisions_and_supports_rename() {
        let mut index = AssetIndex::default();
        let u1 = AssetUid::deterministic("t", "1");
        let u2 = AssetUid::deterministic("t", "2");
        index
            .insert(
                PackagePath::parse("/assets/arts/brick").unwrap(),
                u1,
                ResourceKind::Texture,
            )
            .unwrap();
        assert!(
            index
                .insert(
                    PackagePath::parse("/assets/arts/brick").unwrap(),
                    u2,
                    ResourceKind::Texture,
                )
                .is_err()
        );
        // Moving/renaming u1 updates reverse & forward maps cleanly.
        index
            .insert(
                PackagePath::parse("/assets/env/brick_albedo").unwrap(),
                u1,
                ResourceKind::Texture,
            )
            .unwrap();
        assert_eq!(index.resolve_path("/assets/arts/brick"), None);
        assert_eq!(index.resolve_path("/assets/env/brick_albedo"), Some(u1));
        assert_eq!(index.resolve_uid(u1), Some("/assets/env/brick_albedo"));
    }

    #[test]
    fn world_streaming_resource_kinds_and_builtins_roundtrip() {
        assert_eq!(
            ResourceKind::from_u32(ResourceKind::WorldManifest as u32).unwrap(),
            ResourceKind::WorldManifest
        );
        assert_eq!(
            ResourceKind::from_u32(ResourceKind::Cell as u32).unwrap(),
            ResourceKind::Cell
        );
        assert!(builtin_uids::is_builtin(builtin_uids::cube_mesh()));
        assert!(builtin_uids::is_builtin(builtin_uids::default_material()));
        assert!(!builtin_uids::is_builtin(AssetUid::deterministic(
            "test", "custom"
        )));
    }
}

#[test]
fn animation_graph_has_a_distinct_wire_kind() {
    let kind = ResourceKind::from_u32(13).expect("animation graph wire tag");
    assert_eq!(serde_json::json!(kind), "AnimationGraph");
}

#[test]
fn volume_wire_kinds_append_to_existing_package_tags() {
    for (i, name) in [
        "Scene",
        "Mesh",
        "Texture",
        "Ibl",
        "Material",
        "ShaderLibrary",
        "AnimationClip",
        "UiLayout",
        "Behavior",
        "Font",
        "WorldManifest",
        "Cell",
        "AnimationGraph",
        "VolumeType",
        "VolumeProfile",
    ]
    .iter()
    .enumerate()
    {
        let tag = i as u32 + 1;
        let kind = ResourceKind::from_u32(tag).unwrap();
        assert_eq!(kind as u32, tag);
        assert_eq!(serde_json::json!(kind), *name);
    }
    assert!(ResourceKind::from_u32(16).is_err());
}
