use crate::{Result, project_assets, shader_build};
use falx_runtime::rhi::gfx::Shader;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const WASM_TARGET: &str = "wasm32-unknown-unknown";

pub enum NativeShaders<'a> {
    Dxil(&'a Path),
    Spirv(&'a Path),
}

pub(crate) fn cargo_target_dir(root: &Path) -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .filter(|v| !v.is_empty())
        .map(|dir| root.join(dir))
        .unwrap_or_else(|| root.join("target"))
}

pub fn cargo_with_features(
    root: &Path,
    package: &str,
    target: &str,
    shaders: Option<NativeShaders<'_>>,
    extra_features: &[&str],
    binding: Option<&str>,
    source: Option<&Path>,
) -> Result<PathBuf> {
    let target_dir = cargo_target_dir(root);
    let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    command
        .current_dir(root)
        .args([
            "build",
            "--locked",
            "--release",
            "--target",
            target,
            "-p",
            package,
            "--target-dir",
        ])
        .arg(&target_dir);
    crate::export::bind_player(&mut command, binding);
    crate::gameplay::configure(&mut command, source);
    let mut features: Vec<&str> = extra_features.to_vec();
    if features.contains(&"remote-gameplay") {
        command.arg("--no-default-features");
    }
    if target.ends_with("windows-msvc") && (binding.is_some() || package == "falx-gameplay") {
        crate::gameplay::native_cloud_profile(&mut command);
    }
    if shaders.is_some() || (package == "falx-gameplay" && target.ends_with("windows-msvc")) {
        let mut flags = std::env::var_os("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default();
        if !flags.is_empty() {
            flags.push("\u{1f}");
        }
        flags.push("-C\u{1f}target-feature=+crt-static");
        command.env("CARGO_ENCODED_RUSTFLAGS", flags);
    }
    if let Some(shaders) = shaders {
        match shaders {
            NativeShaders::Dxil(directory) => {
                command.env("FALX_DXIL_DIR", directory);
            }
            NativeShaders::Spirv(directory) => {
                features.push("pc-vulkan");
                command.env("FALX_PC_SPIRV_DIR", directory);
            }
        }
    }
    if !features.is_empty() {
        command.args(["--features", &features.join(",")]);
    }
    let status = command.status()?;
    if !status.success() {
        return Err(format!("building {package} for {target} failed ({status})").into());
    }
    Ok(target_dir.join(target).join("release"))
}

/// Builds a host-native release binary in the workspace (e.g. `falx-web-server` for Web export).
pub fn host_binary_with_features(
    root: &Path,
    package: &str,
    extra_features: &[&str],
    binding: Option<&str>,
) -> Result<PathBuf> {
    let target_dir = cargo_target_dir(root);
    let mut cmd = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cmd.current_dir(root)
        .args([
            "build",
            "--locked",
            "--release",
            "-p",
            package,
            "--target-dir",
        ])
        .arg(&target_dir);
    crate::export::bind_player(&mut cmd, binding);
    if !extra_features.is_empty() {
        cmd.args(["--features", &extra_features.join(",")]);
    }
    let status = cmd.status()?;
    if !status.success() {
        return Err(format!("building {package} failed ({status})").into());
    }
    let exe_name = if cfg!(windows) {
        format!("{package}.exe")
    } else {
        package.to_owned()
    };
    Ok(target_dir.join("release").join(exe_name))
}

pub(crate) fn web_bindgen(name: &str) -> wasm_bindgen_cli_support::Bindgen {
    let mut binder = wasm_bindgen_cli_support::Bindgen::new();
    binder
        .out_name(name)
        .typescript(false)
        .demangle(false)
        .remove_name_section(true)
        .remove_producers_section(true);
    binder
}

pub(crate) fn wasm_with_features(
    root: &Path,
    output: &Path,
    package: &str,
    name: &str,
    extra_features: &[&str],
    source: Option<&Path>,
) -> Result<()> {
    let built = cargo_with_features(
        root,
        package,
        WASM_TARGET,
        None,
        extra_features,
        None,
        source,
    )?;
    let input = built.join(format!("{}.wasm", package.replace('-', "_")));
    web_bindgen(name)
        .input_path(input)
        .web(true)?
        .generate(output)?;
    Ok(())
}

fn wasm(root: &Path, output: &Path, package: &str, name: &str) -> Result<()> {
    wasm_with_features(root, output, package, name, &[], None)
}

fn copy(root: &Path, output: &Path, name: &str, from: &str) -> Result<()> {
    let dest = output.join(name);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(root.join(from), dest).map_err(|e| format!("could not assemble {name}: {e}"))?;
    Ok(())
}

fn browser_host(root: &Path, output: &Path) -> Result<()> {
    wasm(root, output, "falx-zstd-decoder", "zstd-decoder")?;
    for name in [
        "engine.js",
        "gameplay.js",
        "file-system.js",
        "download.js",
        "cloud-cache.js",
        "zstd-worker.js",
        "zstd-pool.js",
    ] {
        copy(
            root,
            output,
            name,
            &format!("engine/launchers/web/host/{name}"),
        )?;
    }
    let check_stem = Shader::TextureCheck.file_stem();
    fs::write(
        output.join(format!("{check_stem}.wgsl")),
        shader_build::builtin_wgsl(root, check_stem)?,
    )?;
    fs::write(
        output.join("compute-check.wgsl"),
        project_assets::verification_shader(root, shader_build::ShaderTarget::Web)?,
    )?;
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_recursive(&path, &target)?;
        } else {
            fs::copy(&path, &target)
                .map_err(|e| format!("could not copy {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

fn build_editor_ui(root: &Path, output: &Path) -> Result<()> {
    let vite_bin = root
        .ancestors()
        .map(|dir| dir.join("node_modules/vite/bin/vite.js"))
        .find(|p| p.is_file());
    let status = if let Some(vite_bin) = vite_bin {
        Command::new(std::env::var_os("NODE").unwrap_or_else(|| "node".into()))
            .current_dir(root)
            .arg(&vite_bin)
            .args(["build", "--config", "engine/editor/ui/vite.config.ts"])
            .status()?
    } else {
        let npm = if cfg!(windows) { "npm.cmd" } else { "npm" };
        Command::new(npm)
            .current_dir(root)
            .args(["run", "editor:build-ui"])
            .status()?
    };
    if !status.success() {
        return Err(format!(
            "building editor frontend UI failed ({status}); run `npm install` first"
        )
        .into());
    }
    let staged = root.join("build/editor-ui");
    if !staged.join("index.html").is_file() {
        return Err(format!(
            "editor UI build missing {}",
            staged.join("index.html").display()
        )
        .into());
    }
    let old_assets = output.join("ui-assets");
    if old_assets.is_dir() {
        let _ = fs::remove_dir_all(&old_assets);
    }
    copy_dir_recursive(&staged, output)?;
    Ok(())
}

/// Finalize once, after the static editor or Web player files have their published bytes.
pub(crate) fn precompress(root: &Path, output: &Path) -> Result<()> {
    let status = Command::new(std::env::var_os("NODE").unwrap_or_else(|| "node".into()))
        .current_dir(root)
        .arg("engine/tools/precompress-web.mjs")
        .arg(output)
        .status()?;
    if !status.success() {
        return Err(format!("Web precompression failed ({status})").into());
    }
    Ok(())
}

pub(crate) fn precompress_shaders(root: &Path, objects: &[PathBuf]) -> Result<()> {
    use std::process::Stdio;
    if objects.is_empty() {
        return Ok(());
    }
    let mut child = Command::new(std::env::var_os("NODE").unwrap_or_else(|| "node".into()))
        .current_dir(root)
        .args(["engine/tools/precompress-web.mjs", "--shader-objects"])
        .stdin(Stdio::piped())
        .spawn()?;
    let sent = serde_json::to_writer(child.stdin.take().unwrap(), objects);
    let status = child.wait()?;
    sent?;
    if !status.success() {
        return Err(format!("Shader precompression failed ({status})").into());
    }
    Ok(())
}

pub fn editor(root: &Path, output: &Path) -> Result<()> {
    fs::create_dir_all(output)?;
    crate::gameplay::web_host(root, output, "falx-editor", "editor-runtime", &[])?;
    browser_host(root, output)?;
    fs::write(
        output.join("THIRD-PARTY-NOTICES.txt"),
        crate::export::RUNTIME_NOTICES,
    )?;
    let shader_lib = project_assets::editor_shader_library_v2(root)?;
    fs::write(output.join("shaders.fshader"), shader_lib.encode()?)?;
    build_editor_ui(root, output)?;
    precompress(root, output)?;
    println!("Editor built at {}", output.display());
    Ok(())
}

pub fn player_with_profiler(
    root: &Path,
    output: &Path,
    enable_profiler: bool,
    cloud: bool,
    source: Option<&Path>,
) -> Result<()> {
    let mut features = Vec::new();
    if enable_profiler {
        features.push("profiler");
    }
    if cloud {
        features.push("remote-gameplay");
    }
    if cloud {
        crate::gameplay::web_host(root, output, "falx-web", "runtime", &features)?;
    } else {
        wasm_with_features(root, output, "falx-web", "runtime", &features, source)?;
    }
    browser_host(root, output)?;
    if enable_profiler {
        copy(
            root,
            output,
            "profiler-client.js",
            "engine/launchers/web/host/profiler-client.js",
        )?;
        copy(
            root,
            output,
            "index.html",
            "engine/launchers/web/host/index-profiler.html",
        )
    } else {
        copy(
            root,
            output,
            "index.html",
            "engine/launchers/web/host/index.html",
        )
    }
}
