//! Read the public contract beside a Gameplay Rust profile without loading a DLL.
//! A declaration names a public Rust type in that file and its conventional
//! group. A profile-only file needs neither a Behavior nor a .meta sidecar.
//!
//! ```ignore
//! // @volume Forest {"key":{"native":"game.forest"},"version":2,
//! //   "fields":[{"key":"density","default":{"float":0.0}}]}
//! #[derive(Default, falx_runtime::fileloader::ecs_asset::FalxComponent)]
//! #[falx(profile, key = "game.forest", version = 2)]
//! pub struct Forest {
//!     #[falx(source)]
//!     pub density: f32,
//! }
//! ```
//!
//! The CLI checks typed source accessors when compiling the project and the
//! host compares the linked definitions with this contract before activation.
use super::VolumeRegistry;
use falx_runtime::{
    foundation::{Error, Result, ensure},
    gameplay::volume::VolumeManifest,
    volume::Definition,
};
use std::collections::BTreeMap;

/// Keyed by Rust type / default group name, independent of file enumeration order.
/// Paths are used only by the build, never written into the public descriptor.
#[derive(Default)]
pub struct GameplayProfiles {
    pub profiles: BTreeMap<String, (String, Definition)>,
}

impl GameplayProfiles {
    pub fn scan(&mut self, path: &str, bytes: &[u8]) -> Result<()> {
        let Ok(source) = std::str::from_utf8(bytes) else {
            return Ok(());
        };
        let mut lines = source.lines().enumerate();
        while let Some((line, text)) = lines.next() {
            let Some(rest) = text.trim().strip_prefix("// @volume") else {
                continue;
            };
            if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
                continue;
            }
            let context = |reason: &str| Error(format!("{path}:{} @volume: {reason}", line + 1));
            let (name, json) = rest
                .trim()
                .split_once(char::is_whitespace)
                .ok_or_else(|| context("expected Rust type and definition"))?;
            let mut data = json.to_owned();
            let definition: Definition = loop {
                match serde_json::from_str(&data) {
                    Ok(d) => break d,
                    Err(e) if e.is_eof() => {
                        let Some(part) = lines
                            .next()
                            .and_then(|(_, l)| l.trim_start().strip_prefix("//"))
                        else {
                            return Err(context("incomplete definition"));
                        };
                        data.push('\n');
                        data.push_str(part);
                    }
                    Err(e) => return Err(context(&e.to_string())),
                }
            };
            definition.validate().map_err(|e| context(&e.0))?;
            for id in std::iter::once(name).chain(definition.fields.iter().map(|f| f.key.as_str()))
            {
                ensure(
                    id != "_"
                        && !id.starts_with(|c: char| c.is_ascii_digit())
                        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
                    &context(&format!("invalid Rust identifier '{id}'")).0,
                )?;
            }
            if let Some((old, _)) = self.profiles.get(name) {
                return Err(context(&format!(
                    "duplicate group {name} already declared in {old}"
                )));
            }
            self.profiles
                .insert(name.to_owned(), (path.to_owned(), definition));
        }
        Ok(())
    }

    pub fn manifest(&self) -> Result<VolumeManifest> {
        let mut registry = VolumeRegistry::default();
        for (group, (_, d)) in &self.profiles {
            registry.definitions.push(d.clone());
            registry
                .groups
                .push((group.clone(), d.key.clone(), d.version));
        }
        VolumeManifest::new(registry)
    }
}
