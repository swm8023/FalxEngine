use falx_runtime::{
    fileloader::{
        shader::{ShaderArtifact, ShaderLibrary},
        uid::AssetUid,
    },
    foundation::binary::{hex_encode, sha256},
};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use std::{fs, net::Ipv4Addr, path::PathBuf, time::Duration};

pub fn origin(value: &str) -> Result<String, String> {
    let value = value.trim().strip_prefix("http://").unwrap_or(value.trim());
    let (host, port) = value.split_once(':').unwrap_or((value, "8810"));
    let port = port
        .parse::<u16>()
        .ok()
        .filter(|x| *x != 0)
        .ok_or("端口无效")?;
    let ip = if host == "localhost" {
        Ipv4Addr::LOCALHOST
    } else {
        host.parse::<Ipv4Addr>()
            .map_err(|_| "请输入内部 IPv4 地址或 localhost")?
    };
    if !(ip.is_loopback()
        || ip.is_private()
        || (ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1])))
    {
        return Err("仅支持回环、内网和内部 VPN 地址".into());
    }
    Ok(format!("http://{ip}:{port}"))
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

    pub fn shaders(&self, data: &[u8]) -> Result<ShaderLibrary, String> {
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
        let lib = ShaderLibrary::decode(bytes).map_err(|e| e.0)?;
        if lib.variants.is_empty()
            || lib.variants.iter().any(|v| {
                v.stages.is_empty()
                    || v.stages.iter().any(|s| {
                        s.entry.is_empty()
                            || !match &s.artifact {
                                ShaderArtifact::Dxil(b) => {
                                    self.target == "dx12" && b.starts_with(b"DXBC")
                                }
                                ShaderArtifact::Spirv(b) => {
                                    self.target == "vulkan" && b.first() == Some(&0x07230203)
                                }
                                _ => false,
                            }
                    })
            })
        {
            return Err("Shader 目标或入口与设备不匹配".into());
        }
        Ok(lib)
    }

    pub fn bootstrap(&self, rescan: bool) -> Result<Vec<u8>, String> {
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
        response
            .map_err(|e| e.to_string())?
            .body_mut()
            .with_config()
            .limit(256 * 1024 * 1024)
            .read_to_vec()
            .map_err(|e| e.to_string())
    }

    pub fn fetch_library(&self) -> Result<ShaderLibrary, String> {
        let bytes = self
            .client
            .post(format!(
                "{}/api/shaders/compile?target={}",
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
