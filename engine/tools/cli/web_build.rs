use crate::{Result, shader_build};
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

pub fn cargo(
    root: &Path,
    package: &str,
    target: &str,
    shaders: Option<NativeShaders<'_>>,
) -> Result<PathBuf> {
    let target_dir = root.join("target");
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
    if let Some(shaders) = shaders {
        let mut flags = std::env::var_os("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default();
        if !flags.is_empty() {
            flags.push("\u{1f}");
        }
        flags.push("-C\u{1f}target-feature=+crt-static");
        command.env("CARGO_ENCODED_RUSTFLAGS", flags);
        match shaders {
            NativeShaders::Dxil(directory) => {
                command.env("FALX_DXIL_DIR", directory);
            }
            NativeShaders::Spirv(directory) => {
                command
                    .args(["--features", "pc-vulkan"])
                    .env("FALX_PC_SPIRV_DIR", directory);
            }
        }
    }
    let status = command.status()?;
    if !status.success() {
        return Err(format!("building {package} for {target} failed ({status})").into());
    }
    Ok(target_dir.join(target).join("release"))
}

fn wasm(root: &Path, output: &Path, package: &str, name: &str) -> Result<()> {
    let built = cargo(root, package, WASM_TARGET, None)?;
    let input = built.join(format!("{}.wasm", package.replace('-', "_")));
    wasm_bindgen_cli_support::Bindgen::new()
        .input_path(input)
        .out_name(name)
        .typescript(false)
        .web(true)?
        .generate(output)?;
    Ok(())
}

fn copy(root: &Path, output: &Path, name: &str, from: &str) -> Result<()> {
    fs::copy(root.join(from), output.join(name))
        .map_err(|e| format!("could not assemble {name}: {e}"))?;
    Ok(())
}

fn browser_host(root: &Path, output: &Path) -> Result<()> {
    for name in ["engine.js", "file-system.js"] {
        copy(
            root,
            output,
            name,
            &format!("engine/launchers/web/host/{name}"),
        )?;
    }
    for shader in Shader::ALL {
        let stem = shader.file_stem();
        fs::write(
            output.join(format!("{stem}.wgsl")),
            shader_build::builtin_wgsl(root, stem)?,
        )?;
    }
    fs::write(
        output.join("compute-check.wgsl"),
        crate::project_assets::verification_shader(root, shader_build::ShaderTarget::Web)?,
    )?;
    Ok(())
}

pub fn editor(root: &Path) -> Result<()> {
    let output = root.join("dist/editor");
    fs::create_dir_all(&output)?;
    wasm(root, &output, "falx-editor", "editor-runtime")?;
    browser_host(root, &output)?;
    for name in ["index.html", "editor.css", "editor.js", "zip.js"] {
        copy(root, &output, name, &format!("engine/editor/ui/{name}"))?;
    }
    println!("Editor built at {}", output.display());
    Ok(())
}

pub fn player(root: &Path, output: &Path) -> Result<()> {
    wasm(root, output, "falx-web", "runtime")?;
    browser_host(root, output)?;
    copy(
        root,
        output,
        "index.html",
        "engine/launchers/web/host/index.html",
    )
}
