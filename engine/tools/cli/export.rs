use crate::{Result, android_build, project_assets, shader_build, web_build};
use falx_editor::project::Project;
use falx_runtime::{
    fileloader::{ANDROID_PACKAGE_TARGET, PC_VULKAN_PACKAGE_TARGET},
    platform::http_server::PostResponse,
    rhi::gfx::Shader,
};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Cursor, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use zip::{ZipWriter, write::SimpleFileOptions};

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

    fn package_id(self) -> u32 {
        match self {
            Self::Web => 1,
            Self::Dx12 => 2,
            Self::Vulkan => PC_VULKAN_PACKAGE_TARGET,
            Self::Android => ANDROID_PACKAGE_TARGET,
        }
    }

    fn content_type(self) -> &'static str {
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
        // Native Cargo targets are reused across exports. Hold the lock until the executable
        // or library has been copied into its package, including when a CLI and the editor export.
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

pub fn bundle(root: &Path, target: Target, project: &Project) -> Result<Vec<u8>> {
    let staging = Staging::new(root)?;
    if target == Target::Android {
        return android_build::bundle(root, &staging.directory, project);
    }
    let player = staging.directory.join("player");
    fs::create_dir(&player)?;
    let library = project_assets::library(root, project, target.shader_target())?;
    match target {
        Target::Web => web_build::player(root, &player)?,
        Target::Dx12 | Target::Vulkan => {
            if !cfg!(windows) {
                return Err(
                    format!("{} export requires a Windows build host", target.name()).into(),
                );
            }
            let directory = staging.directory.join("shaders");
            let natives = if target == Target::Dx12 {
                shader_build::compile(root, &directory)?;
                fs::write(
                    directory.join("compute-check.dxil"),
                    project_assets::verification_shader(root, target.shader_target())?,
                )?;
                web_build::NativeShaders::Dxil(&directory)
            } else {
                shader_build::compile_vulkan(root, &directory, &Shader::ALL)?;
                fs::write(
                    directory.join("compute-check.spv"),
                    project_assets::verification_shader(root, target.shader_target())?,
                )?;
                web_build::NativeShaders::Spirv(&directory)
            };
            if project.scene.assets.is_some() {
                fs::write(directory.join("shaders.fshader"), library.encode()?)?;
            }
            let path =
                web_build::cargo(root, "falx-native", "x86_64-pc-windows-msvc", Some(natives))?;
            fs::copy(path.join("falx-native.exe"), player.join("FalxGame.exe"))?;
        }
        Target::Android => unreachable!("Android uses the APK bundler"),
    }
    let scene =
        project_assets::platform_scene(project, (target == Target::Web).then_some(&library))?;
    fs::write(
        player.join("game.fpak"),
        falx_build::build_package(&scene, target.package_id())?,
    )?;
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    add_files(&mut zip, &player, &player)?;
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

fn diagnostic(status: u16, error: impl std::fmt::Display) -> PostResponse {
    PostResponse {
        status,
        content_type: "text/plain; charset=utf-8",
        body: error.to_string().into_bytes(),
    }
}

pub fn request(root: &Path, route: &str, bytes: &[u8]) -> PostResponse {
    let Some(name) = route.strip_prefix("/api/export/") else {
        return diagnostic(404, "export endpoint not found");
    };
    let target = match Target::parse(name) {
        Ok(target) => target,
        Err(error) => return diagnostic(400, error),
    };
    let project = match Project::decode(bytes) {
        Ok(project) => project,
        Err(error) => {
            return diagnostic(400, format!("invalid {} project: {error}", target.name()));
        }
    };
    static BUILD: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let Ok(_guard) = BUILD.try_lock() else {
        return diagnostic(503, "another export is in progress");
    };
    match bundle(root, target, &project) {
        Ok(body) => PostResponse {
            status: 200,
            content_type: target.content_type(),
            body,
        },
        Err(error) => diagnostic(500, format!("{} export failed: {error}", target.name())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_projects_and_targets_before_building() {
        let directory = Path::new("path-not-needed-for-validation");
        assert_eq!(
            request(directory, "/api/export/web", b"invalid").status,
            400
        );
        assert_eq!(
            request(directory, "/api/export/metal", b"invalid").status,
            400
        );
        assert_eq!(request(directory, "/missing", b"invalid").status, 404);
    }
}
