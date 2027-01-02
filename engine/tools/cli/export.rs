use crate::{Result, android_build, project_assets, shader_build, web_build};
use falx_build::{
    meta::CookPlatform,
    project::{ProjectManifest, RenderSettings},
    registry::AssetRegistry,
    store::WorkspaceStore,
};
use falx_runtime::fileloader::{
    ANDROID_PACKAGE_TARGET, DX12_PACKAGE_TARGET, PC_VULKAN_PACKAGE_TARGET, WEB_PACKAGE_TARGET,
};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Cursor, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use zip::{ZipWriter, write::SimpleFileOptions};

pub(crate) const RUNTIME_NOTICES: &str = concat!(
    include_str!("../../licenses/physics/THIRD-PARTY.md"),
    "\n",
    include_str!("../../licenses/bevy/THIRD-PARTY.md"),
    "\n",
    include_str!("../../licenses/bevy/LICENSE-MIT"),
    "\n",
    include_str!("../../licenses/bevy/LICENSE-APACHE"),
);

pub(crate) fn add_notices<W: io::Write + io::Seek>(
    zip: &mut ZipWriter<W>,
    prefix: &str,
) -> Result<()> {
    zip.start_file(
        format!("{prefix}THIRD-PARTY-NOTICES.txt"),
        SimpleFileOptions::default(),
    )?;
    zip.write_all(RUNTIME_NOTICES.as_bytes())?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Web,
    Dx12,
    Vulkan,
    Android,
}

impl Target {
    pub fn parse(name: &str) -> Result<Self> {
        match name {
            "web" => Ok(Self::Web),
            "dx12" => Ok(Self::Dx12),
            "vulkan" => Ok(Self::Vulkan),
            "android" => Ok(Self::Android),
            _ => Err(
                format!("unknown export target {name}; choose web, dx12, vulkan or android").into(),
            ),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Dx12 => "dx12",
            Self::Vulkan => "vulkan",
            Self::Android => "android",
        }
    }

    pub fn shader_target(self) -> shader_build::ShaderTarget {
        match self {
            Self::Web => shader_build::ShaderTarget::Web,
            Self::Dx12 => shader_build::ShaderTarget::Dx12,
            Self::Android | Self::Vulkan => shader_build::ShaderTarget::Vulkan,
        }
    }

    pub fn cook_platform(self) -> CookPlatform {
        match self {
            Self::Web => CookPlatform::Web,
            Self::Dx12 | Self::Vulkan => CookPlatform::Pc,
            Self::Android => CookPlatform::Android,
        }
    }

    pub fn package_id(self) -> u32 {
        match self {
            Self::Web => WEB_PACKAGE_TARGET,
            Self::Dx12 => DX12_PACKAGE_TARGET,
            Self::Vulkan => PC_VULKAN_PACKAGE_TARGET,
            Self::Android => ANDROID_PACKAGE_TARGET,
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Self::Android => "application/vnd.android.package-archive",
            Self::Web | Self::Dx12 | Self::Vulkan => "application/zip",
        }
    }
}

fn sequence() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

struct Staging {
    parent: PathBuf,
    directory: PathBuf,
    _lock: File,
}

impl Staging {
    fn new(root: &Path) -> Result<Self> {
        let parent = root.join("target/falx-export");
        fs::create_dir_all(&parent)?;
        let canonical_parent = parent.canonicalize()?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(parent.join("export.lock"))?;
        lock.lock()?;
        loop {
            let directory = parent.join(format!("{}-{}", std::process::id(), sequence()));
            match fs::create_dir(&directory) {
                Ok(()) => {
                    return Ok(Self {
                        parent: canonical_parent,
                        directory,
                        _lock: lock,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if let Ok(path) = self.directory.canonicalize()
            && path.parent() == Some(self.parent.as_path())
        {
            let _ = fs::remove_dir_all(path);
        }
    }
}

fn add_files(zip: &mut ZipWriter<Cursor<Vec<u8>>>, root: &Path, directory: &Path) -> Result<()> {
    let mut files = fs::read_dir(directory)?.collect::<io::Result<Vec<_>>>()?;
    files.sort_by_key(|entry| entry.file_name());
    for entry in files {
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            add_files(zip, root, &path)?;
        } else if kind.is_file() {
            let name = path
                .strip_prefix(root)?
                .to_string_lossy()
                .replace('\\', "/");
            zip.start_file(name, SimpleFileOptions::default())?;
            io::copy(&mut fs::File::open(path)?, zip)?;
        }
    }
    Ok(())
}

/// Cargo tracks option_env! values as build inputs, including switching back to a full package.
pub fn bind_player(cmd: &mut std::process::Command, binding: Option<&str>) {
    cmd.env_remove("FALX_CLOUD");
    if let Some(value) = binding {
        cmd.env("FALX_CLOUD", value);
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExportOptions {
    pub cloud: Option<(std::net::SocketAddrV4, PathBuf)>,
    pub profiler: bool,
    pub profiler_port: Option<u16>,
}

pub fn bundle_from_store_with_options(
    root: &Path,
    target: Target,
    store: &dyn WorkspaceStore,
    manifest: &ProjectManifest,
    settings: &RenderSettings,
    registry: &AssetRegistry,
    opts: ExportOptions,
) -> Result<Vec<u8>> {
    let staging = Staging::new(root)?;
    let cloud = opts.cloud.clone();
    let profiler = opts.profiler;
    let result = bundle(
        root, &staging, target, store, manifest, settings, registry, opts,
    )?;
    if let Some((_, source)) = cloud {
        crate::release::build(
            root,
            &staging.directory,
            &source,
            target,
            store,
            manifest,
            settings,
            registry,
            Some(profiler),
        )?;
    }
    Ok(result)
}

pub fn build_cloud(
    root: &Path,
    source: &Path,
    target: Target,
    store: &dyn WorkspaceStore,
    manifest: &ProjectManifest,
    settings: &RenderSettings,
    registry: &AssetRegistry,
) -> Result<PathBuf> {
    let staging = Staging::new(root)?;
    crate::release::build(
        root,
        &staging.directory,
        source,
        target,
        store,
        manifest,
        settings,
        registry,
        None,
    )
}

fn bundle(
    root: &Path,
    staging: &Staging,
    target: Target,
    store: &dyn WorkspaceStore,
    manifest: &ProjectManifest,
    settings: &RenderSettings,
    registry: &AssetRegistry,
    opts: ExportOptions,
) -> Result<Vec<u8>> {
    if target == Target::Android {
        return android_build::bundle_from_store(
            root,
            &staging.directory,
            store,
            manifest,
            settings,
            registry,
            opts,
        );
    }
    let player = staging.directory.join("player");
    fs::create_dir(&player)?;
    let project_assets::ExportAssets {
        paks,
        library,
        boot_json,
        binding,
    } = project_assets::export_assets(
        root,
        store,
        manifest,
        settings,
        registry,
        target,
        opts.cloud
            .map(|(addr, source)| (addr, crate::native_project::project_id(&source))),
    )?;
    let source = if binding.is_none() {
        crate::gameplay::source(root, store, registry)?
    } else {
        None
    };
    let prof_features: &[&str] = if opts.profiler { &["profiler"] } else { &[] };
    match target {
        Target::Web => {
            web_build::player_with_profiler(
                root,
                &player,
                opts.profiler,
                binding.is_some(),
                source.as_deref(),
            )?;
            let server_bin = web_build::host_binary_with_features(
                root,
                "falx-web-server",
                prof_features,
                binding.as_deref(),
            )?;
            let out_bin = if cfg!(windows) {
                "FalxWebServer.exe"
            } else {
                "falx-web-server"
            };
            fs::copy(&server_bin, player.join(out_bin))?;
            if binding.is_none() {
                fs::write(player.join("shaders.fshader"), library.encode()?)?;
            }
            if opts.profiler {
                let toml = falx_runtime::profiler::remote::ProfilerListenConfig {
                    host: "0.0.0.0".into(),
                    port: opts
                        .profiler_port
                        .unwrap_or(falx_runtime::profiler::remote::DEFAULT_PROFILER_PORT),
                    enabled: true,
                }
                .to_toml();
                fs::write(player.join("profiler.toml"), toml)?;
            }
            web_build::precompress(root, &player)?;
        }
        Target::Dx12 | Target::Vulkan => {
            if !cfg!(windows) {
                return Err(
                    format!("{} export requires a Windows build host", target.name()).into(),
                );
            }
            let directory = staging.directory.join("shaders");
            fs::create_dir_all(&directory)?;
            let shader_target = target.shader_target();
            fs::write(
                directory.join("texture-check.fshader"),
                project_assets::verification_library_v2(
                    root,
                    "engine/internal/texture-check.shader.toml",
                    shader_target,
                )?,
            )?;
            fs::write(
                directory.join("compute-check.fshader"),
                project_assets::verification_library_v2(
                    root,
                    "engine/internal/compute-check.shader.toml",
                    shader_target,
                )?,
            )?;
            let natives = if target == Target::Dx12 {
                web_build::NativeShaders::Dxil(&directory)
            } else {
                web_build::NativeShaders::Spirv(&directory)
            };
            let mut features = prof_features.to_vec();
            if binding.is_none() {
                fs::write(directory.join("shaders.fshader"), library.encode()?)?;
            } else {
                features.push("remote-gameplay");
            }
            let path = web_build::cargo_with_features(
                root,
                "falx-native",
                "x86_64-pc-windows-msvc",
                Some(natives),
                &features,
                binding.as_deref(),
                source.as_deref(),
            )?;
            fs::copy(path.join("falx-native.exe"), player.join("FalxGame.exe"))?;
            if opts.profiler {
                let toml = falx_runtime::profiler::remote::ProfilerListenConfig {
                    host: "0.0.0.0".into(),
                    port: opts
                        .profiler_port
                        .unwrap_or(falx_runtime::profiler::remote::DEFAULT_PROFILER_PORT),
                    enabled: true,
                }
                .to_toml();
                fs::write(player.join("profiler.toml"), toml)?;
            }
        }
        Target::Android => unreachable!("Android uses the APK bundler"),
    }
    for (pak_name, pak_bytes) in &paks {
        fs::write(player.join(pak_name), pak_bytes)?;
    }
    fs::write(player.join("boot.json"), boot_json)?;
    if binding.is_none() {
        fs::write(
            player.join("paks.json"),
            project_assets::paks_manifest_json(&paks),
        )?;
    }
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    add_files(&mut zip, &player, &player)?;
    add_notices(&mut zip, "")?;
    Ok(zip.finish()?.into_inner())
}

pub fn save(output: &Path, bytes: &[u8]) -> Result<()> {
    let directory = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(directory)?;
    let temporary = directory.join(format!(
        ".falx-export-{}-{}.tmp",
        std::process::id(),
        sequence()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let result = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    let result = result.and_then(|_| fs::rename(&temporary, output));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    Ok(result?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_archives_carry_the_source_and_license_notices() {
        use std::io::Read;
        for prefix in ["", "assets/"] {
            let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
            add_notices(&mut zip, prefix).unwrap();
            let mut archive = zip::ZipArchive::new(zip.finish().unwrap()).unwrap();
            let mut notice = String::new();
            archive
                .by_name(&format!("{prefix}THIRD-PARTY-NOTICES.txt"))
                .unwrap()
                .read_to_string(&mut notice)
                .unwrap();
            assert!(notice.contains("2021 David Koloski"));
            assert!(notice.contains("Rapier 3D"));
            assert!(notice.contains("Parry 3D"));
            assert!(notice.contains("Permission is hereby granted"));
            assert!(notice.contains("END OF TERMS AND CONDITIONS"));
        }
    }

    #[test]
    fn target_parse_accepts_known_and_rejects_unknown_targets() {
        assert_eq!(Target::parse("web").unwrap(), Target::Web);
        assert_eq!(Target::parse("dx12").unwrap(), Target::Dx12);
        assert_eq!(Target::parse("vulkan").unwrap(), Target::Vulkan);
        assert_eq!(Target::parse("android").unwrap(), Target::Android);
        assert!(Target::parse("metal").is_err());
    }
}
