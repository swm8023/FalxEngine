//! Signed, immutable cloud releases. The server only serves completed builds.
use super::{
    cloud::{binding, parse_origin},
    cooked::{BootManifest, MAX_COOKED_ENTRY},
    uid::AssetUid,
};
use crate::{
    foundation::{
        Error, Result,
        binary::{hex_encode, sha256},
        ensure,
    },
    platform::http_server::{HttpRequest, HttpResponse, RouteResult},
};
use ring::signature::{ED25519, Ed25519KeyPair, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

pub const PROTOCOL: u32 = 2;
pub const GAMEPLAY_ABI: u32 = crate::gameplay::ABI;
const MAX_MANIFEST: u64 = 32 * 1024 * 1024;
const TARGETS: [&str; 4] = ["web", "android", "dx12", "vulkan"];
static NEXT: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ticket {
    pub protocol: u32,
    pub project: String,
    pub target: String,
    pub cooker: u32,
    pub key: Vec<u8>,
}

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct Object {
    pub hash: String,
    pub size: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub protocol: u32,
    pub abi: u32,
    pub boot: BootManifest,
    pub shaders: Object,
    pub gameplay: Object,
    pub assets: BTreeMap<AssetUid, Object>,
}

pub fn digest(bytes: &[u8]) -> String {
    hex_encode(&sha256(bytes))
}
fn valid_hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
fn invalid(e: impl std::fmt::Display) -> Error {
    Error(format!("invalid release: {e}"))
}

impl Manifest {
    pub fn sign(&self, key: &Ed25519KeyPair) -> Result<Vec<u8>> {
        let payload = serde_json::to_vec(self).map_err(invalid)?;
        ensure(
            payload.len() + 64 <= MAX_MANIFEST as usize,
            "release manifest too large",
        )?;
        let mut signed = key.sign(&payload).as_ref().to_vec();
        signed.extend(payload);
        Ok(signed)
    }

    pub fn objects(&self) -> impl Iterator<Item = &Object> {
        [&self.shaders, &self.gameplay]
            .into_iter()
            .chain(self.assets.values())
    }
}

impl Ticket {
    pub fn verify(&self, raw: &[u8]) -> Result<Manifest> {
        let (sig, body) = raw
            .split_at_checked(64)
            .ok_or_else(|| invalid("truncated signature"))?;
        UnparsedPublicKey::new(&ED25519, &self.key)
            .verify(body, sig)
            .map_err(|_| invalid("signature mismatch"))?;
        let release: Manifest = serde_json::from_slice(body).map_err(invalid)?;
        let boot = &release.boot;
        let cloud = boot
            .cloud
            .as_ref()
            .ok_or_else(|| invalid("missing cloud settings"))?;
        ensure(
            self.protocol == PROTOCOL
                && release.protocol == PROTOCOL
                && release.abi == GAMEPLAY_ABI
                && boot.version == super::ui_asset::BOOT_MANIFEST_VERSION
                && boot.platform == self.target
                && cloud.project == self.project
                && cloud.cooker == self.cooker
                && boot.paks.is_empty()
                && !boot.entry_scene.is_nil()
                && release.assets.contains_key(&boot.entry_scene),
            "incompatible cloud release",
        )?;
        cloud.post_process.validate()?;
        ensure(
            release
                .objects()
                .all(|o| valid_hash(&o.hash) && (1..=MAX_COOKED_ENTRY).contains(&o.size)),
            "invalid object descriptor",
        )?;
        Ok(release)
    }
}

/// Publish the new pointer only after every object is durable.
pub fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    fs::create_dir_all(path.parent().ok_or_else(|| invalid("no parent"))?)?;
    let temp = path.with_extension(format!(
        "{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut f = fs::File::create_new(&temp)?;
    let result = (|| -> std::io::Result<()> {
        #[cfg(target_os = "android")]
        if path.extension().is_some_and(|ext| ext == "so") {
            // Keep only this already-open writer. The published module is never writable.
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(fs::Permissions::from_mode(0o400))?;
        }
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    Ok(result?)
}

fn checked_read(path: &Path, max: u64) -> Result<Vec<u8>> {
    let f = fs::File::open(path)?;
    let size = f.metadata()?.len();
    ensure(size <= max, "file too large")?;
    let mut data = Vec::with_capacity(size as usize);
    f.take(max + 1).read_to_end(&mut data)?;
    ensure(data.len() as u64 == size, "incomplete file")?;
    Ok(data)
}

impl Object {
    fn matches(&self, b: &[u8]) -> bool {
        b.len() as u64 == self.size && digest(b) == self.hash
    }
}
pub fn publish_object(dir: &Path, bytes: &[u8]) -> Result<Object> {
    let size = bytes.len() as u64;
    ensure(
        (1..=MAX_COOKED_ENTRY).contains(&size),
        "invalid cloud object size",
    )?;
    let obj = Object {
        size,
        hash: digest(bytes),
    };
    let path = dir.join("objects").join(&obj.hash);
    if !checked_read(&path, size).is_ok_and(|b| obj.matches(&b)) {
        atomic_write(&path, bytes)?;
    }
    Ok(obj)
}

/// Also used by the editor. Never fall through to the static file handler.
pub fn route(root: &Path, req: &HttpRequest) -> RouteResult {
    let reject =
        |code| RouteResult::Handled(HttpResponse::text(code, "cloud resource unavailable"));
    if !matches!(req.method.as_str(), "GET" | "HEAD") {
        return reject(405);
    }
    let Some(name) = req.path.strip_prefix("/cloud/") else {
        return reject(404);
    };
    let manifest = name
        .strip_suffix(".manifest")
        .is_some_and(|t| TARGETS.contains(&t));
    if !manifest && !name.strip_prefix("objects/").is_some_and(valid_hash) {
        return reject(404);
    }
    let Ok(root) = root.canonicalize() else {
        return reject(404);
    };
    let Ok(path) = root.join(name).canonicalize() else {
        return reject(404);
    };
    if !path.starts_with(&root) || !path.is_file() {
        return reject(403);
    }
    if !manifest {
        return RouteResult::StaticFile(path);
    }
    let Ok(body) = checked_read(&path, MAX_MANIFEST) else {
        return reject(404);
    };
    let tag = format!("\"{}\"", digest(&body));
    let same = req.headers.get("if-none-match") == Some(&tag);
    RouteResult::Handled(
        HttpResponse::bytes(
            if same { 304 } else { 200 },
            "application/octet-stream",
            if same { vec![] } else { body },
        )
        .with_header("ETag", tag)
        .with_header("Cache-Control", "no-cache"),
    )
}

#[derive(Clone)]
pub struct Player {
    ticket: Ticket,
    dir: PathBuf,
    agent: ureq::Agent,
    base: String,
}

pub struct Session {
    pub manifest: Manifest,
    player: Player,
    signed: Vec<u8>,
}

impl Player {
    pub fn new(config: &str, raw: &[u8], target: &str, cache: PathBuf) -> Result<Self> {
        let (addr, _) = config.split_once('|').ok_or_else(|| invalid("binding"))?;
        let addr = parse_origin(addr).map_err(Error)?;
        ensure(
            config == binding(addr, raw),
            "cloud ticket does not match player",
        )?;
        let ticket: Ticket = serde_json::from_slice(raw).map_err(invalid)?;
        ensure(
            ticket.protocol == PROTOCOL
                && ticket.target == target
                && TARGETS.contains(&target)
                && ticket.key.len() == 32,
            "incompatible cloud ticket",
        )?;
        let dir = cache.join("releases").join(digest(config.as_bytes()));
        let agent = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_connect(Some(Duration::from_secs(4)))
            .timeout_global(Some(Duration::from_secs(30)))
            .http_status_as_error(false)
            .build()
            .into();
        Ok(Self {
            ticket,
            dir,
            agent,
            base: format!("http://{addr}/cloud"),
        })
    }

    pub fn start(&self) -> Result<Session> {
        let saved = checked_read(&self.dir.join("active"), MAX_MANIFEST)
            .ok()
            .filter(|v| self.ticket.verify(v).is_ok());
        let mut req = self
            .agent
            .get(format!("{}/{}.manifest", self.base, self.ticket.target));
        if let Some(ref data) = saved {
            req = req.header("If-None-Match", format!("\"{}\"", digest(data)));
        }
        let signed = match req.call() {
            Ok(mut res) if res.status() == 200 => res
                .body_mut()
                .with_config()
                .limit(MAX_MANIFEST)
                .read_to_vec()
                .map_err(invalid)?,
            Ok(res) if res.status() == 304 => {
                saved.ok_or_else(|| invalid("304 without a verified copy"))?
            }
            Ok(res) => return Err(invalid(format!("manifest HTTP {}", res.status()))),
            Err(e) => {
                saved.ok_or_else(|| invalid(format!("offline without a cached release: {e}")))?
            }
        };
        let mut manifest = self.ticket.verify(&signed)?;
        manifest.boot.cloud.as_mut().unwrap().namespace =
            self.dir.file_name().unwrap().to_string_lossy().into_owned();
        Ok(Session {
            manifest,
            player: self.clone(),
            signed,
        })
    }
}

impl Session {
    pub fn activate(&self) -> Result<()> {
        let active = self.player.dir.join("active");
        if checked_read(&active, MAX_MANIFEST).ok().as_deref() != Some(&self.signed) {
            atomic_write(&active, &self.signed)?;
        }
        Ok(())
    }
    pub fn path(&self, o: &Object) -> PathBuf {
        self.player.dir.join("objects").join(&o.hash)
    }

    pub fn object(&self, o: &Object) -> Result<Vec<u8>> {
        ensure(
            valid_hash(&o.hash) && (1..=MAX_COOKED_ENTRY).contains(&o.size),
            "invalid object",
        )?;
        let path = self.path(o);
        if let Ok(bytes) = checked_read(&path, o.size)
            && o.matches(&bytes)
        {
            return Ok(bytes);
        }
        let url = format!("{}/objects/{}", self.player.base, o.hash);
        let fetch = || -> Result<Vec<u8>> {
            let mut res = self.player.agent.get(&url).call().map_err(invalid)?;
            ensure(res.status() == 200, "cloud object unavailable")?;
            let bytes = res
                .body_mut()
                .with_config()
                .limit(o.size)
                .read_to_vec()
                .map_err(invalid)?;
            ensure(o.matches(&bytes), "cloud object digest mismatch")?;
            Ok(bytes)
        };
        let bytes = fetch()
            .or_else(|_| fetch())
            .map_err(|e| invalid(format!("{}: {e}", o.hash)))?;
        atomic_write(&path, &bytes)?;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::http_server::StaticServer;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use std::sync::{Arc, atomic::AtomicUsize};

    #[test]
    fn signed_release_is_lazy_bound_and_offline_capable() {
        let dir = std::env::temp_dir().join(format!(
            "falx-release-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let deploy = dir.join("deploy");
        let cache = dir.join("cache");
        let uid = AssetUid::generate(12, 42);
        let key = Ed25519KeyPair::from_seed_unchecked(&[9; 32]).unwrap();
        let ticket = Ticket {
            project: "demo".into(),
            target: "web".into(),
            cooker: 7,
            key: key.public_key().as_ref().to_vec(),
            protocol: PROTOCOL,
        };
        let data = publish_object(&deploy, b"asset").unwrap();
        let release = Manifest {
            protocol: PROTOCOL,
            abi: GAMEPLAY_ABI,
            boot: serde_json::from_value(serde_json::json!({
                "version": crate::fileloader::ui_asset::BOOT_MANIFEST_VERSION,
                "entry_scene": uid, "platform": "web",
                "cloud": {
                    "project": "demo", "namespace": "", "cooker": 7,
                    "post_process": crate::render::RenderQualitySettings::default()
                }
            })).unwrap(),
            gameplay: data.clone(),
            shaders: data.clone(),
            assets: BTreeMap::from([(uid, data.clone())]),
        };
        let mut old = release.clone();
        old.abi = 2;
        assert!(ticket.verify(&old.sign(&key).unwrap()).is_err());
        let signed = release.sign(&key).unwrap();
        let mut corrupt = signed.clone();
        corrupt[0] ^= 1;
        assert!(ticket.verify(&corrupt).is_err());
        for bad in [
            Ticket {
                target: "android".into(),
                ..ticket.clone()
            },
            Ticket {
                project: "other".into(),
                ..ticket.clone()
            },
        ] {
            assert!(bad.verify(&signed).is_err());
        }
        let mut incompatible = release.clone();
        incompatible.abi += 1;
        assert!(ticket.verify(&incompatible.sign(&key).unwrap()).is_err());
        atomic_write(&deploy.join("web.manifest"), &signed).unwrap();
        let server = StaticServer::bind(&deploy, 0).unwrap();
        let addr = parse_origin(&server.address().to_string()).unwrap();
        let raw = serde_json::to_vec(&ticket).unwrap();
        let cfg = binding(addr, &raw);
        assert!(Player::new(&cfg, b"{}", "web", cache.clone()).is_err());
        let player = Player::new(&cfg, &raw, "web", cache).unwrap();
        let shutdown = server.shutdown_handle();
        let counts = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
        let log = counts.clone();
        let root = deploy.clone();
        let worker = std::thread::spawn(move || {
            server
                .run_router(move |req| {
                    let res = route(&root, &req);
                    if req.path.contains("/objects/") {
                        log[0].fetch_add(1, Ordering::Relaxed);
                    }
                    if matches!(&res,RouteResult::Handled(r) if r.status==304) {
                        log[1].fetch_add(1, Ordering::Relaxed);
                    }
                    res
                })
                .unwrap()
        });
        let first = player.start().unwrap();
        assert_eq!(counts[0].load(Ordering::Relaxed), 0);
        assert_eq!(first.object(&data).unwrap(), b"asset");
        first.activate().unwrap();
        let second = player.start().unwrap();
        assert_eq!(second.object(&data).unwrap(), b"asset");
        assert_eq!(counts[1].load(Ordering::Relaxed), 1);
        assert_eq!(counts[0].load(Ordering::Relaxed), 1);
        fs::write(first.path(&data), b"trash").unwrap();
        assert_eq!(second.object(&data).unwrap(), b"asset");
        assert_eq!(counts[0].load(Ordering::Relaxed), 2);
        let changed = publish_object(&deploy, b"other").unwrap();
        let mut next = release.clone();
        next.assets.insert(uid, changed.clone());
        atomic_write(&deploy.join("web.manifest"), &next.sign(&key).unwrap()).unwrap();
        let update = player.start().unwrap();
        assert_eq!(counts[0].load(Ordering::Relaxed), 2);
        assert_eq!(first.manifest.assets[&uid], data);
        assert_eq!(update.manifest.assets[&uid], changed);
        fs::write(deploy.join("objects").join(&changed.hash), b"wrong").unwrap();
        assert!(update.object(&changed).is_err());
        assert!(!update.path(&changed).exists());
        atomic_write(&deploy.join("web.manifest"), &corrupt).unwrap();
        assert!(player.start().is_err());
        for path in [
            "/api/project/bootstrap",
            "/objects",
            "/cloud/web.manifest/extra",
            "/cloud/objects/xyz",
            "/",
        ] {
            assert!(ureq::get(format!("http://{addr}{path}")).call().is_err());
        }
        assert!(
            ureq::post(format!("http://{addr}/cloud/web.manifest"))
                .send_empty()
                .is_err()
        );
        shutdown.stop();
        worker.join().unwrap();
        assert_eq!(player.start().unwrap().object(&data).unwrap(), b"asset");
        assert!(update.object(&changed).is_err(), "offline cache miss must not mix versions");
        fs::remove_dir_all(dir).unwrap();
    }
}
