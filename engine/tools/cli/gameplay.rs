//! The same project snapshot drives editor side modules and statically linked players.
use crate::{Result, web_build::cargo_target_dir};
use falx_build::{registry::AssetRegistry, store::WorkspaceStore};
use falx_runtime::{fileloader::uid::ResourceKind, foundation::binary::hex_encode};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
};
mod volumes;
mod web_symbols;

pub(crate) const WASM: &str = "wasm32-unknown-unknown";

/// Standard `f32`/`f64` `libm` and `compiler_builtins` symbols forced into both
/// `falx-editor` and `falx-web` Play hosts so PIC gameplay side modules never hit
/// host-dependent `unavailable exports` errors regardless of which math or `i128`
/// routines the host itself happened to reference.
pub(crate) const WEB_PLAY_FORCED_EXPORTS: &[&str] = &[
    // f32 libm
    "acosf",
    "acoshf",
    "asinf",
    "asinhf",
    "atanf",
    "atan2f",
    "cbrtf",
    "ceilf",
    "copysignf",
    "cosf",
    "coshf",
    "erff",
    "erfcf",
    "expf",
    "exp2f",
    "expm1f",
    "fabsf",
    "fdimf",
    "floorf",
    "fmaf",
    "fmaxf",
    "fmaximumf",
    "fmaximum_numf",
    "fminf",
    "fminimumf",
    "fminimum_numf",
    "fmodf",
    "hypotf",
    "ldexpf",
    "lgammaf_r",
    "logf",
    "log10f",
    "log1pf",
    "log2f",
    "powf",
    "rintf",
    "roundf",
    "roundevenf",
    "sinf",
    "sinhf",
    "sqrtf",
    "tanf",
    "tanhf",
    "tgammaf",
    "truncf",
    // f64 libm
    "acos",
    "acosh",
    "asin",
    "asinh",
    "atan",
    "atan2",
    "cbrt",
    "ceil",
    "copysign",
    "cos",
    "cosh",
    "erf",
    "erfc",
    "exp",
    "exp2",
    "expm1",
    "fabs",
    "fdim",
    "floor",
    "fma",
    "fmax",
    "fmaximum",
    "fmaximum_num",
    "fmin",
    "fminimum",
    "fminimum_num",
    "fmod",
    "hypot",
    "ldexp",
    "lgamma_r",
    "log",
    "log10",
    "log1p",
    "log2",
    "pow",
    "rint",
    "round",
    "roundeven",
    "sin",
    "sinh",
    "sqrt",
    "tan",
    "tanh",
    "tgamma",
    "trunc",
    // i128 & integer/float compiler_builtins
    "__ashlti3",
    "__ashrti3",
    "__lshrti3",
    "__clzti2",
    "__ctzti2",
    "__ffsti2",
    "__popcountti2",
    "__parityti2",
    "__cmpti2",
    "__ucmpti2",
    "__negti2",
    "__multi3",
    "__muloti4",
    "__divti3",
    "__udivti3",
    "__modti3",
    "__umodti3",
    "__divmodti4",
    "__udivmodti4",
    "__rust_i128_add",
    "__rust_i128_addo",
    "__rust_i128_sub",
    "__rust_i128_subo",
    "__rust_i128_mulo",
    "__rust_u128_add",
    "__rust_u128_addo",
    "__rust_u128_sub",
    "__rust_u128_subo",
    "__rust_u128_mulo",
    "__floattisf",
    "__floattidf",
    "__floatuntisf",
    "__floatuntidf",
    "__fixsfti",
    "__fixdfti",
    "__fixunssfti",
    "__fixunsdfti",
    "__powisf2",
    "__powidf2",
    // Memory / string builtins
    "memcpy",
    "memmove",
    "memset",
    "memcmp",
    "bcmp",
    "strlen",
];

fn is_gameplay_snapshot_file(path: &str) -> bool {
    path.starts_with("gameplay/")
        && !path.ends_with(".meta")
        && !path.split('/').any(|seg| seg.starts_with('.'))
}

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
        modules.push((name, asset.source_file.as_str()));
    }
    modules.sort();

    let mut gameplay_paths: Vec<String> = store
        .list_files()?
        .into_iter()
        .filter(|p| is_gameplay_snapshot_file(p))
        .collect();
    for (_, file) in &modules {
        if !gameplay_paths.iter().any(|p| p == file) {
            gameplay_paths.push((*file).to_owned());
        }
    }
    gameplay_paths.sort();
    gameplay_paths.dedup();

    let mut mirrored_files = Vec::with_capacity(gameplay_paths.len());
    let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
    digest.update(b"falx-gameplay-snapshot-v3\0");
    let mut profiles = falx_build::volume::GameplayProfiles::default();
    for (name, file) in &modules {
        digest.update(b"B");
        digest.update(&(name.len() as u64).to_le_bytes());
        digest.update(name.as_bytes());
        digest.update(&(file.len() as u64).to_le_bytes());
        digest.update(file.as_bytes());
    }
    for rel in gameplay_paths {
        falx_runtime::filesystem::validate_path(&rel)?;
        let bytes = store.read_file(&rel)?;
        if rel.to_ascii_lowercase().ends_with(".rs") {
            profiles.scan(&rel, &bytes)?;
        }
        digest.update(b"F");
        digest.update(&(rel.len() as u64).to_le_bytes());
        digest.update(rel.as_bytes());
        digest.update(&(bytes.len() as u64).to_le_bytes());
        digest.update(&bytes);
        mirrored_files.push((rel, bytes));
    }

    let manifest = profiles.manifest()?;
    if manifest.registry != registry.volume {
        return Err(
            "gameplay volume descriptors changed since project scan, rescan before building".into(),
        );
    }
    if modules.is_empty() && profiles.profiles.is_empty() {
        return Ok(None);
    }
    if !profiles.profiles.is_empty() {
        let roots = registry
            .records
            .values()
            .filter(|r| r.kind.is_volume())
            .map(|r| r.uid)
            .collect::<Vec<_>>();
        falx_build::volume::compile_sources(registry, &roots, |path| store.read_file(path))?;
    }
    let descriptors = serde_json::to_vec(&manifest)?;
    digest.update(&descriptors);
    let mut code = volumes::generate(&profiles, &modules)?;
    digest.update(code.as_bytes());
    let hash = hex_encode(digest.finish().as_ref());
    let dir = cargo_target_dir(root).join("gameplay").join(hash);
    fs::create_dir_all(&dir)?;
    for (rel, bytes) in &mirrored_files {
        write_changed(&dir.join(rel), bytes)?;
    }

    write_changed(&dir.join("volumes.json"), &descriptors)?;
    let mut cases = String::new();
    // Keep project-relative paths in rustc diagnostics, including nested folders,
    // and only mount registered behavior entrypoints into the factory table.
    for (i, (name, file)) in modules.iter().enumerate() {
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
    host_deps: PathBuf,
    compiler: String,
    symbols: Vec<String>,
}

// Standalone cloud builds can look up the SDK without first rebuilding the
// host. A vtable change must invalidate that lookup as well as side modules.
fn web_sdk_tag() -> String {
    format!("v7-abi{}", falx_runtime::gameplay::ABI)
}

fn web_id(wasm: &[u8], symbols: &[String]) -> String {
    // A symbol can change without changing its ordinal or the compact bytes.
    // Include the private mapping so an old side module cannot bind by accident.
    let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
    digest.update(format!("falx-play-{}\0", web_sdk_tag()).as_bytes());
    digest.update(wasm);
    for symbol in symbols {
        digest.update(&[0]);
        digest.update(symbol.as_bytes());
    }
    hex_encode(digest.finish().as_ref())
}
fn hash_bytes(bytes: &[u8]) -> String {
    hex_encode(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref())
}
fn sdk_path(root: &Path, package: &str) -> PathBuf {
    cargo_target_dir(root)
        .join("gameplay")
        .join(format!("{package}.{}.json", web_sdk_tag()))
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
        "-Clink-arg=--export-all",
    ]);
    for sym in WEB_PLAY_FORCED_EXPORTS {
        cmd.arg(format!("-Clink-arg=--export={sym}"));
    }
    let messages = run(&mut cmd)?;
    let input = target
        .join(WASM)
        .join("play")
        .join(format!("{}.wasm", package.replace('-', "_")));
    let raw = fs::read(&input)?;
    // Let Cargo decide whether the engine needs rebuilding. An unchanged linked
    // host can reuse the expensive bindgen transformation across editor builds.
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
        && let Ok(js) = fs::read(cache.join(&js_name))
        && hash_bytes(&js) == old.js_hash
        && let Ok(wasm) = fs::read(cache.join(&wasm_name))
        && web_id(&wasm, &old.symbols) == old.id
    {
        fs::write(out.join(&js_name), js)?;
        fs::write(out.join(&wasm_name), wasm)?;
        return Ok(());
    }
    let (host, symbols) = web_symbols::host(&raw)?;
    drop(raw);
    let runtime = messages
        .split(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
        .filter(|msg| msg["target"]["name"] == "falx_runtime")
        .find_map(|msg| {
            msg["filenames"]
                .as_array()?
                .iter()
                .filter_map(|name| name.as_str())
                .find(|name| name.ends_with(".rlib"))
                .map(PathBuf::from)
        })
        .ok_or("Missing Wasm dependency falx_runtime")?;
    crate::web_build::web_bindgen(name)
        .input_bytes(name, host)
        .keep_lld_exports(true)
        .web(true)?
        .generate(out)?;
    let wasm = fs::read(out.join(format!("{name}_bg.wasm")))?;
    let missing = web_symbols::missing_exports(&wasm, WEB_PLAY_FORCED_EXPORTS)?;
    if !missing.is_empty() {
        return Err(format!(
            "{package} Play host missing required builtin exports: {}",
            missing.join(", ")
        )
        .into());
    }
    for payload in wasmparser::Parser::new(0).parse_all(&wasm) {
        if let wasmparser::Payload::ImportSection(imports) = payload? {
            for import in imports.into_imports() {
                if import?.module == "__wbindgen_placeholder__" {
                    return Err("Unprocessed wasm-bindgen imports in gameplay host".into());
                }
            }
        }
    }
    let id = web_id(&wasm, &symbols);
    let mut js = fs::read(out.join(&js_name))?;
    js.extend_from_slice(format!("\nexport const gameplayBuild = {id:?};\n").as_bytes());
    fs::write(out.join(&js_name), &js)?;
    let sdk = WebSdk {
        input_hash,
        js_hash: hash_bytes(&js),
        id,
        runtime,
        host_deps: target.join("play/deps"),
        compiler: compiler()?,
        symbols,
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
    if sdk.compiler != compiler()? || !sdk.runtime.is_file() {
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
#[unsafe(no_mangle)]
pub fn falx_gameplay_volumes() -> falx_runtime::gameplay::volume::VolumeExport { volume_export() }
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
            "-Copt-level=z",
            // Existing scripts use cfg(debug_assertions) to select the Play path.
            // The static player path can call JS bindings absent from PIC modules.
            "-Cdebug-assertions=yes",
            "-Cdebuginfo=0",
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
            "--export=falx_gameplay_volumes",
            "--strip-debug",
            "--fatal-warnings",
            "-o",
        ])
        .arg(&linked)
        .arg(&obj))?;
    let mut bytes = web_symbols::side(&fs::read(linked)?, &sdk.symbols)?;
    // A custom section binds this module to one exact post-bindgen engine.
    bytes.extend_from_slice(&[0, 75, 10]);
    bytes.extend_from_slice(b"falx.build");
    bytes.extend_from_slice(sdk.id.as_bytes());
    write_changed(&wasm, &bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use falx_build::{registry::scan_store, store::DiskWorkspaceStore};
    use std::collections::BTreeSet;

    #[test]
    fn web_sdk_and_modules_isolate_the_gameplay_abi() {
        let abi = falx_runtime::gameplay::ABI;
        for package in ["falx-editor", "falx-web", "falx-web-profiler"] {
            let path = sdk_path(Path::new("."), package);
            assert!(path.ends_with(format!("{package}.v7-abi{abi}.json")));
        }
        let old = hash_bytes(b"falx-play-v6\0host\0symbol");
        let id = web_id(b"host", &["symbol".into()]);
        assert_ne!(id, old);
        assert_eq!(
            id,
            hash_bytes(format!("falx-play-v7-abi{abi}\0host\0symbol").as_bytes())
        );
    }

    const FOREST: &str = r#"// @volume Forest {"key":{"native":"game.forest"},"version":2,
// "fields":[{"key":"density","default":{"float":0.0}}]}
#[derive(Default, falx_runtime::fileloader::ecs_asset::FalxComponent)]
#[falx(profile, key = "game.forest", version = 2)]
pub struct Forest {
    #[falx(source)]
    pub density: f32,
}
"#;

    #[test]
    fn gameplay_volume_only_module_exports_the_same_descriptions_as_the_editor_and_cook() {
        use falx_build::{registry::scan_workspace, store::MemoryWorkspaceStore, volume};
        use falx_runtime::{fileloader::uid::AssetUid, volume::*};
        let uid = AssetUid([43; 16]);
        let mut profile = Profile {
            uid,
            version: 1,
            groups: vec![ProfileGroup {
                id: "Forest".into(),
                type_key: TypeKey::Native("game.forest".into()),
                version: 2,
                fields: vec![ProfileField {
                    key: "density".into(),
                    enabled: true,
                    source: FieldSource::Constant(Value::Float(0.25)),
                }],
            }],
        };
        let encode =
            |p: &Profile| volume::to_toml_bytes(&volume::VolumeSource::Profile(p.clone())).unwrap();
        let mut files = std::collections::BTreeMap::from([
            ("gameplay/forest.rs".to_owned(), FOREST.as_bytes().to_vec()),
            ("assets/mist.volume.toml".to_owned(), encode(&profile)),
        ]);
        let (memory, _) = scan_workspace(&mut files).unwrap();
        assert_eq!(memory.volume.definitions.len(), 1);
        let store = MemoryWorkspaceStore::from_files(files);
        let (index, _) = scan_store(&store).unwrap();
        assert_eq!(index.volume, memory.volume);
        let compiled = volume::compile_sources(&index, &[uid], |p| store.read_file(p)).unwrap();
        let table = &compiled.table;
        assert!(table.slot::<f32>("Forest", "density").is_ok());
        assert!(table.slot::<bool>("Forest", "density").is_err());
        let cook = |p: &Profile| volume::cook(&index, index.get(uid).unwrap(), |_| Ok(encode(p)));
        cook(&profile).unwrap();
        profile.groups[0].version = 1;
        assert!(cook(&profile).err().unwrap().0.contains("version"));
        profile.groups[0].version = 2;
        profile.groups[0].fields[0].source = FieldSource::Constant(Value::Bool(false));
        assert!(cook(&profile).err().unwrap().0.contains("density"));
        let path = source(&crate::workspace_root(), &store, &index)
            .unwrap()
            .unwrap();
        let generated = fs::read_to_string(&path).unwrap();
        assert!(generated.contains("gameplay/forest.rs"));
        assert!(!generated.contains("::Behavior::default()"));
        let exported = fs::read(path.with_file_name("volumes.json")).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&exported).unwrap();
        assert_eq!(json["format"], 1);
        assert_eq!(
            json["registry"],
            serde_json::to_value(&index.volume).unwrap()
        );
        let mut stale = index;
        stale.volume.definitions[0].version += 1;
        assert!(source(&crate::workspace_root(), &store, &stale).is_err());
    }

    #[test]
    fn gameplay_volume_descriptions_reject_bad_input_and_duplicate_or_reserved_keys() {
        use falx_build::volume::GameplayProfiles;
        for invalid in [
            FOREST.replace(" Forest {", " Invalid::Name {"),
            FOREST.replace("game.forest", "unqualified"),
            FOREST.replace("game.forest", "falx.light_profile"),
            FOREST.replace("\"version\":2", "\"version\":0"),
            FOREST.replace("density", "bad.field"),
            format!("{FOREST}\n{FOREST}"),
        ] {
            let mut profiles = GameplayProfiles::default();
            assert!(
                profiles
                    .scan("gameplay/bad.rs", invalid.as_bytes())
                    .and_then(|_| profiles.manifest())
                    .is_err(),
                "{invalid}"
            );
        }
    }

    // Builds a real PIC module and bindgen host. Run explicitly on machines
    // with the wasm target and Node installed.
    #[test]
    #[ignore = "requires wasm32-unknown-unknown and Node"]
    fn gameplay_volume_web_module_lifecycle() -> Result<()> {
        use falx_build::store::MemoryWorkspaceStore;
        let root = crate::workspace_root();
        let temp = root.join("build/verification/volume-system/T08");
        fs::create_dir_all(&temp)?;
        let stage = temp.join(format!("web-{}", std::process::id()));
        fs::create_dir(&stage)?;
        web_host(&root, &stage, "falx-web", "runtime", &["remote-gameplay"])?;
        for (file, code) in [
            ("valid.wasm", FOREST.to_owned()),
            (
                "invalid.wasm",
                FOREST.replace("falx(source)", "falx(source, semantic = \"different\")"),
            ),
        ] {
            let store = MemoryWorkspaceStore::from_files(
                [("gameplay/forest.rs".to_owned(), code.into_bytes())].into(),
            );
            let (index, _) = scan_store(&store)?;
            let src = source(&root, &store, &index)?.unwrap();
            fs::write(stage.join(file), web_module(&root, &src, "falx-web")?)?;
        }
        run(Command::new("node")
            .current_dir(&root)
            .arg("engine/tools/cli/gameplay/volume-web.mjs")
            .arg(&stage))?;
        fs::remove_dir_all(stage)?;
        Ok(())
    }

    #[test]
    fn source_mirrors_all_gameplay_files_hashes_changes_and_only_registers_behaviors() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let proj = std::env::temp_dir().join(format!(
            "falx-gameplay-mirror-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(proj.join("gameplay/sub")).unwrap();
        fs::write(
            proj.join("gameplay/entry.rs"),
            r#"
mod util;
mod sub;
const CONFIG_JSON: &str = include_str!("data.json");
const BLOB_BYTES: &[u8] = include_bytes!("blob.bin");
#[derive(Default)]
pub struct Behavior;
impl falx_runtime::gameplay::GameplayHost for Behavior {
    fn on_start(&mut self, _ctx: &mut falx_runtime::gameplay::GameplayContext) {
        let _ = (util::scale(2.0), sub::bias(), CONFIG_JSON.len(), BLOB_BYTES.len());
    }
}
"#,
        )
        .unwrap();
        fs::write(
            proj.join("gameplay/util.rs"),
            "pub fn scale(x: f32) -> f32 { x * 2.0 }\n",
        )
        .unwrap();
        fs::write(
            proj.join("gameplay/sub/mod.rs"),
            "pub fn bias() -> f32 { 0.5 }\n",
        )
        .unwrap();
        fs::write(proj.join("gameplay/data.json"), br#"{"v":1}"#).unwrap();
        fs::write(proj.join("gameplay/blob.bin"), [1u8, 2, 3, 4]).unwrap();
        fs::write(proj.join("gameplay/.hidden.txt"), b"ignore me").unwrap();

        let store = DiskWorkspaceStore::new(&proj).unwrap();
        let (registry, _) = scan_store(&store).unwrap();
        let ws_root = crate::workspace_root();
        let project_rs_1 = source(&ws_root, &store, &registry)
            .unwrap()
            .expect("behavior snapshot generated");
        let snap_dir_1 = project_rs_1.parent().unwrap().to_path_buf();

        assert!(snap_dir_1.join("gameplay/entry.rs").is_file());
        assert!(snap_dir_1.join("gameplay/util.rs").is_file());
        assert!(snap_dir_1.join("gameplay/sub/mod.rs").is_file());
        assert!(snap_dir_1.join("gameplay/data.json").is_file());
        assert!(snap_dir_1.join("gameplay/blob.bin").is_file());
        assert!(!snap_dir_1.join("gameplay/.hidden.txt").exists());
        assert!(!snap_dir_1.join("gameplay/entry.rs.meta").exists());

        let generated = fs::read_to_string(&project_rs_1).unwrap();
        assert!(generated.contains("gameplay/entry.rs"), "{generated}");
        assert!(!generated.contains("gameplay/util.rs"), "{generated}");
        assert!(!generated.contains("gameplay/sub/mod.rs"), "{generated}");

        // Mutating a helper .rs file must change the snapshot directory hash.
        fs::write(
            proj.join("gameplay/util.rs"),
            "pub fn scale(x: f32) -> f32 { x * 3.0 }\n",
        )
        .unwrap();
        let project_rs_2 = source(&ws_root, &store, &registry).unwrap().unwrap();
        assert_ne!(
            project_rs_2.parent().unwrap(),
            snap_dir_1.as_path(),
            "modifying helper .rs must invalidate gameplay snapshot hash"
        );

        // Mutating an include_str! data file must also change the snapshot hash.
        fs::write(proj.join("gameplay/data.json"), br#"{"v":2}"#).unwrap();
        let project_rs_3 = source(&ws_root, &store, &registry).unwrap().unwrap();
        assert_ne!(
            project_rs_3.parent().unwrap(),
            project_rs_2.parent().unwrap(),
            "modifying data file under gameplay/ must invalidate gameplay snapshot hash"
        );

        let _ = fs::remove_dir_all(&snap_dir_1);
        let _ = fs::remove_dir_all(project_rs_2.parent().unwrap());
        let _ = fs::remove_dir_all(project_rs_3.parent().unwrap());
        let _ = fs::remove_dir_all(&proj);
    }

    #[test]
    fn web_play_forced_exports_cover_required_libm_and_builtins() {
        let unique: BTreeSet<&str> = WEB_PLAY_FORCED_EXPORTS.iter().copied().collect();
        assert_eq!(
            unique.len(),
            WEB_PLAY_FORCED_EXPORTS.len(),
            "WEB_PLAY_FORCED_EXPORTS must not contain duplicate entries"
        );
        for required in [
            "expf",
            "powf",
            "asinf",
            "atanf",
            "atan2f",
            "log2f",
            "cbrtf",
            "sinf",
            "cosf",
            "tanf",
            "exp",
            "pow",
            "asin",
            "atan",
            "atan2",
            "log2",
            "cbrt",
            "__ashlti3",
            "__ashrti3",
            "__lshrti3",
            "__multi3",
            "__udivti3",
            "__floattisf",
            "__fixsfti",
            "memcpy",
            "memmove",
            "memset",
            "memcmp",
            "bcmp",
        ] {
            assert!(
                unique.contains(required),
                "missing required Web Play forced export: {required}"
            );
        }
    }
}
