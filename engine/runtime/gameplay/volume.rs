//! Project code owns typed NativeProfile accessors. Only owned, validated
//! descriptions enter the host's tables. No module callback is needed at sample time.
use crate::{
    binding::NativeProfile,
    fileloader::volume::VolumeRegistry,
    foundation::{Error, Result, ensure},
    volume::{Definition, TypeKey},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Const check used by generated project code, including wasm side modules.
#[doc(hidden)]
pub const fn check_identity<P: NativeProfile>(key: &str, version: u32) {
    assert!(P::VERSION == version, "gameplay volume version mismatch");
    let actual = P::KEY.as_bytes();
    let expected = key.as_bytes();
    assert!(
        actual.len() == expected.len(),
        "gameplay volume type mismatch"
    );
    let mut i = 0;
    while i < expected.len() {
        assert!(actual[i] == expected[i], "gameplay volume type mismatch");
        i += 1;
    }
}

/// Stable content of the gameplay snapshot's volumes.json. Also used by
/// editors which must inspect a project without executing its Rust code.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VolumeManifest {
    pub format: u32,
    pub registry: VolumeRegistry,
}

impl VolumeManifest {
    pub const FORMAT: u32 = 1;

    pub fn new(registry: VolumeRegistry) -> Result<Self> {
        let manifest = Self {
            format: Self::FORMAT,
            registry,
        };
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let manifest: Self = serde_json::from_slice(bytes)
            .map_err(|e| Error(format!("gameplay volume manifest: {e}")))?;
        manifest.validate()?;
        Ok(manifest)
    }

    fn validate(&self) -> Result<()> {
        ensure(
            self.format == Self::FORMAT,
            "unsupported gameplay volume format",
        )?;
        if self.registry.is_empty() {
            return Ok(());
        }
        let mut all = VolumeRegistry::builtins();
        let mut names: BTreeSet<_> = all.groups.iter().map(|g| g.0.as_str()).collect();
        for (name, key, _) in &self.registry.groups {
            ensure(
                names.insert(name),
                &format!("duplicate gameplay volume group '{name}'"),
            )?;
            ensure(
                self.registry.definitions.iter().any(|d| &d.key == key),
                &format!("unregistered gameplay volume type {key:?}"),
            )?;
        }
        for definition in &self.registry.definitions {
            ensure(
                matches!(definition.key, TypeKey::Native(_)),
                "gameplay requires native volume keys",
            )?;
        }
        all.definitions
            .extend_from_slice(&self.registry.definitions);
        all.groups.extend_from_slice(&self.registry.groups);
        all.compile([])?;
        Ok(())
    }
}

/// Transient Rust ABI, used once after checking the module build. The data
/// exported for Cook and the types actually linked into this module must agree.
#[derive(Default)]
pub struct VolumeExport {
    pub manifest: &'static [u8],
    profiles: Vec<Definition>,
}

pub type VolumeEntry = fn() -> VolumeExport;

impl VolumeExport {
    pub fn register<P: NativeProfile>(&mut self) {
        self.profiles.push(P::definition());
    }

    pub fn new(manifest: &'static [u8]) -> Self {
        Self {
            manifest,
            profiles: Vec::new(),
        }
    }

    pub fn validate(self) -> Result<VolumeRegistry> {
        if self.manifest.is_empty() && self.profiles.is_empty() {
            return Ok(VolumeRegistry::default());
        }
        let expected = VolumeManifest::decode(self.manifest)?.registry;
        ensure(
            expected.definitions.len() == self.profiles.len(),
            "gameplay volume profile count mismatch",
        )?;
        let mut seen = BTreeSet::new();
        for actual in &self.profiles {
            actual.validate()?;
            let key = &actual.key;
            ensure(
                seen.insert(key),
                &format!("duplicate gameplay profile {key:?}"),
            )?;
            let wanted = expected
                .definitions
                .iter()
                .find(|d| &d.key == key)
                .ok_or_else(|| Error(format!("unexpected gameplay volume type {key:?}")))?;
            ensure(
                actual.version == wanted.version,
                &format!(
                    "gameplay volume {key:?} version mismatch: expected {}, found {}",
                    wanted.version, actual.version
                ),
            )?;
            for field in &wanted.fields {
                ensure(
                    actual.fields.iter().any(|f| f == field),
                    &format!("gameplay volume {key:?} field '{}' mismatch", field.key),
                )?;
            }
            ensure(
                actual.fields.len() == wanted.fields.len(),
                &format!("gameplay volume {key:?} unexpected field"),
            )?;
        }
        Ok(expected)
    }
}
