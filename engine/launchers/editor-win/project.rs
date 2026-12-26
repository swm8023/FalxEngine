use falx_runtime::{
    fileloader::{
        shader_v2::{ShaderLibraryV2, StageBlobPayload},
        uid::AssetUid,
    },
    foundation::binary::{hex_encode, sha256},
};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf, time::Duration};

pub fn origin(value: &str) -> Result<String, String> {
    falx_runtime::fileloader::cloud::parse_origin(value).map(|addr| format!("http://{addr}"))
}

#[derive(Deserialize, Serialize, Clone)]
pub struct Server {
    pub protocol: u32,
    pub project: String,
    pub cooker: u32,
    pub targets: Vec<String>,
    pub builder: [u8; 32],
    pub revision: String,
    pub ui: String,
}
#[derive(Clone)]
pub struct Project {
    pub origin: String,
    pub target: String,
    pub server: Server,
    client: ureq::Agent,
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(45)))
        .build()
        .into()
}

impl Project {
    pub fn probe(addr: &str, target: &str) -> Result<Self, String> {
        let origin = origin(addr)?;
        let mut response = agent()
            .get(format!("{origin}/api/editor/capabilities"))
            .call()
            .map_err(|e| e.to_string())?;
        if response.status() != 200 {
            return Err("工程服务器拒绝连接或重定向".into());
        }
        let bytes = response
            .body_mut()
            .with_config()
            .limit(65536)
            .read_to_vec()
            .map_err(|e| e.to_string())?;
        let server: Server =
            serde_json::from_slice(&bytes).map_err(|_| "工程服务器缺少原生编辑器协议")?;
        if server.protocol != 1
            || server.cooker != falx_build::cook::COOKER_VERSION
            || server.ui != env!("CARGO_PKG_VERSION")
            || !matches!(target, "dx12" | "vulkan")
            || !server.targets.iter().any(|s| s == target)
            || server.project.len() != 64
            || !server.project.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return Err(format!(
                "协议或资源版本不兼容，需要 Editor 1 / Cook {}",
                falx_build::cook::COOKER_VERSION
            ));
        }
        Ok(Self {
            origin,
            target: target.into(),
            server,
            client: agent(),
        })
    }

    pub fn shaders(&self, data: &[u8]) -> Result<ShaderLibraryV2, String> {
        let (signature, bytes) = data.split_at_checked(64).ok_or("Shader 包不完整")?;
        let message = format!(
            "FalxEditor/1/{}/{}/{}",
            self.server.project,
            self.target,
            hex_encode(&sha256(bytes))
        );
        UnparsedPublicKey::new(&ED25519, self.server.builder)
            .verify(message.as_bytes(), signature)
            .map_err(|_| "Shader 签名不匹配，请检查构建服务和受信任密钥")?;
        let lib = ShaderLibraryV2::decode(bytes).map_err(|e| e.0)?;
        if lib.shaders.is_empty()
            || lib.blobs.is_empty()
            || lib.shaders.iter().any(|entry| {
                entry.variants.iter().any(|v| {
                    v.stages.is_empty()
                        || v.stages.iter().any(|s| {
                            s.entry.is_empty()
                                || !lib
                                    .blobs
                                    .get(s.blob_index as usize)
                                    .is_some_and(|blob| match &blob.payload {
                                        StageBlobPayload::Dxil(b) => {
                                            self.target == "dx12" && b.starts_with(b"DXBC")
                                        }
                                        StageBlobPayload::Spirv(b) => {
                                            self.target == "vulkan" && b.first() == Some(&0x07230203)
                                        }
                                        _ => false,
                                    })
                        })
                })
            })
        {
            return Err("Shader 目标或入口与设备不匹配".into());
        }
        Ok(lib)
    }

    pub fn bootstrap(&self, rescan: bool, attached: bool) -> Result<serde_json::Value, String> {
        let response = if rescan {
            self.client
                .post(format!("{}/api/project/rescan", self.origin))
                .header("Origin", &self.origin)
                .send_empty()
        } else {
            self.client
                .get(format!("{}/api/project/bootstrap", self.origin))
                .call()
        };
        let raw = response
            .map_err(|e| e.to_string())?
            .body_mut()
            .with_config()
            .limit(64 * 1024)
            .read_to_vec()
            .map_err(|e| e.to_string())?;
        let mut info: serde_json::Value =
            serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
        if info["project_id"] != self.server.project || info["protocol"] != 2 {
            return Err("工程身份或协议不匹配，请重新连接".into());
        }
        if attached && !rescan {
            // The native World survives WebView reloads. The view submits its
            // known versions for a delta after reattaching.
            info["file_hashes"] = serde_json::json!({});
            return Ok(info);
        }
        let uid = AssetUid::parse(info["editor_startup_scene"].as_str().unwrap_or_default())
            .map_err(|e| e.to_string())?;
        let revision = info["revision"]
            .as_str()
            .filter(|s| s.len() == 64 && s.bytes().all(|v| v.is_ascii_hexdigit()))
            .ok_or("无效的工程版本")?;
        let url = format!(
            "{}/api/project/document?uid={uid}&root=1&revision={revision}",
            self.origin
        );
        let mut attempt = 0;
        let body = loop {
            match self.client.get(&url).call().and_then(|mut response| {
                response
                    .body_mut()
                    .with_config()
                    .limit(256 * 1024 * 1024)
                    .read_to_vec()
            }) {
                Ok(data) => break data,
                Err(e)
                    if attempt >= 3
                        || matches!(
                            e,
                            ureq::Error::StatusCode(400..=407 | 409..=428 | 430..=499)
                        ) =>
                {
                    return Err(format!("读取启动场景 {uid} 失败: {e}"));
                }
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(500 << attempt));
                    attempt += 1;
                }
            }
        };
        let mut document: serde_json::Value =
            serde_json::from_slice(&body).map_err(|e| e.to_string())?;
        if document["project_id"] != self.server.project || document["revision"] != info["revision"]
        {
            return Err("工程身份或版本不匹配，请重新连接".into());
        }
        for field in [
            "files",
            "registry",
            "file_hashes",
            "versions",
            "behavior_schemas",
        ] {
            info[field] = document[field].take();
        }
        Ok(info)
    }

    /// The server signs the module for the project, host profile and pinned builder.
    /// Never take executable bytes from the WebView command payload.
    pub fn prepare_gameplay(&self, revision: Option<&str>) -> Result<(), String> {
        use falx_runtime::{fileloader::release, gameplay::bridge};
        let target = if cfg!(debug_assertions) {
            "windows-debug"
        } else {
            "windows-release"
        };
        let version = match revision {
            Some(s) if s.len() == 64 && s.bytes().all(|v| v.is_ascii_hexdigit()) => {
                format!("&revision={s}")
            }
            Some(_) => return Err("无效的工程版本".into()),
            None => String::new(),
        };
        let mut response = self
            .client
            .post(format!(
                "{}/api/gameplay/build?target={target}{version}",
                self.origin
            ))
            .header("Origin", &self.origin)
            .config()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(600)))
            .build()
            .send_empty()
            .map_err(|e| e.to_string())?;
        let status = response.status();
        let data = response
            .body_mut()
            .with_config()
            .limit(256 * 1024 * 1024)
            .read_to_vec()
            .map_err(|e| e.to_string())?;
        if status != 200 {
            return Err(String::from_utf8_lossy(&data).into_owned());
        }
        let (signature, bytes) = data
            .split_at_checked(64)
            .ok_or("incomplete gameplay module")?;
        let hash = release::digest(bytes);
        let message = format!(
            "FalxEditor/1/{}/gameplay-{target}/{hash}",
            self.server.project
        );
        UnparsedPublicKey::new(&ED25519, self.server.builder)
            .verify(message.as_bytes(), signature)
            .map_err(|_| "Gameplay signature mismatch")?;
        if bytes.is_empty() {
            bridge::set_factory(None);
            return Ok(());
        }
        if !cfg!(feature = "shared-runtime") {
            return Err("Build the native editor with build-editor-win to use Rust gameplay".into());
        }
        let (expected, bytes) = bytes
            .split_at_checked(32)
            .ok_or("incomplete engine fingerprint")?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let actual = bridge::engine_fingerprint(exe.parent().ok_or("missing engine directory")?)
            .map_err(|e| e.to_string())?;
        if expected != actual {
            return Err("工程服务器的引擎与本机不同，请使用同一构建的编辑器".into());
        }
        let hash = release::digest(bytes);
        let file = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("missing local app data")?)
            .join("FalxEngine/gameplay")
            .join(format!("{hash}.dll"));
        if fs::read(&file).as_deref().ok() != Some(bytes) {
            release::atomic_write(&file, bytes).map_err(|e| e.0)?;
        }
        let file = file.canonicalize().map_err(|e| e.to_string())?;
        if release::digest(&fs::read(&file).map_err(|e| e.to_string())?) != hash {
            return Err("Gameplay file changed".into());
        }
        // SAFETY: the pinned project builder signed this exact local build.
        let factory = unsafe { bridge::load(&file, &hash) }.map_err(|e| e.0)?;
        bridge::set_factory(Some(factory));
        Ok(())
    }

    pub fn fetch_library(&self) -> Result<ShaderLibraryV2, String> {
        let bytes = self
            .client
            .post(format!(
                "{}/api/shaders/compile?target={}&base=1",
                self.origin, self.target
            ))
            .header("Origin", &self.origin)
            .send_empty()
            .map_err(|e| e.to_string())?
            .body_mut()
            .with_config()
            .limit(128 * 1024 * 1024)
            .read_to_vec()
            .map_err(|e| e.to_string())?;
        self.shaders(&bytes)
    }

    pub fn fetch_single_shader(&self, uid: &str) -> Result<ShaderLibraryV2, String> {
        let mut response = self
            .client
            .post(format!(
                "{}/api/shaders/compile-one?uid={uid}&target={}",
                self.origin, self.target
            ))
            .header("Origin", &self.origin)
            .config()
            .http_status_as_error(false)
            .build()
            .send_empty()
            .map_err(|e| e.to_string())?;
        let status = response.status();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(64 * 1024 * 1024)
            .read_to_vec()
            .map_err(|e| e.to_string())?;
        if status != 200 {
            return Err(String::from_utf8_lossy(&bytes).into_owned());
        }
        self.shaders(&bytes)
    }

    // The cache root is built from canonical IDs only. Hash the actual cached
    // bytes before revalidation, so a truncated or replaced file never gets a 304.
    pub fn asset(&self, uid: AssetUid, platform: &str) -> Result<Vec<u8>, String> {
        if !matches!(platform, "pc" | "android" | "web") {
            return Err("不支持的资源平台".into());
        }
        let root = local_dir()
            .join("Cache")
            .join(hex_encode(&sha256(self.origin.as_bytes())))
            .join(&self.server.project)
            .join(format!("{platform}-{}", self.server.cooker));
        let path = root.join(format!("{uid}.fcook"));
        let cached = fs::read(&path).ok();
        // A conditional request selects the digest-producing route even on a cold
        // client. The generic static route uses a timestamp/length ETag.
        let digest = cached
            .as_deref()
            .map(|bytes| hex_encode(&sha256(bytes)))
            .unwrap_or_default();
        let request = self
            .client
            .get(format!(
                "{}/.falx/cache/{platform}/{uid}.fcook",
                self.origin
            ))
            .header("If-None-Match", format!("\"{digest}\""));
        let mut response = request.call().map_err(|e| e.to_string())?;
        if response.status() == 304 {
            return cached.ok_or_else(|| "缓存缺失".into());
        }
        if response.status() != 200 {
            return Err("PC 资源响应无效".into());
        }
        let etag = response
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(512 * 1024 * 1024)
            .read_to_vec()
            .map_err(|e| e.to_string())?;
        if etag != format!("\"{}\"", hex_encode(&sha256(&bytes))) {
            return Err("PC 资源内容摘要不一致".into());
        }
        if fs::create_dir_all(&root).is_ok() {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let temp = path.with_extension(format!(
                "{}-{}.tmp",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            if fs::write(&temp, &bytes).is_ok() {
                let _ = fs::rename(temp, path);
            }
        }
        Ok(bytes)
    }
}
pub fn local_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA")).join("FalxEngine")
}

#[test]
fn rejects_external_or_ambiguous_addresses() {
    for s in [
        "8.8.8.8",
        "localhost:0",
        "127.0.0.1:22@host",
        "file:///c:/",
        "10.0.0.2/evil",
        "127.0.0.1:70000",
    ] {
        assert!(origin(s).is_err());
    }
    assert_eq!(origin("localhost").unwrap(), "http://127.0.0.1:8810");
    assert!(origin("192.168.0.2:8844").is_ok());
}
