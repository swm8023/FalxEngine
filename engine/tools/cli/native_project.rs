use crate::Result;
use falx_runtime::foundation::binary::{hex_encode, sha256};
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use std::{collections::BTreeMap, fs, io::Write, path::Path};

pub fn file_hashes(files: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    files
        .iter()
        .map(|(path, value)| (path.clone(), hex_encode(&sha256(value.as_bytes()))))
        .collect()
}

pub fn project_id(root: &Path) -> String {
    hex_encode(&sha256(root.to_string_lossy().as_bytes()))
}

// The signing key belongs to the builder account. Never store it under a served
// project, import it from a project file, or accept an artifact from the client.
pub(crate) fn builder_key() -> Result<Ed25519KeyPair> {
    let local = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("HOME"))
        .ok_or("missing local profile for shader signing")?;
    let dir = Path::new(&local).join(".falx-builder");
    fs::create_dir_all(&dir)?;
    let path = dir.join("editor-v1.pk8");
    if !path.exists() {
        let bytes = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .map_err(|_| "key generation failed")?;
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut f) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    f.set_permissions(fs::Permissions::from_mode(0o600))?;
                }
                f.write_all(bytes.as_ref())?;
                f.sync_all()?;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err.into()),
        }
    }
    Ed25519KeyPair::from_pkcs8(&fs::read(path)?).map_err(|_| "invalid shader signing key".into())
}

pub fn capabilities(root: &Path, registry: &impl serde::Serialize) -> Result<Vec<u8>> {
    let key = builder_key()?;
    Ok(serde_json::to_vec(&serde_json::json!({
        "protocol": 1, "ui": env!("CARGO_PKG_VERSION"), "project": project_id(root),
        "revision": hex_encode(&sha256(&serde_json::to_vec(registry)?)),
        "cooker": falx_build::cook::COOKER_VERSION,
        "targets": ["dx12", "vulkan"], "builder": key.public_key().as_ref(),
    }))?)
}

pub fn sign_library(root: &Path, target: &str, bytes: Vec<u8>) -> Result<Vec<u8>> {
    let digest = hex_encode(&sha256(&bytes));
    let manifest = format!("FalxEditor/1/{}/{target}/{digest}", project_id(root));
    let signature = builder_key()?.sign(manifest.as_bytes());
    let mut out = Vec::with_capacity(bytes.len() + 64);
    out.extend_from_slice(signature.as_ref());
    out.extend_from_slice(&bytes);
    Ok(out)
}
