use falx_runtime::{
    fileloader::{
        ObjectData, SceneData, VERSION,
        assets::{MAX_FILES, MAX_PATH, valid_asset_path},
    },
    foundation::{
        Result, Transform,
        binary::{Reader, Writer},
        ensure,
    },
};
use std::{collections::BTreeMap, sync::Arc};

const PROJECT_ASSETS_VERSION: u32 = 2;
pub const MAX_PROJECT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub name: String,
    pub scene: SceneData,
    pub sources: Arc<BTreeMap<String, Vec<u8>>>,
}
impl Project {
    pub fn new(name: &str) -> Self {
        let mut scene = SceneData::default();
        scene.objects.push(ObjectData {
            id: 1,
            name: "Cube".into(),
            primitive: 0,
            transform: Transform {
                translation: [0., 0.5, 0.],
                ..Default::default()
            },
            color: [0.33, 0.66, 0.87, 1.],
        });
        scene.objects.push(ObjectData {
            id: 2,
            name: "Ground".into(),
            primitive: 1,
            transform: Transform {
                scale: [12., 1., 12.],
                ..Default::default()
            },
            color: [0.28, 0.31, 0.36, 1.],
        });
        Self {
            name: name.into(),
            scene,
            sources: Arc::default(),
        }
    }
    pub fn encode(&self) -> Result<Vec<u8>> {
        ensure(
            !self.name.trim().is_empty() && self.name.len() <= 256,
            "invalid project name",
        )?;
        let scene = falx_build::encode_scene(&self.scene)?;
        let mut w = Writer::default();
        w.bytes(b"FLXPRJ01");
        w.u32(if self.sources.is_empty() {
            VERSION
        } else {
            PROJECT_ASSETS_VERSION
        });
        w.string(&self.name);
        w.u32(scene.len() as u32);
        w.bytes(&scene);
        if !self.sources.is_empty() {
            ensure(self.sources.len() <= MAX_FILES, "too many project sources")?;
            w.u32(self.sources.len() as u32);
            for (path, bytes) in self.sources.iter() {
                ensure(
                    valid_asset_path(path),
                    &format!("invalid project source path {path}"),
                )?;
                ensure(
                    bytes.len() <= MAX_PROJECT_BYTES.saturating_sub(w.0.len()),
                    "project too large",
                )?;
                w.string(path);
                w.u32(bytes.len() as u32);
                w.bytes(bytes);
            }
        }
        ensure(w.0.len() <= MAX_PROJECT_BYTES, "project too large")?;
        Ok(w.0)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure(bytes.len() <= MAX_PROJECT_BYTES, "project too large")?;
        let mut r = Reader::new(bytes);
        ensure(r.bytes(8)? == b"FLXPRJ01", "invalid project signature")?;
        let version = r.u32()?;
        ensure(
            matches!(version, VERSION | PROJECT_ASSETS_VERSION),
            "unsupported project version",
        )?;
        let name = r.string(256)?;
        let len = r.u32()? as usize;
        let scene = SceneData::decode(r.bytes(len)?)?;
        let mut sources = BTreeMap::new();
        if version == PROJECT_ASSETS_VERSION {
            let count = r.u32()? as usize;
            ensure(count <= MAX_FILES, "too many project sources")?;
            for _ in 0..count {
                let path = r.string(MAX_PATH)?;
                ensure(
                    valid_asset_path(&path),
                    &format!("invalid project source path {path}"),
                )?;
                let size = r.u32()? as usize;
                ensure(
                    sources.insert(path, r.bytes(size)?.to_vec()).is_none(),
                    "duplicate project source",
                )?;
            }
        }
        r.done()?;
        let result = Self {
            name,
            scene,
            sources: Arc::new(sources),
        };
        result.encode()?;
        Ok(result)
    }
}
pub fn json_string(s: &str) -> String {
    let mut result = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => result.push_str("\\\""),
            '\\' => result.push_str("\\\\"),
            '\n' => result.push_str("\\n"),
            '\r' => result.push_str("\\r"),
            '\t' => result.push_str("\\t"),
            c if c < ' ' => result.push_str(&format!("\\u{:04x}", c as u32)),
            c => result.push(c),
        }
    }
    result.push('"');
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_snapshot_retains_authoring_sources() {
        let mut bytes = Project::new("Assets").encode().unwrap();
        bytes[8..12].copy_from_slice(&2_u32.to_le_bytes());
        let mut payload = Writer::default();
        payload.u32(1);
        payload.string("materials/metal.material.toml");
        payload.u32(3);
        payload.bytes(b"abc");
        bytes.extend(payload.0);
        let decoded = Project::decode(&bytes).unwrap();
        assert_eq!(decoded.encode().unwrap(), bytes);
    }
}
