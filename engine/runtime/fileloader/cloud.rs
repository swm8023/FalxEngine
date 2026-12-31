//! Read-only release access to the editor's cooked asset endpoint.
use super::{
    cooked::{BootManifest, CookedAsset, MAX_COOKED_ENTRY},
    uid::AssetUid,
};
use crate::foundation::{
    Error, Result,
    binary::{hex_encode, sha256},
    ensure, log,
};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddrV4},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

pub fn parse_origin(value: &str) -> std::result::Result<SocketAddrV4, String> {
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
    Ok(SocketAddrV4::new(ip, port))
}

pub fn namespace(addr: SocketAddrV4, project: &str, platform: &str, cooker: u32) -> String {
    hex_encode(&sha256(
        format!("{addr}/{project}/{platform}/{cooker}").as_bytes(),
    ))
}

/// The address is supplied exclusively by option_env! in the release host.
/// Pinning the boot bytes also prevents accidentally mixing two exports.
pub fn binding(addr: SocketAddrV4, boot: &[u8]) -> String {
    format!("{addr}|{}", hex_encode(&sha256(boot)))
}

pub struct BoundServer {
    agent: ureq::Agent,
    base: String,
    namespace: String,
    post_process: crate::render::RenderQualitySettings,
    lighting_path: crate::render::LightingPath,
}

pub struct Download {
    pub bytes: Vec<u8>,
    pub digest: [u8; 32],
    asset: CookedAsset,
}

impl BoundServer {
    pub fn open(
        compiled: Option<&str>,
        bytes: Option<&[u8]>,
        platform: &str,
    ) -> Result<(Option<BootManifest>, Option<Self>)> {
        let boot = bytes.map(BootManifest::parse_json).transpose()?;
        let Some(config) = compiled else {
            ensure(
                boot.as_ref().is_none_or(|b| b.cloud.is_none()),
                "cloud boot needs a bound player",
            )?;
            return Ok((boot, None));
        };
        let mismatch = || Error("cloud player and boot.json do not match".into());
        let (origin, _) = config.split_once('|').ok_or_else(mismatch)?;
        let addr = parse_origin(origin).map_err(Error)?;
        let manifest = boot.as_ref().ok_or_else(mismatch)?;
        let cloud = manifest.cloud.as_ref().ok_or_else(mismatch)?;
        if config != binding(addr, bytes.ok_or_else(mismatch)?)
            || manifest.platform != platform
            || cloud.namespace != namespace(addr, &cloud.project, platform, cloud.cooker)
        {
            return Err(mismatch());
        }
        let cook_platform = match platform {
            "dx12" | "vulkan" => "pc",
            "web" | "android" => platform,
            _ => return Err(mismatch()),
        };
        let agent = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_connect(Some(Duration::from_secs(4)))
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .into();
        let source = Self {
            agent,
            base: format!("http://{addr}/.falx/cache/{cook_platform}"),
            namespace: cloud.namespace.clone(),
            post_process: cloud.post_process,
            lighting_path: manifest.lighting_path.unwrap_or_default(),
        };
        Ok((boot, Some(source)))
    }

    pub fn fetch(&self, uid: AssetUid) -> Result<Download> {
        ensure(!uid.is_nil(), "empty cloud UID")?;
        // The project server returns a content digest on the conditional path.
        // An empty tag never matches. No request is sent on a client cache hit.
        let mut response = self
            .agent
            .get(format!("{}/{uid}.fcook", self.base))
            .header("If-None-Match", "\"\"")
            .call()
            .map_err(|e| Error(format!("cloud asset {uid} unavailable: {e}")))?;
        ensure(response.status() == 200, "unexpected cloud response")?;
        let tag = response
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| Error("cloud response missing digest".into()))?
            .to_owned();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_COOKED_ENTRY)
            .read_to_vec()
            .map_err(|e| Error(format!("cloud read failed: {e}")))?;
        let digest = sha256(&bytes);
        ensure(
            tag == format!("\"{}\"", hex_encode(&digest)),
            "cloud asset digest mismatch",
        )?;
        let asset = CookedAsset::decode_auto(&bytes)?.check_uid(uid)?;
        Ok(Download {
            bytes,
            digest,
            asset,
        })
    }
}

pub struct CloudSource {
    server: BoundServer,
    directory: Option<PathBuf>,
    locks: [Mutex<()>; 64],
}

impl CloudSource {
    pub fn new(server: BoundServer, cache_root: Option<PathBuf>) -> Self {
        let directory = cache_root.map(|root| root.join("cloud").join(&server.namespace));
        Self {
            server,
            directory,
            locks: std::array::from_fn(|_| Mutex::new(())),
        }
    }

    pub fn load(&self, uid: AssetUid) -> Result<CookedAsset> {
        let index = uid.0.iter().fold(0u8, |n, b| n.rotate_left(1) ^ b);
        let _guard = self.locks[index as usize % self.locks.len()]
            .lock()
            .map_err(|_| Error("cloud cache lock failed".into()))?;
        let path = self
            .directory
            .as_ref()
            .map(|dir| dir.join(format!("{uid}.fcook")));
        let mut asset = if let Some(asset) = path
            .as_deref()
            .and_then(read_cached)
            .and_then(|asset| asset.check_uid(uid).ok())
        {
            asset
        } else {
            let download = self.server.fetch(uid).or_else(|_| self.server.fetch(uid))?;
            if let Some(path) = path
                && let Err(err) = publish(&path, &download)
            {
                log::warn!(target: "falx::stream", "could not cache {uid}: {err}");
            }
            download.asset
        };
        if let CookedAsset::Scene(scene) = &mut asset {
            scene.post_process = self.server.post_process;
            scene.lighting_path = self.server.lighting_path;
        }
        Ok(asset)
    }
}

// One record per UID. A failed write cannot leave a new header on old data.
fn read_cached(path: &Path) -> Option<CookedAsset> {
    let mut file = File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    if !(41..=MAX_COOKED_ENTRY + 40).contains(&size) {
        return None;
    }
    let mut header = [0; 40];
    file.read_exact(&mut header).ok()?;
    if header[..8] != (size - 40).to_le_bytes() {
        return None;
    }
    let mut bytes = vec![0; size as usize - 40];
    file.read_exact(&mut bytes).ok()?;
    if sha256(&bytes) != header[8..] {
        return None;
    }
    CookedAsset::decode_auto(&bytes).ok()
}

fn publish(path: &Path, data: &Download) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    fs::create_dir_all(path.parent().unwrap())?;
    let temp = path.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = File::create_new(&temp)?;
    let result = (|| {
        file.write_all(&(data.bytes.len() as u64).to_le_bytes())?;
        file.write_all(&data.digest)?;
        file.write_all(&data.bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::cooked::SceneAsset;
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        sync::Arc,
        thread,
    };

    fn boot(addr: SocketAddrV4, platform: &str) -> Vec<u8> {
        let mut post = crate::render::RenderQualitySettings::default();
        post.taa = true;
        serde_json::to_vec(&serde_json::json!({
            "version": crate::fileloader::ui_asset::BOOT_MANIFEST_VERSION,
            "entry_scene": AssetUid::deterministic("test", "first"),
            "platform": platform,
            "cloud": {
                "project": "test",
                "cooker": 7,
                "namespace": namespace(addr, "test", platform, 7),
                "post_process": post
            }
        }))
        .unwrap()
    }

    #[test]
    fn binding_pins_origin_manifest_and_cache_partition() {
        let a = parse_origin("localhost").unwrap();
        let b = parse_origin("192.168.0.2:9000").unwrap();
        assert_eq!(a.to_string(), "127.0.0.1:8810");
        let raw = boot(a, "web");
        let fixed = binding(a, &raw);
        assert!(BoundServer::open(Some(&fixed), Some(&raw), "web").is_ok());
        assert!(BoundServer::open(Some(&fixed), Some(&boot(b, "web")), "web").is_err());
        assert!(BoundServer::open(Some(&fixed), Some(&raw), "android").is_err());
        assert!(BoundServer::open(Some(&fixed), None, "web").is_err());
        assert!(BoundServer::open(None, Some(&raw), "web").is_err());
        assert!(BoundServer::open(None, None, "web").is_ok());
        let id = namespace(a, "test", "web", 7);
        for other in [
            namespace(b, "test", "web", 7),
            namespace(a, "next", "web", 7),
            namespace(a, "test", "android", 7),
            namespace(a, "test", "web", 8),
        ] {
            assert_ne!(id, other);
        }
    }

    fn fixture() -> (TcpListener, CloudSource, AssetUid, PathBuf) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = parse_origin(&listener.local_addr().unwrap().to_string()).unwrap();
        let raw = boot(addr, "dx12");
        let (manifest, server) =
            BoundServer::open(Some(&binding(addr, &raw)), Some(&raw), "dx12").unwrap();
        let uid = manifest.unwrap().entry_scene;
        let source = CloudSource::new(
            server.unwrap(),
            Some(std::env::temp_dir().join("falx-cache-test")),
        );
        let path = source
            .directory
            .as_ref()
            .unwrap()
            .join(format!("{uid}.fcook"));
        (listener, source, uid, path)
    }

    fn reply(listener: &TcpListener, uid: AssetUid, status: &str, bytes: &[u8], digest: [u8; 32]) {
        let (mut socket, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(&socket).lines();
        assert_eq!(
            lines.next().unwrap().unwrap(),
            format!("GET /.falx/cache/pc/{uid}.fcook HTTP/1.1")
        );
        let headers = lines
            .map(|line| line.unwrap())
            .take_while(|line| !line.is_empty())
            .collect::<Vec<_>>();
        assert!(
            headers
                .iter()
                .any(|line| line.eq_ignore_ascii_case("if-none-match: \"\""))
        );
        write!(socket, "HTTP/1.1 {status}\r\nLocation: /forbidden\r\nContent-Length: {}\r\nETag: \"{}\"\r\nConnection: close\r\n\r\n", bytes.len(), hex_encode(&digest)).unwrap();
        socket.write_all(bytes).unwrap();
    }

    #[test]
    fn volume_cloud_fetch_checks_identity_and_decodes_both_kinds() {
        use crate::fileloader::volume::{VolumeAsset, VolumeSource};
        use crate::volume::{Definition, Profile, TypeKey};
        let (listener, mut source, uid, _) = fixture();
        source.directory = None;
        let ty = AssetUid::generate(6, 4);
        for (id, asset) in [
            (
                ty,
                VolumeSource::Definition(Definition::new(TypeKey::Dynamic(ty), 1, vec![])),
            ),
            (
                uid,
                VolumeSource::Profile(Profile {
                    uid,
                    version: 2,
                    groups: vec![],
                }),
            ),
        ] {
            let payload = VolumeAsset {
                source: asset,
                dependencies: Default::default(),
            };
            let bytes = CookedAsset::Volume(payload.clone()).encode().unwrap();
            thread::scope(|scope| {
                scope.spawn(|| reply(&listener, id, "200 OK", &bytes, sha256(&bytes)));
                let CookedAsset::Volume(actual) = source.load(id).unwrap() else {
                    panic!()
                };
                assert_eq!(actual, payload);
            });
        }
    }

    #[test]
    fn simultaneous_reads_share_one_download_and_repair_bad_records() {
        let (listener, source, uid, path) = fixture();
        let source = Arc::new(source);
        let bytes = CookedAsset::Scene(SceneAsset::default()).encode().unwrap();
        let worker = thread::spawn(move || {
            for _ in 0..3 {
                reply(&listener, uid, "200 OK", &bytes, sha256(&bytes));
            }
        });
        let handles: Vec<_> = (0..6)
            .map(|_| {
                let source = source.clone();
                thread::spawn(move || source.load(uid).unwrap())
            })
            .collect();
        for handle in handles {
            let CookedAsset::Scene(scene) = handle.join().unwrap() else {
                panic!()
            };
            assert!(scene.post_process.taa);
        }
        fs::write(&path, b"interrupted").unwrap();
        source.load(uid).unwrap();
        let mut corrupt = fs::read(&path).unwrap();
        corrupt[8] ^= 1;
        fs::write(&path, corrupt).unwrap();
        source.load(uid).unwrap();
        worker.join().unwrap();
        source.load(uid).unwrap(); // offline
        fs::remove_file(path).unwrap();
        fs::remove_dir(source.directory.as_ref().unwrap()).unwrap();
    }

    #[test]
    fn redirects_bad_digests_and_invalid_content_never_publish() {
        let (listener, source, uid, path) = fixture();
        let worker = thread::spawn(move || {
            reply(&listener, uid, "302 Found", b"", [0; 32]);
            reply(&listener, uid, "200 OK", b"wrong digest", [0; 32]);
            reply(&listener, uid, "200 OK", b"invalid", sha256(b"invalid"));
            reply(&listener, uid, "503 Unavailable", b"", [0; 32]);
        });
        for _ in 0..2 {
            assert!(source.load(uid).is_err());
            assert!(!path.exists());
        }
        worker.join().unwrap();
    }
}
