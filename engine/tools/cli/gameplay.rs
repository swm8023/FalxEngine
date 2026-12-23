//! The same project snapshot drives editor side modules and statically linked players.
use crate::{Result, web_build::cargo_target_dir};
use falx_build::{registry::AssetRegistry, store::WorkspaceStore};
use falx_runtime::{
    fileloader::uid::ResourceKind,
    foundation::binary::{hex_encode, sha256},
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
};
pub(crate) const WASM: &str = "wasm32-unknown-unknown";

/// Use an immutable source directory, including when exporting from an archive.
pub fn source(
    root: &Path,
    store: &dyn WorkspaceStore,
    registry: &AssetRegistry,
) -> Result<Option<PathBuf>> {
    let mut modules = Vec::new();
    for asset in registry
        .records
        .values()
        .filter(|r| r.kind == ResourceKind::Behavior)
    {
        let name = asset.package_path.as_str();
        if !asset.source_file.starts_with("gameplay/") || !asset.source_file.ends_with(".rs") {
            return Err(format!("Not a gameplay Rust source: {}", asset.source_file).into());
        }
        let text = String::from_utf8(store.read_file(&asset.source_file)?)?;
        falx_runtime::gameplay::properties::schema(&text)?;
        falx_runtime::filesystem::validate_path(&asset.source_file)?;
        modules.push((name, asset.source_file.as_str(), text));
    }
    if modules.is_empty() {
        return Ok(None);
    }
    modules.sort();
    let hash = hex_encode(&sha256(&serde_json::to_vec(&modules)?));
    let dir = cargo_target_dir(root).join("gameplay").join(hash);
    fs::create_dir_all(&dir)?;
    let mut code = String::new();
    let mut cases = String::new();
    // Keep project-relative paths in rustc diagnostics, including nested folders.
    for (i, (name, file, text)) in modules.iter().enumerate() {
        write_changed(&dir.join(file), text.as_bytes())?;
        code.push_str(&format!("#[path={file:?}] mod behavior_{i};\n"));
        cases.push_str(&format!(
            "{name:?} => Some(Box::new(behavior_{i}::Behavior::default())),\n"
        ));
    }
    code.push_str(&format!("pub fn create(name:&str)->Option<Box<dyn falx_runtime::gameplay::GameplayHost>> {{match name {{\n{cases}_=>None,\n}}}}\n"));
    let path = dir.join("project.rs");
    write_changed(&path, code.as_bytes())?;
    Ok(Some(path.canonicalize()?))
}

fn write_changed(path: &Path, data: &[u8]) -> Result<()> {
    if fs::read(path).as_deref().ok() != Some(data) {
        falx_runtime::fileloader::release::atomic_write(path, data)?;
    }
    Ok(())
}
pub fn configure(cmd: &mut Command, source: Option<&Path>) {
    cmd.env_remove("FALX_GAMEPLAY_SOURCE");
    if let Some(src) = source {
        cmd.env("FALX_GAMEPLAY_SOURCE", src);
    }
}
/// With workspace release LTO, a binary can use bitcode-only dependencies
/// while an rlib + cdylib needs native objects. Cargo then produces different
/// crate identities. Remote players and modules must use the same runtime.
pub fn native_cloud_profile(command: &mut Command) {
    command.env("CARGO_PROFILE_RELEASE_LTO", "off");
}

fn run(cmd: &mut Command) -> Result<Vec<u8>> {
    let out = cmd.output()?;
    if !out.status.success() {
        return Err(format!(
            "Gameplay build failed ({})\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(out.stdout)
}

static BUILD: Mutex<()> = Mutex::new(());
const WINDOWS: &str = "x86_64-pc-windows-msvc";

fn windows_build(root: &Path, debug: bool, source: Option<&Path>) -> Result<PathBuf> {
    let profile = if debug { "editor-debug" } else { "editor" };
    let mut cmd = Command::new("cargo");
    cmd.current_dir(root)
        .env("CARGO_ENCODED_RUSTFLAGS", "-Cprefer-dynamic");
    // Resolve one Cargo graph for the host and plug-in. Separate invocations can
    // choose different Windows / wgpu features even under the same Cargo.lock.
    cmd.args(["build","--locked","--profile",profile,"--target",WINDOWS,
        "-p","falx-editor-win","-p","falx-gameplay","--features",
        "falx-editor-win/shared-runtime,falx-gameplay/shared-runtime,falx-gameplay/module,falx-gameplay/native-editor"]);
    configure(&mut cmd, source);
    run(&mut cmd)?;
    Ok(cargo_target_dir(root).join(WINDOWS).join(profile))
}

pub fn windows_editor(root: &Path, debug: bool, destination: Option<PathBuf>) -> Result<()> {
    let bin = windows_build(root, debug, None)?;
    let out = destination.unwrap_or_else(|| root.join("dist/editor-win"));
    fs::create_dir_all(&out)?;
    let stdlib = PathBuf::from(
        String::from_utf8(run(Command::new("rustc").args([
            "--print",
            "target-libdir",
            "--target",
            WINDOWS,
        ]))?)?
        .trim(),
    );
    for file in fs::read_dir(stdlib)? {
        let path = file?.path();
        let name = path.file_name().unwrap();
        if name.to_string_lossy().starts_with("std-")
            && path.extension().is_some_and(|e| e == "dll")
        {
            fs::copy(&path, out.join(name))?;
        }
    }
    for name in [
        "falx_gfx.dll",
        "falx_common.dll",
        "falx_engine.dll",
        "FalxEditor.exe",
    ] {
        let file = bin.join(name);
        fs::copy(
            if file.is_file() {
                file
            } else {
                bin.join("deps").join(name)
            },
            out.join(name),
        )?;
    }
    println!("Built Windows editor at {}", out.display());
    Ok(())
}
pub fn native(root: &Path, source: &Path, debug: bool) -> Result<Vec<u8>> {
    let _build = BUILD.lock().map_err(|_| "gameplay build lock")?;
    let bin = windows_build(root, debug, Some(source))?;
    let mut module = falx_runtime::gameplay::bridge::engine_fingerprint(&bin)?.to_vec();
    module.extend(fs::read(bin.join("falx_gameplay.dll"))?);
    Ok(module)
}

// A side module is built against the exact dependency artifacts of its host.
// Keep this manifest outside the served directory.
#[derive(serde::Serialize, serde::Deserialize)]
struct WebSdk {
    #[serde(default)]
    input_hash: String,
    #[serde(default)]
    js_hash: String,
    id: String,
    runtime: PathBuf,
    ecs: PathBuf,
    host_deps: PathBuf,
    compiler: String,
}
fn hash_bytes(bytes: &[u8]) -> String {
    hex_encode(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref())
}
fn sdk_path(root: &Path, package: &str) -> PathBuf {
    cargo_target_dir(root)
        .join("gameplay")
        .join(format!("{package}.json"))
}
fn compiler() -> Result<String> {
    Ok(String::from_utf8(run(Command::new("rustc").arg("-vV"))?)?)
}
fn wasm_exports(bytes: &[u8]) -> Result<Vec<&str>> {
    for payload in wasmparser::Parser::new(0).parse_all(bytes) {
        if let wasmparser::Payload::ExportSection(exports) = payload? {
            return exports.into_iter().map(|s| Ok(s?.name)).collect();
        }
    }
    Err("missing Wasm exports".into())
}
/// The SDK is independent of any project. Preserve Rust symbols, but leave
/// bindgen's internal descriptors and JS helpers to its normal dead-code pass.
pub fn web_host(
    root: &Path,
    out: &Path,
    package: &str,
    name: &str,
    features: &[&str],
) -> Result<()> {
    let _build = BUILD.lock().map_err(|_| "gameplay build lock")?;
    let target = cargo_target_dir(root);
    let dir = target.join("gameplay");
    fs::create_dir_all(&dir)?;
    let link = |flag: &str| -> Result<Vec<u8>> {
        let mut cmd = Command::new("cargo");
        cmd.current_dir(root)
            .args([
                "rustc",
                "--locked",
                "--profile",
                "play",
                "--target",
                WASM,
                "-p",
                package,
                "--lib",
                "--message-format=json-render-diagnostics",
                "--target-dir",
            ])
            .arg(&target);
        if !features.is_empty() {
            cmd.args(["--no-default-features", "--features", &features.join(",")]);
        }
        cmd.args([
            "--",
            "-Clink-arg=--export-table",
            "-Clink-arg=--growable-table",
            "-Clink-arg=--export=__stack_pointer",
            flag,
        ]);
        run(&mut cmd)
    };
    let input = target
        .join(WASM)
        .join("play")
        .join(format!("{}.wasm", package.replace('-', "_")));
    link("-Clink-arg=--export-all")?;
    let raw = fs::read(&input)?;
    // Let Cargo decide whether the engine needs rebuilding. An unchanged linked
    // host can reuse the expensive bindgen transformation across Vite and serve.
    let key = if features.contains(&"profiler") {
        "falx-web-profiler"
    } else {
        package
    };
    let cache = dir.join(format!("{key}-bindings"));
    let js_name = format!("{name}.js");
    let wasm_name = format!("{name}_bg.wasm");
    let input_hash = hash_bytes(&raw);
    if let Ok(manifest) = fs::read(sdk_path(root, key))
        && let Ok(old) = serde_json::from_slice::<WebSdk>(&manifest)
        && old.input_hash == input_hash
        && old.compiler == compiler()?
        && old.runtime.is_file()
        && old.ecs.is_file()
        && let Ok(js) = fs::read(cache.join(&js_name))
        && hash_bytes(&js) == old.js_hash
        && let Ok(wasm) = fs::read(cache.join(&wasm_name))
        && hash_bytes(&wasm) == old.id
    {
        fs::write(out.join(&js_name), js)?;
        fs::write(out.join(&wasm_name), wasm)?;
        return Ok(());
    }
    let mut flags = String::new();
    for s in wasm_exports(&raw)? {
        if (s.starts_with("_R")
            && ![
                "__wbindgen",
                "_12wasm_bindgen8describe",
                "WasmDescribe",
                "_7web_sys",
                "_6js_sys",
            ]
            .iter()
            .any(|k| s.contains(k))
            && (!s.contains("_12wasm_bindgen") || s.ends_with("_12wasm_bindgen")))
            || matches!(
                s,
                "sinf"
                    | "cosf"
                    | "atan2f"
                    | "hypotf"
                    | "sincosf"
                    | "fabsf"
                    | "sqrtf"
                    | "memcpy"
                    | "memset"
                    | "memmove"
                    | "memcmp"
            )
        {
            flags.push_str("--export-if-defined=");
            flags.push_str(s);
            flags.push('\n');
        }
    }
    drop(raw);
    let response = dir.join(format!("{package}-{}.rsp", hash_bytes(flags.as_bytes())));
    write_changed(&response, flags.as_bytes())?;
    let messages = link(&format!("-Clink-arg=@{}", response.display()))?;
    let mut files = Vec::new();
    for line in messages.split(|b| *b == b'\n') {
        if let Ok(json) = serde_json::from_slice::<serde_json::Value>(line)
            && let Some(names) = json["filenames"].as_array()
        {
            files.extend(names.iter().filter_map(|v| v.as_str()).map(PathBuf::from));
        }
    }
    let rlib = |prefix: &str| {
        files
            .iter()
            .find(|p| {
                p.extension().is_some_and(|e| e == "rlib")
                    && p.file_name().unwrap().to_string_lossy().starts_with(prefix)
            })
            .cloned()
            .ok_or_else(|| format!("Missing Wasm dependency {prefix}"))
    };
    let runtime = rlib("libfalx_runtime-")?;
    let ecs = rlib("libbevy_ecs-")?;
    wasm_bindgen_cli_support::Bindgen::new()
        .input_path(&input)
        .out_name(name)
        .typescript(false)
        .keep_lld_exports(true)
        .web(true)?
        .generate(out)?;
    let wasm = fs::read(out.join(format!("{name}_bg.wasm")))?;
    for payload in wasmparser::Parser::new(0).parse_all(&wasm) {
        if let wasmparser::Payload::ImportSection(imports) = payload? {
            for import in imports.into_imports() {
                if import?.module == "__wbindgen_placeholder__" {
                    return Err("Unprocessed wasm-bindgen imports in gameplay host".into());
                }
            }
        }
    }
    let id = hash_bytes(&wasm);
    let mut js = fs::read(out.join(&js_name))?;
    js.extend_from_slice(format!("\nexport const gameplayBuild = {id:?};\n").as_bytes());
    fs::write(out.join(&js_name), &js)?;
    let sdk = WebSdk {
        input_hash,
        js_hash: hash_bytes(&js),
        id,
        runtime,
        ecs,
        host_deps: target.join("play/deps"),
        compiler: compiler()?,
    };
    write_changed(&cache.join(&js_name), &js)?;
    write_changed(&cache.join(&wasm_name), &wasm)?;
    write_changed(&sdk_path(root, key), &serde_json::to_vec(&sdk)?)?;
    Ok(())
}

/// A stand-alone build-cloud can run before the first player export.
pub fn web_release(root: &Path, stage: &Path, source: &Path, profiler: bool) -> Result<Vec<u8>> {
    let key = if profiler {
        "falx-web-profiler"
    } else {
        "falx-web"
    };
    if !sdk_path(root, key).is_file() {
        let mut features = vec!["remote-gameplay"];
        if profiler {
            features.push("profiler");
        }
        web_host(root, stage, "falx-web", "runtime", &features)?;
    }
    web_module(root, source, key)
}

pub fn web_module(root: &Path, source: &Path, package: &str) -> Result<Vec<u8>> {
    let _build = BUILD.lock().map_err(|_| "gameplay build lock")?;
    let sdk: WebSdk = serde_json::from_slice(
        &fs::read(sdk_path(root, package))
            .map_err(|_| format!("Build {package} before compiling its gameplay"))?,
    )?;
    if sdk.compiler != compiler()? || !sdk.runtime.is_file() || !sdk.ecs.is_file() {
        return Err(format!("Rust SDK changed. Rebuild {package}").into());
    }
    let dir = source.parent().unwrap().join(&sdk.id);
    fs::create_dir_all(&dir)?;
    let wasm = dir.join("gameplay.wasm");
    if let Ok(bytes) = fs::read(&wasm) {
        return Ok(bytes);
    }
    let linker = PathBuf::from(
        String::from_utf8(run(Command::new("rustc").args(["--print", "sysroot"]))?)?.trim(),
    )
    .join("lib/rustlib")
    .join(
        sdk.compiler
            .lines()
            .find_map(|s| s.strip_prefix("host: "))
            .ok_or("missing compiler host")?,
    )
    .join("bin")
    .join(format!("rust-lld{}", std::env::consts::EXE_SUFFIX));
    let input = dir.join("module.rs");
    fs::write(
        &input,
        r#"include!("../project.rs");
#[unsafe(no_mangle)]
pub fn falx_gameplay_factory(name:&str)->Option<Box<dyn falx_runtime::gameplay::GameplayHost>>{create(name)}
"#,
    )?;
    let obj = dir.join("gameplay.o");
    run(Command::new("rustc")
        .current_dir(root)
        .env("CARGO_MANIFEST_DIR", root.join("engine/gameplay"))
        .env("CARGO_PKG_NAME", "falx-gameplay")
        .env("CARGO_CRATE_NAME", "falx_gameplay")
        .args([
            "--target",
            WASM,
            "--edition=2024",
            "--crate-type=lib",
            "--crate-name=falx_gameplay",
            "--emit=obj",
            "-Crelocation-model=pic",
            "-Cpanic=abort",
            "-Ctarget-feature=+simd128",
            "-Ccodegen-units=1",
        ])
        .arg("-L")
        .arg(format!(
            "dependency={}",
            sdk.runtime.parent().unwrap().display()
        ))
        .arg("-L")
        .arg(format!("dependency={}", sdk.host_deps.display()))
        .arg("--extern")
        .arg(format!("falx_runtime={}", sdk.runtime.display()))
        .arg("--extern")
        .arg(format!("bevy_ecs={}", sdk.ecs.display()))
        .arg(&input)
        .arg("-o")
        .arg(&obj))?;
    let linked = dir.join("linked.wasm");
    run(Command::new(linker)
        .args([
            "-flavor",
            "wasm",
            "--shared",
            "--unresolved-symbols=import-dynamic",
            "--no-entry",
            "--export=falx_gameplay_factory",
            "--strip-debug",
            "--fatal-warnings",
            "-o",
        ])
        .arg(&linked)
        .arg(&obj))?;
    let mut bytes = fs::read(linked)?;
    // A custom section binds this module to one exact post-bindgen engine.
    bytes.extend_from_slice(&[0, 75, 10]);
    bytes.extend_from_slice(b"falx.build");
    bytes.extend_from_slice(sdk.id.as_bytes());
    write_changed(&wasm, &bytes)?;
    Ok(bytes)
}
